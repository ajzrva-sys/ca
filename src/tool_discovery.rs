//! Process-owned schema discovery. The caller first resolves all authorization
//! constraints; this module only narrows that immutable eligible set.
use crate::agent::client::ToolDef;
use crate::agent::registry::ToolExecutionResult;
use crate::config::ToolDiscoveryMode;
use crate::tool_selection::ToolSelectionPolicy;
use serde::Deserialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

pub const SEARCH_TOOLS_NAME: &str = "search_tools";
pub const MAX_ACTIVE_EXTENDED: usize = 24;
const MAX_QUERY_BYTES: usize = 256;
const MAX_RESULTS: usize = 8;
const MAX_SCHEMA_BYTES: usize = 32 * 1024;
const CORE: &[&str] = &[
    "read_file",
    "list_dir",
    "search_files",
    "glob",
    "write_file",
    "edit_file",
    "apply_patch",
    "hashline_edit",
    "run_command",
    "request_user_input",
    "read_todos",
    "update_todos",
    "read_scratch",
    "session_search",
    "list_agent_routes",
    "await_agent",
    "await_agent_batch",
    "git_status",
    "git_diff",
    "git_log",
    "inspect_symbol",
    "inspect_feature",
    "find_relevant_tests",
    "verify_changes",
    "verify_recipe",
    "browser",
    "browser_exec",
    "browser_vault",
    "execute_code",
    SEARCH_TOOLS_NAME,
];

/// First-request set for `tool_discovery = "thin"`. Everything else stays
/// registered and appears through `search_tools` on the next request.
pub(crate) const THIN: &[&str] = &[
    "read_file",
    "list_dir",
    "search_files",
    "glob",
    "write_file",
    "edit_file",
    "run_command",
    "request_user_input",
    "execute_code",
    "await_agent",
    SEARCH_TOOLS_NAME,
];

/// MCP entry points stay on the thin first request. `search_tools` cannot
/// activate `mcp__*` schemas, and `use_tool` is how those tools are called.
const THIN_MCP: &[&str] = &["search_mcp_tools", "use_tool"];
const CODE_MODE_SPAWN: &[&str] = &["spawn_agent", "spawn_agent_batch"];

fn thin_always_advertised(name: &str) -> bool {
    THIN.contains(&name) || THIN_MCP.contains(&name)
}

fn spawn_schemas_hidden_from_prompt(authorized_names: &HashSet<String>) -> bool {
    authorized_names.contains("task")
}

fn nested_spawn_advertised(name: &str, authorized_names: &HashSet<String>) -> bool {
    CODE_MODE_SPAWN.contains(&name)
        && authorized_names.contains(name)
        && !spawn_schemas_hidden_from_prompt(authorized_names)
}

fn hidden_main_spawn(name: &str, authorized_names: &HashSet<String>) -> bool {
    CODE_MODE_SPAWN.contains(&name) && spawn_schemas_hidden_from_prompt(authorized_names)
}

#[cfg(test)]
fn lazy_core_names() -> &'static [&'static str] {
    CORE
}

/// Advertised names and serialized schema bytes for one discovery mode.
/// This is an offline comparison fixture, not a benchmark runner.
#[cfg(test)]
fn discovery_arm_record(
    mode: ToolDiscoveryMode,
    registry: &crate::agent::registry::ToolRegistry,
    profile: crate::agent::registry::ToolProfile,
    constraints: &crate::tool_selection::ToolSelectionConstraints,
) -> Result<(Vec<String>, usize), crate::tool_selection::ToolSelectionError> {
    let policy = ToolSelectionPolicy::default().with_discovery_mode(mode);
    let authorized = crate::tool_selection::resolve_tools(registry, profile, &policy, constraints)?
        .into_definitions();
    let advertised = ToolDiscoverySession::default().advertise(authorized, &policy);
    let schema_bytes = serde_json::to_vec(&advertised).map_or(0, |bytes| bytes.len());
    let mut names = advertised
        .into_iter()
        .map(|tool| tool.function.name)
        .collect::<Vec<_>>();
    names.sort();
    Ok((names, schema_bytes))
}

struct DiscoveryInner {
    authorized: Vec<ToolDef>,
    active: HashMap<String, u64>,
    sequence: u64,
    batch_id: u64,
    pending: Option<Vec<String>>,
    /// Names already on the request. Commit does not spend an activation slot on them.
    always_advertised: &'static [&'static str],
}

impl Default for DiscoveryInner {
    fn default() -> Self {
        Self {
            authorized: Vec::new(),
            active: HashMap::new(),
            sequence: 0,
            batch_id: 0,
            pending: None,
            always_advertised: CORE,
        }
    }
}

#[derive(Clone, Default)]
pub struct ToolDiscoverySession(Arc<Mutex<DiscoveryInner>>);

impl std::fmt::Debug for ToolDiscoverySession {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let inner = self.0.lock().unwrap_or_else(|poison| poison.into_inner());
        formatter
            .debug_struct("ToolDiscoverySession")
            .field("active_count", &inner.active.len())
            .field("batch_in_flight", &inner.pending.is_some())
            .finish()
    }
}

impl ToolDiscoverySession {
    /// `authorized` must already include profile, CLI, surface, grants and
    /// capability filters. Eager mode and exact replacement lists are unchanged.
    pub fn advertise(
        &self,
        authorized: Vec<ToolDef>,
        policy: &ToolSelectionPolicy,
    ) -> Vec<ToolDef> {
        let mut inner = self.0.lock().unwrap_or_else(|poison| poison.into_inner());
        let authorized_names = authorized
            .iter()
            .map(|tool| tool.function.name.clone())
            .collect::<HashSet<_>>();
        inner
            .active
            .retain(|name, _| authorized_names.contains(name));
        inner.authorized = authorized.clone();
        inner.always_advertised = match policy.discovery_mode() {
            ToolDiscoveryMode::Thin => THIN,
            ToolDiscoveryMode::Eager | ToolDiscoveryMode::Lazy => CORE,
        };
        if policy.has_explicit_replacement() || policy.discovery_mode() == ToolDiscoveryMode::Eager
        {
            return authorized;
        }
        if policy.discovery_mode() == ToolDiscoveryMode::Thin {
            if !authorized_names.contains(SEARCH_TOOLS_NAME)
                || authorized_names.contains("propose_plan")
            {
                return authorized;
            }
            let pinned = policy.pinned_names().collect::<HashSet<_>>();
            return authorized
                .into_iter()
                .filter(|tool| {
                    let name = tool.function.name.as_str();
                    thin_always_advertised(name)
                        || nested_spawn_advertised(name, &authorized_names)
                        || pinned.contains(name)
                        || (inner.active.contains_key(name)
                            && !hidden_main_spawn(name, &authorized_names))
                })
                .collect();
        }
        if !authorized_names.contains(SEARCH_TOOLS_NAME) {
            return authorized;
        }
        let pinned = policy.pinned_names().collect::<HashSet<_>>();
        authorized
            .into_iter()
            .filter(|tool| {
                let name = tool.function.name.as_str();
                CORE.contains(&name)
                    || nested_spawn_advertised(name, &authorized_names)
                    || pinned.contains(name)
                    || name.starts_with("mcp__")
                    || name.starts_with("report_")
                    || (inner.active.contains_key(name)
                        && !hidden_main_spawn(name, &authorized_names))
            })
            .collect()
    }

    /// A batch is committed only after every tool result is appended. Dropping
    /// this guard on cancellation/protocol failure discards all activation deltas.
    pub fn begin_batch(&self) -> DiscoveryBatch {
        let mut inner = self.0.lock().unwrap_or_else(|poison| poison.into_inner());
        inner.batch_id = inner.batch_id.wrapping_add(1);
        inner.pending = Some(Vec::new());
        DiscoveryBatch {
            session: self.clone(),
            id: inner.batch_id,
            committed: false,
        }
    }

    pub fn touch(&self, name: &str) {
        let mut inner = self.0.lock().unwrap_or_else(|poison| poison.into_inner());
        if inner.active.contains_key(name) {
            if let Some(pending) = inner.pending.as_mut() {
                pending.push(name.to_string());
            }
        }
    }

    pub fn search(&self, arguments: &Value) -> ToolExecutionResult {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Search {
            query: String,
            limit: Option<usize>,
        }
        let Ok(request) = serde_json::from_value::<Search>(arguments.clone()) else {
            return ToolExecutionResult::Failure(
                "Tool discovery requires query and optional limit".into(),
            );
        };
        let query = request.query.trim();
        let limit = request.limit.unwrap_or(4);
        if query.is_empty()
            || query.len() > MAX_QUERY_BYTES
            || query.chars().any(char::is_control)
            || !(1..=MAX_RESULTS).contains(&limit)
        {
            return ToolExecutionResult::Failure(
                "Tool discovery requires a query of at most 256 bytes and limit 1-8".into(),
            );
        }
        let mut inner = self.0.lock().unwrap_or_else(|poison| poison.into_inner());
        if inner.pending.is_none() {
            return ToolExecutionResult::Failure(
                "Tool discovery requires an owned active tool batch".into(),
            );
        }
        let query = query.to_ascii_lowercase();
        let terms = query.split_whitespace().collect::<Vec<_>>();
        let authorized_names = inner
            .authorized
            .iter()
            .map(|tool| tool.function.name.clone())
            .collect::<HashSet<_>>();
        let mut ranked = inner
            .authorized
            .iter()
            .filter_map(|tool| {
                let name = &tool.function.name;
                if name == SEARCH_TOOLS_NAME
                    || name.starts_with("mcp__")
                    || hidden_main_spawn(name, &authorized_names)
                {
                    return None;
                }
                let folded_name = name.to_ascii_lowercase();
                let description = tool.function.description.to_ascii_lowercase();
                let exact = usize::from(folded_name == query);
                let name_hits = terms
                    .iter()
                    .filter(|term| folded_name.contains(**term))
                    .count();
                let description_hits = terms
                    .iter()
                    .filter(|term| description.contains(**term))
                    .count();
                let score = exact * 10_000 + name_hits * 100 + description_hits;
                (score > 0).then_some((score, tool.clone()))
            })
            .collect::<Vec<_>>();
        ranked.sort_by(|left, right| {
            right
                .0
                .cmp(&left.0)
                .then_with(|| left.1.function.name.cmp(&right.1.function.name))
        });
        let mut definitions = Vec::new();
        for (_, definition) in ranked.into_iter().take(limit) {
            definitions.push(definition);
            if serde_json::to_vec(&definitions).map_or(true, |bytes| bytes.len() > MAX_SCHEMA_BYTES)
            {
                definitions.pop();
            }
        }
        let names = definitions
            .iter()
            .map(|tool| tool.function.name.clone())
            .collect::<Vec<_>>();
        inner
            .pending
            .as_mut()
            .expect("owned batch checked")
            .extend(names.clone());
        ToolExecutionResult::Success(serde_json::json!({
            "notice": "Matching tools become advertised on the next request after this entire tool batch completes; they cannot be called in the current batch.",
            "activated_on_next_request": names, "tools": definitions,
        }).to_string())
    }

    #[cfg(test)]
    pub fn reset(&self) {
        let mut inner = self.0.lock().unwrap_or_else(|poison| poison.into_inner());
        let next_batch_id = inner.batch_id.wrapping_add(1);
        *inner = DiscoveryInner {
            batch_id: next_batch_id,
            ..DiscoveryInner::default()
        };
    }
}

#[derive(Debug)]
pub struct DiscoveryBatch {
    session: ToolDiscoverySession,
    id: u64,
    committed: bool,
}

impl DiscoveryBatch {
    pub fn commit(mut self) {
        let mut inner = self
            .session
            .0
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if inner.batch_id == self.id {
            if let Some(pending) = inner.pending.take() {
                for name in pending {
                    if inner.always_advertised.contains(&name.as_str())
                        || THIN_MCP.contains(&name.as_str())
                    {
                        continue;
                    }
                    inner.sequence = inner.sequence.wrapping_add(1);
                    let sequence = inner.sequence;
                    inner.active.insert(name, sequence);
                }
                let mut recency = inner
                    .active
                    .iter()
                    .map(|(name, stamp)| (name.clone(), *stamp))
                    .collect::<Vec<_>>();
                recency
                    .sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.cmp(&right.0)));
                for (name, _) in recency.into_iter().skip(MAX_ACTIVE_EXTENDED) {
                    inner.active.remove(&name);
                }
            }
        }
        self.committed = true;
    }
}

impl Drop for DiscoveryBatch {
    fn drop(&mut self) {
        if !self.committed {
            let mut inner = self
                .session
                .0
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            if inner.batch_id == self.id {
                inner.pending = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::client::ToolFunction;
    fn tool(name: &str) -> ToolDef {
        ToolDef {
            def_type: "function".into(),
            function: ToolFunction {
                name: name.into(),
                description: format!("Test capability {name}"),
                parameters: serde_json::json!({"type":"object"}),
            },
        }
    }
    fn policy() -> ToolSelectionPolicy {
        ToolSelectionPolicy::default().with_discovery_mode(ToolDiscoveryMode::Lazy)
    }
    fn names(tools: &[ToolDef]) -> Vec<&str> {
        tools
            .iter()
            .map(|tool| tool.function.name.as_str())
            .collect()
    }

    #[test]
    fn hrs293_eager_lazy_comparison_uses_identical_authorized_catalogs() {
        use crate::agent::registry::{ToolProfile, ToolRegistry};
        let mut receipts = Vec::new();
        for selected in ["read_file", "list_agents", "read_lints"] {
            let lazy_policy = policy();
            let full = crate::tool_selection::resolve_tools(
                ToolRegistry::builtins(),
                ToolProfile::Main,
                &lazy_policy,
                &crate::tool_selection::ToolSelectionConstraints::default(),
            )
            .unwrap()
            .into_definitions();
            assert!(names(&full).contains(&selected));
            let mut denied = full.clone();
            denied.retain(|tool| tool.function.name != "delete_file");
            let mut modes = Vec::new();
            for mode in [ToolDiscoveryMode::Eager, ToolDiscoveryMode::Lazy] {
                let policy = ToolSelectionPolicy::default().with_discovery_mode(mode);
                let discovery = ToolDiscoverySession::default();
                let initial = discovery.advertise(denied.clone(), &policy);
                let initial_json = serde_json::to_string(&initial).unwrap();
                let needs_search = !names(&initial).contains(&selected);
                if needs_search {
                    let batch = discovery.begin_batch();
                    let result = discovery.search(&serde_json::json!({"query":selected,"limit":1}));
                    assert!(matches!(result, ToolExecutionResult::Success(_)));
                    assert!(!names(&initial).contains(&selected));
                    batch.commit();
                }
                let after = discovery.advertise(denied.clone(), &policy);
                assert!(names(&after).contains(&selected));
                assert!(!names(&after).contains(&"delete_file"));
                let batch = discovery.begin_batch();
                discovery.search(&serde_json::json!({"query":"delete_file","limit":1}));
                batch.commit();
                assert!(
                    !names(&discovery.advertise(denied.clone(), &policy)).contains(&"delete_file")
                );
                modes.push(serde_json::json!({"mode":format!("{mode:?}"),"schema_bytes":initial_json.len(),"estimated_schema_tokens":crate::context::estimate_text_tokens(&initial_json),"discovery_requests":usize::from(needs_search),"selected":selected,"denied_absent":true}));
            }
            receipts.push(modes);
        }
        eprintln!(
            "HRS293_DISCOVERY_EVALUATION={}",
            serde_json::to_string(&receipts).unwrap()
        );
        assert_eq!(
            crate::config::AgentConfig::default().tool_discovery,
            ToolDiscoveryMode::Thin
        );
    }
    #[test]
    fn representative_main_and_child_schema_bytes_drop_at_least_thirty_percent() {
        use crate::agent::registry::{ToolProfile, ToolRegistry};
        for profile in [ToolProfile::Main, ToolProfile::Subagent] {
            let policy = policy();
            let constraints = crate::tool_selection::ToolSelectionConstraints {
                automation_proposals_enabled: profile == ToolProfile::Main,
                ..Default::default()
            };
            let full = crate::tool_selection::resolve_tools(
                ToolRegistry::builtins(),
                profile,
                &policy,
                &constraints,
            )
            .unwrap()
            .into_definitions();
            let mut lazy = ToolDiscoverySession::default().advertise(full, &policy);
            let mut eager = crate::tool_selection::resolve_tools(
                ToolRegistry::builtins(),
                profile,
                &ToolSelectionPolicy::default().with_discovery_mode(ToolDiscoveryMode::Eager),
                &constraints,
            )
            .unwrap()
            .into_definitions();
            let default_eager_bytes = serde_json::to_vec(&eager).unwrap().len();
            let default_lazy_bytes = serde_json::to_vec(&lazy).unwrap().len();
            assert!(default_lazy_bytes * 100 <= default_eager_bytes * 70);
            eprintln!("{profile:?} default schema overhead: eager={default_eager_bytes} bytes, lazy={default_lazy_bytes} bytes, saved={:.2}%", (default_eager_bytes - default_lazy_bytes) as f64 * 100.0 / default_eager_bytes as f64);
            let contract = tool("report_structured_output");
            lazy.push(contract.clone());
            eager.push(contract);
            let eager_bytes = serde_json::to_vec(&eager).unwrap().len();
            let lazy_bytes = serde_json::to_vec(&lazy).unwrap().len();
            eprintln!("{profile:?} schema overhead: eager={eager_bytes} bytes, lazy={lazy_bytes} bytes, saved={:.2}%", (eager_bytes - lazy_bytes) as f64 * 100.0 / eager_bytes as f64);
            assert!(
                lazy_bytes * 100 <= eager_bytes * 70,
                "{profile:?}: eager={eager_bytes},lazy={lazy_bytes}"
            );
            assert!(names(&lazy).contains(&"report_structured_output"));
        }
    }
    #[test]
    fn configured_agent_routes_are_discoverable_in_the_initial_authorized_catalog() {
        let full = vec![
            tool("spawn_agent"),
            tool("list_agent_routes"),
            tool(SEARCH_TOOLS_NAME),
        ];
        let advertised = ToolDiscoverySession::default().advertise(full, &policy());
        assert!(names(&advertised).contains(&"list_agent_routes"));
        let excluded = ToolDiscoverySession::default().advertise(
            vec![tool("spawn_agent"), tool(SEARCH_TOOLS_NAME)],
            &policy(),
        );
        assert!(!names(&excluded).contains(&"list_agent_routes"));
    }
    #[test]
    fn search_only_activates_after_complete_batch_and_current_snapshot_is_frozen() {
        let session = ToolDiscoverySession::default();
        let full = vec![
            tool("read_file"),
            tool(SEARCH_TOOLS_NAME),
            tool("web_fetch"),
        ];
        let initial = session.advertise(full.clone(), &policy());
        let batch = session.begin_batch();
        assert!(session
            .search(&serde_json::json!({"query":"web_fetch"}))
            .is_success());
        assert_eq!(names(&initial), ["read_file", SEARCH_TOOLS_NAME]);
        assert!(!names(&session.advertise(full.clone(), &policy())).contains(&"web_fetch"));
        batch.commit();
        assert!(names(&session.advertise(full, &policy())).contains(&"web_fetch"));
    }
    #[test]
    fn cancelled_search_does_not_leak_to_next_turn_or_other_session() {
        let session = ToolDiscoverySession::default();
        let full = vec![tool(SEARCH_TOOLS_NAME), tool("web_fetch")];
        session.advertise(full.clone(), &policy());
        {
            let _batch = session.begin_batch();
            session.search(&serde_json::json!({"query":"web_fetch"}));
        }
        assert_eq!(
            names(&session.advertise(full.clone(), &policy())),
            [SEARCH_TOOLS_NAME]
        );
        assert_eq!(
            names(&ToolDiscoverySession::default().advertise(full, &policy())),
            [SEARCH_TOOLS_NAME]
        );
    }
    #[test]
    fn reset_invalidates_old_guards_without_discarding_new_owned_batch() {
        let session = ToolDiscoverySession::default();
        let full = vec![tool(SEARCH_TOOLS_NAME), tool("web_fetch")];
        session.advertise(full.clone(), &policy());
        let stale = session.begin_batch();
        session.search(&serde_json::json!({"query":"web_fetch"}));
        session.reset();
        session.advertise(full.clone(), &policy());
        let live = session.begin_batch();
        session.search(&serde_json::json!({"query":"web_fetch"}));
        drop(stale);
        live.commit();
        assert!(names(&session.advertise(full, &policy())).contains(&"web_fetch"));
    }
    #[test]
    fn authorization_changes_remove_activation_and_search_results_are_schema_bounded() {
        let session = ToolDiscoverySession::default();
        let mut huge = tool("huge");
        huge.function.description = "huge".repeat(12_000);
        let full = vec![tool(SEARCH_TOOLS_NAME), tool("web_fetch"), huge];
        session.advertise(full.clone(), &policy());
        let batch = session.begin_batch();
        assert!(session
            .search(&serde_json::json!({"query":"huge"}))
            .model_text()
            .contains("\"tools\":[]"));
        session.search(&serde_json::json!({"query":"web_fetch"}));
        batch.commit();
        let narrowed = session.advertise(vec![tool(SEARCH_TOOLS_NAME)], &policy());
        assert_eq!(names(&narrowed), [SEARCH_TOOLS_NAME]);
        let batch = session.begin_batch();
        assert!(session
            .search(&serde_json::json!({"query":"web_fetch"}))
            .model_text()
            .contains("\"tools\":[]"));
        batch.commit();
        assert!(!names(&session.advertise(full, &policy())).contains(&"web_fetch"));
    }
    #[test]
    fn eager_exact_lists_missing_discovery_and_explicit_includes_preserve_authority() {
        let session = ToolDiscoverySession::default();
        let full = vec![
            tool(SEARCH_TOOLS_NAME),
            tool("web_fetch"),
            tool("email_read"),
        ];
        assert_eq!(
            names(&session.advertise(
                full.clone(),
                &ToolSelectionPolicy::default().with_discovery_mode(ToolDiscoveryMode::Eager)
            )),
            names(&full)
        );
        let exact = ToolSelectionPolicy::replacing(&["web_fetch"])
            .with_discovery_mode(ToolDiscoveryMode::Lazy);
        assert_eq!(
            names(&session.advertise(vec![tool("web_fetch")], &exact)),
            ["web_fetch"]
        );
        let include = ToolSelectionPolicy::from_cli(None, vec!["web_fetch".into()], vec![])
            .unwrap()
            .with_discovery_mode(ToolDiscoveryMode::Lazy);
        assert_eq!(
            names(&session.advertise(full, &include)),
            [SEARCH_TOOLS_NAME, "web_fetch"]
        );
        let _batch = session.begin_batch();
        let result = session.search(&serde_json::json!({"query":"run_privileged"}));
        assert!(result.is_success());
        assert!(result.model_text().contains("\"tools\":[]"));
    }
    #[test]
    fn search_and_schema_working_set_are_bounded_and_lru_evicted() {
        let session = ToolDiscoverySession::default();
        let full = std::iter::once(tool(SEARCH_TOOLS_NAME))
            .chain((0..40).map(|index| tool(&format!("extra_{index:02}"))))
            .collect::<Vec<_>>();
        session.advertise(full.clone(), &policy());
        assert!(!session
            .search(&serde_json::json!({"query":"extra"}))
            .is_success());
        for index in 0..40 {
            let batch = session.begin_batch();
            assert!(session
                .search(&serde_json::json!({"query":format!("extra_{index:02}"),"limit":1}))
                .is_success());
            batch.commit();
        }
        let advertised = session.advertise(full, &policy());
        assert_eq!(advertised.len(), 25);
        assert!(!names(&advertised).contains(&"extra_00"));
        assert!(names(&advertised).contains(&"extra_39"));
        let _batch = session.begin_batch();
        for args in [
            serde_json::json!({"query":"","limit":4}),
            serde_json::json!({"query":"extra","limit":9}),
            serde_json::json!({"query":"a".repeat(257)}),
            serde_json::json!({"query":"extra","unknown":true}),
        ] {
            assert!(!session.search(&args).is_success());
        }
    }

    #[test]
    fn thin_first_request_is_the_named_set() {
        let catalog = lazy_core_names()
            .iter()
            .map(|name| tool(name))
            .collect::<Vec<_>>();
        let policy = ToolSelectionPolicy::default().with_discovery_mode(ToolDiscoveryMode::Thin);
        let advertised = ToolDiscoverySession::default().advertise(catalog, &policy);
        let mut advertised_names = names(&advertised);
        advertised_names.sort_unstable();
        let mut expected = THIN.to_vec();
        expected.sort_unstable();
        assert_eq!(advertised_names, expected);
        assert!(advertised_names.contains(&"request_user_input"));
        assert!(advertised_names.contains(&SEARCH_TOOLS_NAME));
        assert!(advertised_names.contains(&"execute_code"));
        assert!(!advertised_names.contains(&"spawn_agent"));
        assert!(!advertised_names.contains(&"git_status"));
        assert!(!advertised_names.contains(&"browser"));
        let exact = ToolSelectionPolicy::replacing(&["git_status", "execute_code"])
            .with_discovery_mode(ToolDiscoveryMode::Thin);
        assert_eq!(
            names(
                &ToolDiscoverySession::default()
                    .advertise(vec![tool("git_status"), tool("execute_code")], &exact,)
            ),
            ["git_status", "execute_code"]
        );
    }

    #[test]
    fn lazy_core_stays_thirty_on_a_synthetic_catalog() {
        assert_eq!(lazy_core_names().len(), 30);
        let mut catalog = lazy_core_names()
            .iter()
            .map(|name| tool(name))
            .collect::<Vec<_>>();
        catalog.push(tool("task"));
        catalog.push(tool("spawn_agent"));
        catalog.push(tool("spawn_agent_batch"));
        let advertised = ToolDiscoverySession::default().advertise(catalog, &policy());
        assert_eq!(names(&advertised), lazy_core_names());
        assert!(names(&advertised).contains(&"execute_code"));
        assert!(!names(&advertised).contains(&"spawn_agent"));
        assert!(!names(&advertised).contains(&"spawn_agent_batch"));
    }

    #[test]
    fn thin_search_hides_git_status_until_the_batch_commits() {
        let session = ToolDiscoverySession::default();
        let full = lazy_core_names()
            .iter()
            .map(|name| tool(name))
            .collect::<Vec<_>>();
        let policy = ToolSelectionPolicy::default().with_discovery_mode(ToolDiscoveryMode::Thin);
        let initial = session.advertise(full.clone(), &policy);
        assert!(!names(&initial).contains(&"git_status"));
        let batch = session.begin_batch();
        let result = session.search(&serde_json::json!({"query":"git_status","limit":1}));
        assert!(result.is_success());
        assert!(result
            .model_text()
            .contains("cannot be called in the current batch"));
        assert!(result.model_text().contains("git_status"));
        assert!(!names(&session.advertise(full.clone(), &policy)).contains(&"git_status"));
        batch.commit();
        assert!(names(&session.advertise(full, &policy)).contains(&"git_status"));
    }

    #[test]
    fn thin_keeps_mcp_entry_points_and_full_grants_without_search_tools() {
        let policy = ToolSelectionPolicy::default().with_discovery_mode(ToolDiscoveryMode::Thin);
        let catalog = vec![
            tool("read_file"),
            tool(SEARCH_TOOLS_NAME),
            tool("search_mcp_tools"),
            tool("use_tool"),
            tool("mcp__demo__echo"),
            tool("execute_code"),
        ];
        let advertised = ToolDiscoverySession::default().advertise(catalog, &policy);
        let advertised_names = names(&advertised);
        assert!(advertised_names.contains(&"read_file"));
        assert!(advertised_names.contains(&SEARCH_TOOLS_NAME));
        assert!(advertised_names.contains(&"search_mcp_tools"));
        assert!(advertised_names.contains(&"use_tool"));
        assert!(!advertised_names.contains(&"mcp__demo__echo"));
        assert!(advertised_names.contains(&"execute_code"));

        let grant = vec![tool("read_lints"), tool("execute_code")];
        assert_eq!(
            names(&ToolDiscoverySession::default().advertise(grant, &policy)),
            ["read_lints", "execute_code"]
        );

        let plan = vec![
            tool("read_file"),
            tool("propose_plan"),
            tool("edit_plan"),
            tool(SEARCH_TOOLS_NAME),
        ];
        assert_eq!(
            names(&ToolDiscoverySession::default().advertise(plan, &policy)),
            ["read_file", "propose_plan", "edit_plan", SEARCH_TOOLS_NAME]
        );
    }

    #[test]
    fn default_discovery_mode_advertises_the_thin_main_catalog() {
        use crate::agent::registry::{ToolProfile, ToolRegistry};
        let registry = ToolRegistry::builtins();
        let constraints = crate::tool_selection::ToolSelectionConstraints::default();
        let policy = ToolSelectionPolicy::default();
        assert_eq!(policy.discovery_mode(), ToolDiscoveryMode::Thin);
        let authorized = crate::tool_selection::resolve_tools(
            registry,
            ToolProfile::Main,
            &policy,
            &constraints,
        )
        .unwrap()
        .into_definitions();
        let advertised = ToolDiscoverySession::default().advertise(authorized.clone(), &policy);
        let advertised_names = names(&advertised);
        for name in THIN {
            assert!(
                advertised_names.contains(name),
                "thin default missing {name}"
            );
        }
        assert!(advertised_names.contains(&"search_mcp_tools"));
        assert!(advertised_names.contains(&"use_tool"));
        assert!(advertised_names.contains(&"execute_code"));
        assert!(!advertised_names.contains(&"spawn_agent"));
        assert!(!advertised_names.contains(&"spawn_agent_batch"));
        assert!(!advertised_names.contains(&"git_status"));
        let eager = ToolDiscoverySession::default().advertise(
            crate::tool_selection::resolve_tools(
                registry,
                ToolProfile::Main,
                &ToolSelectionPolicy::default().with_discovery_mode(ToolDiscoveryMode::Eager),
                &constraints,
            )
            .unwrap()
            .into_definitions(),
            &ToolSelectionPolicy::default().with_discovery_mode(ToolDiscoveryMode::Eager),
        );
        assert!(eager.len() > advertised.len());
        assert!(
            serde_json::to_vec(&advertised).unwrap().len() * 100
                <= serde_json::to_vec(&eager).unwrap().len() * 40
        );

        let session = ToolDiscoverySession::default();
        session.advertise(authorized.clone(), &policy);
        let batch = session.begin_batch();
        let result = session.search(&serde_json::json!({"query":"web_fetch","limit":1}));
        assert!(result.is_success());
        batch.commit();
        assert!(names(&session.advertise(authorized, &policy)).contains(&"web_fetch"));
    }

    #[test]
    fn spawn_tools_stay_out_of_the_default_core_prompt() {
        use crate::agent::registry::{ToolProfile, ToolRegistry};
        let registry = ToolRegistry::builtins();
        let constraints = crate::tool_selection::ToolSelectionConstraints::default();
        for mode in [ToolDiscoveryMode::Thin, ToolDiscoveryMode::Lazy] {
            let policy = ToolSelectionPolicy::default().with_discovery_mode(mode);
            let authorized = crate::tool_selection::resolve_tools(
                registry,
                ToolProfile::Main,
                &policy,
                &constraints,
            )
            .unwrap()
            .into_definitions();
            assert!(names(&authorized).contains(&"spawn_agent"));
            assert!(names(&authorized).contains(&"spawn_agent_batch"));
            assert!(names(&authorized).contains(&"task"));
            let session = ToolDiscoverySession::default();
            let advertised = session.advertise(authorized.clone(), &policy);
            let advertised_names = names(&advertised);
            assert!(advertised_names.contains(&"execute_code"));
            assert!(!advertised_names.contains(&"spawn_agent"));
            assert!(!advertised_names.contains(&"spawn_agent_batch"));
            let batch = session.begin_batch();
            let spawn = session.search(&serde_json::json!({"query":"spawn_agent","limit":2}));
            assert!(spawn.is_success());
            let spawn_json: serde_json::Value = serde_json::from_str(spawn.model_text()).unwrap();
            assert!(!spawn_json["activated_on_next_request"]
                .as_array()
                .unwrap()
                .iter()
                .any(|name| name == "spawn_agent" || name == "spawn_agent_batch"));
            let batch_search =
                session.search(&serde_json::json!({"query":"spawn_agent_batch","limit":2}));
            assert!(batch_search.is_success());
            let batch_json: serde_json::Value =
                serde_json::from_str(batch_search.model_text()).unwrap();
            assert!(!batch_json["activated_on_next_request"]
                .as_array()
                .unwrap()
                .iter()
                .any(|name| name == "spawn_agent" || name == "spawn_agent_batch"));
            batch.commit();
            let after = session.advertise(authorized, &policy);
            assert!(!names(&after).contains(&"spawn_agent"));
            assert!(!names(&after).contains(&"spawn_agent_batch"));
        }
        let eager = ToolDiscoverySession::default().advertise(
            crate::tool_selection::resolve_tools(
                registry,
                ToolProfile::Main,
                &ToolSelectionPolicy::default().with_discovery_mode(ToolDiscoveryMode::Eager),
                &constraints,
            )
            .unwrap()
            .into_definitions(),
            &ToolSelectionPolicy::default().with_discovery_mode(ToolDiscoveryMode::Eager),
        );
        assert!(names(&eager).contains(&"spawn_agent"));
        assert!(names(&eager).contains(&"spawn_agent_batch"));
        let nested = ToolDiscoverySession::default().advertise(
            vec![
                tool("read_file"),
                tool("spawn_agent"),
                tool(SEARCH_TOOLS_NAME),
            ],
            &ToolSelectionPolicy::default().with_discovery_mode(ToolDiscoveryMode::Thin),
        );
        assert!(names(&nested).contains(&"spawn_agent"));
    }

    #[test]
    fn discovery_arm_record_locks_thin_names_and_eager_omits_search_tools() {
        use crate::agent::registry::{ToolProfile, ToolRegistry};
        let registry = ToolRegistry::builtins();
        let constraints = crate::tool_selection::ToolSelectionConstraints::default();
        let (thin, thin_bytes) = discovery_arm_record(
            ToolDiscoveryMode::Thin,
            registry,
            ToolProfile::Main,
            &constraints,
        )
        .unwrap();
        let mut expected = THIN
            .iter()
            .map(|name| (*name).to_string())
            .collect::<Vec<_>>();
        expected.extend(
            ["search_mcp_tools", "use_tool"]
                .into_iter()
                .map(str::to_string),
        );
        expected.sort();
        expected.dedup();
        assert_eq!(thin, expected);
        assert!(thin_bytes > 0);
        let (eager, eager_bytes) = discovery_arm_record(
            ToolDiscoveryMode::Eager,
            registry,
            ToolProfile::Main,
            &constraints,
        )
        .unwrap();
        assert!(!eager.iter().any(|name| name == "search_tools"));
        assert!(eager.len() > thin.len());
        assert!(eager_bytes > thin_bytes);
        assert!(thin_bytes * 100 <= eager_bytes * 40);
        let (default_names, default_bytes) = discovery_arm_record(
            crate::config::AgentConfig::default().tool_discovery,
            registry,
            ToolProfile::Main,
            &constraints,
        )
        .unwrap();
        assert_eq!(default_names, thin);
        assert_eq!(default_bytes, thin_bytes);
        let (lazy, _) = discovery_arm_record(
            ToolDiscoveryMode::Lazy,
            registry,
            ToolProfile::Main,
            &constraints,
        )
        .unwrap();
        assert!(lazy.iter().any(|name| name == "search_tools"));
        assert!(lazy.len() > thin.len());
    }
}
