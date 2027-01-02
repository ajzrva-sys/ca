use crate::agent::client::{ChatMessage, ChatRequestOptions, ToolDef};
use crate::context::ContextBreakdown;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::ops::Range;
use std::sync::{Arc, Mutex};
use uuid::Uuid;

pub const REQUEST_SNAPSHOT_RENDER_LIMIT: usize = 64 * 1024;
const SNAPSHOT_TEXT_BUDGET: usize = 48 * 1024;
const SNAPSHOT_FRAGMENT_LIMIT: usize = 8 * 1024;
const SNAPSHOT_ITEM_LIMIT: usize = 64;
const SNAPSHOT_ID_LIMIT: usize = 256;
const SNAPSHOT_JSON_DEPTH_LIMIT: usize = 32;
const SNAPSHOT_JSON_NODE_LIMIT: usize = 2_048;

const HOST_CONTEXT_SCOPE_BYTES: usize = 4 * 1024 * 1024;
const HOST_CONTEXT_TOTAL_BYTES: usize = 16 * 1024 * 1024;

/// Optional local replay data, never a freshness or execution-authority receipt.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostContextFrame {
    anchor: String,
    group: String,
    key: String,
    role: String,
    text: String,
    spans: Option<Vec<crate::retrieved_content::RetrievedSpan>>,
    sha256: String,
}
impl std::fmt::Debug for HostContextFrame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostContextFrame")
            .field("role", &self.role)
            .field("bytes", &self.text.len())
            .finish()
    }
}
fn context_hash(value: &impl Serialize) -> String {
    use sha2::{Digest, Sha256};
    format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(value).expect("context serializes"))
    )
}
impl HostContextFrame {
    fn capture(anchor: String, group: String, message: &ChatMessage) -> Self {
        let role = message.role.clone();
        let text = message.content.as_str().unwrap_or_default().to_string();
        let spans = message.content.text_retrieved_spans();
        let key = context_hash(&(&group, &role, &text, &spans));
        let sha256 = context_hash(&(&anchor, &group, &key, &role, &text, &spans));
        Self {
            anchor,
            group,
            key,
            role,
            text,
            spans,
            sha256,
        }
    }
    fn valid(&self) -> bool {
        !self.anchor.is_empty()
            && self.anchor.len() <= 1024
            && !self.group.is_empty()
            && self.group.len() <= 1024
            && matches!(self.role.as_str(), "system" | "developer" | "user")
            && self.text.len() <= 1024 * 1024
            && self.spans.as_ref().is_none_or(|spans| spans.len() <= 512)
            && self.spans.iter().flatten().all(|span| {
                span.source
                    .as_ref()
                    .is_none_or(|source| source.len() <= 256)
            })
            && crate::retrieved_content::checked_spans(&self.text, self.spans.as_deref(), true)
                .is_ok()
            && self.key == context_hash(&(&self.group, &self.role, &self.text, &self.spans))
            && self.sha256
                == context_hash(&(
                    &self.anchor,
                    &self.group,
                    &self.key,
                    &self.role,
                    &self.text,
                    &self.spans,
                ))
    }
    fn bytes(&self) -> usize {
        self.text
            .len()
            .saturating_add(self.spans.as_ref().map_or(0, Vec::len).saturating_mul(320))
            .saturating_add(2304)
    }
    fn message(&self) -> ChatMessage {
        let content = crate::image_content::ModelContent::text(self.text.clone());
        let content = match &self.spans {
            Some(spans) => content.with_retrieved_spans(spans.clone()),
            None => content.with_legacy_provenance(),
        };
        ChatMessage {
            role: self.role.clone(),
            content,
            tool_calls: None,
            tool_call_id: None,
            response_items: Vec::new(),
        }
    }

    pub(crate) fn persist_outbound_secrets(&mut self) {
        let next = crate::outbound_redaction::persist_text(&self.text);
        if next == self.text {
            return;
        }
        self.text = next;
        self.spans = None;
        self.key = context_hash(&(&self.group, &self.role, &self.text, &self.spans));
        self.sha256 = context_hash(&(
            &self.anchor,
            &self.group,
            &self.key,
            &self.role,
            &self.text,
            &self.spans,
        ));
    }
}

pub(crate) fn deserialize_host_contexts<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<HostContextFrame>, D::Error> {
    let value = Value::deserialize(deserializer)?;
    let Some(values) = value.as_array() else {
        return Ok(Vec::new());
    };
    let mut bytes = 0_usize;
    Ok(values
        .iter()
        .take(4096)
        .filter_map(|value| serde_json::from_value::<HostContextFrame>(value.clone()).ok())
        .filter(|frame| {
            if !frame.valid() || bytes.saturating_add(frame.bytes()) > HOST_CONTEXT_SCOPE_BYTES {
                return false;
            }
            bytes += frame.bytes();
            true
        })
        .collect())
}

fn context_message_key(message: &ChatMessage) -> String {
    if let Some(id) = &message.tool_call_id {
        return format!("tool:{id}");
    }
    if let Some(id) = message.content.authored_id() {
        return format!("message:{id}");
    }
    if let Some(id) = message
        .tool_calls
        .as_ref()
        .and_then(|calls| calls.first())
        .map(|call| &call.id)
    {
        return format!("assistant:{id}");
    }
    context_hash(&(message.role.as_str(), &message.content, &message.tool_calls))
}
fn context_scope(scope: PromptCacheScope) -> String {
    format!("{}:{}", scope.domain.label(), scope.scope_id)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RequestKind {
    MainTurn,
    ToolContinuation,
    SideQuestion,
    SessionTitle,
    ContextCheckpoint,
    BranchHandoff,
    ProjectInit,
    Review,
    Subagent,
    Inference,
    RoleRun,
    #[default]
    Headless,
    HeadlessCheck,
    Scripted,
    ProviderProbe,
    GoalEvaluation,
    WorkflowStep,
    MultiRunCandidate,
    MultiRunJudge,
    MultiRunFusion,
    ChangeWalkthrough,
    Dream,
    Distill,
    Analyze,
    Service,
    Scheduled,
    EmailGateway,
    Compatibility,
}

impl RequestKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::MainTurn => "main turn",
            Self::ToolContinuation => "tool continuation",
            Self::SideQuestion => "side question",
            Self::SessionTitle => "session title",
            Self::ContextCheckpoint => "context checkpoint",
            Self::BranchHandoff => "branch handoff",
            Self::ProjectInit => "project initialization",
            Self::Review => "review",
            Self::Subagent => "subagent",
            Self::Inference => "inference",
            Self::RoleRun => "role run",
            Self::Headless => "headless",
            Self::HeadlessCheck => "headless check",
            Self::Scripted => "scripted test",
            Self::ProviderProbe => "provider check",
            Self::GoalEvaluation => "goal evaluation",
            Self::WorkflowStep => "workflow step",
            Self::MultiRunCandidate => "multi-run candidate",
            Self::MultiRunJudge => "multi-run judge",
            Self::MultiRunFusion => "multi-run fusion",
            Self::ChangeWalkthrough => "change walkthrough",
            Self::Dream => "dream maintenance",
            Self::Distill => "distill maintenance",
            Self::Analyze => "analyze maintenance",
            Self::Service => "stdio service",
            Self::Scheduled => "scheduled run",
            Self::EmailGateway => "email gateway",
            Self::Compatibility => "compatibility request",
        }
    }
}

/// Runtime-only namespace for provider prompt-cache routing. The UUID is never
/// serialized or sent directly; adapters receive only a derived digest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptCacheDomain {
    Conversation,
    SideQuestion,
    Agent,
    Isolated(RequestKind),
}

impl PromptCacheDomain {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Conversation => "conversation",
            Self::SideQuestion => "side_question",
            Self::Agent => "agent",
            Self::Isolated(_) => "isolated",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct PromptCacheScope {
    scope_id: Uuid,
    domain: PromptCacheDomain,
}

impl PromptCacheScope {
    pub const fn conversation(scope_id: Uuid) -> Self {
        Self {
            scope_id,
            domain: PromptCacheDomain::Conversation,
        }
    }

    pub const fn side_question(scope_id: Uuid) -> Self {
        Self {
            scope_id,
            domain: PromptCacheDomain::SideQuestion,
        }
    }

    pub const fn agent(scope_id: Uuid) -> Self {
        Self {
            scope_id,
            domain: PromptCacheDomain::Agent,
        }
    }

    pub const fn isolated(scope_id: Uuid, kind: RequestKind) -> Self {
        Self {
            scope_id,
            domain: PromptCacheDomain::Isolated(kind),
        }
    }

    pub(crate) const fn scope_id(self) -> Uuid {
        self.scope_id
    }

    pub(crate) const fn domain(self) -> PromptCacheDomain {
        self.domain
    }
}

impl std::fmt::Debug for PromptCacheScope {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PromptCacheScope")
            .field("scope_id", &"[REDACTED]")
            .field("domain", &self.domain)
            .finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PromptCacheIntent {
    pub scope: PromptCacheScope,
    /// Count of leading semantic messages that form the explicit stable epoch.
    /// A provider adapter may mark only the final message in this prefix.
    pub stable_prefix_messages: usize,
}

#[derive(Debug, Clone)]
pub struct PromptAssembly {
    pub messages: Vec<ChatMessage>,
    pub stable_prefix_messages: usize,
    pub segments: Vec<PromptSegment>,
}

impl PromptAssembly {
    /// Reconcile typed lifetime ranges after one-request messages were
    /// inserted into the already assembled prompt. `inserted_indices` are
    /// final-message indices in ascending order.
    pub(crate) fn mark_inserted_messages(
        &mut self,
        inserted_indices: &[usize],
        lifetime: PromptSegmentLifetime,
    ) {
        if inserted_indices.is_empty() {
            return;
        }
        let Some(original_len) = self.messages.len().checked_sub(inserted_indices.len()) else {
            return;
        };
        let mut lifetimes = vec![PromptSegmentLifetime::AppendOnly; original_len];
        for segment in &self.segments {
            for item in lifetimes
                .iter_mut()
                .take(segment.messages.end.min(original_len))
                .skip(segment.messages.start.min(original_len))
            {
                *item = segment.lifetime;
            }
        }
        for &index in inserted_indices {
            if index > lifetimes.len() {
                return;
            }
            lifetimes.insert(index, lifetime);
        }
        if lifetimes.len() != self.messages.len() {
            return;
        }

        self.segments.clear();
        let mut start = 0;
        while start < lifetimes.len() {
            let current = lifetimes[start];
            let mut end = start + 1;
            while end < lifetimes.len() && lifetimes[end] == current {
                end += 1;
            }
            self.segments.push(PromptSegment {
                lifetime: current,
                messages: start..end,
            });
            start = end;
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptSegmentLifetime {
    SessionEpoch,
    AppendOnly,
    LogicalTurn,
    RequestOnly,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptSegment {
    pub lifetime: PromptSegmentLifetime,
    pub messages: Range<usize>,
}

/// Exact provider route identity used only while deriving a private cache key.
/// Neither the endpoint digest nor the derived key is persisted in sessions or
/// request snapshots.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct RouteCacheIdentity {
    pub provider: String,
    pub endpoint_sha256: String,
    pub protocol: String,
    pub model: String,
    pub contract_version: String,
    pub request_layout_version: String,
}

impl std::fmt::Debug for RouteCacheIdentity {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RouteCacheIdentity")
            .field("provider", &self.provider)
            .field("endpoint_sha256", &"[REDACTED]")
            .field("protocol", &self.protocol)
            .field("model", &self.model)
            .field("contract_version", &self.contract_version)
            .field("request_layout_version", &self.request_layout_version)
            .finish()
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct EffectivePromptCachePlan {
    pub policy: crate::config::PromptCachePolicy,
    private_key: Option<String>,
    pub stable_boundary: Option<usize>,
    prefix_sha256: String,
    canonical_tools_sha256: String,
}

impl EffectivePromptCachePlan {
    pub(crate) fn new(
        policy: crate::config::PromptCachePolicy,
        private_key: Option<String>,
        stable_boundary: Option<usize>,
        prefix_sha256: String,
        canonical_tools_sha256: String,
    ) -> Self {
        Self {
            policy,
            private_key,
            stable_boundary,
            prefix_sha256,
            canonical_tools_sha256,
        }
    }

    pub(crate) fn private_key(&self) -> Option<&str> {
        self.private_key.as_deref()
    }
}

impl std::fmt::Debug for EffectivePromptCachePlan {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("EffectivePromptCachePlan")
            .field("policy", &self.policy)
            .field(
                "private_key",
                &self.private_key.as_ref().map(|_| "[REDACTED]"),
            )
            .field("stable_boundary", &self.stable_boundary)
            .field("prefix_sha256", &"[REDACTED]")
            .field("canonical_tools_sha256", &"[REDACTED]")
            .finish()
    }
}

#[derive(Clone)]
pub struct PreparedModelRequest {
    /// Explicit imported input, separate from locally issued provider replay.
    pub(crate) imported_history: Option<Arc<crate::provider_history::NativeHistory>>,
    evidence_guidance_prepared: bool,
    /// Process-owned contract identity; never serialized into a provider body.
    structured_output: Option<crate::headless_contract::StructuredOutputContract>,
    pub(crate) privacy_revision: Option<u64>,
    pub(crate) host_context_error: Option<String>,
    host_context_prepared: bool,
    pub(crate) privacy_policy_digest: Option<String>,
    pub(crate) tool_schema_policy: crate::tool_schema::Policy,
    pub pruning: crate::context_pruning::PruningStats,
    pub(crate) guidance_prepared: bool,
    pub(crate) runtime_source: Option<crate::agent::stream::ProviderStateSourceV1>,
    pub kind: RequestKind,
    pub harness_components:
        std::collections::BTreeMap<crate::harness_registry::HarnessComponent, String>,
    pub provider: String,
    pub model: String,
    pub messages: Vec<ChatMessage>,
    pub tools: Vec<ToolDef>,
    pub options: ChatRequestOptions,
    pub context_breakdown: Option<ContextBreakdown>,
    pub prompt_cache: Option<PromptCacheIntent>,
    pub(crate) omitted_tool_call_ids: std::collections::BTreeSet<String>,
    pub(crate) anthropic_inline_tools: Option<bool>,
    pub(crate) openai_additional_tools: Option<bool>,
    pub(crate) inline_tool_plan: Option<crate::anthropic_inline_tools::InlineToolPlan>,
}

impl std::fmt::Debug for PreparedModelRequest {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PreparedModelRequest")
            .field("kind", &self.kind)
            .field("provider", &self.provider)
            .field("model", &self.model)
            .field("message_count", &self.messages.len())
            .field("tool_count", &self.tools.len())
            .field("has_context_breakdown", &self.context_breakdown.is_some())
            .field("has_prompt_cache_intent", &self.prompt_cache.is_some())
            .finish()
    }
}

impl PreparedModelRequest {
    pub fn new(
        kind: RequestKind,
        provider: impl Into<String>,
        model: impl Into<String>,
        messages: Vec<ChatMessage>,
        tools: Vec<ToolDef>,
        options: ChatRequestOptions,
    ) -> Self {
        Self::new_with_omissions(
            kind,
            provider,
            model,
            messages,
            tools,
            options,
            &std::collections::BTreeSet::new(),
        )
    }

    pub fn new_with_omissions(
        kind: RequestKind,
        provider: impl Into<String>,
        model: impl Into<String>,
        mut messages: Vec<ChatMessage>,
        tools: Vec<ToolDef>,
        options: ChatRequestOptions,
        omitted: &std::collections::BTreeSet<String>,
    ) -> Self {
        let provider = provider.into();
        let model = model.into();
        let pruning = if omitted.is_empty() {
            crate::context_pruning::project_request(&mut messages, kind, &provider, &model)
        } else {
            crate::context_pruning::project_request_with_omissions(
                &mut messages,
                kind,
                &provider,
                &model,
                omitted,
            )
        };
        Self {
            imported_history: None,
            evidence_guidance_prepared: false,
            structured_output: None,
            privacy_revision: None,
            host_context_error: None,
            host_context_prepared: false,
            privacy_policy_digest: None,
            tool_schema_policy: Default::default(),
            pruning,
            kind,
            guidance_prepared: false,
            runtime_source: None,
            harness_components: Default::default(),
            provider,
            model,
            messages,
            tools,
            options,
            context_breakdown: None,
            prompt_cache: None,
            omitted_tool_call_ids: omitted.clone(),
            anthropic_inline_tools: None,
            openai_additional_tools: None,
            inline_tool_plan: None,
        }
    }

    pub fn with_anthropic_inline_tools(mut self, configured: Option<bool>) -> Self {
        self.anthropic_inline_tools = configured;
        self
    }

    pub fn with_openai_additional_tools(mut self, configured: Option<bool>) -> Self {
        self.openai_additional_tools = configured;
        self
    }

    /// Shrink images on this request copy. Returns whether any image got smaller.
    pub fn shrink_images_to(&mut self, max_bytes: usize) -> bool {
        let mut changed = false;
        for message in &mut self.messages {
            changed |= message.content.shrink_images_to(max_bytes);
        }
        changed
    }

    pub(crate) fn prepare_evidence_guidance(&mut self) {
        if self.evidence_guidance_prepared {
            return;
        }
        self.evidence_guidance_prepared = true;
        if let Some(guidance) = crate::context_pruning::evidence_guidance(self.kind) {
            let leading = self
                .messages
                .iter()
                .take_while(|message| matches!(message.role.as_str(), "system" | "developer"))
                .count();
            if leading == 0 {
                return; // Bare backend callers own their instruction/message shape.
            }
            if !self.messages[..leading].iter().any(|message| {
                crate::context_pruning::fixed_evidence_instruction(
                    &message.role,
                    message.content.as_str(),
                )
            }) {
                self.messages.insert(
                    leading,
                    ChatMessage {
                        role: "system".into(),
                        content: crate::image_content::ModelContent::text(guidance),
                        tool_calls: None,
                        tool_call_id: None,
                        response_items: Vec::new(),
                    },
                );
            }
        }
    }

    pub(crate) fn with_structured_output(
        mut self,
        contract: Option<&crate::headless_contract::StructuredOutputContract>,
    ) -> Self {
        self.structured_output = contract
            .filter(|contract| self.tools.iter().any(|tool| contract.matches_tool(tool)))
            .cloned();
        self
    }

    pub(crate) fn structured_output(
        &self,
    ) -> Option<&crate::headless_contract::StructuredOutputContract> {
        self.structured_output.as_ref()
    }

    pub fn with_harness_component(
        mut self,
        component: crate::harness_registry::HarnessComponent,
        content: &[u8],
    ) -> Self {
        use sha2::{Digest, Sha256};
        self.harness_components
            .insert(component, format!("{:x}", Sha256::digest(content)));
        self
    }

    pub fn with_context_breakdown(mut self, mut breakdown: ContextBreakdown) -> Self {
        self.pruning.apply(&mut breakdown);
        self.context_breakdown = Some(breakdown);
        self
    }

    pub fn with_prompt_cache(
        mut self,
        scope: PromptCacheScope,
        stable_prefix_messages: usize,
    ) -> Self {
        self.prompt_cache = Some(PromptCacheIntent {
            scope,
            stable_prefix_messages,
        });
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestEstimates {
    pub instructions: u64,
    pub messages: u64,
    pub schemas: u64,
    pub total: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestMessageSnapshot {
    pub role: String,
    pub content: String,
    pub tool_calls: Vec<RequestToolCallSnapshot>,
    pub omitted_tool_calls: usize,
    pub tool_call_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestToolCallSnapshot {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestSchemaSnapshot {
    pub name: String,
    pub description: String,
    pub parameters: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestPromptCacheSnapshot {
    pub domain: String,
    pub stable_prefix_messages: usize,
    pub stable_prefix_tokens: u64,
    pub boundary_valid: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestSnapshot {
    pub adapter_diagnostics: Vec<String>,
    pub sequence: u64,
    pub kind: RequestKind,
    pub provider: String,
    pub model: String,
    pub protocol: &'static str,
    pub reasoning_effort: Option<String>,
    pub reasoning_format: Option<String>,
    pub estimates: RequestEstimates,
    pub context_breakdown: Option<ContextBreakdown>,
    pub prompt_cache: Option<RequestPromptCacheSnapshot>,
    pub instructions: Vec<String>,
    pub messages: Vec<RequestMessageSnapshot>,
    pub schemas: Vec<RequestSchemaSnapshot>,
    pub omitted_instructions: usize,
    pub omitted_messages: usize,
    pub omitted_schemas: usize,
    pub content_omitted_bytes: usize,
}

impl RequestSnapshot {
    fn payload_bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            + self.provider.capacity()
            + self.model.capacity()
            + self
                .instructions
                .iter()
                .map(String::capacity)
                .sum::<usize>()
            + self
                .adapter_diagnostics
                .iter()
                .map(String::capacity)
                .sum::<usize>()
            + self
                .messages
                .iter()
                .map(|message| {
                    std::mem::size_of_val(message)
                        + message.role.capacity()
                        + message.content.capacity()
                        + message.tool_call_id.as_ref().map_or(0, String::capacity)
                        + message
                            .tool_calls
                            .iter()
                            .map(|call| {
                                std::mem::size_of_val(call)
                                    + call.id.capacity()
                                    + call.name.capacity()
                                    + call.arguments.capacity()
                            })
                            .sum::<usize>()
                })
                .sum::<usize>()
            + self
                .schemas
                .iter()
                .map(|schema| {
                    std::mem::size_of_val(schema)
                        + schema.name.capacity()
                        + schema.description.capacity()
                        + schema.parameters.capacity()
                })
                .sum::<usize>()
    }
    fn from_prepared(
        request: &PreparedModelRequest,
        protocol: &'static str,
        secrets: &[&str],
    ) -> Self {
        let instruction_messages = request
            .messages
            .iter()
            .filter(|message| message.role == "system")
            .collect::<Vec<_>>();
        let conversation_messages = request
            .messages
            .iter()
            .filter(|message| message.role != "system")
            .collect::<Vec<_>>();
        let estimates = RequestEstimates {
            instructions: crate::context::estimate_serialized_tokens(&instruction_messages),
            messages: crate::context::estimate_serialized_tokens(&conversation_messages),
            schemas: crate::context::estimate_serialized_tokens(&request.tools),
            total: 0,
        };
        let mut estimates = estimates;
        estimates.total = estimates
            .instructions
            .saturating_add(estimates.messages)
            .saturating_add(estimates.schemas);
        let prompt_cache = request.prompt_cache.map(|intent| {
            let prefix = request.messages.get(..intent.stable_prefix_messages);
            RequestPromptCacheSnapshot {
                domain: intent.scope.domain().label().into(),
                stable_prefix_messages: intent.stable_prefix_messages,
                stable_prefix_tokens: prefix
                    .map(|messages| crate::context::estimate_serialized_tokens(&messages))
                    .unwrap_or(0),
                boundary_valid: prefix.is_some(),
            }
        });

        let mut budget = TextBudget::new(SNAPSHOT_TEXT_BUDGET);
        let private_markers = match request.kind {
            RequestKind::EmailGateway => Some((
                "[External private email gateway instruction unavailable]",
                "[External private email gateway content unavailable]",
            )),
            RequestKind::Dream | RequestKind::Distill => Some((
                "[Private maintenance instruction unavailable]",
                "[Private maintenance evidence unavailable]",
            )),
            _ => None,
        };
        let instructions = instruction_messages
            .iter()
            .take(SNAPSHOT_ITEM_LIMIT)
            .map(|message| {
                if let Some((instruction_marker, _)) = private_markers {
                    budget.take(instruction_marker)
                } else {
                    safe_value_text(&message.content.safe_snapshot_value(), secrets, &mut budget)
                }
            })
            .collect::<Vec<_>>();
        let mut remaining_tool_calls = SNAPSHOT_ITEM_LIMIT;
        let private_call_ids = request
            .messages
            .iter()
            .flat_map(|message| message.tool_calls.as_deref().unwrap_or_default())
            .filter(|call| crate::email::is_email_tool(&call.function.name))
            .map(|call| call.id.as_str())
            .collect::<std::collections::HashSet<_>>();
        let messages = conversation_messages
            .iter()
            .take(SNAPSHOT_ITEM_LIMIT)
            .map(|message| {
                if let Some((_, content_marker)) = private_markers {
                    RequestMessageSnapshot {
                        role: bounded_identifier(&message.role, secrets),
                        content: budget.take(content_marker),
                        tool_calls: Vec::new(),
                        omitted_tool_calls: message.tool_calls.as_ref().map_or(0, Vec::len),
                        tool_call_id: None,
                    }
                } else {
                    message_snapshot(
                        message,
                        secrets,
                        &mut budget,
                        &mut remaining_tool_calls,
                        &private_call_ids,
                    )
                }
            })
            .collect::<Vec<_>>();
        let schemas = request
            .tools
            .iter()
            .take(SNAPSHOT_ITEM_LIMIT)
            .map(|tool| RequestSchemaSnapshot {
                name: bounded_identifier(&tool.function.name, secrets),
                description: budget.take(&safe_text(&tool.function.description, secrets)),
                parameters: safe_value_text(&tool.function.parameters, secrets, &mut budget),
            })
            .collect::<Vec<_>>();

        Self {
            adapter_diagnostics: Vec::new(),
            sequence: 0,
            kind: request.kind,
            provider: bounded_identifier(&request.provider, secrets),
            model: bounded_identifier(&request.model, secrets),
            protocol,
            reasoning_effort: request
                .options
                .reasoning_effort
                .map(|effort| format!("{effort:?}").to_ascii_lowercase()),
            reasoning_format: request
                .options
                .reasoning_request_format
                .map(|format| format!("{format:?}").to_ascii_lowercase()),
            estimates,
            context_breakdown: request.context_breakdown.clone(),
            prompt_cache,
            instructions,
            messages,
            schemas,
            omitted_instructions: instruction_messages
                .len()
                .saturating_sub(SNAPSHOT_ITEM_LIMIT),
            omitted_messages: conversation_messages
                .len()
                .saturating_sub(SNAPSHOT_ITEM_LIMIT),
            omitted_schemas: request.tools.len().saturating_sub(SNAPSHOT_ITEM_LIMIT),
            content_omitted_bytes: budget.omitted,
        }
    }

    pub fn render_text(&self) -> String {
        let mut lines = vec![
            format!("Latest prepared request #{}", self.sequence),
            String::new(),
            format!("Kind: {}", self.kind.label()),
            format!("Provider/model: {}/{}", self.provider, self.model),
            format!("Protocol: {}", self.protocol),
            format!(
                "Reasoning: {}",
                match (&self.reasoning_effort, &self.reasoning_format) {
                    (Some(effort), Some(format)) => format!("{effort} via {format}"),
                    _ => "not configured".into(),
                }
            ),
            String::new(),
            "Estimated request tokens (provider tokenizer unavailable)".into(),
            format!("  instructions: {}", self.estimates.instructions),
            format!("  messages: {}", self.estimates.messages),
            format!("  tool schemas: {}", self.estimates.schemas),
            format!("  total: {}", self.estimates.total),
        ];
        for diagnostic in &self.adapter_diagnostics {
            lines.push(format!("Provider: {diagnostic}"));
        }
        if let Some(cache) = &self.prompt_cache {
            lines.extend([
                String::new(),
                format!(
                    "Declared stable prefix: {} message(s) · ~{} estimated tokens · {} domain",
                    cache.stable_prefix_messages, cache.stable_prefix_tokens, cache.domain
                ),
                if cache.boundary_valid {
                    "This is a request intent; a provider cache hit is not implied.".into()
                } else {
                    "The declared prefix boundary is invalid; provider preparation will fail."
                        .into()
                },
            ]);
        }
        if let Some(context) = &self.context_breakdown {
            lines.extend([
                String::new(),
                "Prepared context categories (estimated tokens)".into(),
                format!("  instructions: {}", context.instructions),
                format!("  skills: {}", context.skills),
                format!("  built-in tools: {}", context.built_in_tools),
                format!("  MCP tools: {}", context.mcp_tools),
                format!("  checkpoint: {}", context.checkpoint),
                format!("  conversation: {}", context.conversation),
                format!("  attachments: {}", context.attachments),
                format!("  total: {}", context.total),
            ]);
        }

        lines.push(String::new());
        lines.push(format!("Instructions ({})", self.instructions.len()));
        if self.instructions.is_empty() {
            lines.push("  (none)".into());
        }
        for (index, instruction) in self.instructions.iter().enumerate() {
            lines.push(format!("\n[system {}]\n{}", index + 1, instruction));
        }
        if self.omitted_instructions > 0 {
            lines.push(format!(
                "  [… {} instruction item(s) omitted]",
                self.omitted_instructions
            ));
        }

        lines.push(String::new());
        lines.push(format!("Messages ({})", self.messages.len()));
        if self.messages.is_empty() {
            lines.push("  (none)".into());
        }
        for (index, message) in self.messages.iter().enumerate() {
            let result_id = message
                .tool_call_id
                .as_ref()
                .map_or_else(String::new, |id| format!(" · result for {id}"));
            lines.push(format!(
                "\n[{} {}{}]\n{}",
                message.role,
                index + 1,
                result_id,
                message.content
            ));
            for call in &message.tool_calls {
                lines.push(format!(
                    "  tool call {} · {}\n    {}",
                    call.id, call.name, call.arguments
                ));
            }
            if message.omitted_tool_calls > 0 {
                lines.push(format!(
                    "  [… {} tool call(s) omitted]",
                    message.omitted_tool_calls
                ));
            }
        }
        if self.omitted_messages > 0 {
            lines.push(format!(
                "  [… {} message item(s) omitted]",
                self.omitted_messages
            ));
        }

        lines.push(String::new());
        lines.push(format!("Tool schemas ({})", self.schemas.len()));
        if self.schemas.is_empty() {
            lines.push("  (none)".into());
        }
        for schema in &self.schemas {
            lines.push(format!(
                "\n[{}]\n{}\nparameters: {}",
                schema.name, schema.description, schema.parameters
            ));
        }
        if self.omitted_schemas > 0 {
            lines.push(format!(
                "  [… {} tool schema(s) omitted]",
                self.omitted_schemas
            ));
        }
        if self.content_omitted_bytes > 0 {
            lines.push(format!(
                "\n[… {} semantic byte(s) omitted by the snapshot bound]",
                self.content_omitted_bytes
            ));
        }

        let rendered = lines.join("\n");
        if rendered.len() <= REQUEST_SNAPSHOT_RENDER_LIMIT {
            rendered
        } else {
            let marker = format!(
                "\n[… {} rendered byte(s) omitted]",
                rendered.len() - REQUEST_SNAPSHOT_RENDER_LIMIT
            );
            let keep = REQUEST_SNAPSHOT_RENDER_LIMIT.saturating_sub(marker.len());
            format!("{}{}", truncate_utf8(&rendered, keep).0, marker)
        }
    }
}

#[derive(Clone, Default)]
pub struct RequestStore {
    inner: Arc<Mutex<RequestStoreInner>>,
}

/// One-use, process-local authorization for an intentional retry child only.
pub(crate) struct ImportedHistoryRetry {
    source: Uuid,
    child: Uuid,
    history: Option<Arc<crate::provider_history::NativeHistory>>,
}

#[derive(Default)]
struct RequestStoreInner {
    imported_history: std::collections::HashMap<Uuid, Arc<crate::provider_history::NativeHistory>>,
    privacy: Option<std::sync::Arc<crate::privacy::Context>>,
    privacy_pending: bool,
    memory: Option<crate::cache_memory::Essential>,
    sequence: u64,
    latest: Option<RequestSnapshot>,
    harness: Option<crate::harness_registry::ComponentSnapshot>,
    host_contexts: std::collections::HashMap<String, Vec<HostContextFrame>>,
}

impl std::fmt::Debug for RequestStore {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let inner = self
            .inner
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        formatter
            .debug_struct("RequestStore")
            .field("sequence", &inner.sequence)
            .field("has_snapshot", &inner.latest.is_some())
            .finish()
    }
}

impl RequestStore {
    pub(crate) fn set_imported_history(
        &self,
        owner: Uuid,
        history: Option<Arc<crate::provider_history::NativeHistory>>,
    ) {
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(history) = history {
            inner.imported_history.insert(owner, history);
        } else {
            inner.imported_history.remove(&owner);
        }
    }

    pub(crate) fn imported_history(
        &self,
        owner: Uuid,
    ) -> Option<Arc<crate::provider_history::NativeHistory>> {
        self.inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .imported_history
            .get(&owner)
            .cloned()
    }

    pub(crate) fn prepare_imported_history_retry(
        &self,
        source: &crate::session::SessionV2,
        child: &crate::session::SessionV2,
    ) -> Result<ImportedHistoryRetry, String> {
        if source.id == child.id
            || child.parent.as_ref().map(|parent| parent.session_id) != Some(source.id)
            || source.provider != child.provider
            || source.model != child.model
            || source.workspace != child.workspace
            || source.workspace_roots != child.workspace_roots
        {
            return Err("Imported history requires an unchanged, intentional retry child".into());
        }
        let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if inner.imported_history.contains_key(&child.id) {
            return Err("Retry child already owns imported history".into());
        }
        let history = inner.imported_history.get(&source.id).cloned();
        if let Some(history) = &history {
            // The closed native loader admits Responses only. The adapter
            // independently validates the actual configured protocol at send.
            history.validate_route(
                &child.provider,
                crate::agent::provider::ProviderProtocol::OpenAiResponses.label(),
                &child.model,
            )?;
        }
        Ok(ImportedHistoryRetry {
            source: source.id,
            child: child.id,
            history,
        })
    }

    /// Commit only after the retry branch saved successfully. This preserves
    /// the original binding and grants no provider-issued replay trust.
    pub(crate) fn commit_imported_history_retry(
        &self,
        retry: ImportedHistoryRetry,
    ) -> Result<bool, String> {
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let source_unchanged = match (
            inner.imported_history.get(&retry.source),
            retry.history.as_ref(),
        ) {
            (Some(current), Some(expected)) => Arc::ptr_eq(current, expected),
            (None, None) => true,
            _ => false,
        };
        if !source_unchanged || inner.imported_history.contains_key(&retry.child) {
            return Err("Imported history ownership changed before retry adoption".into());
        }
        if let Some(history) = retry.history {
            inner.imported_history.insert(retry.child, history);
            Ok(true)
        } else {
            Ok(false)
        }
    }

    pub(crate) fn prepare_imported_history(
        &self,
        request: &mut PreparedModelRequest,
    ) -> Result<(), String> {
        request.imported_history = None;
        if matches!(
            request.kind,
            RequestKind::MainTurn
                | RequestKind::ToolContinuation
                | RequestKind::Headless
                | RequestKind::Service
        ) {
            let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            if inner.imported_history.is_empty() {
                return Ok(());
            }
            let cache = request
                .prompt_cache
                .filter(|cache| cache.scope.domain == PromptCacheDomain::Conversation)
                .ok_or("Imported native history requires a conversation-owned request scope")?;
            request.imported_history = inner.imported_history.get(&cache.scope.scope_id).cloned();
            if let Some(history) = request.imported_history.as_ref() {
                if !request.omitted_tool_call_ids.is_empty() {
                    request.imported_history =
                        Some(history.with_omitted_tool_outputs(&request.omitted_tool_call_ids));
                }
            }
        }
        Ok(())
    }

    pub(crate) fn host_contexts(&self, session: Uuid) -> Vec<HostContextFrame> {
        self.inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .host_contexts
            .get(&context_scope(PromptCacheScope::conversation(session)))
            .cloned()
            .unwrap_or_default()
    }
    pub(crate) fn restore_host_contexts(
        &self,
        session: Uuid,
        frames: Vec<HostContextFrame>,
    ) -> Result<(), String> {
        let scope = context_scope(PromptCacheScope::conversation(session));
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let mut merged = inner.host_contexts.get(&scope).cloned().unwrap_or_default();
        for frame in frames.into_iter().filter(HostContextFrame::valid) {
            if !merged.iter().any(|known| known.key == frame.key) {
                merged.push(frame);
            }
        }
        let bytes = merged.iter().map(HostContextFrame::bytes).sum::<usize>();
        let other = inner
            .host_contexts
            .iter()
            .filter(|(key, _)| **key != scope)
            .flat_map(|(_, frames)| frames)
            .map(HostContextFrame::bytes)
            .sum::<usize>();
        if merged.len() > 4096
            || bytes > HOST_CONTEXT_SCOPE_BYTES
            || bytes.saturating_add(other) > HOST_CONTEXT_TOTAL_BYTES
        {
            return Err("Saved host context history exceeds its storage bound".into());
        }
        if !merged.is_empty() {
            inner.host_contexts.insert(scope, merged);
        }
        Ok(())
    }
    /// Preserve host-only context at its first-sent canonical boundary. All
    /// text still passes through the ordinary privacy and signed replay checks.
    pub(crate) fn prepare_host_contexts(
        &self,
        request: &mut PreparedModelRequest,
    ) -> Result<(), String> {
        self.prepare_imported_history(request)?;
        if request.host_context_prepared {
            return Ok(());
        }
        let Some(cache) = request.prompt_cache else {
            request.host_context_prepared = true;
            return Ok(());
        };
        if matches!(cache.scope.domain, PromptCacheDomain::Isolated(_)) {
            request.host_context_prepared = true;
            return Ok(());
        }
        let scope = context_scope(cache.scope);
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let mut frames = inner.host_contexts.get(&scope).cloned().unwrap_or_default();
        let leading = request
            .messages
            .iter()
            .take_while(|message| matches!(message.role.as_str(), "system" | "developer"))
            .count()
            .max(cache.stable_prefix_messages);
        let mut canonical = Vec::new();
        let mut group = String::new();
        let mut anchor = String::new();
        let mut seen_user = false;
        for (index, message) in request.messages.iter().enumerate() {
            let host = index >= leading
                && message.content.authored_id().is_none()
                && message.content.as_str().is_some()
                && (matches!(message.role.as_str(), "system" | "developer")
                    || (message.role == "user" && seen_user));
            if host && !anchor.is_empty() {
                let frame = HostContextFrame::capture(anchor.clone(), group.clone(), message);
                if !frame.valid() {
                    return Err(
                        "Host request context cannot be retained within its storage bound".into(),
                    );
                }
                if !frames.iter().any(|old| old.key == frame.key) {
                    frames.push(frame);
                }
            } else {
                anchor = context_message_key(message);
                if message.role == "user" {
                    group = anchor.clone();
                    seen_user = true;
                }
                canonical.push((anchor.clone(), group.clone(), message.clone()));
            }
        }
        let bytes = frames.iter().map(HostContextFrame::bytes).sum::<usize>();
        let other = inner
            .host_contexts
            .iter()
            .filter(|(key, _)| **key != scope)
            .flat_map(|(_, frames)| frames)
            .map(HostContextFrame::bytes)
            .sum::<usize>();
        if frames.len() > 4096
            || bytes > HOST_CONTEXT_SCOPE_BYTES
            || bytes.saturating_add(other) > HOST_CONTEXT_TOTAL_BYTES
        {
            return Err("Host request context history reached its bound; create a fresh context before continuing".into());
        }
        let mut counts = std::collections::HashMap::<String, usize>::new();
        for (key, _, _) in &canonical {
            *counts.entry(key.clone()).or_default() += 1;
        }
        let mut projected = Vec::new();
        for (key, group, message) in canonical {
            projected.push(message);
            if counts.get(&key) == Some(&1) {
                projected.extend(
                    frames
                        .iter()
                        .filter(|frame| {
                            frame.anchor == key
                                && frame.group == group
                                && counts.get(&frame.group) == Some(&1)
                        })
                        .map(HostContextFrame::message),
                );
            }
        }
        // Only an exact unique boundary can reattach saved context. Missing or
        // ambiguous history is never guessed; the downstream replay guard stays authoritative.
        if let Some(breakdown) = &mut request.context_breakdown {
            let before = crate::context::estimate_serialized_tokens(&request.messages);
            let after = crate::context::estimate_serialized_tokens(&projected);
            if after >= before {
                let added = after - before;
                breakdown.instructions = breakdown.instructions.saturating_add(added);
                breakdown.total = breakdown.total.saturating_add(added);
            } else {
                let removed = (before - after).min(breakdown.instructions);
                breakdown.instructions -= removed;
                breakdown.total = breakdown.total.saturating_sub(removed);
            }
        }
        request.messages = projected;
        if !frames.is_empty() {
            inner.host_contexts.insert(scope, frames);
        }
        request.host_context_prepared = true;
        Ok(())
    }

    pub(crate) fn set_privacy_pending(&self, pending: bool) {
        self.inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .privacy_pending = pending;
    }

    pub(crate) fn privacy_pending(&self) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .privacy_pending
    }
    pub(crate) fn set_privacy_context(
        &self,
        context: Option<std::sync::Arc<crate::privacy::Context>>,
    ) {
        self.inner.lock().unwrap_or_else(|p| p.into_inner()).privacy = context;
    }

    pub(crate) fn privacy_context(&self) -> Option<std::sync::Arc<crate::privacy::Context>> {
        self.inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .privacy
            .clone()
    }

    pub fn record(&self, request: &PreparedModelRequest, secrets: &[&str]) -> u64 {
        self.record_with_protocol(request, "chat_completions", secrets)
    }

    pub(crate) fn record_with_protocol(
        &self,
        request: &PreparedModelRequest,
        protocol: &'static str,
        secrets: &[&str],
    ) -> u64 {
        self.record_on_route(request, protocol, secrets, None)
    }

    pub(crate) fn record_on_route(
        &self,
        request: &PreparedModelRequest,
        protocol: &'static str,
        secrets: &[&str],
        source: Option<&crate::agent::stream::ProviderStateSourceV1>,
    ) -> u64 {
        let mut snapshot = RequestSnapshot::from_prepared(request, protocol, secrets);
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        inner.sequence = inner.sequence.wrapping_add(1).max(1);
        snapshot.sequence = inner.sequence;
        inner.harness = Some(match source {
            Some(source) => crate::harness_registry::capture_prepared_on_route(request, source),
            None => crate::harness_registry::capture_prepared(request),
        });
        inner
            .memory
            .get_or_insert_with(|| crate::cache_memory::Essential::new("request snapshots"))
            .set(snapshot.payload_bytes());
        inner.latest = Some(snapshot);
        inner.sequence
    }

    pub(crate) fn adapter_diagnostics(&self, sequence: u64, diagnostics: &[String]) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(snapshot) = inner
            .latest
            .as_mut()
            .filter(|snapshot| snapshot.sequence == sequence)
        {
            for diagnostic in diagnostics.iter().take(32) {
                let safe: String = safe_text(diagnostic, &[]).chars().take(256).collect();
                if snapshot.adapter_diagnostics.len() < 32
                    && !snapshot.adapter_diagnostics.contains(&safe)
                {
                    snapshot.adapter_diagnostics.push(safe);
                }
            }
        }
        if let (Some(memory), Some(snapshot)) = (&inner.memory, &inner.latest) {
            memory.set(snapshot.payload_bytes());
        }
    }

    pub fn harness_snapshot(&self) -> Option<crate::harness_registry::ComponentSnapshot> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .harness
            .clone()
    }

    pub(crate) fn latest_adapter_diagnostics(&self) -> Option<(String, String, Vec<String>)> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner
            .latest
            .as_ref()
            .filter(|snapshot| !snapshot.adapter_diagnostics.is_empty())
            .map(|snapshot| {
                (
                    snapshot.provider.clone(),
                    snapshot.model.clone(),
                    snapshot.adapter_diagnostics.clone(),
                )
            })
    }

    pub fn snapshot(&self) -> Option<RequestSnapshot> {
        self.inner
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .latest
            .clone()
    }
}

pub fn render_latest_request(store: &RequestStore) -> String {
    store.snapshot().map_or_else(
        || {
            "No model request has been prepared in this ca process.\n\nOpening /request never starts MCP servers or sends provider traffic."
                .into()
        },
        |snapshot| snapshot.render_text(),
    )
}

fn message_snapshot(
    message: &ChatMessage,
    secrets: &[&str],
    budget: &mut TextBudget,
    remaining_tool_calls: &mut usize,
    private_call_ids: &std::collections::HashSet<&str>,
) -> RequestMessageSnapshot {
    let source_tool_calls = message.tool_calls.as_deref().unwrap_or_default();
    let retained_tool_calls = source_tool_calls.len().min(*remaining_tool_calls);
    let tool_calls = source_tool_calls
        .iter()
        .take(retained_tool_calls)
        .map(|call| RequestToolCallSnapshot {
            id: bounded_identifier(&call.id, secrets),
            name: bounded_identifier(&call.function.name, secrets),
            arguments: if crate::email::is_email_tool(&call.function.name) {
                crate::email::private_arguments_marker(&call.function.name)
            } else {
                safe_json_string(&call.function.arguments, secrets, budget)
            },
        })
        .collect();
    *remaining_tool_calls = remaining_tool_calls.saturating_sub(retained_tool_calls);
    RequestMessageSnapshot {
        role: bounded_identifier(&message.role, secrets),
        content: if message
            .tool_call_id
            .as_deref()
            .is_some_and(|id| private_call_ids.contains(id))
        {
            budget.take("[External private email result unavailable]")
        } else {
            safe_value_text(&message.content.safe_snapshot_value(), secrets, budget)
        },
        tool_calls,
        omitted_tool_calls: source_tool_calls.len().saturating_sub(retained_tool_calls),
        tool_call_id: message
            .tool_call_id
            .as_deref()
            .map(|id| bounded_identifier(id, secrets)),
    }
}

fn safe_json_string(raw: &str, secrets: &[&str], budget: &mut TextBudget) -> String {
    match serde_json::from_str::<Value>(raw) {
        Ok(value) => safe_value_text(&value, secrets, budget),
        Err(_) => budget.take(&safe_text(raw, secrets)),
    }
}

fn safe_value_text(value: &Value, secrets: &[&str], budget: &mut TextBudget) -> String {
    let safe = safe_value(value, secrets, budget, 0);
    let rendered = match safe {
        Value::String(text) => text,
        value => {
            crate::json_compat::to_string_pretty(&value).unwrap_or_else(|_| "[invalid JSON]".into())
        }
    };
    budget.take(&rendered)
}

fn safe_value(value: &Value, secrets: &[&str], budget: &mut TextBudget, depth: usize) -> Value {
    if depth >= SNAPSHOT_JSON_DEPTH_LIMIT {
        return Value::String("[nested content omitted at depth limit]".into());
    }
    if budget.remaining_json_nodes == 0 {
        return Value::String("[nested content omitted by item bound]".into());
    }
    budget.remaining_json_nodes -= 1;
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) => value.clone(),
        Value::String(text) => Value::String(safe_text(text, secrets)),
        Value::Array(values) => {
            let retained = values
                .len()
                .min(SNAPSHOT_ITEM_LIMIT)
                .min(budget.remaining_json_nodes);
            let mut safe = values
                .iter()
                .take(retained)
                .map(|value| safe_value(value, secrets, budget, depth + 1))
                .collect::<Vec<_>>();
            let omitted = values.len().saturating_sub(retained);
            if omitted > 0 {
                safe.push(Value::String(format!(
                    "[… {omitted} array item(s) omitted]"
                )));
            }
            Value::Array(safe)
        }
        Value::Object(values) => {
            let retained = values
                .len()
                .min(SNAPSHOT_ITEM_LIMIT)
                .min(budget.remaining_json_nodes);
            let mut safe = values
                .iter()
                .take(retained)
                .map(|(key, value)| {
                    if sensitive_field(key) {
                        (key.clone(), Value::String("[REDACTED]".into()))
                    } else {
                        (key.clone(), safe_value(value, secrets, budget, depth + 1))
                    }
                })
                .collect::<serde_json::Map<_, _>>();
            let omitted = values.len().saturating_sub(retained);
            if omitted > 0 {
                let marker = (0..)
                    .map(|suffix| {
                        if suffix == 0 {
                            "[ca omitted fields]".to_string()
                        } else {
                            format!("[ca omitted fields {suffix}]")
                        }
                    })
                    .find(|key| !safe.contains_key(key))
                    .expect("an unused bounded marker key exists");
                safe.insert(marker, Value::Number(omitted.into()));
            }
            Value::Object(safe)
        }
    }
}

fn sensitive_field(key: &str) -> bool {
    let normalized = key.to_ascii_lowercase().replace(['-', '_', ' '], "");
    matches!(
        normalized.as_str(),
        "authorization"
            | "proxyauthorization"
            | "apikey"
            | "xapikey"
            | "accesskey"
            | "secretkey"
            | "password"
            | "clientsecret"
            | "accesstoken"
            | "refreshtoken"
            | "token"
            | "secret"
            | "credential"
            | "credentials"
            | "auth"
            | "authentication"
    )
}

pub(crate) fn safe_text(text: &str, secrets: &[&str]) -> String {
    if let Some(metadata) = binary_metadata(text) {
        return metadata;
    }
    let mut safe = crate::terminal_text::sanitize_terminal_text(text);
    for secret in secrets.iter().copied().filter(|secret| !secret.is_empty()) {
        safe = safe.replace(secret, "[REDACTED]");
    }
    safe.lines()
        .map(mask_credential_line)
        .collect::<Vec<_>>()
        .join("\n")
}

fn mask_credential_line(line: &str) -> String {
    let lowercase = line.to_ascii_lowercase();
    for marker in [
        "authorization:",
        "api_key=",
        "api-key=",
        "access_token=",
        "refresh_token=",
        "password=",
        "secret_key=",
    ] {
        if let Some(index) = lowercase.find(marker) {
            let prefix = &line[..index + marker.len()];
            return format!("{prefix}[REDACTED]");
        }
    }
    line.to_string()
}

fn binary_metadata(text: &str) -> Option<String> {
    let lowercase = text.to_ascii_lowercase();
    if !lowercase.starts_with("data:") {
        return None;
    }
    let header = text.split_once(',').map_or(text, |(header, _)| header);
    let media_type = header
        .strip_prefix("data:")
        .and_then(|header| header.split(';').next())
        .filter(|media_type| !media_type.is_empty())
        .unwrap_or("application/octet-stream");
    Some(format!("[binary content: {media_type}; payload omitted]"))
}

fn bounded_identifier(text: &str, secrets: &[&str]) -> String {
    let safe = safe_text(text, secrets);
    let (mut bounded, omitted) = truncate_utf8(&safe, SNAPSHOT_ID_LIMIT);
    if omitted > 0 {
        bounded.push_str(&format!("[…{omitted} bytes omitted]"));
    }
    bounded
}

struct TextBudget {
    remaining: usize,
    omitted: usize,
    remaining_json_nodes: usize,
}

impl TextBudget {
    fn new(limit: usize) -> Self {
        Self {
            remaining: limit,
            omitted: 0,
            remaining_json_nodes: SNAPSHOT_JSON_NODE_LIMIT,
        }
    }

    fn take(&mut self, text: &str) -> String {
        let allowed = self.remaining.min(SNAPSHOT_FRAGMENT_LIMIT);
        let (mut taken, omitted) = truncate_utf8(text, allowed);
        self.remaining = self.remaining.saturating_sub(taken.len());
        self.omitted = self.omitted.saturating_add(omitted);
        if omitted > 0 {
            let marker = format!("\n[… {omitted} byte(s) omitted]");
            if marker.len() <= self.remaining {
                self.remaining -= marker.len();
                taken.push_str(&marker);
            }
        }
        taken
    }
}

fn truncate_utf8(text: &str, limit: usize) -> (String, usize) {
    if text.len() <= limit {
        return (text.to_string(), 0);
    }
    let mut end = limit.min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    (text[..end].to_string(), text.len().saturating_sub(end))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn retry_imported_history_fixture() -> (
        RequestStore,
        crate::session::SessionV2,
        Arc<crate::provider_history::NativeHistory>,
    ) {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("native.json");
        std::fs::write(&path, serde_json::to_vec(&serde_json::json!({
            "schema":"ca.native-history.v1", "provider":"openai-codex",
            "protocol":"openai_responses", "model":"fixture", "input":[
                {"type":"message","role":"user","content":"Benign historical context"},
                {"type":"compaction","id":"fixture-compaction","encrypted_content":"opaque fixture"},
                {"type":"function_call","call_id":"old-read","name":"read_file","arguments":"{}"},
                {"type":"function_call_output","call_id":"old-read","output":"retained result"}
            ]
        })).unwrap()).unwrap();
        let history = crate::provider_history::load_native(&path)
            .unwrap()
            .unwrap();
        let source = crate::session::SessionV2::new(
            "retry source",
            "fixture-workspace",
            "openai-codex",
            "fixture",
            Vec::new(),
        );
        let store = RequestStore::default();
        store.set_imported_history(source.id, Some(history.clone()));
        (store, source, history)
    }

    #[test]
    fn retry_imported_history_rejects_wrong_owner_and_route_before_binding() {
        let (store, source, history) = retry_imported_history_fixture();
        for mismatch in [
            "parent",
            "identity",
            "provider",
            "model",
            "workspace",
            "envelope",
        ] {
            let mut candidate_source = source.clone();
            if mismatch == "envelope" {
                candidate_source.model = "different-model".into();
            }
            let mut child =
                crate::session::branch_in_memory(&candidate_source, 0, 0, "retry").unwrap();
            match mismatch {
                "parent" => child.parent.as_mut().unwrap().session_id = Uuid::new_v4(),
                "identity" => child.id = source.id,
                "provider" => child.provider = "other-provider".into(),
                "model" => child.model = "other-model".into(),
                "workspace" => child.workspace = "other-workspace".into(),
                _ => {}
            }
            assert!(
                store
                    .prepare_imported_history_retry(&candidate_source, &child)
                    .is_err(),
                "{mismatch}"
            );
            assert!(Arc::ptr_eq(
                &history,
                &store.imported_history(source.id).unwrap()
            ));
            if child.id != source.id {
                assert!(store.imported_history(child.id).is_none());
            }
        }
    }

    #[test]
    fn retry_imported_history_commit_rechecks_source_and_destination() {
        let (store, source, history) = retry_imported_history_fixture();
        let child = crate::session::branch_in_memory(&source, 0, 0, "retry").unwrap();
        let retry = store
            .prepare_imported_history_retry(&source, &child)
            .unwrap();
        store.set_imported_history(source.id, None);
        assert!(store.commit_imported_history_retry(retry).is_err());
        assert!(store.imported_history(source.id).is_none());
        assert!(store.imported_history(child.id).is_none());

        store.set_imported_history(source.id, Some(history.clone()));
        let retry = store
            .prepare_imported_history_retry(&source, &child)
            .unwrap();
        let (_, _, replacement) = retry_imported_history_fixture();
        store.set_imported_history(source.id, Some(replacement.clone()));
        assert!(store.commit_imported_history_retry(retry).is_err());
        assert!(Arc::ptr_eq(
            &replacement,
            &store.imported_history(source.id).unwrap()
        ));
        assert!(store.imported_history(child.id).is_none());

        store.set_imported_history(source.id, Some(history.clone()));
        let retry = store
            .prepare_imported_history_retry(&source, &child)
            .unwrap();
        store.set_imported_history(child.id, Some(replacement.clone()));
        assert!(store.commit_imported_history_retry(retry).is_err());
        assert!(Arc::ptr_eq(
            &replacement,
            &store.imported_history(child.id).unwrap()
        ));
        assert!(Arc::ptr_eq(
            &history,
            &store.imported_history(source.id).unwrap()
        ));
    }

    #[test]
    fn retry_imported_history_absent_source_cannot_reuse_a_stale_destination() {
        let (store, source, history) = retry_imported_history_fixture();
        let child = crate::session::branch_in_memory(&source, 0, 0, "retry").unwrap();
        store.set_imported_history(source.id, None);
        let retry = store
            .prepare_imported_history_retry(&source, &child)
            .unwrap();
        assert!(!store.commit_imported_history_retry(retry).unwrap());
        assert!(store.imported_history(child.id).is_none());
        store.set_imported_history(child.id, Some(history.clone()));
        assert!(store
            .prepare_imported_history_retry(&source, &child)
            .is_err());
        assert!(Arc::ptr_eq(
            &history,
            &store.imported_history(child.id).unwrap()
        ));
    }

    #[test]
    fn retry_imported_history_failed_branch_save_keeps_source_without_child_binding() {
        let (store, source, history) = retry_imported_history_fixture();
        let mut child = crate::session::branch_in_memory(&source, 0, 0, "retry").unwrap();
        let retry = store
            .prepare_imported_history_retry(&source, &child)
            .unwrap();
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("not-a-directory");
        std::fs::write(&path, "occupied").unwrap();
        assert!(crate::session::SessionStore::new(path)
            .save(&mut child)
            .is_err());
        drop(retry);
        assert!(Arc::ptr_eq(
            &history,
            &store.imported_history(source.id).unwrap()
        ));
        assert!(store.imported_history(child.id).is_none());
    }

    #[test]
    fn hrs317_evidence_guidance_freezes_enabled_and_disabled_retry_decisions() {
        struct Restore;
        impl Drop for Restore {
            fn drop(&mut self) {
                crate::context_pruning::install(&Default::default());
            }
        }
        let _restore = Restore;
        let definition = crate::agent::registry::ToolRegistry::builtins()
            .get("read_file")
            .unwrap()
            .definition();
        for enabled in [false, true] {
            let mut config = crate::config::CaConfig::default();
            config.context_pruning.enabled = enabled;
            crate::context_pruning::install(&config);
            let mut request = PreparedModelRequest::new(
                RequestKind::Headless,
                "fixture",
                "fixture",
                vec![host_message("system", "Host coding instructions", None)],
                vec![definition.clone()],
                Default::default(),
            );
            request.prepare_evidence_guidance();
            assert_eq!(request.messages.len(), 1 + usize::from(enabled));
            let mut narrowed = PreparedModelRequest::new(
                RequestKind::ToolContinuation,
                "fixture",
                "fixture",
                vec![host_message("system", "Host coding instructions", None)],
                vec![],
                Default::default(),
            );
            narrowed.prepare_evidence_guidance();
            assert_eq!(
                serde_json::to_value(&narrowed.messages).unwrap(),
                serde_json::to_value(&request.messages).unwrap()
            );
            let before = serde_json::to_value(&request.messages).unwrap();
            config.context_pruning.enabled = !enabled;
            crate::context_pruning::install(&config);
            let mut retry = request.clone();
            retry.prepare_evidence_guidance();
            assert_eq!(serde_json::to_value(&retry.messages).unwrap(), before);
        }
    }
    #[test]
    fn hrs317_bare_backend_requests_keep_their_original_message_shape() {
        let mut request = PreparedModelRequest::new(
            RequestKind::MainTurn,
            "fixture",
            "fixture",
            vec![host_message("user", "Read the source", None)],
            vec![],
            Default::default(),
        );
        let before = serde_json::to_value(&request.messages).unwrap();
        request.prepare_evidence_guidance();
        assert_eq!(serde_json::to_value(&request.messages).unwrap(), before);
    }

    use crate::agent::client::{FunctionCall, ToolCallMsg, ToolFunction};
    use crate::agent::provider::ProviderProtocol;
    use crate::agent::stream::{ProviderResponseItem, ProviderStateSourceV1};

    fn prepared(messages: Vec<ChatMessage>, tools: Vec<ToolDef>) -> PreparedModelRequest {
        PreparedModelRequest::new(
            RequestKind::MainTurn,
            "local",
            "model",
            messages,
            tools,
            ChatRequestOptions::default(),
        )
    }

    fn host_message(role: &str, text: &str, authored: Option<&str>) -> ChatMessage {
        let mut content = crate::image_content::ModelContent::text(text);
        if let Some(id) = authored {
            content = content.with_authored_id(id.into());
        }
        ChatMessage {
            role: role.into(),
            content,
            tool_calls: None,
            tool_call_id: None,
            response_items: Vec::new(),
        }
    }

    #[test]
    fn host_context_retains_one_shot_and_changed_context_at_first_sent_boundary() {
        let store = RequestStore::default();
        let scope = PromptCacheScope::conversation(Uuid::new_v4());
        let base = vec![
            host_message("system", "stable", None),
            host_message("user", "task", Some("u1")),
        ];
        let project = |messages| {
            let mut request = prepared(messages, Vec::new()).with_prompt_cache(scope, 1);
            store.prepare_host_contexts(&mut request).unwrap();
            request.messages
        };
        let mut first = base.clone();
        first.push(host_message("system", "one-shot preflight", None));
        first.push(host_message("user", "pending verification", None));
        let first = project(first);
        let mut second = base.clone();
        second.push(host_message(
            "assistant",
            "tool result boundary",
            Some("a1"),
        ));
        second.push(host_message("system", "fresh evidence", None));
        let second = project(second);
        assert_eq!(
            serde_json::to_value(&second[..first.len()]).unwrap(),
            serde_json::to_value(&first).unwrap()
        );
        let repeated = project(second.clone());
        assert_eq!(
            serde_json::to_value(repeated).unwrap(),
            serde_json::to_value(second).unwrap()
        );
    }

    #[test]
    fn host_context_save_resume_preserves_provenance_and_new_user_boundaries() {
        let session = Uuid::new_v4();
        let scope = PromptCacheScope::conversation(session);
        let store = RequestStore::default();
        let user = host_message("user", "task", Some("u1"));
        let legacy = host_message("system", "legacy private text", None);
        let legacy = ChatMessage {
            content: legacy.content.with_legacy_provenance(),
            ..legacy
        };
        let authored = host_message("system", "host authored", None);
        let authored = ChatMessage {
            content: authored.content.with_retrieved_spans(Vec::new()),
            ..authored
        };
        let mut first =
            prepared(vec![user.clone(), legacy, authored], Vec::new()).with_prompt_cache(scope, 0);
        store.prepare_host_contexts(&mut first).unwrap();
        let json = serde_json::to_string(&store.host_contexts(session)).unwrap();
        let frames: Vec<HostContextFrame> = serde_json::from_str(&json).unwrap();
        assert_eq!(frames[0].spans, None);
        assert_eq!(frames[1].spans, Some(Vec::new()));
        let resumed = RequestStore::default();
        resumed.restore_host_contexts(session, frames).unwrap();
        let mut next = prepared(
            vec![
                user,
                host_message("user", "next task", Some("u2")),
                host_message("system", "new turn context", None),
            ],
            Vec::new(),
        )
        .with_prompt_cache(scope, 0);
        resumed.prepare_host_contexts(&mut next).unwrap();
        assert_eq!(
            serde_json::to_value(&next.messages[..first.messages.len()]).unwrap(),
            serde_json::to_value(&first.messages).unwrap()
        );
        assert_eq!(next.messages.len(), 5);
        assert_eq!(next.messages[1].content.text_retrieved_spans(), None);
        assert_eq!(
            next.messages[2].content.text_retrieved_spans(),
            Some(Vec::new())
        );
    }

    #[test]
    fn host_context_invalid_optional_metadata_is_ignored() {
        #[derive(Deserialize)]
        struct Saved {
            #[serde(default, deserialize_with = "deserialize_host_contexts")]
            frames: Vec<HostContextFrame>,
        }
        for value in [
            serde_json::json!({}),
            serde_json::json!({"frames":42}),
            serde_json::json!({"frames":[{"text":"untrusted"}]}),
        ] {
            assert!(serde_json::from_value::<Saved>(value)
                .unwrap()
                .frames
                .is_empty());
        }
        let mut frame = HostContextFrame::capture(
            "message:u1".into(),
            "message:u1".into(),
            &host_message("system", "known", None),
        );
        frame.text = "changed without binding".into();
        let saved: Saved = serde_json::from_value(serde_json::json!({"frames":[frame]})).unwrap();
        assert!(saved.frames.is_empty());
    }

    #[test]
    fn host_context_never_guesses_missing_or_ambiguous_anchors() {
        let session = Uuid::new_v4();
        let scope = PromptCacheScope::conversation(session);
        let store = RequestStore::default();
        let user = host_message("user", "task", Some("u1"));
        let mut first = prepared(
            vec![user.clone(), host_message("system", "old context", None)],
            Vec::new(),
        )
        .with_prompt_cache(scope, 0);
        store.prepare_host_contexts(&mut first).unwrap();
        for history in [
            vec![host_message("user", "checkpoint", Some("u2"))],
            vec![user.clone(), user.clone()],
        ] {
            let len = history.len();
            let mut next = prepared(history, Vec::new()).with_prompt_cache(scope, 0);
            store.prepare_host_contexts(&mut next).unwrap();
            assert_eq!(next.messages.len(), len);
        }
    }

    #[test]
    fn host_context_branch_cannot_reattach_future_context_through_reused_tool_id() {
        let source = Uuid::new_v4();
        let store = RequestStore::default();
        let mut tool = host_message("tool", "result", None);
        tool.tool_call_id = Some("reused-call".into());
        let mut original = prepared(
            vec![
                host_message("user", "future task", Some("future-user")),
                tool.clone(),
                host_message("system", "future private context", None),
            ],
            Vec::new(),
        )
        .with_prompt_cache(PromptCacheScope::conversation(source), 0);
        store.prepare_host_contexts(&mut original).unwrap();
        let branch = Uuid::new_v4();
        let resumed = RequestStore::default();
        resumed
            .restore_host_contexts(branch, store.host_contexts(source))
            .unwrap();
        let mut request = prepared(
            vec![
                host_message("user", "branch task", Some("branch-user")),
                tool,
            ],
            Vec::new(),
        )
        .with_prompt_cache(PromptCacheScope::conversation(branch), 0);
        resumed.prepare_host_contexts(&mut request).unwrap();
        assert_eq!(request.messages.len(), 2);
        assert!(!serde_json::to_string(&request.messages)
            .unwrap()
            .contains("future private context"));
    }

    #[test]
    fn host_context_frozen_retry_cannot_pick_up_later_request_context() {
        let store = RequestStore::default();
        let scope = PromptCacheScope::conversation(Uuid::new_v4());
        let user = host_message("user", "task", Some("u1"));
        let mut first = prepared(
            vec![user.clone(), host_message("system", "first context", None)],
            Vec::new(),
        )
        .with_prompt_cache(scope, 0);
        store.prepare_host_contexts(&mut first).unwrap();
        let frozen = serde_json::to_value(&first.messages).unwrap();
        let mut second = prepared(
            vec![user, host_message("system", "later context", None)],
            Vec::new(),
        )
        .with_prompt_cache(scope, 0);
        store.prepare_host_contexts(&mut second).unwrap();
        let mut retry = first.clone();
        store.prepare_host_contexts(&mut retry).unwrap();
        assert_eq!(serde_json::to_value(&retry.messages).unwrap(), frozen);
    }

    #[test]
    fn host_context_scope_limits_reject_without_changing_request() {
        let store = RequestStore::default();
        let mut request = prepared(
            vec![
                host_message("user", "task", Some("u1")),
                host_message("system", &"x".repeat(1024 * 1024 + 1), None),
            ],
            Vec::new(),
        )
        .with_prompt_cache(PromptCacheScope::conversation(Uuid::new_v4()), 0);
        let before = serde_json::to_value(&request.messages).unwrap();
        assert!(store.prepare_host_contexts(&mut request).is_err());
        assert_eq!(serde_json::to_value(&request.messages).unwrap(), before);
    }

    #[test]
    fn role_run_request_kind_has_a_stable_public_label() {
        assert_eq!(RequestKind::RoleRun.label(), "role run");
        assert_ne!(RequestKind::RoleRun, RequestKind::Headless);
    }

    fn provider_state(content: &str) -> ProviderResponseItem {
        ProviderResponseItem::ResponsesOutput {
            privacy_prefix_sha256: None,
            source: ProviderStateSourceV1::for_test("openai", ProviderProtocol::OpenAiResponses),
            output_index: 0,
            item: serde_json::json!({
                "type": "reasoning",
                "summary": [],
                "encrypted_content": content,
            }),
        }
    }

    #[test]
    fn request_snapshots_and_debug_views_omit_opaque_provider_state() {
        let sentinel = "opaque-request-provider-state-sentinel";
        let request = prepared(
            vec![ChatMessage {
                role: "assistant".into(),
                content: crate::image_content::ModelContent::text("visible answer"),
                tool_calls: None,
                tool_call_id: None,
                response_items: vec![provider_state(sentinel)],
            }],
            Vec::new(),
        );
        let prepared_debug = format!("{request:?}");
        let message_debug = format!("{:?}", request.messages[0]);
        let store = RequestStore::default();
        store.record(&request, &[]);
        let snapshot = store.snapshot().unwrap();
        let snapshot_debug = format!("{snapshot:?}");
        let rendered = snapshot.render_text();
        let store_debug = format!("{store:?}");

        for output in [
            &prepared_debug,
            &message_debug,
            &snapshot_debug,
            &rendered,
            &store_debug,
        ] {
            assert!(!output.contains(sentinel));
        }
        assert!(message_debug.contains("[REDACTED]"));
        assert!(rendered.contains("visible answer"));
    }

    #[test]
    fn email_gateway_request_snapshot_is_metadata_only() {
        let sentinel = "private-email-gateway-body-and-address@example.com";
        let request = PreparedModelRequest::new(
            RequestKind::EmailGateway,
            "local",
            "model",
            vec![
                ChatMessage {
                    role: "system".into(),
                    content: crate::image_content::ModelContent::text(sentinel),
                    tool_calls: None,
                    tool_call_id: None,
                    response_items: Vec::new(),
                },
                ChatMessage {
                    role: "user".into(),
                    content: crate::image_content::ModelContent::text(sentinel),
                    tool_calls: None,
                    tool_call_id: None,
                    response_items: Vec::new(),
                },
            ],
            Vec::new(),
            ChatRequestOptions::default(),
        );
        let store = RequestStore::default();
        store.record(&request, &[]);
        let rendered = store.snapshot().unwrap().render_text();
        assert!(!rendered.contains(sentinel));
        assert!(rendered.contains("External private email gateway"));
    }

    #[test]
    fn maintenance_request_snapshots_keep_corpus_private_and_show_typed_kind() {
        for kind in [RequestKind::Dream, RequestKind::Distill] {
            let sentinel = format!("private-maintenance-evidence-{kind:?}");
            let request = PreparedModelRequest::new(
                kind,
                "fake",
                "model",
                vec![
                    ChatMessage {
                        role: "system".into(),
                        content: crate::image_content::ModelContent::text(sentinel.clone()),
                        tool_calls: None,
                        tool_call_id: None,
                        response_items: Vec::new(),
                    },
                    ChatMessage {
                        role: "user".into(),
                        content: crate::image_content::ModelContent::text(sentinel.clone()),
                        tool_calls: None,
                        tool_call_id: None,
                        response_items: Vec::new(),
                    },
                ],
                Vec::new(),
                ChatRequestOptions::default(),
            );
            let store = RequestStore::default();
            store.record(&request, &[]);
            let rendered = store.snapshot().unwrap().render_text();
            assert!(!rendered.contains(&sentinel));
            assert!(rendered.contains(kind.label()));
            assert!(rendered.contains("Private maintenance"));
        }
    }

    #[test]
    fn request_snapshot_scrubs_external_private_email_arguments_and_results() {
        let sentinel = "request-private-email-sentinel";
        let request = prepared(
            vec![
                ChatMessage {
                    role: "assistant".into(),
                    content: crate::image_content::ModelContent::text(""),
                    tool_calls: Some(vec![ToolCallMsg {
                        id: "email-call".into(),
                        call_type: "function".into(),
                        function: FunctionCall {
                            arguments_retrieved_spans: Vec::new(),
                            name: "email_read".into(),
                            arguments: serde_json::json!({"body": sentinel}).to_string(),
                        },
                    }]),
                    tool_call_id: None,
                    response_items: Vec::new(),
                },
                ChatMessage {
                    role: "tool".into(),
                    content: crate::image_content::ModelContent::text(sentinel),
                    tool_calls: None,
                    tool_call_id: Some("email-call".into()),
                    response_items: Vec::new(),
                },
            ],
            Vec::new(),
        );
        let store = RequestStore::default();
        store.record(&request, &[]);
        let rendered = store.snapshot().unwrap().render_text();
        assert!(!rendered.contains(sentinel));
        assert!(rendered.contains("external_private"));
        assert!(rendered.contains("External private email result unavailable"));
    }

    #[test]
    fn snapshot_redacts_runtime_and_structured_secrets_and_binary_content() {
        let secret = "sentinel-runtime-key";
        let request = prepared(
            vec![
                ChatMessage {
                    role: "system".into(),
                    content: crate::image_content::ModelContent::text(format!("system {secret}")),
                    tool_calls: None,
                    tool_call_id: None,
                    response_items: Vec::new(),
                },
                ChatMessage {
                    role: "user".into(),
                    content: crate::image_content::ModelContent::multimodal(
                        format!("Authorization: Bearer {secret}"),
                        &[crate::image_content::normalize_rgba(1, 1, vec![1, 2, 3, 255]).unwrap()],
                    ),
                    tool_calls: Some(vec![ToolCallMsg {
                        id: "call-1".into(),
                        call_type: "function".into(),
                        function: FunctionCall {
                            arguments_retrieved_spans: Vec::new(),
                            name: "deploy".into(),
                            arguments: format!(r#"{{"api_key":"{secret}","value":"ok"}}"#),
                        },
                    }]),
                    tool_call_id: None,
                    response_items: Vec::new(),
                },
            ],
            vec![ToolDef {
                def_type: "function".into(),
                function: ToolFunction {
                    name: "deploy".into(),
                    description: format!("uses {secret}"),
                    parameters: serde_json::json!({
                        "type": "object",
                        "properties": {"client_secret": {"default": secret}}
                    }),
                },
            }],
        );
        let store = RequestStore::default();
        store.record(&request, &[secret]);
        let debug = format!("{store:?}");
        let rendered = store.snapshot().unwrap().render_text();
        for forbidden in [secret, "Bearer sentinel"] {
            assert!(!rendered.contains(forbidden));
            assert!(!debug.contains(forbidden));
        }
        assert!(rendered.contains("[REDACTED]"));
        assert!(rendered.contains("[binary content omitted]"));
        assert!(rendered.contains("image/png"));
        assert!(rendered.contains("\"client_secret\": \"[REDACTED]\""));
    }

    #[test]
    fn snapshot_redacts_even_a_short_nonempty_runtime_credential() {
        let request = prepared(
            vec![ChatMessage {
                role: "user".into(),
                content: crate::image_content::ModelContent::text("prefix k suffix"),
                tool_calls: None,
                tool_call_id: None,
                response_items: Vec::new(),
            }],
            Vec::new(),
        );
        let store = RequestStore::default();
        store.record(&request, &["k"]);
        let rendered = store.snapshot().unwrap().render_text();
        assert!(!rendered.contains("prefix k suffix"));
        assert!(rendered.contains("prefix [REDACTED] suffix"));
    }

    #[test]
    fn snapshot_is_utf8_safe_bounded_and_reports_omissions() {
        let messages = (0..100)
            .map(|index| ChatMessage {
                role: "user".into(),
                content: crate::image_content::ModelContent::text(format!(
                    "{index}:{}",
                    "🦀".repeat(10_000)
                )),
                tool_calls: None,
                tool_call_id: None,
                response_items: Vec::new(),
            })
            .collect();
        let request = prepared(messages, Vec::new());
        let store = RequestStore::default();
        store.record(&request, &[]);
        let snapshot = store.snapshot().unwrap();
        let rendered = snapshot.render_text();
        assert!(rendered.len() <= REQUEST_SNAPSHOT_RENDER_LIMIT);
        assert_eq!(snapshot.omitted_messages, 36);
        assert!(snapshot.content_omitted_bytes > 0);
        assert!(rendered.contains("omitted"));
        assert!(std::str::from_utf8(rendered.as_bytes()).is_ok());
    }

    #[test]
    fn snapshot_bounds_global_tool_calls_and_terminal_controls() {
        let mut nested = Value::String("leaf".into());
        for _ in 0..100 {
            nested = serde_json::json!({"child": nested});
        }
        let calls = (0..100)
            .map(|index| ToolCallMsg {
                id: format!("call-{index}"),
                call_type: "function".into(),
                function: FunctionCall {
                    arguments_retrieved_spans: Vec::new(),
                    name: "inspect".into(),
                    arguments: r#"{"token":"must-not-appear","value":"ok"}"#.into(),
                },
            })
            .collect();
        let request = prepared(
            vec![ChatMessage {
                role: "user".into(),
                content: crate::image_content::ModelContent::text(format!(
                    "{} before\u{1b}[31mafter",
                    nested
                )),
                tool_calls: Some(calls),
                tool_call_id: None,
                response_items: Vec::new(),
            }],
            Vec::new(),
        );
        let store = RequestStore::default();
        store.record(&request, &[]);
        let snapshot = store.snapshot().unwrap();
        let rendered = snapshot.render_text();

        assert_eq!(snapshot.messages[0].tool_calls.len(), SNAPSHOT_ITEM_LIMIT);
        assert_eq!(snapshot.messages[0].omitted_tool_calls, 36);
        assert!(rendered.contains("36 tool call(s) omitted"));
        assert!(!rendered.contains("must-not-appear"));
        assert!(!rendered.contains('\u{1b}'));
        assert!(rendered.len() <= REQUEST_SNAPSHOT_RENDER_LIMIT);
    }

    #[test]
    fn latest_prepared_request_wins_and_empty_text_is_no_io_guidance() {
        let store = RequestStore::default();
        assert!(render_latest_request(&store).contains("No model request"));
        let first = prepared(Vec::new(), Vec::new());
        store.record(&first, &[]);
        let mut second = prepared(Vec::new(), Vec::new());
        second.kind = RequestKind::ProviderProbe;
        second.provider = "second".into();
        assert_eq!(store.record(&second, &[]), 2);
        let snapshot = store.snapshot().unwrap();
        assert_eq!(snapshot.sequence, 2);
        assert_eq!(snapshot.kind, RequestKind::ProviderProbe);
        assert_eq!(snapshot.provider, "second");
        assert_eq!(snapshot.protocol, "chat_completions");
    }

    #[test]
    fn request_snapshot_reports_declared_stable_prefix_without_private_scope_identity() {
        let scope_id = Uuid::parse_str("00000000-0000-4000-8000-000000000152").unwrap();
        let request = prepared(
            vec![
                ChatMessage {
                    role: "system".into(),
                    content: crate::image_content::ModelContent::text("stable rules"),
                    tool_calls: None,
                    tool_call_id: None,
                    response_items: Vec::new(),
                },
                ChatMessage {
                    role: "user".into(),
                    content: crate::image_content::ModelContent::text("volatile task"),
                    tool_calls: None,
                    tool_call_id: None,
                    response_items: Vec::new(),
                },
            ],
            Vec::new(),
        )
        .with_prompt_cache(PromptCacheScope::conversation(scope_id), 1);
        let store = RequestStore::default();
        store.record(&request, &[]);
        let snapshot = store.snapshot().unwrap();
        let cache = snapshot.prompt_cache.as_ref().expect("cache intent");

        assert_eq!(cache.domain, "conversation");
        assert_eq!(cache.stable_prefix_messages, 1);
        assert!(cache.stable_prefix_tokens > 0);
        let rendered = snapshot.render_text();
        assert!(rendered.contains("Declared stable prefix"));
        assert!(rendered.contains("provider cache hit is not implied"));
        assert!(!rendered.contains(&scope_id.to_string()));
    }
}
