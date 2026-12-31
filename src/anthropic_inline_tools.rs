use crate::agent::client::{ChatMessage, ToolDef};
use crate::agent::provider::ProviderProtocol;
use crate::config::ModelProfile;
use crate::request::PreparedModelRequest;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Mutex, OnceLock};
use uuid::Uuid;

pub(crate) const BETA_HEADER: &str = "inline-tools-2026-09-15";

const SUPPORTED_MODELS: &[&str] = &[
    "claude-fable-5-2",
    "claude-mythos-5-2",
    "claude-fable-5-1",
    "claude-mythos-5-1",
    "claude-fable-5",
    "claude-mythos-5",
    "claude-opus-5-6",
    "claude-opus-5-5",
    "claude-opus-5",
    "claude-sonnet-5-6",
    "claude-sonnet-5-5",
    "claude-haiku-5-5",
    "claude-opus-4-8",
];

#[derive(Clone, Debug)]
pub(crate) struct InlineToolChange {
    pub anchor_message_index: usize,
    pub prefix_sha256: String,
    pub added_or_changed: Vec<ToolDef>,
    pub removed: Vec<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct InlineToolPlan {
    pub active: bool,
    pub wire_tools: Vec<ToolDef>,
    pub changes: Vec<InlineToolChange>,
}

#[derive(Clone)]
struct ToolEpoch {
    wire_tools: Vec<ToolDef>,
    changes: Vec<InlineToolChange>,
}

#[derive(Clone, Eq, PartialEq, Hash)]
struct EpochKey {
    session: Uuid,
    provider: String,
    model: String,
    protocol: &'static str,
}

fn epochs() -> &'static Mutex<HashMap<EpochKey, ToolEpoch>> {
    static EPOCHS: OnceLock<Mutex<HashMap<EpochKey, ToolEpoch>>> = OnceLock::new();
    EPOCHS.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(crate) fn supported_model(model: &str) -> bool {
    SUPPORTED_MODELS.contains(&model)
}

pub(crate) fn enabled(protocol: ProviderProtocol, model: &str, configured: Option<bool>) -> bool {
    if protocol != ProviderProtocol::AnthropicMessages {
        return false;
    }
    match configured {
        Some(value) => value,
        None => supported_model(model),
    }
}

pub(crate) fn openai_additional_tools_enabled(
    protocol: ProviderProtocol,
    model: &str,
    configured: Option<bool>,
) -> bool {
    if protocol != ProviderProtocol::OpenAiResponses {
        return false;
    }
    match configured {
        Some(value) => value,
        None => openai_model_supports_additional_tools(model),
    }
}

pub(crate) fn openai_model_supports_additional_tools(model: &str) -> bool {
    let lower = model.to_ascii_lowercase();
    let Some(rest) = lower.strip_prefix("gpt-") else {
        return false;
    };
    let version = rest
        .split(|ch: char| !(ch.is_ascii_digit() || ch == '.'))
        .next()
        .unwrap_or("");
    let mut parts = version.split('.');
    let Some(major) = parts.next().and_then(|part| part.parse::<u32>().ok()) else {
        return false;
    };
    let minor = parts
        .next()
        .and_then(|part| part.parse::<u32>().ok())
        .unwrap_or(0);
    major > 5 || (major == 5 && minor >= 4)
}

pub(crate) fn configured_flag(profile: Option<&ModelProfile>) -> Option<bool> {
    profile.and_then(|profile| profile.anthropic_inline_tools)
}

pub(crate) fn openai_configured_flag(profile: Option<&ModelProfile>) -> Option<bool> {
    profile.and_then(|profile| profile.openai_additional_tools)
}

pub(crate) fn apply_to_request(
    request: &mut PreparedModelRequest,
    protocol: ProviderProtocol,
    configured: Option<bool>,
    session: Uuid,
) {
    if request.inline_tool_plan.is_some() {
        return;
    }
    let anthropic = enabled(protocol, &request.model, configured);
    let openai =
        openai_additional_tools_enabled(protocol, &request.model, request.openai_additional_tools);
    if !anthropic && !openai {
        request.inline_tool_plan = Some(InlineToolPlan {
            active: false,
            wire_tools: request.tools.clone(),
            changes: Vec::new(),
        });
        forget_session_route(session, &request.provider, &request.model, protocol);
        return;
    }
    let plan = plan_request(
        session,
        &request.provider,
        &request.model,
        protocol,
        &request.tools,
        &request.messages,
        openai,
    );
    request.inline_tool_plan = Some(plan);
}

fn forget_session_route(session: Uuid, provider: &str, model: &str, protocol: ProviderProtocol) {
    let key = EpochKey {
        session,
        provider: provider.to_string(),
        model: model.to_string(),
        protocol: protocol.label(),
    };
    epochs()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .remove(&key);
}

fn plan_request(
    session: Uuid,
    provider: &str,
    model: &str,
    protocol: ProviderProtocol,
    resolved: &[ToolDef],
    messages: &[ChatMessage],
    openai_additions_only: bool,
) -> InlineToolPlan {
    let key = EpochKey {
        session,
        provider: provider.to_string(),
        model: model.to_string(),
        protocol: protocol.label(),
    };
    let mut store = epochs().lock().unwrap_or_else(|poison| poison.into_inner());
    let epoch = store.entry(key).or_insert_with(|| ToolEpoch {
        wire_tools: resolved.to_vec(),
        changes: Vec::new(),
    });
    if epoch
        .changes
        .iter()
        .any(|change| !anchor_intact(messages, change))
    {
        *epoch = ToolEpoch {
            wire_tools: resolved.to_vec(),
            changes: Vec::new(),
        };
        return InlineToolPlan {
            active: true,
            wire_tools: epoch.wire_tools.clone(),
            changes: Vec::new(),
        };
    }
    if builtins_changed(&epoch.wire_tools, resolved) {
        *epoch = ToolEpoch {
            wire_tools: resolved.to_vec(),
            changes: Vec::new(),
        };
        return InlineToolPlan {
            active: true,
            wire_tools: epoch.wire_tools.clone(),
            changes: Vec::new(),
        };
    }
    let effective = effective_tools(epoch);
    let (added_or_changed, removed) = mcp_delta(&effective, resolved);
    if openai_additions_only
        && openai_delta_needs_rewrite(&epoch.wire_tools, &added_or_changed, &removed)
    {
        *epoch = ToolEpoch {
            wire_tools: resolved.to_vec(),
            changes: Vec::new(),
        };
        return InlineToolPlan {
            active: true,
            wire_tools: epoch.wire_tools.clone(),
            changes: Vec::new(),
        };
    }
    if !added_or_changed.is_empty() || !removed.is_empty() {
        let anchor = messages.len();
        epoch.changes.push(InlineToolChange {
            anchor_message_index: anchor,
            prefix_sha256: prefix_digest(messages, anchor),
            added_or_changed,
            removed,
        });
    }
    InlineToolPlan {
        active: true,
        wire_tools: epoch.wire_tools.clone(),
        changes: epoch.changes.clone(),
    }
}

fn builtins_changed(baseline: &[ToolDef], resolved: &[ToolDef]) -> bool {
    let baseline_builtins = builtin_tools(baseline);
    let resolved_builtins = builtin_tools(resolved);
    if baseline_builtins.len() != resolved_builtins.len() {
        return true;
    }
    baseline_builtins
        .iter()
        .zip(resolved_builtins.iter())
        .any(|(left, right)| !tool_eq(left, right))
}

fn builtin_tools(tools: &[ToolDef]) -> Vec<&ToolDef> {
    tools
        .iter()
        .filter(|tool| !is_mcp_tool(&tool.function.name))
        .collect()
}

fn is_mcp_tool(name: &str) -> bool {
    name.starts_with("mcp__")
}

fn tool_eq(left: &ToolDef, right: &ToolDef) -> bool {
    left.def_type == right.def_type
        && left.function.name == right.function.name
        && left.function.description == right.function.description
        && left.function.parameters == right.function.parameters
}

fn effective_tools(epoch: &ToolEpoch) -> Vec<ToolDef> {
    let mut tools = epoch.wire_tools.clone();
    for change in &epoch.changes {
        tools.retain(|tool| {
            !change
                .removed
                .iter()
                .any(|name| name == &tool.function.name)
        });
        for added in &change.added_or_changed {
            if let Some(existing) = tools
                .iter_mut()
                .find(|tool| tool.function.name == added.function.name)
            {
                *existing = added.clone();
            } else {
                tools.push(added.clone());
            }
        }
    }
    tools
}

fn openai_delta_needs_rewrite(
    baseline: &[ToolDef],
    added_or_changed: &[ToolDef],
    removed: &[String],
) -> bool {
    if !removed.is_empty() {
        return true;
    }
    added_or_changed.iter().any(|tool| {
        baseline
            .iter()
            .any(|existing| existing.function.name == tool.function.name)
    })
}

fn mcp_delta(effective: &[ToolDef], resolved: &[ToolDef]) -> (Vec<ToolDef>, Vec<String>) {
    let effective_mcp = mcp_map(effective);
    let resolved_mcp = mcp_map(resolved);
    let mut added_or_changed = Vec::new();
    for (name, tool) in &resolved_mcp {
        match effective_mcp.get(name) {
            Some(previous) if tool_eq(previous, tool) => {}
            _ => added_or_changed.push((*tool).clone()),
        }
    }
    let mut removed = Vec::new();
    for name in effective_mcp.keys() {
        if !resolved_mcp.contains_key(name) {
            removed.push(name.clone());
        }
    }
    (added_or_changed, removed)
}

fn mcp_map(tools: &[ToolDef]) -> BTreeMap<String, &ToolDef> {
    tools
        .iter()
        .filter(|tool| is_mcp_tool(&tool.function.name))
        .map(|tool| (tool.function.name.clone(), tool))
        .collect()
}

fn anchor_intact(messages: &[ChatMessage], change: &InlineToolChange) -> bool {
    if change.anchor_message_index > messages.len() {
        return false;
    }
    prefix_digest(messages, change.anchor_message_index) == change.prefix_sha256
}

fn prefix_digest(messages: &[ChatMessage], anchor: usize) -> String {
    let prefix = messages.get(..anchor).unwrap_or(&[]);
    let bytes = serde_json::to_vec(prefix).unwrap_or_default();
    format!("{:x}", Sha256::digest(bytes))
}

pub(crate) fn cache_tools(request: &PreparedModelRequest) -> &[ToolDef] {
    request
        .inline_tool_plan
        .as_ref()
        .filter(|plan| plan.active)
        .map(|plan| plan.wire_tools.as_slice())
        .unwrap_or(request.tools.as_slice())
}

pub(crate) fn header_active(request: &PreparedModelRequest) -> bool {
    request
        .inline_tool_plan
        .as_ref()
        .is_some_and(|plan| plan.active)
        && enabled(
            ProviderProtocol::AnthropicMessages,
            &request.model,
            request.anthropic_inline_tools,
        )
}

pub(crate) fn openai_additional_tools_active(request: &PreparedModelRequest) -> bool {
    request
        .inline_tool_plan
        .as_ref()
        .is_some_and(|plan| plan.active)
        && openai_additional_tools_enabled(
            ProviderProtocol::OpenAiResponses,
            &request.model,
            request.openai_additional_tools,
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::client::{ChatRequestOptions, ToolFunction};
    use crate::request::RequestKind;

    fn tool(name: &str, description: &str) -> ToolDef {
        ToolDef {
            def_type: "function".into(),
            function: ToolFunction {
                name: name.into(),
                description: description.into(),
                parameters: serde_json::json!({"type":"object"}),
            },
        }
    }

    fn message(role: &str, text: &str) -> ChatMessage {
        ChatMessage {
            role: role.into(),
            content: crate::image_content::ModelContent::text(text),
            tool_calls: None,
            tool_call_id: None,
            response_items: Vec::new(),
        }
    }

    fn request(
        model: &str,
        messages: Vec<ChatMessage>,
        tools: Vec<ToolDef>,
    ) -> PreparedModelRequest {
        PreparedModelRequest::new(
            RequestKind::MainTurn,
            "anthropic",
            model,
            messages,
            tools,
            ChatRequestOptions::default(),
        )
    }

    #[test]
    fn anthropic_inline_capability_defaults_on_only_for_supported_messages_models() {
        assert!(enabled(
            ProviderProtocol::AnthropicMessages,
            "claude-opus-5-6",
            None
        ));
        assert!(!enabled(
            ProviderProtocol::AnthropicMessages,
            "claude-test",
            None
        ));
        assert!(!enabled(
            ProviderProtocol::ChatCompletions,
            "claude-opus-5-6",
            None
        ));
        assert!(enabled(
            ProviderProtocol::AnthropicMessages,
            "claude-test",
            Some(true)
        ));
        assert!(!enabled(
            ProviderProtocol::AnthropicMessages,
            "claude-opus-5-6",
            Some(false)
        ));
        assert!(!enabled(
            ProviderProtocol::OpenAiResponses,
            "claude-opus-5-6",
            Some(true)
        ));
    }

    #[test]
    fn anthropic_inline_mcp_activation_keeps_epoch_tools_and_records_addition() {
        let session = Uuid::from_u128(11);
        let first_tools = vec![tool("search_mcp_tools", "Search MCP tools")];
        let mut first = request(
            "claude-opus-5-6",
            vec![message("system", "rules"), message("user", "find echo")],
            first_tools.clone(),
        );
        apply_to_request(
            &mut first,
            ProviderProtocol::AnthropicMessages,
            None,
            session,
        );
        let plan = first.inline_tool_plan.as_ref().unwrap();
        assert!(plan.active);
        assert_eq!(plan.wire_tools[0].function.name, "search_mcp_tools");
        assert!(plan.changes.is_empty());

        let mut second = request(
            "claude-opus-5-6",
            vec![
                message("system", "rules"),
                message("user", "find echo"),
                message("assistant", ""),
                message("tool", "mcp__fake__echo"),
            ],
            vec![
                tool("search_mcp_tools", "Search MCP tools"),
                tool("mcp__fake__echo", "Echo text"),
            ],
        );
        apply_to_request(
            &mut second,
            ProviderProtocol::AnthropicMessages,
            None,
            session,
        );
        let plan = second.inline_tool_plan.as_ref().unwrap();
        assert_eq!(
            plan.wire_tools
                .iter()
                .map(|tool| tool.function.name.as_str())
                .collect::<Vec<_>>(),
            ["search_mcp_tools"]
        );
        assert_eq!(plan.changes.len(), 1);
        assert_eq!(plan.changes[0].anchor_message_index, 4);
        assert_eq!(
            plan.changes[0].added_or_changed[0].function.name,
            "mcp__fake__echo"
        );
        assert!(plan.changes[0].removed.is_empty());
        assert_eq!(second.tools.len(), 2);
    }

    #[test]
    fn anthropic_inline_mcp_schema_change_records_new_definition() {
        let session = Uuid::from_u128(12);
        let mut first = request(
            "claude-opus-5-6",
            vec![message("user", "hi")],
            vec![
                tool("read_file", "Read a file"),
                tool("mcp__fake__echo", "Echo text"),
            ],
        );
        apply_to_request(
            &mut first,
            ProviderProtocol::AnthropicMessages,
            None,
            session,
        );
        let mut changed = tool("mcp__fake__echo", "Echo text twice");
        changed.function.parameters =
            serde_json::json!({"type":"object","properties":{"text":{"type":"string"}}});
        let mut second = request(
            "claude-opus-5-6",
            vec![message("user", "hi"), message("assistant", "ok")],
            vec![tool("read_file", "Read a file"), changed],
        );
        apply_to_request(
            &mut second,
            ProviderProtocol::AnthropicMessages,
            None,
            session,
        );
        let plan = second.inline_tool_plan.as_ref().unwrap();
        assert_eq!(plan.wire_tools[1].function.description, "Echo text");
        assert_eq!(
            plan.changes[0].added_or_changed[0].function.description,
            "Echo text twice"
        );
    }

    #[test]
    fn anthropic_inline_mcp_removal_records_tool_removal() {
        let session = Uuid::from_u128(13);
        let mut first = request(
            "claude-opus-5-6",
            vec![message("user", "hi")],
            vec![
                tool("read_file", "Read a file"),
                tool("mcp__fake__echo", "Echo text"),
            ],
        );
        apply_to_request(
            &mut first,
            ProviderProtocol::AnthropicMessages,
            None,
            session,
        );
        let mut second = request(
            "claude-opus-5-6",
            vec![message("user", "hi"), message("assistant", "ok")],
            vec![tool("read_file", "Read a file")],
        );
        apply_to_request(
            &mut second,
            ProviderProtocol::AnthropicMessages,
            None,
            session,
        );
        let plan = second.inline_tool_plan.as_ref().unwrap();
        assert_eq!(plan.wire_tools.len(), 2);
        assert_eq!(plan.changes[0].removed, ["mcp__fake__echo"]);
    }

    #[test]
    fn anthropic_inline_builtin_change_falls_back_to_full_tools() {
        let session = Uuid::from_u128(14);
        let mut first = request(
            "claude-opus-5-6",
            vec![message("user", "hi")],
            vec![tool("read_file", "Read a file")],
        );
        apply_to_request(
            &mut first,
            ProviderProtocol::AnthropicMessages,
            None,
            session,
        );
        let mut second = request(
            "claude-opus-5-6",
            vec![message("user", "hi"), message("assistant", "ok")],
            vec![tool("read_file", "Read a workspace file")],
        );
        apply_to_request(
            &mut second,
            ProviderProtocol::AnthropicMessages,
            None,
            session,
        );
        let plan = second.inline_tool_plan.as_ref().unwrap();
        assert_eq!(
            plan.wire_tools[0].function.description,
            "Read a workspace file"
        );
        assert!(plan.changes.is_empty());
    }

    #[test]
    fn anthropic_inline_compaction_before_anchor_resets_epoch() {
        let session = Uuid::from_u128(15);
        let mut first = request(
            "claude-opus-5-6",
            vec![message("user", "find echo")],
            vec![tool("search_mcp_tools", "Search MCP tools")],
        );
        apply_to_request(
            &mut first,
            ProviderProtocol::AnthropicMessages,
            None,
            session,
        );
        let mut second = request(
            "claude-opus-5-6",
            vec![
                message("user", "find echo"),
                message("assistant", ""),
                message("tool", "mcp__fake__echo"),
            ],
            vec![
                tool("search_mcp_tools", "Search MCP tools"),
                tool("mcp__fake__echo", "Echo text"),
            ],
        );
        apply_to_request(
            &mut second,
            ProviderProtocol::AnthropicMessages,
            None,
            session,
        );
        assert_eq!(second.inline_tool_plan.as_ref().unwrap().changes.len(), 1);
        let mut compacted = request(
            "claude-opus-5-6",
            vec![message("user", "compacted summary")],
            vec![
                tool("search_mcp_tools", "Search MCP tools"),
                tool("mcp__fake__echo", "Echo text"),
            ],
        );
        apply_to_request(
            &mut compacted,
            ProviderProtocol::AnthropicMessages,
            None,
            session,
        );
        let plan = compacted.inline_tool_plan.as_ref().unwrap();
        assert!(plan.changes.is_empty());
        assert_eq!(plan.wire_tools.len(), 2);
        assert_eq!(plan.wire_tools[1].function.name, "mcp__fake__echo");
    }

    #[test]
    fn anthropic_inline_mode_off_leaves_resolved_tools() {
        let mut prepared = request(
            "claude-test",
            vec![message("user", "hi")],
            vec![tool("read_file", "Read a file")],
        );
        apply_to_request(
            &mut prepared,
            ProviderProtocol::AnthropicMessages,
            None,
            Uuid::from_u128(16),
        );
        let plan = prepared.inline_tool_plan.as_ref().unwrap();
        assert!(!plan.active);
        assert!(!header_active(&prepared));
    }

    #[test]
    fn anthropic_inline_non_anthropic_protocol_stays_inactive() {
        let mut prepared = request(
            "claude-opus-5-6",
            vec![message("user", "hi")],
            vec![tool("read_file", "Read a file")],
        );
        apply_to_request(
            &mut prepared,
            ProviderProtocol::ChatCompletions,
            Some(true),
            Uuid::from_u128(17),
        );
        assert!(!prepared.inline_tool_plan.as_ref().unwrap().active);
    }

    fn openai_request(
        model: &str,
        messages: Vec<ChatMessage>,
        tools: Vec<ToolDef>,
    ) -> PreparedModelRequest {
        PreparedModelRequest::new(
            RequestKind::MainTurn,
            "openai",
            model,
            messages,
            tools,
            ChatRequestOptions::default(),
        )
    }

    #[test]
    fn openai_additional_capability_defaults_on_for_gpt_54_and_later() {
        assert!(openai_additional_tools_enabled(
            ProviderProtocol::OpenAiResponses,
            "gpt-5.4",
            None
        ));
        assert!(openai_additional_tools_enabled(
            ProviderProtocol::OpenAiResponses,
            "gpt-5.6-sol",
            None
        ));
        assert!(openai_additional_tools_enabled(
            ProviderProtocol::OpenAiResponses,
            "gpt-6.3-astra",
            None
        ));
        assert!(!openai_additional_tools_enabled(
            ProviderProtocol::OpenAiResponses,
            "gpt-5.3",
            None
        ));
        assert!(!openai_additional_tools_enabled(
            ProviderProtocol::OpenAiResponses,
            "gpt-4.1",
            None
        ));
        assert!(!openai_additional_tools_enabled(
            ProviderProtocol::ChatCompletions,
            "gpt-5.6-sol",
            Some(true)
        ));
        assert!(openai_additional_tools_enabled(
            ProviderProtocol::OpenAiResponses,
            "custom-reasoner",
            Some(true)
        ));
        assert!(!openai_additional_tools_enabled(
            ProviderProtocol::OpenAiResponses,
            "gpt-5.6-sol",
            Some(false)
        ));
    }

    #[test]
    fn openai_additional_mcp_activation_keeps_epoch_tools_and_records_addition() {
        let session = Uuid::from_u128(21);
        let first_tools = vec![tool("search_mcp_tools", "Search MCP tools")];
        let mut first = openai_request(
            "gpt-5.6-sol",
            vec![message("system", "rules"), message("user", "find echo")],
            first_tools.clone(),
        );
        apply_to_request(&mut first, ProviderProtocol::OpenAiResponses, None, session);
        let plan = first.inline_tool_plan.as_ref().unwrap();
        assert!(plan.active);
        assert_eq!(plan.wire_tools[0].function.name, "search_mcp_tools");
        assert!(plan.changes.is_empty());

        let mut second = openai_request(
            "gpt-5.6-sol",
            vec![
                message("system", "rules"),
                message("user", "find echo"),
                message("assistant", ""),
                message("tool", "mcp__fake__echo"),
            ],
            vec![
                tool("search_mcp_tools", "Search MCP tools"),
                tool("mcp__fake__echo", "Echo text"),
            ],
        );
        apply_to_request(
            &mut second,
            ProviderProtocol::OpenAiResponses,
            None,
            session,
        );
        let plan = second.inline_tool_plan.as_ref().unwrap();
        assert_eq!(
            plan.wire_tools
                .iter()
                .map(|tool| tool.function.name.as_str())
                .collect::<Vec<_>>(),
            ["search_mcp_tools"]
        );
        assert_eq!(plan.changes.len(), 1);
        assert_eq!(plan.changes[0].anchor_message_index, 4);
        assert_eq!(
            plan.changes[0].added_or_changed[0].function.name,
            "mcp__fake__echo"
        );
        assert!(plan.changes[0].removed.is_empty());
        assert_eq!(second.tools.len(), 2);
        assert_eq!(second.tools[1].function.name, "mcp__fake__echo");
    }

    #[test]
    fn openai_additional_baseline_schema_change_falls_back_to_full_tools() {
        let session = Uuid::from_u128(22);
        let mut first = openai_request(
            "gpt-5.6-sol",
            vec![message("user", "hi")],
            vec![
                tool("read_file", "Read a file"),
                tool("mcp__fake__echo", "Echo text"),
            ],
        );
        apply_to_request(&mut first, ProviderProtocol::OpenAiResponses, None, session);
        let mut changed = tool("mcp__fake__echo", "Echo text twice");
        changed.function.parameters =
            serde_json::json!({"type":"object","properties":{"text":{"type":"string"}}});
        let mut second = openai_request(
            "gpt-5.6-sol",
            vec![message("user", "hi"), message("assistant", "ok")],
            vec![tool("read_file", "Read a file"), changed],
        );
        apply_to_request(
            &mut second,
            ProviderProtocol::OpenAiResponses,
            None,
            session,
        );
        let plan = second.inline_tool_plan.as_ref().unwrap();
        assert_eq!(plan.wire_tools[1].function.description, "Echo text twice");
        assert!(plan.changes.is_empty());
    }

    #[test]
    fn openai_additional_mcp_removal_falls_back_to_full_tools() {
        let session = Uuid::from_u128(23);
        let mut first = openai_request(
            "gpt-5.6-sol",
            vec![message("user", "hi")],
            vec![
                tool("read_file", "Read a file"),
                tool("mcp__fake__echo", "Echo text"),
            ],
        );
        apply_to_request(&mut first, ProviderProtocol::OpenAiResponses, None, session);
        let mut second = openai_request(
            "gpt-5.6-sol",
            vec![message("user", "hi"), message("assistant", "ok")],
            vec![tool("read_file", "Read a file")],
        );
        apply_to_request(
            &mut second,
            ProviderProtocol::OpenAiResponses,
            None,
            session,
        );
        let plan = second.inline_tool_plan.as_ref().unwrap();
        assert_eq!(plan.wire_tools.len(), 1);
        assert!(plan.changes.is_empty());
    }

    #[test]
    fn openai_additional_mid_added_schema_change_records_new_definition() {
        let session = Uuid::from_u128(24);
        let mut first = openai_request(
            "gpt-5.6-sol",
            vec![message("user", "find echo")],
            vec![tool("search_mcp_tools", "Search MCP tools")],
        );
        apply_to_request(&mut first, ProviderProtocol::OpenAiResponses, None, session);
        let mut second = openai_request(
            "gpt-5.6-sol",
            vec![
                message("user", "find echo"),
                message("assistant", ""),
                message("tool", "mcp__fake__echo"),
            ],
            vec![
                tool("search_mcp_tools", "Search MCP tools"),
                tool("mcp__fake__echo", "Echo text"),
            ],
        );
        apply_to_request(
            &mut second,
            ProviderProtocol::OpenAiResponses,
            None,
            session,
        );
        let mut changed = tool("mcp__fake__echo", "Echo text twice");
        let mut third = openai_request(
            "gpt-5.6-sol",
            vec![
                message("user", "find echo"),
                message("assistant", ""),
                message("tool", "mcp__fake__echo"),
                message("assistant", "ok"),
            ],
            vec![
                tool("search_mcp_tools", "Search MCP tools"),
                changed.clone(),
            ],
        );
        apply_to_request(&mut third, ProviderProtocol::OpenAiResponses, None, session);
        let plan = third.inline_tool_plan.as_ref().unwrap();
        assert_eq!(plan.wire_tools.len(), 1);
        assert_eq!(plan.changes.len(), 2);
        assert_eq!(
            plan.changes[1].added_or_changed[0].function.description,
            "Echo text twice"
        );
        changed.function.description = "unused".into();
    }

    #[test]
    fn openai_additional_older_model_stays_inactive() {
        let mut prepared = openai_request(
            "gpt-5.3",
            vec![message("user", "hi")],
            vec![tool("read_file", "Read a file")],
        );
        apply_to_request(
            &mut prepared,
            ProviderProtocol::OpenAiResponses,
            None,
            Uuid::from_u128(25),
        );
        assert!(!prepared.inline_tool_plan.as_ref().unwrap().active);
        assert!(!openai_additional_tools_active(&prepared));
    }
}
