use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, RwLock};
use tokio::sync::{mpsc, watch, Mutex, Notify, Semaphore};
use uuid::Uuid;

const DEFAULT_MAX_CONCURRENT: usize = 3;
const DEFAULT_MAX_DEPTH: u8 = 2;
const DEFAULT_MAX_CHILDREN_PER_TURN: usize = 8;
pub const MAX_AUTOMATIC_REVIEWS_PER_TURN: usize = 3;
const DEFAULT_MAX_TURNS: usize = 30;
/// Stable marker for the turn-exhaustion failure so callers can recognize it
/// without matching a formatted number.
pub const TURN_EXHAUSTED_PREFIX: &str = "subagent exceeded maximum";
const DEFAULT_RUNTIME_SECS: u64 = 30 * 60;
const DEFAULT_OUTPUT_BYTES: usize = 256 * 1024;
const MAX_STEER_CHARS: usize = 16_000;
const MAX_PENDING_STEERS: usize = 16;
const MAX_PENDING_STEER_BYTES: usize = 64 * 1024;
const MAX_AWAIT_SECS: u64 = 60 * 60;
const MAX_BATCH_SIZE: usize = 32;
const MAX_SPILL_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(transparent)]
pub struct AgentId(pub Uuid);

impl AgentId {
    pub fn new() -> Self {
        Self(Uuid::new_v4())
    }
}

impl std::fmt::Display for AgentId {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(formatter)
    }
}

impl std::str::FromStr for AgentId {
    type Err = uuid::Error;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Uuid::parse_str(value).map(Self)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AgentStatus {
    Queued,
    Running,
    WaitingApproval,
    Completed,
    Failed,
    Cancelled,
    TimedOut,
    Interrupted,
}

impl AgentStatus {
    pub fn terminal(&self) -> bool {
        matches!(
            self,
            Self::Completed | Self::Failed | Self::Cancelled | Self::TimedOut | Self::Interrupted
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AgentContextMode {
    Summary,
    FullTranscript,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentGrant {
    pub tools: Vec<String>,
    pub workspace_root_ids: Vec<String>,
    pub path_scopes: Vec<String>,
    pub command_scopes: Vec<String>,
    pub network: bool,
}

#[derive(Debug, Clone)]
pub struct AgentLimits {
    pub max_concurrent: usize,
    pub max_depth: u8,
    pub max_children_per_turn: usize,
    pub max_turns: usize,
    pub runtime: std::time::Duration,
    pub retained_output_bytes: usize,
}

impl Default for AgentLimits {
    fn default() -> Self {
        Self {
            max_concurrent: DEFAULT_MAX_CONCURRENT,
            max_depth: DEFAULT_MAX_DEPTH,
            max_children_per_turn: DEFAULT_MAX_CHILDREN_PER_TURN,
            max_turns: DEFAULT_MAX_TURNS,
            runtime: std::time::Duration::from_secs(DEFAULT_RUNTIME_SECS),
            retained_output_bytes: DEFAULT_OUTPUT_BYTES,
        }
    }
}

impl AgentLimits {
    pub fn from_config(config: &crate::config::AgentConfig) -> Self {
        Self {
            max_concurrent: config.subagent_concurrency.max(1),
            max_depth: config.subagent_max_depth,
            max_children_per_turn: config.subagent_children_per_turn.max(1),
            max_turns: config.subagent_max_turns.max(1),
            runtime: std::time::Duration::from_secs(config.subagent_runtime_secs.max(1)),
            retained_output_bytes: config.subagent_output_bytes.clamp(1024, 4 * 1024 * 1024),
        }
    }
}

#[derive(Debug, Clone)]
pub struct AgentSpawnRequest {
    pub parent: Option<AgentId>,
    pub parent_turn: Uuid,
    pub task_id: Option<crate::work::TaskId>,
    pub task: String,
    pub task_retrieved_spans: Vec<crate::retrieved_content::RetrievedSpan>,
    pub(crate) host_task: Option<crate::host_instructions::Text>,
    pub context_mode: AgentContextMode,
    pub context_summary: String,
    pub grants: AgentGrant,
    /// Immutable workspace snapshot captured when this agent is spawned.
    pub workspace: crate::workspace::WorkspaceContext,
    pub depth: u8,
    /// Optional safe provider/model route. Resolved credentials remain runner-only.
    pub route: Option<AgentRoute>,
    pub purpose: AgentRunPurpose,
    /// Optional bounded JSON Schema for the child's final value.
    pub output_contract: Option<crate::headless_contract::StructuredOutputContract>,
    /// Explicit single-target repair; its source is frozen by managed admission.
    pub(crate) repair_contract: Option<crate::narrow_worker::RepairContract>,
    /// Shared workspace is the compatibility default; worktree isolation is
    /// created by the manager before child admission.
    pub isolation: AgentIsolation,
    /// Host admission result. Model arguments never populate this field.
    pub admitted: Option<std::sync::Arc<crate::execution_grant::AdmittedExecutionGrant>>,
    /// Plan mode keeps the child on read-only tools. Approved implementation leaves this off.
    pub reads_only: bool,
    /// Per-spawn turn ceiling. None keeps the configured run limit.
    pub max_turns: Option<usize>,
    pub group_id: Option<crate::agent::group::AgentGroupId>,
    pub group_label: Option<String>,
    /// Resolved write lane. None means this spawn did not name one.
    pub write_lane: Option<Vec<String>>,
    /// Parent or user explicitly allowed this lane to overlap a live sibling.
    pub allow_lane_overlap: bool,
    /// Assigned-file paths that limit writes when they are narrower than path_scopes.
    pub assigned_write_ceiling: Option<Vec<String>>,
    /// Write paths after intersection. None means writes follow path_scopes.
    pub enforced_write_scopes: Option<Vec<String>>,
}

fn retain_plan_reads(
    registry: &crate::agent::registry::ToolRegistry,
    reads_only: bool,
    tools: &mut Vec<crate::agent::client::ToolDef>,
) {
    if !reads_only {
        return;
    }
    tools.retain(|tool| {
        registry
            .get(&tool.function.name)
            .is_none_or(|spec| spec.mutation == crate::agent::registry::ToolMutation::ReadOnly)
    });
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChildMode {
    Ask,
    Review,
    Handoff,
    Parallel,
}

pub fn apply_child_mode(
    request: &mut AgentSpawnRequest,
    mode: ChildMode,
    brief: &str,
    transcript_only: &str,
) -> Result<bool, String> {
    match mode {
        ChildMode::Ask => {
            request.reads_only = true;
            Ok(false)
        }
        ChildMode::Review => {
            request.reads_only = true;
            request.task.push_str("\nEnd with ReportReviewFindings.");
            if let Ok(prompt) = crate::review::apply_finding_prompt(&[]) {
                request.task.push_str(&prompt);
            }
            Ok(false)
        }
        ChildMode::Handoff => {
            if brief.contains(transcript_only) {
                return Err("handoff copied a parent transcript sentence".into());
            }
            request.reads_only = false;
            request.task = brief.to_string();
            Ok(false)
        }
        ChildMode::Parallel => {
            request.reads_only = false;
            request.isolation = AgentIsolation::Worktree;
            Ok(true)
        }
    }
}

pub struct ParallelLaunch {
    pub ids: Vec<AgentId>,
    pub children: Vec<crate::parallel_parts::PartChild>,
}

pub async fn spawn_parallel_child(
    manager: &std::sync::Arc<AgentManager>,
    repo: &std::path::Path,
    files: &[String],
    request: AgentSpawnRequest,
) -> Result<ParallelLaunch, String> {
    let children = if files.len() >= 2 {
        let lists: Vec<Vec<String>> = files.iter().map(|file| vec![file.clone()]).collect();
        let started = crate::parallel_parts::start_parts(repo, &lists)?;
        let labeled = started
            .children
            .iter()
            .enumerate()
            .map(|(index, child)| (format!("part-{index}"), child.worktree.clone()))
            .collect::<Vec<_>>();
        crate::parallel_parts::remember_pending(repo, &started.base, labeled);
        for child in &started.children {
            crate::parallel_parts::register_running(child.clone());
        }
        started.children
    } else {
        vec![crate::parallel_parts::start_one(repo, files)?]
    };
    let mut ids = Vec::with_capacity(children.len());
    for (index, part) in children.iter().enumerate() {
        let mut child_request = request.clone();
        child_request.reads_only = false;
        child_request.isolation = AgentIsolation::Shared;
        child_request.workspace = crate::workspace::WorkspaceContext::from_primary(
            part.worktree.clone(),
            part.worktree.clone(),
        );
        if files.len() >= 2 {
            child_request
                .task
                .push_str(&format!("\nAssigned file: {}", files[index]));
        }
        child_request
            .task
            .push_str(&crate::parallel_parts::port_line(part.port));
        match manager.spawn(child_request).await {
            Ok(id) => {
                attach_agent_id(&part.worktree, &id);
                ids.push(id);
            }
            Err(error) => {
                for started in &children {
                    crate::parallel_parts::mark_finished(&started.worktree);
                }
                return Err(error.to_string());
            }
        }
    }
    Ok(ParallelLaunch { ids, children })
}

fn attach_agent_id(worktree: &std::path::Path, id: &AgentId) {
    crate::parallel_parts::attach_agent(worktree, &id.to_string());
}

pub(crate) fn plan_child_write_refusal(reads_only: bool, name: &str) -> Option<&'static str> {
    if !reads_only {
        return None;
    }
    let registry = crate::agent::registry::ToolRegistry::builtins();
    let mutating = registry.specs().iter().any(|spec| {
        spec.name.as_str().eq_ignore_ascii_case(name)
            && spec.mutation == crate::agent::registry::ToolMutation::Mutating
    });
    mutating.then_some("Plan mode can prepare the plan and cannot change files.")
}

#[cfg(test)]
mod plan_child_tool_tests {
    use super::{plan_child_write_refusal, retain_plan_reads};

    fn child_tool_names(reads_only: bool, granted: &[&str]) -> Vec<String> {
        let registry = crate::agent::registry::ToolRegistry::builtins();
        let granted = granted
            .iter()
            .map(|name| (*name).to_ascii_lowercase())
            .collect();
        let mut tools = crate::tool_selection::resolve_internal_tools(
            registry,
            crate::agent::registry::ToolProfile::Subagent,
            &crate::tool_selection::ToolSelectionPolicy::default(),
            &crate::tool_selection::ToolSelectionConstraints {
                allowed_names: Some(granted),
                ..crate::tool_selection::ToolSelectionConstraints::default()
            },
        )
        .expect("child tool selection")
        .into_definitions();
        retain_plan_reads(registry, reads_only, &mut tools);
        tools.into_iter().map(|tool| tool.function.name).collect()
    }

    #[test]
    fn a_plan_child_omits_write_tools_and_rejects_a_write_call() {
        let open = child_tool_names(false, &["read_file", "write_file"]);
        assert!(open.iter().any(|name| name == "write_file"));
        assert!(open.iter().any(|name| name == "read_file"));
        let closed = child_tool_names(true, &["read_file", "write_file"]);
        assert!(closed.iter().any(|name| name == "read_file"));
        assert!(!closed.iter().any(|name| name == "write_file"));
        assert_eq!(
            plan_child_write_refusal(true, "write_file"),
            Some("Plan mode can prepare the plan and cannot change files.")
        );
        assert!(plan_child_write_refusal(true, "read_file").is_none());
        assert!(plan_child_write_refusal(false, "write_file").is_none());
    }
}

#[derive(
    Debug, Clone, Copy, Default, Serialize, Deserialize, schemars::JsonSchema, PartialEq, Eq,
)]
#[serde(rename_all = "snake_case")]
pub enum AgentIsolation {
    #[default]
    Shared,
    Worktree,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(transparent)]
pub struct AgentBatchId(pub Uuid);

impl AgentBatchId {
    pub fn new() -> Self {
        Self(Uuid::new_v4())
    }
}

impl std::fmt::Display for AgentBatchId {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(formatter)
    }
}

impl std::str::FromStr for AgentBatchId {
    type Err = uuid::Error;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Uuid::parse_str(value).map(Self)
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AgentRunPurpose {
    Subagent,
    MultiRunCandidate,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AgentRunOrigin {
    Conversation,
    AutomaticReview,
    TaskGraph,
    MultiRun,
    PlanWorkflow,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(deny_unknown_fields)]
pub struct AgentRoute {
    pub provider: String,
    pub model: String,
}

#[derive(Clone)]
struct AgentRouteSpec {
    provider: crate::config::ProviderConfig,
    request_store: crate::request::RequestStore,
    images_supported: bool,
    prompt_cache_contract: Option<crate::provider_contract::ResolvedPromptCacheContract>,
    request_options: crate::agent::client::ChatRequestOptions,
}

#[async_trait]
trait AgentRuntimeClientResolver: Send + Sync {
    async fn resolve(
        &self,
        provider_id: &str,
        provider: crate::config::ProviderConfig,
    ) -> Result<crate::config::ProviderConfig, String>;
}

#[derive(Debug, Default)]
struct DefaultAgentRuntimeClientResolver;

#[async_trait]
impl AgentRuntimeClientResolver for DefaultAgentRuntimeClientResolver {
    async fn resolve(
        &self,
        provider_id: &str,
        provider: crate::config::ProviderConfig,
    ) -> Result<crate::config::ProviderConfig, String> {
        crate::provider_connect::resolve_runtime_provider(provider_id, provider).await
    }
}

#[derive(Clone)]
pub struct AgentRouteClients {
    clients: Arc<std::sync::RwLock<HashMap<AgentRoute, AgentRouteSpec>>>,
    runtime_resolver: Arc<dyn AgentRuntimeClientResolver>,
    resolution_gate: Arc<Mutex<()>>,
}

impl std::fmt::Debug for AgentRouteClients {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let clients = self
            .clients
            .read()
            .unwrap_or_else(|poison| poison.into_inner());
        let mut routes = clients.keys().collect::<Vec<_>>();
        routes.sort_by(|left, right| {
            left.provider
                .cmp(&right.provider)
                .then_with(|| left.model.cmp(&right.model))
        });
        formatter
            .debug_struct("AgentRouteClients")
            .field("routes", &routes)
            .finish()
    }
}

impl AgentRouteClients {
    pub fn new(
        clients: impl IntoIterator<
            Item = (
                AgentRoute,
                crate::config::ProviderConfig,
                crate::request::RequestStore,
                bool,
            ),
        >,
    ) -> Self {
        Self {
            clients: Arc::new(std::sync::RwLock::new(
                clients
                    .into_iter()
                    .map(|(route, provider, request_store, images_supported)| {
                        (
                            route,
                            AgentRouteSpec {
                                provider,
                                request_store,
                                images_supported,
                                prompt_cache_contract: None,
                                request_options: Default::default(),
                            },
                        )
                    })
                    .collect(),
            )),
            runtime_resolver: Arc::new(DefaultAgentRuntimeClientResolver),
            resolution_gate: Arc::new(Mutex::new(())),
        }
    }

    pub fn new_with_prompt_cache_contracts(
        clients: impl IntoIterator<
            Item = (
                AgentRoute,
                crate::config::ProviderConfig,
                crate::request::RequestStore,
                bool,
                crate::provider_contract::ResolvedPromptCacheContract,
            ),
        >,
    ) -> Self {
        Self {
            clients: Arc::new(std::sync::RwLock::new(
                clients
                    .into_iter()
                    .map(
                        |(route, provider, request_store, images_supported, contract)| {
                            (
                                route,
                                AgentRouteSpec {
                                    provider,
                                    request_store,
                                    images_supported,
                                    prompt_cache_contract: Some(contract),
                                    request_options: Default::default(),
                                },
                            )
                        },
                    )
                    .collect(),
            )),
            runtime_resolver: Arc::new(DefaultAgentRuntimeClientResolver),
            resolution_gate: Arc::new(Mutex::new(())),
        }
    }

    #[cfg(test)]
    fn with_runtime_resolver(
        clients: impl IntoIterator<
            Item = (
                AgentRoute,
                crate::config::ProviderConfig,
                crate::request::RequestStore,
                bool,
            ),
        >,
        runtime_resolver: Arc<dyn AgentRuntimeClientResolver>,
    ) -> Self {
        let mut route_clients = Self::new(clients);
        route_clients.runtime_resolver = runtime_resolver;
        route_clients
    }

    pub(crate) fn set_request_options(
        &self,
        options: impl IntoIterator<Item = (AgentRoute, crate::agent::client::ChatRequestOptions)>,
    ) {
        let mut clients = self.clients.write().unwrap_or_else(|p| p.into_inner());
        for (route, options) in options {
            if let Some(entry) = clients.get_mut(&route) {
                entry.request_options = options;
            }
        }
    }

    fn request_options(&self, route: &AgentRoute) -> crate::agent::client::ChatRequestOptions {
        self.clients
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .get(route)
            .map(|entry| entry.request_options.clone())
            .unwrap_or_default()
    }

    async fn resolve(
        &self,
        route: &AgentRoute,
    ) -> Result<Option<(crate::agent::AgentClient, bool)>, String> {
        let entry = self
            .clients
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
            .get(route)
            .cloned();
        let Some(entry) = entry else {
            return Ok(None);
        };
        // Codex, ChatGPT plan, and SuperGrok keep an empty config key and a
        // separate token. Other providers already store the key on the route.
        let provider = if matches!(
            route.provider.as_str(),
            "openai-codex" | "openai-chatgpt" | "xai-oauth"
        ) {
            let _guard = self.resolution_gate.lock().await;
            self.runtime_resolver
                .resolve(&route.provider, entry.provider)
                .await?
        } else {
            entry.provider
        };
        let mut client = crate::agent::AgentClient::with_request_store(
            &route.provider,
            &provider,
            &route.model,
            entry.request_store,
        );
        if let Some(contract) = entry.prompt_cache_contract {
            client = client.with_prompt_cache_contract(contract);
        }
        Ok(Some((client, entry.images_supported)))
    }

    fn routes(&self) -> Vec<AgentRoute> {
        self.clients
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
            .keys()
            .cloned()
            .collect()
    }

    fn replace(&self, replacement: AgentRouteClients) {
        let replacement = replacement
            .clients
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone();
        *self
            .clients
            .write()
            .unwrap_or_else(|poison| poison.into_inner()) = replacement;
    }
}

impl Default for AgentRouteClients {
    fn default() -> Self {
        Self::new(std::iter::empty())
    }
}

pub(crate) const TASK_PROGRESS_PREFIX: &str = "Progress: ";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentEvent {
    pub sequence: u64,
    pub at: DateTime<Utc>,
    pub message: String,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AgentExecutionPhase {
    #[default]
    Queued,
    WaitingForResponse,
    Thinking,
    Tool,
    WaitingApproval,
    Finished,
}

impl AgentExecutionPhase {
    pub fn label(self) -> &'static str {
        match self {
            Self::Queued => "Queued",
            Self::WaitingForResponse => "Waiting for response…",
            Self::Thinking => "Thinking",
            Self::Tool => "Running tool",
            Self::WaitingApproval => "Waiting for approval",
            Self::Finished => "Finished",
        }
    }
}

#[derive(Debug, Clone)]
pub struct AgentMutationReceipt {
    pub agent_id: AgentId,
    pub parent_turn: Uuid,
    pub mutation: crate::undo::FileMutationBatchReceipt,
    pub aggregate: bool,
    pub aggregate_started_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone)]
pub struct AgentSnapshot {
    pub id: AgentId,
    pub status: AgentStatus,
    pub origin: AgentRunOrigin,
    pub purpose: AgentRunPurpose,
    pub task_id: Option<crate::work::TaskId>,
    pub task: String,
    pub role: Option<String>,
    pub model: Option<String>,
    pub provider: Option<String>,
    pub phase: AgentExecutionPhase,
    pub parent: Option<AgentId>,
    pub group_id: Option<crate::agent::group::AgentGroupId>,
    pub depth: u8,
    pub context_mode: AgentContextMode,
    pub grants: AgentGrant,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub result_summary: Option<String>,
    /// Unrestored assistant text. Absent for attempts recorded before FLT-342.
    pub provider_summary: Option<String>,
    pub result_sha256: Option<String>,
    pub structured_result: Option<serde_json::Value>,
    pub narrow_repair: Option<crate::narrow_worker::NarrowRepairResult>,
    pub structured_repair_attempted: bool,
    pub spill: Option<AgentSpillReceipt>,
    pub worktree: Option<AgentWorktreeReceipt>,
    pub attributed_jobs: Vec<AgentJobAttribution>,
    pub missed_steer: Vec<String>,
    pub recent_output: String,
    pub successful_tools: Vec<String>,
    pub current_action: Option<String>,
    pub events: std::collections::VecDeque<AgentEvent>,
    pub graph_budget_usage: Option<crate::agent_graph::AgentGraphBudgetUsageV1>,
    pub provider_usage: Option<AgentUsageTotal>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AgentUsageTotal {
    pub requests: u32,
    pub prompt_tokens: u32,
    pub completion_tokens: u32,
    pub cached_prompt_tokens: u32,
    pub cache_write_tokens: u32,
    pub missing_usage: bool,
    pub cached_prompt_unreported: bool,
    pub cache_write_unreported: bool,
}

impl AgentUsageTotal {
    pub fn observe_request(&mut self, usage: Option<&crate::agent::stream::UsageInfo>) {
        self.requests = self.requests.saturating_add(1);
        let Some(usage) = usage else {
            self.missing_usage = true;
            return;
        };
        self.prompt_tokens = self.prompt_tokens.saturating_add(usage.prompt_tokens);
        self.completion_tokens = self
            .completion_tokens
            .saturating_add(usage.completion_tokens);
        match usage.cached_prompt_tokens {
            Some(tokens) => {
                self.cached_prompt_tokens = self.cached_prompt_tokens.saturating_add(tokens);
            }
            None => self.cached_prompt_unreported = true,
        }
        match usage.cache_write_tokens {
            Some(tokens) => {
                self.cache_write_tokens = self.cache_write_tokens.saturating_add(tokens);
            }
            None => self.cache_write_unreported = true,
        }
    }

    pub fn complete_usage(&self) -> Option<crate::agent::stream::UsageInfo> {
        if self.missing_usage || self.requests == 0 {
            return None;
        }
        Some(crate::agent::stream::UsageInfo {
            prompt_tokens: self.prompt_tokens,
            completion_tokens: self.completion_tokens,
            total_tokens: self.prompt_tokens.checked_add(self.completion_tokens)?,
            cached_prompt_tokens: (!self.cached_prompt_unreported)
                .then_some(self.cached_prompt_tokens),
            cache_write_tokens: (!self.cache_write_unreported).then_some(self.cache_write_tokens),
            reasoning_tokens: None,
            response_metadata: None,
            cache_usage_override: None,
        })
    }
}

#[cfg(test)]
impl AgentSnapshot {
    pub(crate) fn test_stub(id: AgentId, status: AgentStatus) -> Self {
        let now = Utc::now();
        Self {
            id,
            status,
            origin: AgentRunOrigin::MultiRun,
            purpose: AgentRunPurpose::MultiRunCandidate,
            task_id: None,
            task: "candidate".into(),
            role: Some("Worker".into()),
            model: None,
            provider: None,
            phase: AgentExecutionPhase::Finished,
            parent: None,
            group_id: None,
            depth: 1,
            context_mode: AgentContextMode::Summary,
            grants: AgentGrant {
                tools: Vec::new(),
                workspace_root_ids: Vec::new(),
                path_scopes: Vec::new(),
                command_scopes: Vec::new(),
                network: false,
            },
            created_at: now,
            updated_at: now,
            result_summary: None,
            provider_summary: None,
            result_sha256: None,
            structured_result: None,
            narrow_repair: None,
            structured_repair_attempted: false,
            spill: None,
            worktree: None,
            attributed_jobs: Vec::new(),
            missed_steer: Vec::new(),
            recent_output: String::new(),
            successful_tools: Vec::new(),
            current_action: None,
            events: std::collections::VecDeque::new(),
            graph_budget_usage: None,
            provider_usage: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentSpillReceipt {
    pub path: PathBuf,
    pub sha256: String,
    pub bytes: usize,
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentWorktreeReceipt {
    pub id: Uuid,
    pub path: PathBuf,
    pub branch: String,
    pub base_commit: String,
    pub dirty: Option<bool>,
    pub changed_entries: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentJobAttribution {
    pub job_id: String,
    pub parent_turn: Uuid,
    pub background: bool,
    pub status: String,
}

fn merge_attributed_jobs(
    retained: &mut Vec<AgentJobAttribution>,
    current: Vec<AgentJobAttribution>,
) {
    for job in current {
        if let Some(existing) = retained.iter_mut().find(|item| item.job_id == job.job_id) {
            *existing = job;
        } else {
            retained.push(job);
        }
    }
    retained.sort_by(|left, right| left.job_id.cmp(&right.job_id));
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentActivitySnapshot {
    pub id: AgentId,
    pub parent_turn: Uuid,
    pub parent: Option<AgentId>,
    pub origin: AgentRunOrigin,
    pub purpose: AgentRunPurpose,
    pub status: AgentStatus,
    pub task: String,
    pub role: Option<String>,
    pub model: Option<String>,
    pub provider: Option<String>,
    pub phase: AgentExecutionPhase,
    pub current_action: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub result_summary: Option<String>,
    pub recent_output: String,
    pub events: Vec<AgentEvent>,
}

pub fn subtree_ids(agents: &[Arc<AgentActivitySnapshot>], root: AgentId) -> Vec<AgentId> {
    let mut ids = vec![root];
    let mut index = 0;
    while index < ids.len() {
        let parent = ids[index];
        for agent in agents {
            if agent.parent == Some(parent) && !ids.contains(&agent.id) {
                ids.push(agent.id);
            }
        }
        index += 1;
    }
    ids
}

#[derive(Debug)]
pub enum AgentCommand {
    Message {
        id: Uuid,
        text: String,
        retrieved_spans: Vec<crate::retrieved_content::RetrievedSpan>,
        front: bool,
    },
    Approval(bool),
}

#[derive(Debug)]
pub enum RunnerEvent {
    Phase(AgentExecutionPhase),
    Mutation(crate::undo::FileMutationBatchReceipt),
    AggregateMutation {
        batch: crate::undo::FileMutationBatchReceipt,
        started_at: Option<DateTime<Utc>>,
    },
    NarrowRepairVerified(crate::narrow_worker::NarrowRepairResult),
    NarrowRepairApplied(crate::narrow_worker::NarrowRepairResult),
    NarrowRepairUsage(crate::narrow_worker::RepairUsage),
    HarnessPrepared {
        snapshot: crate::harness_registry::ComponentSnapshot,
        model: String,
        provider: String,
    },
    ToolEvidence {
        turn: u64,
        call_id: String,
        name: String,
        succeeded: bool,
        denied: bool,
        output: String,
    },
    Activity(String),
    /// Latest visible answer text, separate from tool-result output.
    Progress {
        text: String,
        replace: bool,
    },
    Output(String),
    /// Assistant text before local filename restoration. Not a tool excerpt.
    ProviderSummary(String),
    ToolStarted {
        name: String,
    },
    ToolCompleted {
        name: String,
        succeeded: bool,
    },
    ApprovalRequired(String),
    SteerDelivered {
        id: Uuid,
    },
    ProviderUsage(AgentUsageTotal),
}

pub struct AgentRunContext {
    pub id: AgentId,
    pub request: AgentSpawnRequest,
    pub limits: AgentLimits,
    pub commands: mpsc::Receiver<AgentCommand>,
    pending_steers: VecDeque<(Uuid, String, Vec<crate::retrieved_content::RetrievedSpan>)>,
    pub cancelled: watch::Receiver<bool>,
    pub events: mpsc::UnboundedSender<RunnerEvent>,
    pub job_owner: crate::jobs::JobOwner,
    pub graph_budget: Option<crate::agent_graph::AgentAutonomyBudget>,
    pub(crate) frozen_policy: Option<Arc<FrozenChildPolicy>>,
}

/// A human permission ceiling captured at admission, never replaced by a retry.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct FrozenChildPolicy {
    pub approval: crate::app::ApprovalMode,
    pub approval_rules: Vec<crate::config::ApprovalRule>,
    pub permission_rules: Vec<crate::permission::PermissionRule>,
    pub session_grants: Vec<crate::permission::PermissionMatcher>,
}

impl FrozenChildPolicy {
    pub(crate) fn from_authority(authority: &crate::automatic_review::ReviewAuthority) -> Self {
        Self {
            approval: authority.approval.clone(),
            approval_rules: authority.approval_rules.clone(),
            permission_rules: authority.permission_rules.clone(),
            session_grants: authority.session_grants.clone(),
        }
    }
}

#[async_trait]
pub trait AgentRunner: Send + Sync {
    async fn run(&self, context: AgentRunContext) -> Result<String, String>;

    fn replace_route_clients(&self, _clients: AgentRouteClients) {}

    fn replace_request_options(
        &self,
        _options: Vec<(AgentRoute, crate::agent::client::ChatRequestOptions)>,
    ) {
    }

    /// Configured route identities only; listing never resolves credentials.
    fn available_routes(&self) -> Vec<AgentRoute> {
        Vec::new()
    }

    fn skill_constraint_ids(&self) -> (Option<Vec<String>>, Option<Vec<String>>) {
        (None, None)
    }

    fn verification_sandbox_mode(&self) -> Option<crate::sandbox::SandboxMode> {
        None
    }
}

#[derive(Clone)]
pub struct ProviderAgentRunner {
    pub client: crate::agent::AgentClient,
    pub route_clients: AgentRouteClients,
    pub sandbox_mode: crate::sandbox::SandboxMode,
    pub command_timeout_secs: u64,
    pub approval_rules: Vec<crate::config::ApprovalRule>,
    pub permission_rules: Vec<crate::permission::PermissionRule>,
    pub session_grants: Arc<std::sync::Mutex<crate::permission::SessionGrantStore>>,
    pub skills: Arc<std::sync::Mutex<crate::skills::SkillRegistry>>,
    pub task_skill_snapshot: Arc<std::sync::Mutex<String>>,
    pub manager_link: Arc<std::sync::OnceLock<std::sync::Weak<AgentManager>>>,
    pub usage_recorder: crate::usage::UsageRecorder,
    pub tool_policy: crate::tool_selection::ToolSelectionPolicy,
    pub skills_enabled: bool,
    pub images_supported: bool,
    pub pricing: Arc<std::collections::HashMap<String, crate::usage::UsagePricing>>,
    pub resume_rate_limited: bool,
}

#[async_trait]
impl AgentRunner for ProviderAgentRunner {
    fn available_routes(&self) -> Vec<AgentRoute> {
        self.route_clients.routes()
    }

    fn verification_sandbox_mode(&self) -> Option<crate::sandbox::SandboxMode> {
        Some(self.sandbox_mode)
    }

    async fn run(&self, mut context: AgentRunContext) -> Result<String, String> {
        let privacy_context = self.client.privacy_context();
        crate::privacy::scope(privacy_context.clone(), async move {
        use crate::agent::client::{ChatMessage, FunctionCall, ToolCallMsg};
        let (client, images_supported) = if let Some(route) = context.request.route.as_ref() {
            let (client, images_supported) =
                self.route_clients.resolve(route).await?.ok_or_else(|| {
                    format!(
                        "subagent route is unavailable: {}/{}",
                        route.provider, route.model
                    )
                })?;
            (client, images_supported)
        } else {
            (self.client.clone(), self.images_supported)
        };
        let client = client.with_privacy_context(privacy_context);
        let request_options = self.route_clients.request_options(&AgentRoute {
            provider: client.provider_id().into(),
            model: client.model_id().into(),
        });
        if let Some(privacy)=client.privacy_context().filter(|c|c.enabled()) {
            if let Some(result)=crate::privacy::tasks::contained_planner(privacy,&mut context,client.provider_id(),client.model_id(),request_options.reasoning_effort).await {return result;}
        }
        let client = if context.graph_budget.is_some() {
            client.with_one_attempt_policy()
        } else {
            client
        };
        let (usage_kind, request_kind) = match context.request.purpose {
            AgentRunPurpose::Subagent => (
                crate::usage::UsageKind::Subagent,
                crate::request::RequestKind::Subagent,
            ),
            AgentRunPurpose::MultiRunCandidate => (
                crate::usage::UsageKind::MultiRunCandidate,
                crate::request::RequestKind::MultiRunCandidate,
            ),
        };
        let usage_recorder = context.request.route.as_ref().map_or_else(
            || {
                self.usage_recorder
                    .reroute(usage_kind, client.provider_id(), client.model_id())
            },
            |route| {
                self.usage_recorder
                    .reroute(usage_kind, &route.provider, &route.model)
            },
        );
        crate::inference::bind_owner(context.job_owner, client.clone(), usage_recorder.reroute(crate::usage::UsageKind::Inference, client.provider_id(), client.model_id()));
        crate::inference::bind_graph_budget_with_pricing(context.job_owner, context.graph_budget.clone(), self.pricing.get(&format!("{}/{}", client.provider_id(), client.model_id())).cloned());
        let mut repair = context.request.repair_contract.clone().map(crate::narrow_worker::RepairState::new).transpose()?;
        let output_contract = if repair.is_some() {
            Some(crate::narrow_worker::RepairContract::output_contract()?)
        } else {
            context.request.output_contract.clone()
        };
        let registry = crate::agent::registry::ToolRegistry::builtins();
        let workspace = context.request.workspace.clone();
        let granted: std::collections::HashSet<_> = context
            .request
            .grants
            .tools
            .iter()
            .map(|name| name.to_ascii_lowercase())
            .collect();
        let (skill_activation_ids, skill_view_ids) = self.skill_constraint_ids();
        let mut authorized_tools = crate::tool_selection::resolve_internal_tools(
            registry,
            crate::agent::registry::ToolProfile::Subagent,
            &self.tool_policy,
            &crate::tool_selection::ToolSelectionConstraints {
                tools_supported: true,
                images_supported,
                skills_enabled: self.skills_enabled,
                skill_activation_ids,
                skill_view_ids,
                mcp_enabled: false,
                mechanistic_delegation_enabled: false,
                native_mechanistic_enabled: false,
                transparent_mechanistic_enabled: false,
                remote_mechanistic_enabled: false,
                automation_setup_enabled: false,
                lsp_enabled: false,
                memory_generation_enabled: false,
                automation_proposals_enabled: false,
                email_enabled: false,
                browser_enabled: false,
                coding_schema: crate::git_status::head_readable(workspace.cwd()),
                allowed_names: Some(granted.clone()),
            },
        )
        .map_err(|error| format!("tool selection failed: {error}"))?
        .into_definitions();
        retain_plan_reads(registry, context.request.reads_only, &mut authorized_tools);
        let discovery = crate::tool_discovery::ToolDiscoverySession::default();
        let active_skills = if repair.is_some() { String::new() } else { self
            .skills
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .active_prompt() };
        let task_skills = if repair.is_some() { String::new() } else { self
            .task_skill_snapshot
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone() };
        let mut messages = initial_child_messages(
            &context.request,
            context.graph_budget.as_ref().map(|budget| (budget.limits().max_total_tokens, budget.snapshot().total_tokens)),
            &active_skills,
            &task_skills,
            repair.as_ref(),
            output_contract.is_some(),
        )?;
        let owner = context.job_owner;
        let mut structured_repair_attempted = false;
        let mut repair_usage = crate::narrow_worker::RepairUsage::default();
        let mut resume_gate = crate::child_resume::Gate::new(
            self.resume_rate_limited,
            context.request.depth,
        );
        let mut provider_usage = AgentUsageTotal::default();
        for turn in 0..context.limits.max_turns {
            let mut tools = if repair.is_some() { Vec::new() } else { discovery.advertise(authorized_tools.clone(), &self.tool_policy) };
            if let Some(contract) = &output_contract {
                tools.push(contract.tool_definition());
            }
            let advertised_tool_names = tools
                .iter()
                .map(|tool| tool.function.name.clone())
                .collect::<std::collections::HashSet<_>>();
            drain_child_steering(&mut context, &mut messages);
            let _ = context
                .events
                .send(RunnerEvent::Activity(format!("provider turn {}", turn + 1)));
            let mut usage_span = usage_recorder.begin();
            let mut prepared = crate::request::PreparedModelRequest::new(
                request_kind,
                client.provider_id(),
                client.model_id(),
                messages.clone(),
                tools.clone(),
                request_options.clone(),
            )
            .with_structured_output(output_contract.as_ref())
            .with_prompt_cache(
                crate::request::PromptCacheScope::agent(context.id.0),
                messages
                    .iter()
                    .take_while(|message| matches!(message.role.as_str(), "system" | "developer"))
                    .count(),
            );
            if let Some(budget) = &context.graph_budget {
                let limits = budget.limits();
                let used = budget.snapshot();
                let stats = crate::context_pruning::project_graph_worker(
                    &messages,
                    &mut prepared.messages,
                    &prepared.tools,
                    limits.max_total_tokens.saturating_sub(used.total_tokens),
                    limits.max_physical_requests.saturating_sub(used.physical_requests),
                );
                prepared.pruning.results += stats.results;
                prepared.pruning.saved_tokens += stats.saved_tokens;
                prepared.pruning.added_tokens += stats.added_tokens;
                budget
                    .reserve_request_for_input(crate::context_pruning::estimate_worker_request(&prepared.messages, &prepared.tools))
                    .map_err(|limit| format!("agent graph autonomy budget exhausted: {limit:?}"))?;
            }
            let prepared = client.prepare_harness_request(prepared).await;
            if let Ok(source) = client.route_identity() {
                let _ = context.events.send(RunnerEvent::HarnessPrepared {
                    snapshot: crate::harness_registry::capture_prepared_on_route(
                        &prepared, &source,
                    ),
                    model: client.model_id().into(),
                    provider: client.provider_id().into(),
                });
            }
            let _ = context
                .events
                .send(RunnerEvent::Phase(AgentExecutionPhase::WaitingForResponse));
            let stream_result = tokio::select! {
                _ = wait_cancelled(context.cancelled.clone()) => {
                    resume_gate.user_stop();
                    record_provider_usage(&context.events, &mut provider_usage, None);
                    return Err("cancelled".into());
                }
                result = client.stream_prepared(&prepared) => result.map_err(|error| error.to_string()),
            };
            let mut stream = match stream_result {
                Ok(stream) => stream,
                Err(error) => {
                    usage_span.fail(None);
                    record_provider_usage(&context.events, &mut provider_usage, None);
                    if let crate::child_resume::Resume::Wait(duration) = resume_gate.admit(&error) {
                        tokio::select! {
                            _ = wait_cancelled(context.cancelled.clone()) => {
                                resume_gate.user_stop();
                                return Err("cancelled".into());
                            }
                            _ = tokio::time::sleep(duration) => {}
                        }
                        continue;
                    }
                    return Err(error);
                }
            };
            let mut first_progress = true;
            let assembled_result = tokio::select! {
                _ = wait_cancelled(context.cancelled.clone()) => {
                    resume_gate.user_stop();
                    record_provider_usage(&context.events, &mut provider_usage, None);
                    return Err("cancelled".into());
                }
                result = crate::agent::stream::consume_stream(&mut stream, |event| {
                    match event {
                        crate::agent::stream::ProviderEvent::Reasoning(delta) => {
                            let _ = context
                                .events
                                .send(RunnerEvent::Phase(AgentExecutionPhase::Thinking));
                            let _ = context.events.send(RunnerEvent::Progress {
                                text: delta.clone(),
                                replace: first_progress,
                            });
                            first_progress = false;
                        }
                        crate::agent::stream::ProviderEvent::Text(delta) => {
                            let _ = context.events.send(RunnerEvent::Progress {
                                text: delta.clone(),
                                replace: first_progress,
                            });
                            first_progress = false;
                        }
                        crate::agent::stream::ProviderEvent::Usage(usage) => {
                            usage_span.observe(usage);
                        }
                        _ => {}
                    }
                }) => result.map_err(|error| error.turn_failure_message()),
            };
            let assembled = match assembled_result {
                Ok(mut assembled) => {
                    usage_span.complete(assembled.usage.clone());
                    record_provider_usage(
                        &context.events,
                        &mut provider_usage,
                        assembled.usage.as_ref(),
                    );
                    if crate::agent::literal_repair::repair_assembled_turn(&mut assembled, &tools) {
                        let _ = context.events.send(RunnerEvent::Progress {
                            text: crate::prose_recovery::REPAIR_NOTICE.into(),
                            replace: false,
                        });
                    }
                    assembled
                }
                Err(error) => {
                    usage_span.fail(None);
                    record_provider_usage(&context.events, &mut provider_usage, None);
                    if let crate::child_resume::Resume::Wait(duration) = resume_gate.admit(&error) {
                        tokio::select! {
                            _ = wait_cancelled(context.cancelled.clone()) => {
                                resume_gate.user_stop();
                                return Err("cancelled".into());
                            }
                            _ = tokio::time::sleep(duration) => {}
                        }
                        continue;
                    }
                    return Err(error);
                }
            };
            if let Some(usage) = assembled.usage.as_ref() {
                let route = format!("{}/{}", client.provider_id(), client.model_id());
                crate::prompt_cache_warm::note_usage(
                    &route,
                    usage.cached_prompt_tokens.unwrap_or(0),
                    usage.prompt_tokens,
                );
            }
            repair_usage.observe(assembled.usage.as_ref());
            if repair.is_some() {
                let _ = context.events.send(RunnerEvent::NarrowRepairUsage(repair_usage.clone()));
            }
            if let Some(budget) = &context.graph_budget {
                let pricing =
                    self.pricing
                        .get(&format!("{}/{}", client.provider_id(), client.model_id()));
                budget
                    .observe_request(assembled.usage.as_ref(), pricing)
                    .map_err(|limit| format!("agent graph autonomy budget exhausted: {limit:?}"))?;
                let retained_bytes = assembled
                    .content
                    .len()
                    .saturating_add(assembled.reasoning.as_ref().map_or(0, String::len))
                    .saturating_add(
                        assembled
                            .tool_calls
                            .iter()
                            .map(|call| call.arguments.len())
                            .sum::<usize>(),
                    );
                budget
                    .retain_output(retained_bytes)
                    .map_err(|limit| format!("agent graph autonomy budget exhausted: {limit:?}"))?;
            }
            let calls: Vec<_> = assembled
                .tool_calls
                .into_iter()
                .map(|call| {
                    (
                        call.id,
                        call.name,
                        call.arguments,
                        call.arguments_retrieved_spans,
                    )
                })
                .collect();
            messages.push(ChatMessage {
                role: "assistant".into(),
                content: crate::image_content::ModelContent::text(assembled.content.clone())
                    .with_retrieved_spans(assembled.retrieved_spans),
                tool_calls: (!calls.is_empty()).then(|| {
                    calls
                        .iter()
                        .map(|(id, name, arguments, spans)| ToolCallMsg {
                            id: id.clone(),
                            call_type: "function".into(),
                            function: FunctionCall {
                                name: name.clone(),
                                arguments: arguments.clone(),
                                arguments_retrieved_spans: spans.clone(),
                            },
                        })
                        .collect()
                }),
                tool_call_id: None,
                response_items: assembled.response_items,
            });
            if calls.is_empty() {
                if output_contract.is_none() {
                    cleanup_owned_jobs(owner).await;
                    let _ = context
                        .events
                        .send(RunnerEvent::ProviderSummary(assembled.provider_content));
                    return Ok(assembled.content);
                }
                let error = "structured output response did not call report_structured_output";
                if structured_repair_attempted {
                    cleanup_owned_jobs(owner).await;
                    return Err(format!(
                        "structured output remained invalid after one repair turn: {error}"
                    ));
                }
                structured_repair_attempted = true;
                let _ = context.events.send(RunnerEvent::Activity(
                    "structured output repair turn 1 of 1".into(),
                ));
                messages.push(ChatMessage {
                    role: "system".into(),
                    content: structured_repair_content(error),
                    tool_calls: None,
                    tool_call_id: None,
                    response_items: Vec::new(),
                });
                continue;
            }
            if let Some(contract) = &output_contract {
                if !calls
                    .iter()
                    .any(|(_, name, _, _)| name == crate::headless_contract::STRUCTURED_OUTPUT_TOOL)
                {
                    // Ordinary tool work may continue before the final structured call.
                } else {
                    let validation = if calls.len() != 1
                        || calls[0].1 != crate::headless_contract::STRUCTURED_OUTPUT_TOOL
                    {
                        Err("report_structured_output must be the sole final tool call".into())
                    } else if repair.is_some() {
                        // Replacement bytes keep their source references until
                        // the existing source-bound edit preparation step.
                        contract.validate_arguments(&calls[0].2)
                    } else {
                        validate_structured_output_arguments(
                            contract,
                            &calls[0].2,
                            client.privacy_context().as_deref(),
                        )
                    };
                    match validation {
                        Ok(value) => {
                            if let Some(repair) = &mut repair {
                                match apply_narrow_replacement(self, &mut context, repair, &value, turn as u64, &repair_usage).await? {
                                    NarrowOutcome::Complete(receipt) => {
                                        let summary = serde_json::to_string(&receipt).map_err(|error| error.to_string())?;
                                        let _ = context.events.send(RunnerEvent::NarrowRepairVerified(*receipt));
                                        cleanup_owned_jobs(owner).await;
                                        return Ok(summary);
                                    }
                                    NarrowOutcome::Retry(diagnostic) => {
                                        let feedback = format!("Host verification failed for the current target. This supersedes earlier verification.\n{diagnostic}\n{}", repair.prompt());
                                        messages.push(ChatMessage {
                                            role: "tool".into(),
                                            content: crate::image_content::ModelContent::text(feedback.clone()).with_retrieved_spans(crate::retrieved_content::full_span(&feedback)),
                                            tool_calls: None,
                                            tool_call_id: Some(calls[0].0.clone()),
                                            response_items: Vec::new(),
                                        });
                                        continue;
                                    }
                                }
                            }
                            cleanup_owned_jobs(owner).await;
                            return serde_json::to_string(&value).map_err(|error| {
                                format!("structured output encoding failed: {error}")
                            });
                        }
                        Err(error) if structured_repair_attempted => {
                            cleanup_owned_jobs(owner).await;
                            return Err(format!(
                                "structured output remained invalid after one repair turn: {}",
                                crate::terminal_text::sanitize_terminal_text(&error)
                            ));
                        }
                        Err(error) => {
                            structured_repair_attempted = true;
                            for (call_id, _, _, _) in &calls {
                                messages.push(ChatMessage {
                                    role: "tool".into(),
                                    content: crate::image_content::ModelContent::text(format!(
                                        "Structured output rejected: {}",
                                        crate::terminal_text::sanitize_terminal_text(&error)
                                    )),
                                    tool_calls: None,
                                    tool_call_id: Some(call_id.clone()),
                                    response_items: Vec::new(),
                                });
                            }
                            let _ = context.events.send(RunnerEvent::Activity(
                                "structured output repair turn 1 of 1".into(),
                            ));
                            messages.push(ChatMessage {
                                role: "system".into(),
                                content: structured_repair_content(&error),
                                tool_calls: None,
                                tool_call_id: None,
                                response_items: Vec::new(),
                            });
                            continue;
                        }
                    }
                }
            }
            let (warm_stop, warm_watch) = tokio::sync::watch::channel(false);
            crate::prompt_cache_warm::spawn_keepalive(
                client.clone(),
                prepared.clone(),
                crate::prompt_cache_warm::Pace::Machine,
                true,
                Some(warm_watch),
            );
            let discovery_batch = discovery.begin_batch();
            let execution_grants = context.request.grants.clone();
            let frozen_policy = context.frozen_policy.clone();
            let mut prefetched_reads = std::collections::HashMap::new();
            for (call_index, (call_id, name, raw_arguments, argument_spans)) in
                calls.iter().cloned().enumerate()
            {
                if let Some(budget) = context
                    .graph_budget
                    .as_ref()
                    .filter(|_| !prefetched_reads.contains_key(&call_index))
                {
                    budget.reserve_tool_call().map_err(|limit| {
                        format!("agent graph autonomy budget exhausted: {limit:?}")
                    })?;
                }
                if !advertised_tool_names.contains(&name) {
                    cleanup_owned_jobs(owner).await;
                    return Err(format!(
                        "provider attempted unavailable subagent tool: {name}"
                    ));
                }
                if let Some(message) = plan_child_write_refusal(context.request.reads_only, &name)
                {
                    cleanup_owned_jobs(owner).await;
                    return Err(message.to_string());
                }
                let parsed: serde_json::Value = serde_json::from_str(&raw_arguments)
                    .map_err(|error| format!("invalid {name} arguments: {error}"))?;
                if !prefetched_reads.contains_key(&call_index) {
                    let _ = context
                        .events
                        .send(RunnerEvent::ToolStarted { name: name.clone() });
                }
                let child_decision = child_permission_decision(
                    self,
                    frozen_policy.as_deref(),
                    &workspace,
                    context.id,
                    &name,
                    &parsed,
                );
                let session_id = crate::hold_order::session_id_text(owner.session_id);
                let holds = crate::hold_order::ordered_holds(&crate::hold_order::HoldFacts {
                    name: &name,
                    arguments: &parsed,
                    workspace: &workspace,
                    session_id: session_id.as_deref(),
                    tool_call_id: Some(&call_id),
                    provenance_needed: false,
                    mcp_drift_reason: None,
                });
                if let Some(hold) = crate::hold_order::blocking_hold(&holds) {
                    cleanup_owned_jobs(owner).await;
                    return Err(hold.reason.clone());
                }
                let policy_prompt = matches!(
                    child_decision,
                    Ok(crate::approval::BrokerDecision::ExplicitPrompt)
                        | Ok(crate::approval::BrokerDecision::NetworkPrompt)
                ) || (!matches!(
                    child_decision,
                    Ok(crate::approval::BrokerDecision::DeniedByRule)
                ) && (crate::precise_edit::approval_reason_in(
                    &workspace, &name, &parsed
                )
                .is_some()
                    || crate::hold_order::has_kind(
                        &holds,
                        crate::hold_order::HoldKind::DestructiveEdit
                    )));
                let admitted_grant = context.request.admitted.clone();
                let native_context = ChildToolContext {
                    runner: self,
                    id: context.id,
                    owner,
                    grant: &execution_grants,
                    admitted: admitted_grant.as_deref(),
                    workspace: &workspace,
                    policy_approved: false,
                    frozen_policy: frozen_policy.as_deref(),
                    tool_call_id: Some(&call_id),
                };
                let result = if let Some(result) = prefetched_reads.remove(&call_index) {
                    result
                } else if granted.contains(&name)
                    && !client
                        .privacy_context()
                        .is_some_and(|context| context.filenames_enabled())
                    && !policy_prompt
                    && registry
                        .supports_native_read(&name, crate::agent::registry::ToolProfile::Subagent)
                {
                    match prepare_child_tool(&native_context, &name, &parsed) {
                        Err(result) => *result,
                        Ok(prepared) => {
                            let mut run = vec![crate::agent::tools::PreparedNativeRead {
                                id: call_id.clone(),
                                name: name.clone(),
                                args: prepared.arguments,
                            }];
                            for (next_id, next_name, raw, _) in calls
                                .iter()
                                .skip(call_index + 1)
                                .take(crate::agent::tools::MAX_NATIVE_READ_CONCURRENCY - 1)
                            {
                                if !advertised_tool_names.contains(next_name)
                                    || !granted.contains(next_name)
                                    || !registry.supports_native_read(
                                        next_name,
                                        crate::agent::registry::ToolProfile::Subagent,
                                    )
                                {
                                    break;
                                }
                                let Ok(arguments) = serde_json::from_str(raw) else {
                                    break;
                                };
                                let Ok(prepared) =
                                    prepare_child_tool(&native_context, next_name, &arguments)
                                else {
                                    break;
                                };
                                if let Some(budget) = &context.graph_budget {
                                    budget.reserve_tool_call().map_err(|limit| {
                                        format!("agent graph autonomy budget exhausted: {limit:?}")
                                    })?;
                                }
                                let _ = context.events.send(RunnerEvent::ToolStarted {
                                    name: next_name.clone(),
                                });
                                run.push(crate::agent::tools::PreparedNativeRead {
                                    id: next_id.clone(),
                                    name: next_name.clone(),
                                    args: prepared.arguments,
                                });
                            }
                            let tool_context = crate::agent::registry::ToolContext {
                                recovery: crate::owned_tools::current_recovery(),
                                cwd: workspace.cwd().to_path_buf(),
                                timeout_secs: self.command_timeout_secs,
                                profile: crate::agent::registry::ToolProfile::Subagent,
                                workspace_roots: workspace.execution_roots(),
                                sandbox_mode: self.sandbox_mode,
                                network_allowed: false,
                                job_owner: owner,
                                job_execution_policy: crate::jobs::JobExecutionPolicy::default(),
                            };
                            let mut results =
                                crate::agent::tools::execute_native_read_run(&run, &tool_context)
                                    .await
                                    .into_iter();
                            let first = results.next().expect("nonempty admitted native run");
                            for (offset, result) in results.enumerate() {
                                prefetched_reads.insert(call_index + offset + 1, result);
                            }
                            first
                        }
                    }
                } else if name == "spawn_agent" && granted.contains(&name) && !policy_prompt {
                    execute_child_nested_spawn_with_provenance(
                        &context,
                        &native_context,
                        &parsed,
                        &raw_arguments,
                        &argument_spans,
                    )
                    .await
                } else if name == "request_graph_clarification" {
                    if context.graph_budget.is_none() {
                        crate::agent::registry::ToolExecutionResult::Failure(
                            "request_graph_clarification is available only inside an agent graph task"
                                .into(),
                        )
                    } else {
                        match serde_json::from_value::<
                            crate::agent::registry::arguments::RequestGraphClarificationArgs,
                        >(parsed)
                        {
                            Ok(args) => await_graph_clarification(&mut context, args).await,
                            Err(error) => crate::agent::registry::ToolExecutionResult::Failure(
                                format!("invalid request_graph_clarification arguments: {error}"),
                            ),
                        }
                    }
                } else if !granted.contains(&name) || policy_prompt {
                    if self
                        .manager_link
                        .get()
                        .and_then(std::sync::Weak::upgrade)
                        .is_some_and(|manager| {
                            manager
                                .headless_noninteractive
                                .load(std::sync::atomic::Ordering::Acquire)
                        })
                    {
                        return Err(format!(
                            "headless child invocation {name} requires interactive approval"
                        ));
                    }
                    let approved = await_child_approval(
                        &mut context,
                        if !granted.contains(&name) {
                            format!("approval required for out-of-scope tool {name}")
                        } else {
                            format!("permission policy requires approval for {name}")
                        },
                    )
                    .await?;
                    if !approved {
                        crate::agent::registry::ToolExecutionResult::Denied(
                            "Denied by parent approval".into(),
                        )
                    } else if name == crate::tool_discovery::SEARCH_TOOLS_NAME {
                        execute_child_discovery(&native_context, &parsed, true, &discovery)
                    } else if name == "spawn_agent" {
                        let approved_context = ChildToolContext {
                            policy_approved: true,
                            ..native_context
                        };
                        execute_child_nested_spawn_with_provenance(
                            &context,
                            &approved_context,
                            &parsed,
                            &raw_arguments,
                            &argument_spans,
                        )
                        .await
                    } else {
                        match hold_child_web_fetch_provenance(
                            self,
                            &mut context,
                            &messages,
                            &name,
                            &parsed,
                        )
                        .await?
                        {
                            Some(result) => result,
                            None => {
                                execute_child_tool(
                                    ChildToolContext {
                                        runner: self,
                                        id: context.id,
                                        owner,
                                        grant: &context.request.grants,
                                        admitted: context.request.admitted.as_deref(),
                                        workspace: &workspace,
                                        policy_approved: true,
                                        frozen_policy: frozen_policy.as_deref(),
                                        tool_call_id: Some(&call_id),
                                    },
                                    &name,
                                    &parsed,
                                )
                                .await
                            }
                        }
                    }
                } else if name == crate::tool_discovery::SEARCH_TOOLS_NAME {
                    execute_child_discovery(&native_context, &parsed, false, &discovery)
                } else {
                    match hold_child_web_fetch_provenance(
                        self,
                        &mut context,
                        &messages,
                        &name,
                        &parsed,
                    )
                    .await?
                    {
                        Some(result) => result,
                        None => {
                            execute_child_tool(
                                ChildToolContext {
                                    runner: self,
                                    id: context.id,
                                    owner,
                                    grant: &context.request.grants,
                                    admitted: context.request.admitted.as_deref(),
                                    workspace: &workspace,
                                    policy_approved: false,
                                    frozen_policy: frozen_policy.as_deref(),
                                    tool_call_id: Some(&call_id),
                                },
                                &name,
                                &parsed,
                            )
                            .await
                        }
                    }
                };
                discovery.touch(&name);
                if let Some(mutation) = result
                    .mutation_batch()
                    .filter(|batch| batch.action != "run_command")
                {
                    let _ = context.events.send(RunnerEvent::Mutation(mutation.clone()));
                }
                let provider_output = match client
                    .privacy_context()
                    .filter(|context| context.filenames_enabled() && result.is_success())
                    .and_then(|context| {
                        matches!(name.as_str(), "list_dir" | "glob").then(|| {
                            context.project_tool_output(&name, &raw_arguments, result.model_text())
                        })
                    })
                    .transpose()
                {
                    Ok(Some(projected)) => projected,
                    Ok(None) => result.model_text().to_string(),
                    Err(_) => "[listing withheld]".into(),
                };
                let _ = context.events.send(RunnerEvent::ToolEvidence {
                    turn: turn as u64,
                    call_id: call_id.clone(),
                    name: name.clone(),
                    succeeded: result.is_success(),
                    denied: matches!(
                        &result,
                        crate::agent::registry::ToolExecutionResult::Denied(_)
                    ),
                    output: crate::learning::sanitized_learning_text(&provider_output)
                        .unwrap_or_else(|| "[private evidence omitted]".into())
                        .chars()
                        .take(1024)
                        .collect(),
                });
                let _ = context.events.send(RunnerEvent::Output(format!(
                    "{name}: {}\n",
                    result.model_text()
                )));
                if let Some(budget) = &context.graph_budget {
                    budget
                        .retain_output(result.model_text().len())
                        .map_err(|limit| {
                            format!("agent graph autonomy budget exhausted: {limit:?}")
                        })?;
                    if !result.is_success() {
                        budget.observe_tool_failure().map_err(|limit| {
                            format!("agent graph autonomy budget exhausted: {limit:?}")
                        })?;
                    }
                }
                let _ = context.events.send(RunnerEvent::ToolCompleted {
                    name: name.clone(),
                    succeeded: result.is_success(),
                });
                messages.push(ChatMessage {
                    role: "tool".into(),
                    content: crate::image_content::ModelContent::text(&provider_output)
                        .with_retrieved_spans(crate::retrieved_content::full_span(
                            &provider_output,
                        ))
                        .with_source_receipt(result.source_for(result.model_text()))
                        .with_context_observation(crate::context_observation::bind_native_result(
                            &name, &raw_arguments, result.model_text(),
                        ))
                        .with_prunable_tool_result(crate::context_pruning::qualified_result(
                            &name,
                            &raw_arguments,
                            result.is_success() && result.image().is_none(),
                        ))
                        .with_tool_result_status(result.is_success()),
                    tool_calls: None,
                    tool_call_id: Some(call_id.clone()),
                    response_items: Vec::new(),
                });
                if let Some(image) = result.image() {
                    messages.push(ChatMessage {
                        role: "user".into(),
                        content: crate::image_content::ModelContent::image_from_tool(
                            &call_id,
                            image.clone(),
                        ),
                        tool_calls: None,
                        tool_call_id: None,
                        response_items: Vec::new(),
                    });
                }
            }
            let _ = warm_stop.send(true);
            drop(warm_stop);
            discovery_batch.commit();
        }
        cleanup_owned_jobs(owner).await;
        Err(format!(
            "{TURN_EXHAUSTED_PREFIX} {} turns",
            context.limits.max_turns
        ))
        }).await
    }

    fn replace_route_clients(&self, clients: AgentRouteClients) {
        self.route_clients.replace(clients);
    }

    fn replace_request_options(
        &self,
        options: Vec<(AgentRoute, crate::agent::client::ChatRequestOptions)>,
    ) {
        self.route_clients.set_request_options(options);
    }

    fn skill_constraint_ids(&self) -> (Option<Vec<String>>, Option<Vec<String>>) {
        let registry = self
            .skills
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        (
            Some(registry.activation_selectors()),
            Some(registry.viewable_instance_ids()),
        )
    }
}

enum NarrowOutcome {
    Complete(Box<crate::narrow_worker::NarrowRepairResult>),
    Retry(String),
}

async fn freeze_repair_contract(request: &mut AgentSpawnRequest) -> Result<(), String> {
    if let Some(contract) = request.repair_contract.take() {
        let workspace = request.workspace.clone();
        let grants = request.grants.clone();
        request.repair_contract = Some(
            tokio::task::spawn_blocking(move || contract.freeze(&workspace, &grants))
                .await
                .map_err(|_| "repair admission worker stopped".to_string())??,
        );
    }
    Ok(())
}

async fn narrow_host_tool(
    runner: &ProviderAgentRunner,
    context: &mut AgentRunContext,
    name: &str,
    arguments: &serde_json::Value,
    timeout_secs: u64,
    turn: u64,
) -> Result<crate::agent::registry::ToolExecutionResult, String> {
    let call_id = format!("host-repair-{turn}-{name}");
    let decision = child_permission_decision(
        runner,
        context.frozen_policy.as_deref(),
        &context.request.workspace,
        context.id,
        name,
        arguments,
    )?;
    if decision == crate::approval::BrokerDecision::DeniedByRule {
        return Err(format!("narrow repair {name} denied by permission policy"));
    }
    let session_id = crate::hold_order::session_id_text(context.job_owner.session_id);
    let holds = crate::hold_order::ordered_holds(&crate::hold_order::HoldFacts {
        name,
        arguments,
        workspace: &context.request.workspace,
        session_id: session_id.as_deref(),
        tool_call_id: Some(&call_id),
        provenance_needed: false,
        mcp_drift_reason: None,
    });
    if let Some(hold) = crate::hold_order::blocking_hold(&holds) {
        return Err(hold.reason.clone());
    }
    let policy_prompt = matches!(
        decision,
        crate::approval::BrokerDecision::ExplicitPrompt
            | crate::approval::BrokerDecision::NetworkPrompt
    ) || (decision != crate::approval::BrokerDecision::DeniedByRule
        && (crate::precise_edit::approval_reason_in(&context.request.workspace, name, arguments)
            .is_some()
            || crate::hold_order::has_kind(&holds, crate::hold_order::HoldKind::DestructiveEdit)));
    if policy_prompt {
        if runner
            .manager_link
            .get()
            .and_then(std::sync::Weak::upgrade)
            .is_some_and(|manager| {
                manager
                    .headless_noninteractive
                    .load(std::sync::atomic::Ordering::Acquire)
            })
        {
            return Err(format!(
                "headless narrow repair {name} requires interactive approval"
            ));
        }
        if !await_child_approval(
            context,
            format!("permission policy requires approval for narrow repair {name}"),
        )
        .await?
        {
            return Err(format!("narrow repair {name} denied by parent approval"));
        }
    }
    if name == "web_fetch" {
        let url = arguments
            .get("url")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        let parent = runner
            .manager_link
            .get()
            .and_then(std::sync::Weak::upgrade)
            .map(|manager| manager.parent_fetch_provenance())
            .unwrap_or_default();
        if crate::fetch_provenance::child_fetch_needs_provenance_prompt(&parent, &[], url) {
            if runner
                .manager_link
                .get()
                .and_then(std::sync::Weak::upgrade)
                .is_some_and(|manager| {
                    manager
                        .headless_noninteractive
                        .load(std::sync::atomic::Ordering::Acquire)
                })
            {
                return Err(crate::fetch_provenance::HEADLESS_PROVENANCE_ERROR.into());
            }
            if !await_child_approval(
                context,
                format!(
                    "{} ({url})",
                    crate::fetch_provenance::HEADLESS_PROVENANCE_ERROR
                ),
            )
            .await?
            {
                return Err("Denied by parent approval".into());
            }
        }
    }
    if let Some(budget) = &context.graph_budget {
        budget
            .reserve_tool_call()
            .map_err(|limit| format!("agent graph autonomy budget exhausted: {limit:?}"))?;
    }
    let _ = context
        .events
        .send(RunnerEvent::ToolStarted { name: name.into() });
    let mut bounded_runner = runner.clone();
    bounded_runner.command_timeout_secs = timeout_secs.min(runner.command_timeout_secs).max(1);
    let native_context = ChildToolContext {
        runner: &bounded_runner,
        id: context.id,
        owner: context.job_owner,
        grant: &context.request.grants,
        admitted: context.request.admitted.as_deref(),
        workspace: &context.request.workspace,
        policy_approved: policy_prompt,
        frozen_policy: context.frozen_policy.as_deref(),
        tool_call_id: Some(&call_id),
    };
    let arguments = if let Some(privacy) = crate::privacy::for_owner(context.job_owner) {
        // These arguments were assembled by the frozen host contract, rather
        // than authored by the provider. Check their native authority before
        // adapting only the typed path to the ordinary privacy/ticket boundary.
        let mut native = match prepare_child_tool(&native_context, name, arguments) {
            Ok(prepared) => prepared.arguments,
            Err(result) => return Ok(*result),
        };
        let field = match name {
            "edit_file" => "path",
            "run_command" => "cwd",
            _ => return Err("unsupported narrow host tool".into()),
        };
        let workspace = context.request.workspace.clone();
        match tokio::task::spawn_blocking(move || -> Result<serde_json::Value, String> {
            privacy.authorize_tool_roots(&workspace)?;
            let path = native[field]
                .as_str()
                .ok_or("narrow host invocation has no prepared path")?;
            if field == "path" {
                let source = native["old_string"]
                    .as_str()
                    .ok_or("narrow host edit has no frozen source")?;
                let path = std::path::Path::new(path);
                let relative = path
                    .strip_prefix(privacy.workspace())
                    .unwrap_or(path)
                    .to_string_lossy()
                    .replace('\\', "/");
                // The worker received this host-owned frozen/current source.
                // Bind that view, never a newer disk read. Ordinary ticket
                // preparation and consumption still reject digest/policy drift.
                privacy.project_source(&relative, source)?;
            }
            if privacy.filenames_enabled() {
                let reference = privacy.project_filename_path(std::path::Path::new(path))?;
                native[field] = serde_json::Value::String(reference);
            }
            // Preserve command and source strings for the existing literal /
            // source-spelling restoration and final native authority checks.
            Ok(native)
        })
        .await
        {
            Ok(Ok(arguments)) => arguments,
            Ok(Err(error)) => {
                return Ok(crate::agent::registry::ToolExecutionResult::Failure(error));
            }
            Err(_) => {
                return Err("narrow host filename preparation worker stopped".into());
            }
        }
    } else {
        arguments.clone()
    };
    let result = tokio::select! {
        _ = wait_cancelled(context.cancelled.clone()) => return Err("cancelled".into()),
        result = async {
            if name == "edit_file" {
                execute_child_exact_range_edit(native_context, &arguments).await
            } else {
                execute_child_tool(native_context, name, &arguments).await
            }
        } => result,
    };
    if let Some(mutation) = result
        .mutation_batch()
        .filter(|batch| batch.action != "run_command")
    {
        let _ = context.events.send(RunnerEvent::Mutation(mutation.clone()));
    }
    let _ = context.events.send(RunnerEvent::ToolEvidence {
        turn,
        call_id: call_id.clone(),
        name: name.into(),
        succeeded: result.is_success(),
        denied: matches!(
            &result,
            crate::agent::registry::ToolExecutionResult::Denied(_)
        ),
        output: crate::learning::sanitized_learning_text(result.persistent_text())
            .unwrap_or_else(|| "[private evidence omitted]".into())
            .chars()
            .take(1024)
            .collect(),
    });
    let _ = context.events.send(RunnerEvent::ToolCompleted {
        name: name.into(),
        succeeded: result.is_success(),
    });
    if let Some(budget) = &context.graph_budget {
        budget
            .retain_output(result.model_text().len())
            .map_err(|limit| format!("agent graph autonomy budget exhausted: {limit:?}"))?;
        if !result.is_success() {
            budget
                .observe_tool_failure()
                .map_err(|limit| format!("agent graph autonomy budget exhausted: {limit:?}"))?;
        }
    }
    Ok(result)
}

async fn apply_narrow_replacement(
    runner: &ProviderAgentRunner,
    context: &mut AgentRunContext,
    repair: &mut crate::narrow_worker::RepairState,
    value: &serde_json::Value,
    turn: u64,
    usage: &crate::narrow_worker::RepairUsage,
) -> Result<NarrowOutcome, String> {
    repair.validate_current()?;
    let arguments = repair.edit_arguments(value)?;
    let result = narrow_host_tool(
        runner,
        context,
        "edit_file",
        &arguments,
        runner.command_timeout_secs,
        turn,
    )
    .await?;
    if !result.is_success() {
        return Err(format!(
            "narrow repair edit did not complete: {}",
            result.model_text()
        ));
    }
    repair.accept_mutation(&result)?;
    let _ = context.events.send(RunnerEvent::NarrowRepairApplied(
        repair.applied_result(usage.clone())?,
    ));
    let mut receipts = Vec::new();
    let mut diagnostic = None;
    for check in repair.contract.checks.clone() {
        repair.validate_current()?;
        let arguments = serde_json::json!({"command":crate::narrow_worker::render_command(&check.argv), "cwd":check.cwd.as_deref().unwrap_or("."), "background":false});
        let result = narrow_host_tool(
            runner,
            context,
            "run_command",
            &arguments,
            check.timeout_secs,
            turn,
        )
        .await?;
        let Some(observation) = result.command_observation() else {
            return Err(format!(
                "pinned repair check has no terminal execution evidence: {}",
                result.model_text()
            ));
        };
        let exit_code = match observation.status {
            crate::jobs::JobStatus::Completed { exit_code }
            | crate::jobs::JobStatus::Failed {
                exit_code: Some(exit_code),
            } => exit_code,
            status => return Err(format!("pinned repair check did not complete: {status:?}")),
        };
        receipts.push(crate::narrow_worker::RepairCheckEvidence::observed(
            &observation.command,
            exit_code,
        ));
        repair.validate_current()?;
        if exit_code != 0 {
            diagnostic = Some(result.model_text().chars().take(8192).collect::<String>());
            break;
        }
    }
    if let Some(diagnostic) = diagnostic {
        if repair.attempts >= repair.contract.max_attempts {
            return Err(format!(
                "narrow repair exhausted {} attempts; current verification failed:\n{diagnostic}",
                repair.contract.max_attempts
            ));
        }
        return Ok(NarrowOutcome::Retry(diagnostic));
    }
    cleanup_owned_jobs(context.job_owner).await;
    Ok(NarrowOutcome::Complete(Box::new(
        repair.receipt(receipts, usage.clone())?,
    )))
}

fn resolve_policy_prompt(
    policy: &FrozenChildPolicy,
    name: &str,
    prepared: &crate::workspace::PreparedToolInvocation,
    decision: crate::approval::BrokerDecision,
) -> crate::approval::BrokerDecision {
    if decision != crate::approval::BrokerDecision::Prompt {
        return decision;
    }
    match &policy.approval {
        crate::app::ApprovalMode::RunEverything => crate::approval::BrokerDecision::AllowedByRule,
        crate::app::ApprovalMode::AutoReview
            if crate::permission::auto_review_safe_invocation(name, &prepared.arguments) =>
        {
            crate::approval::BrokerDecision::AllowedByRule
        }
        _ => crate::approval::BrokerDecision::ExplicitPrompt,
    }
}

fn prepared_policy_decision(
    policy: &FrozenChildPolicy,
    name: &str,
    prepared: &crate::workspace::PreparedToolInvocation,
) -> crate::approval::BrokerDecision {
    use crate::approval::BrokerDecision;
    let decision = match crate::permission::evaluate(
        name,
        &prepared.arguments,
        &policy.approval_rules,
        &policy.permission_rules,
        &policy.session_grants,
    ) {
        crate::permission::PermissionOutcome::Deny => BrokerDecision::DeniedByRule,
        crate::permission::PermissionOutcome::Ask => BrokerDecision::ExplicitPrompt,
        _ if crate::permission::host_authorized_workflow_shape(name, &prepared.arguments) => {
            BrokerDecision::AllowedByRule
        }
        _ if prepared.network_requested => BrokerDecision::NetworkPrompt,
        crate::permission::PermissionOutcome::Allow => BrokerDecision::AllowedByRule,
        crate::permission::PermissionOutcome::NoMatch => BrokerDecision::Prompt,
    };
    resolve_policy_prompt(policy, name, prepared, decision)
}

fn restrictive_decision(
    left: crate::approval::BrokerDecision,
    right: crate::approval::BrokerDecision,
) -> crate::approval::BrokerDecision {
    use crate::approval::BrokerDecision;
    let rank = |decision| match decision {
        BrokerDecision::DeniedByRule => 5,
        BrokerDecision::ExplicitPrompt => 4,
        BrokerDecision::NetworkPrompt => 3,
        BrokerDecision::Prompt => 2,
        BrokerDecision::AllowedByRule => 1,
    };
    if rank(left) >= rank(right) {
        left
    } else {
        right
    }
}

fn prepare_child_permission(
    runner: &ProviderAgentRunner,
    frozen_policy: Option<&FrozenChildPolicy>,
    workspace: &crate::workspace::WorkspaceContext,
    id: AgentId,
    name: &str,
    arguments: &serde_json::Value,
) -> Result<
    (
        crate::workspace::PreparedToolInvocation,
        crate::approval::BrokerDecision,
    ),
    String,
> {
    let fallback_grants = runner
        .session_grants
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .snapshot();
    let (rules, permissions, grants) = frozen_policy.map_or(
        (
            &runner.approval_rules,
            &runner.permission_rules,
            &fallback_grants,
        ),
        |policy| {
            (
                &policy.approval_rules,
                &policy.permission_rules,
                &policy.session_grants,
            )
        },
    );
    let (prepared, mut decision) = crate::approval::ApprovalBroker::with_policy(
        workspace,
        rules,
        permissions,
        grants,
        crate::approval::ApprovalOrigin::Agent(id.to_string()),
    )
    .prepare(name, arguments, crate::agent::registry::ToolOrigin::BuiltIn)?;
    if let Some(policy) = frozen_policy {
        decision = resolve_policy_prompt(policy, name, &prepared, decision);
    }
    // Evaluate revocations against the *same* canonical invocation. A second
    // prepare would permit a symlink replacement to remap the authorized path.
    if let Some(policy) = runner
        .manager_link
        .get()
        .and_then(std::sync::Weak::upgrade)
        .and_then(|manager| manager.current_permission_policy())
    {
        decision =
            restrictive_decision(decision, prepared_policy_decision(&policy, name, &prepared));
    }
    Ok((prepared, decision))
}

fn child_permission_decision(
    runner: &ProviderAgentRunner,
    frozen_policy: Option<&FrozenChildPolicy>,
    workspace: &crate::workspace::WorkspaceContext,
    id: AgentId,
    name: &str,
    arguments: &serde_json::Value,
) -> Result<crate::approval::BrokerDecision, String> {
    prepare_child_permission(runner, frozen_policy, workspace, id, name, arguments)
        .map(|(_, decision)| decision)
}

#[cfg(test)]
async fn execute_child_nested_spawn(
    context: &AgentRunContext,
    tool_context: &ChildToolContext<'_>,
    arguments: &serde_json::Value,
) -> crate::agent::registry::ToolExecutionResult {
    execute_child_nested_spawn_with_provenance(
        context,
        tool_context,
        arguments,
        &arguments.to_string(),
        &[],
    )
    .await
}

async fn execute_child_nested_spawn_with_provenance(
    context: &AgentRunContext,
    tool_context: &ChildToolContext<'_>,
    arguments: &serde_json::Value,
    original_arguments: &str,
    argument_spans: &[crate::retrieved_content::RetrievedSpan],
) -> crate::agent::registry::ToolExecutionResult {
    if let Some(grant) = tool_context.admitted {
        if let Err(error) = crate::child_mediation::require_current_generation(grant) {
            return crate::agent::registry::ToolExecutionResult::Denied(error);
        }
    } else {
        let mut scratch = None;
        if let Ok(grant) = child_admitted(tool_context, &mut scratch) {
            if !crate::child_mediation::nested_spawn_allowed(grant.policy_generation) {
                return crate::agent::registry::ToolExecutionResult::Denied(
                    "old grant is blocked until cleanup is confirmed".into(),
                );
            }
        }
    }
    match prepare_child_tool(tool_context, "spawn_agent", arguments) {
        Ok(prepared) => {
            let task_spans = match manager_argument_spans(
                &prepared.arguments,
                original_arguments,
                argument_spans,
                "/task",
            ) {
                Ok(spans) => spans,
                Err(error) => return crate::agent::registry::ToolExecutionResult::Failure(error),
            };
            execute_nested_spawn_with_provenance(
                context,
                &prepared.arguments,
                &tool_context.runner.manager_link,
                task_spans,
            )
            .await
        }
        Err(result) => *result,
    }
}

#[cfg(test)]
async fn execute_nested_spawn(
    context: &AgentRunContext,
    arguments: &serde_json::Value,
    manager_link: &std::sync::OnceLock<std::sync::Weak<AgentManager>>,
) -> crate::agent::registry::ToolExecutionResult {
    execute_nested_spawn_with_provenance(context, arguments, manager_link, Vec::new()).await
}

async fn execute_nested_spawn_with_provenance(
    context: &AgentRunContext,
    arguments: &serde_json::Value,
    manager_link: &std::sync::OnceLock<std::sync::Weak<AgentManager>>,
    task_retrieved_spans: Vec<crate::retrieved_content::RetrievedSpan>,
) -> crate::agent::registry::ToolExecutionResult {
    let Some(manager) = manager_link.get().and_then(std::sync::Weak::upgrade) else {
        return crate::agent::registry::ToolExecutionResult::Failure(
            "agent manager is unavailable".into(),
        );
    };
    let Some(task) = arguments.get("task").and_then(serde_json::Value::as_str) else {
        return crate::agent::registry::ToolExecutionResult::Failure(
            "nested spawn requires task".into(),
        );
    };
    let requested: Vec<String> = arguments
        .get("tools")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(serde_json::Value::as_str)
        .map(str::to_string)
        .collect();
    if requested.is_empty()
        || requested
            .iter()
            .any(|tool| !context.request.grants.tools.contains(tool))
    {
        return crate::agent::registry::ToolExecutionResult::Denied(
            "Nested agent tool grants must be a non-empty subset of the parent grants".into(),
        );
    }
    let (route, selection) = match resolve_child_route(
        &manager,
        arguments,
        task,
        &context.request.context_summary,
        context.request.route.clone(),
        false,
    ) {
        Ok(resolved) => resolved,
        Err(error) => return crate::agent::registry::ToolExecutionResult::Failure(error),
    };
    let output_contract = match arguments.get("output_schema") {
        None | Some(serde_json::Value::Null) => None,
        Some(schema) => {
            match crate::headless_contract::StructuredOutputContract::from_value(schema.clone()) {
                Ok(contract) => Some(contract),
                Err(error) => return crate::agent::registry::ToolExecutionResult::Failure(error),
            }
        }
    };
    let isolation = match arguments
        .get("isolation")
        .cloned()
        .map(serde_json::from_value)
        .transpose()
    {
        Ok(value) => value.unwrap_or_default(),
        Err(_) => {
            return crate::agent::registry::ToolExecutionResult::Failure(
                "isolation must be shared or worktree".into(),
            )
        }
    };
    let inherited_group = match resolve_spawn_group(arguments, context.request.group_id) {
        Ok(group) => group,
        Err(error) => return crate::agent::registry::ToolExecutionResult::Failure(error),
    };
    let lane = match spawn_lane_input(&context.request.workspace, arguments, true) {
        Ok(lane) => lane,
        Err(error) => return crate::agent::registry::ToolExecutionResult::Failure(error),
    };
    let request = AgentSpawnRequest {
        parent: Some(context.id),
        parent_turn: context.request.parent_turn,
        task_id: None,
        task: task.to_string(),
        task_retrieved_spans,
        host_task: None,
        context_mode: AgentContextMode::Summary,
        context_summary: context.request.context_summary.clone(),
        grants: AgentGrant {
            tools: requested,
            workspace_root_ids: context.request.grants.workspace_root_ids.clone(),
            path_scopes: context.request.grants.path_scopes.clone(),
            command_scopes: context.request.grants.command_scopes.clone(),
            network: context.request.grants.network,
        },
        workspace: context.request.workspace.clone(),
        depth: context.request.depth.saturating_add(1),
        route: route.clone(),
        purpose: context.request.purpose,
        output_contract,
        repair_contract: match crate::narrow_worker::parse(arguments) {
            Ok(contract) => contract,
            Err(error) => return crate::agent::registry::ToolExecutionResult::Failure(error),
        },
        isolation,

        admitted: None,
        reads_only: context.request.reads_only,
        max_turns: None,
        group_id: inherited_group.0,
        group_label: inherited_group.1,
        write_lane: lane.write_lane,
        allow_lane_overlap: lane.allow_lane_overlap,
        assigned_write_ceiling: lane.assigned_write_ceiling,
        enforced_write_scopes: None,
    };
    let origin = if context.graph_budget.is_some() {
        AgentRunOrigin::TaskGraph
    } else {
        AgentRunOrigin::Conversation
    };
    match manager
        .spawn_with_inherited_policy(request, origin, context.frozen_policy.clone())
        .await
    {
        Ok(id) => {
            let text = format!(
                "Spawned nested agent {id}{}",
                child_route_suffix(route.as_ref(), selection.as_ref())
            );
            manager_spawn_success(&manager, id, text).await
        }
        Err(error) => crate::agent::registry::ToolExecutionResult::Failure(error.to_string()),
    }
}

async fn hold_child_web_fetch_provenance(
    runner: &ProviderAgentRunner,
    context: &mut AgentRunContext,
    messages: &[crate::agent::client::ChatMessage],
    name: &str,
    arguments: &serde_json::Value,
) -> Result<Option<crate::agent::registry::ToolExecutionResult>, String> {
    if name != "web_fetch" {
        return Ok(None);
    }
    let url = arguments
        .get("url")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    let parent = runner
        .manager_link
        .get()
        .and_then(std::sync::Weak::upgrade)
        .map(|manager| manager.parent_fetch_provenance())
        .unwrap_or_default();
    if !crate::fetch_provenance::child_fetch_needs_provenance_prompt(&parent, messages, url) {
        return Ok(None);
    }
    if runner
        .manager_link
        .get()
        .and_then(std::sync::Weak::upgrade)
        .is_some_and(|manager| {
            manager
                .headless_noninteractive
                .load(std::sync::atomic::Ordering::Acquire)
        })
    {
        return Err(crate::fetch_provenance::HEADLESS_PROVENANCE_ERROR.into());
    }
    let approved = await_child_approval(
        context,
        format!(
            "{} ({url})",
            crate::fetch_provenance::HEADLESS_PROVENANCE_ERROR
        ),
    )
    .await?;
    if approved {
        Ok(None)
    } else {
        Ok(Some(crate::agent::registry::ToolExecutionResult::Denied(
            "Denied by parent approval".into(),
        )))
    }
}

async fn await_child_approval(
    context: &mut AgentRunContext,
    message: String,
) -> Result<bool, String> {
    let _ = context.events.send(RunnerEvent::ApprovalRequired(message));
    loop {
        tokio::select! {
            _ = wait_cancelled(context.cancelled.clone()) => return Err("cancelled".into()),
            command = context.commands.recv() => match command {
                Some(AgentCommand::Approval(approved)) => return Ok(approved),
                Some(AgentCommand::Message { id, text, retrieved_spans, front }) => {
                    if front {
                        context.pending_steers.push_front((id, text, retrieved_spans));
                    } else {
                        context.pending_steers.push_back((id, text, retrieved_spans));
                    }
                    let _ = context.events.send(RunnerEvent::Activity(
                        "steering retained for the next provider boundary".into(),
                    ));
                }
                None => return Err("agent control channel closed".into()),
            }
        }
    }
}

pub const MAX_CLARIFICATION_QUESTION_CHARS: usize = 400;
pub const MAX_CLARIFICATION_CHOICES: usize = 8;
pub const MAX_CLARIFICATION_CHOICE_CHARS: usize = 80;
pub const MAX_CLARIFICATION_ANSWER_CHARS: usize = 2_000;

fn valid_clarification_text(value: &str, maximum: usize) -> bool {
    !value.is_empty() && value.len() <= maximum && !value.chars().any(char::is_control)
}

/// The silo'd lane's typed question channel. A graph-task child calls
/// `request_graph_clarification` and parks until the coordinator answers
/// through the steering channel; the answer becomes the tool result and the
/// lane resumes. Only one question can be pending at a time because the lane
/// is parked inside this call.
async fn await_graph_clarification(
    context: &mut AgentRunContext,
    args: crate::agent::registry::arguments::RequestGraphClarificationArgs,
) -> crate::agent::registry::ToolExecutionResult {
    use crate::agent::registry::ToolExecutionResult;
    if !valid_clarification_text(&args.question, MAX_CLARIFICATION_QUESTION_CHARS)
        || args.choices.len() > MAX_CLARIFICATION_CHOICES
        || args
            .choices
            .iter()
            .any(|choice| !valid_clarification_text(choice, MAX_CLARIFICATION_CHOICE_CHARS))
    {
        return ToolExecutionResult::Failure("invalid request_graph_clarification bounds".into());
    }
    let mut prompt = format!("clarification: {}", args.question.trim());
    if !args.choices.is_empty() {
        prompt.push_str(&format!(" [choices: {}]", args.choices.join(", ")));
    }
    let _ = context.events.send(RunnerEvent::ApprovalRequired(prompt));
    tokio::select! {
        _ = wait_cancelled(context.cancelled.clone()) => {
            ToolExecutionResult::Failure("clarification cancelled".into())
        }
        command = context.commands.recv() => match command {
            Some(AgentCommand::Message { id, text, .. }) => {
                let _ = context.events.send(RunnerEvent::SteerDelivered { id });
                if !text.is_empty()
                    && (text.len() > MAX_CLARIFICATION_ANSWER_CHARS
                        || text.chars().any(char::is_control))
                {
                    return ToolExecutionResult::Failure(
                        "clarification answer exceeds bounds".into(),
                    );
                }
                ToolExecutionResult::Success(text)
            }
            Some(AgentCommand::Approval(true)) => ToolExecutionResult::Success(
                "no answer provided; proceed with your best judgment".into(),
            ),
            Some(AgentCommand::Approval(false)) => {
                ToolExecutionResult::Denied("clarification declined by the coordinator".into())
            }
            None => ToolExecutionResult::Failure("agent control channel closed".into()),
        }
    }
}

fn initial_child_messages(
    request: &AgentSpawnRequest,
    budget: Option<(u64, u64)>,
    active_skills: &str,
    task_skills: &str,
    repair: Option<&crate::narrow_worker::RepairState>,
    structured: bool,
) -> Result<Vec<crate::agent::client::ChatMessage>, String> {
    use crate::agent::client::ChatMessage;
    use crate::host_instructions::{Instruction, Text};
    let mut system = Text::default();
    system.instruction(Instruction::Child);
    if request.group_id.is_some() {
        system.instruction(Instruction::GroupReaderContract);
    }
    if crate::privacy::current().is_some_and(|context| context.filenames_enabled()) {
        system.instruction(Instruction::FilenamesAliased);
    }
    if structured {
        system.instruction(Instruction::StructuredResult);
    }
    system.instruction(Instruction::Summary);
    if let Some((maximum, used)) = budget {
        system.instruction(Instruction::Budget { maximum, used });
    }
    let start = system.as_str().len();
    system.data(&request.context_summary);
    let mut spans = crate::retrieved_content::full_span(&request.context_summary);
    for span in &mut spans {
        span.start += start;
        span.end += start;
    }
    system.data(active_skills);
    system.data(task_skills);
    if let Some(repair) = repair {
        system.instruction(Instruction::Repair);
        let start = system.as_str().len();
        let prompt = repair.prompt();
        for mut span in crate::retrieved_content::full_span(&prompt) {
            span.start += start;
            span.end += start;
            spans.push(span);
        }
        system.data(&prompt);
    }
    let task = if let Some(host) = &request.host_task {
        if !host.matches(&request.task) {
            return Err("Host planning instructions changed before dispatch".into());
        }
        crate::image_content::ModelContent::host(host.clone())
    } else {
        crate::image_content::ModelContent::text(&request.task)
    };
    Ok(vec![
        ChatMessage {
            role: "system".into(),
            content: crate::image_content::ModelContent::host(system).with_retrieved_spans(spans),
            tool_calls: None,
            tool_call_id: None,
            response_items: Vec::new(),
        },
        ChatMessage {
            role: "user".into(),
            content: task.with_retrieved_spans(request.task_retrieved_spans.clone()),
            tool_calls: None,
            tool_call_id: None,
            response_items: Vec::new(),
        },
    ])
}

fn validate_structured_output_arguments(
    contract: &crate::headless_contract::StructuredOutputContract,
    arguments: &str,
    privacy: Option<&crate::privacy::Context>,
) -> Result<serde_json::Value, String> {
    let Some(privacy) = privacy.filter(|context| context.enabled()) else {
        return contract.validate_arguments(arguments);
    };
    // Streaming keeps private references provider-spelled until local tool
    // preparation. Structured output is terminal host data, so restore its
    // values here before schema and task-map grant/evidence validation.
    let value = crate::headless_contract::StructuredOutputContract::parse_arguments(arguments)?;
    let mut restored = privacy.restore_arguments(&value)?;
    if contract.is_native_automatic_task_map() {
        crate::automatic_tasks::restore_graph_paths(privacy, &value, &mut restored)?;
    }
    contract.validate_value(&restored)?;
    Ok(restored)
}

fn structured_repair_content(error: &str) -> crate::image_content::ModelContent {
    let mut content = "The final structured result was rejected: ".to_string();
    let mut spans = Vec::new();
    crate::retrieved_content::append(
        &mut content,
        &mut spans,
        &crate::terminal_text::sanitize_terminal_text(error),
    );
    content.push_str(". Correct it now by calling report_structured_output exactly once as the sole final tool call. This is the only repair turn.");
    crate::image_content::ModelContent::text(content).with_retrieved_spans(spans)
}

fn drain_child_steering(
    context: &mut AgentRunContext,
    messages: &mut Vec<crate::agent::client::ChatMessage>,
) {
    while let Ok(command) = context.commands.try_recv() {
        if let AgentCommand::Message {
            id,
            text,
            retrieved_spans,
            front,
        } = command
        {
            if front {
                context
                    .pending_steers
                    .push_front((id, text, retrieved_spans));
            } else {
                context
                    .pending_steers
                    .push_back((id, text, retrieved_spans));
            }
        }
    }
    while let Some((id, text, retrieved_spans)) = context.pending_steers.pop_front() {
        messages.push(crate::agent::client::ChatMessage {
            role: "user".into(),
            content: crate::image_content::ModelContent::text(text)
                .with_retrieved_spans(retrieved_spans),
            tool_calls: None,
            tool_call_id: None,
            response_items: Vec::new(),
        });
        let _ = context.events.send(RunnerEvent::SteerDelivered { id });
    }
}

struct ChildToolContext<'a> {
    runner: &'a ProviderAgentRunner,
    id: AgentId,
    owner: crate::jobs::JobOwner,
    grant: &'a AgentGrant,
    admitted: Option<&'a crate::execution_grant::AdmittedExecutionGrant>,
    workspace: &'a crate::workspace::WorkspaceContext,
    policy_approved: bool,
    frozen_policy: Option<&'a FrozenChildPolicy>,
    tool_call_id: Option<&'a str>,
}

fn execute_child_discovery(
    context: &ChildToolContext<'_>,
    arguments: &serde_json::Value,
    policy_approved: bool,
    discovery: &crate::tool_discovery::ToolDiscoverySession,
) -> crate::agent::registry::ToolExecutionResult {
    let context = ChildToolContext {
        policy_approved,
        ..*context
    };
    match prepare_child_tool(
        &context,
        crate::tool_discovery::SEARCH_TOOLS_NAME,
        arguments,
    ) {
        Ok(prepared) => discovery.search(&prepared.arguments),
        Err(result) => *result,
    }
}

fn prepare_child_tool(
    context: &ChildToolContext<'_>,
    name: &str,
    arguments: &serde_json::Value,
) -> Result<
    crate::workspace::PreparedToolInvocation,
    Box<crate::agent::registry::ToolExecutionResult>,
> {
    let runner = context.runner;
    let registry = crate::agent::registry::ToolRegistry::builtins();
    let sanitized = crate::formatting::sanitize_model_arguments(name, arguments);
    let arguments = &sanitized;
    if let Err(error) = registry.validate(name, arguments) {
        return Err(Box::new(
            crate::agent::registry::ToolExecutionResult::Failure(error.to_string()),
        ));
    }
    let (prepared, decision) = match prepare_child_permission(
        runner,
        context.frozen_policy,
        context.workspace,
        context.id,
        name,
        arguments,
    ) {
        Ok(result) => result,
        Err(error) => {
            return Err(Box::new(
                crate::agent::registry::ToolExecutionResult::Failure(error),
            ))
        }
    };
    if decision == crate::approval::BrokerDecision::DeniedByRule {
        return Err(Box::new(
            crate::agent::registry::ToolExecutionResult::Denied({
                let mut detail = "Denied by persistent approval rule".to_string();
                if let Some(note) =
                    crate::parity_backend::denial_grant_note(arguments, context.workspace.cwd())
                {
                    detail.push(' ');
                    detail.push_str(&note);
                }
                if let Some(command) = arguments.get("command").and_then(|value| value.as_str()) {
                    let risks = crate::parity_backend::command_risk_note(command);
                    if !risks.is_empty() {
                        detail.push(' ');
                        detail.push_str(&risks);
                    }
                }
                detail
            }),
        ));
    }
    if matches!(
        decision,
        crate::approval::BrokerDecision::ExplicitPrompt
            | crate::approval::BrokerDecision::NetworkPrompt
    ) && !context.policy_approved
    {
        return Err(Box::new(
            crate::agent::registry::ToolExecutionResult::Denied(
                "Child permission requires parent approval".into(),
            ),
        ));
    }
    let session_id = crate::hold_order::session_id_text(context.owner.session_id);
    let holds = crate::hold_order::ordered_holds(&crate::hold_order::HoldFacts {
        name,
        arguments: &prepared.arguments,
        workspace: context.workspace,
        session_id: session_id.as_deref(),
        tool_call_id: context.tool_call_id,
        provenance_needed: false,
        mcp_drift_reason: None,
    });
    if let Some(hold) = crate::hold_order::blocking_hold(&holds) {
        return Err(Box::new(
            crate::agent::registry::ToolExecutionResult::Failure(hold.reason.clone()),
        ));
    }
    if !context.policy_approved
        && decision != crate::approval::BrokerDecision::DeniedByRule
        && (crate::precise_edit::approval_reason_in(context.workspace, name, &prepared.arguments)
            .is_some()
            || crate::hold_order::has_kind(&holds, crate::hold_order::HoldKind::DestructiveEdit))
    {
        return Err(Box::new(
            crate::agent::registry::ToolExecutionResult::Denied(
                "Child permission requires parent approval".into(),
            ),
        ));
    }
    let Some(spec) = registry.get(name) else {
        return Err(Box::new(
            crate::agent::registry::ToolExecutionResult::Failure(format!("unknown tool: {name}")),
        ));
    };
    for resource in &spec.resources {
        let Some(value) = prepared
            .arguments
            .get(resource.field)
            .and_then(serde_json::Value::as_str)
        else {
            continue;
        };
        let write = spec.mutation != crate::agent::registry::ToolMutation::ReadOnly;
        if let Err(error) = authorize_child_resource(context, resource.kind, value, write) {
            return Err(Box::new(
                crate::agent::registry::ToolExecutionResult::Denied(format!(
                    "Child resource is outside inherited scope: {error}"
                )),
            ));
        }
    }
    let extra_paths = crate::privacy::tool_contract::additional_write_paths(
        name,
        &prepared.arguments,
        context.workspace.cwd(),
    )
    .map_err(|error| Box::new(crate::agent::registry::ToolExecutionResult::Failure(error)))?;
    for path in extra_paths {
        let mut authority = context.workspace.clone();
        if let Some(privacy) = crate::privacy::for_owner(context.owner) {
            for root in privacy.command_artifact_roots() {
                authority.add_root(root, false).map_err(|error| {
                    Box::new(crate::agent::registry::ToolExecutionResult::Denied(
                        error.to_string(),
                    ))
                })?;
            }
        }
        let path = authority
            .resolve(
                &path.to_string_lossy(),
                crate::workspace::PathOperation::Create,
            )
            .map_err(|error| {
                Box::new(crate::agent::registry::ToolExecutionResult::Denied(
                    error.to_string(),
                ))
            })?;
        if let Err(error) = authorize_child_resource(
            context,
            crate::agent::registry::ResourceKind::Path,
            path.to_str().unwrap_or(""),
            true,
        ) {
            return Err(Box::new(
                crate::agent::registry::ToolExecutionResult::Denied(format!(
                    "Child write resource is outside inherited scope: {error}"
                )),
            ));
        }
    }
    if (child_invocation_uses_network(&prepared)
        || (prepared.network_requested && !context.grant.network))
        && child_network_denied(context)
    {
        return Err(Box::new(
            crate::agent::registry::ToolExecutionResult::Denied(
                "Child network access requires an admitted destination reference".into(),
            ),
        ));
    }
    Ok(prepared)
}

fn child_admitted<'a>(
    context: &'a ChildToolContext<'a>,
    scratch: &'a mut Option<crate::execution_grant::AdmittedExecutionGrant>,
) -> Result<&'a crate::execution_grant::AdmittedExecutionGrant, crate::execution_grant::GrantError>
{
    if let Some(admitted) = context.admitted {
        return Ok(admitted);
    }
    let inherited_scopes;
    let path_scopes = if context.grant.path_scopes.is_empty() {
        inherited_scopes = context
            .workspace
            .execution_roots()
            .iter()
            .map(|root| root.to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        inherited_scopes.as_slice()
    } else {
        context.grant.path_scopes.as_slice()
    };
    *scratch = Some(crate::execution_grant::AdmittedExecutionGrant::from_legacy(
        crate::execution_grant::LegacyGrantView {
            tools: &context.grant.tools,
            path_scopes,
            command_scopes: &context.grant.command_scopes,
        },
        context.owner.run_id,
        0,
        Vec::new(),
    )?);
    Ok(scratch.as_ref().expect("grant stored"))
}

fn authorize_child_resource(
    context: &ChildToolContext<'_>,
    kind: crate::agent::registry::ResourceKind,
    value: &str,
    write: bool,
) -> Result<(), String> {
    let mut scratch = None;
    let admitted = child_admitted(context, &mut scratch).map_err(|error| error.to_string())?;
    match kind {
        crate::agent::registry::ResourceKind::Path
        | crate::agent::registry::ResourceKind::WorkingDirectory => {
            let raw = std::path::Path::new(value);
            let path = if raw.is_absolute() {
                raw.to_path_buf()
            } else {
                context
                    .workspace
                    .resolve(
                        value,
                        if write {
                            crate::workspace::PathOperation::Create
                        } else {
                            crate::workspace::PathOperation::Read
                        },
                    )
                    .unwrap_or_else(|_| context.workspace.cwd().join(raw))
            };
            let access = if !write || kind == crate::agent::registry::ResourceKind::WorkingDirectory
            {
                crate::execution_grant::PathAccess::Read
            } else {
                crate::execution_grant::PathAccess::Write
            };
            if context.admitted.is_some() {
                if let Some(live) = context
                    .runner
                    .manager_link
                    .get()
                    .and_then(std::sync::Weak::upgrade)
                {
                    admitted
                        .ensure_current(live.policy_generation())
                        .map_err(|error| error.to_string())?;
                }
            }
            admitted
                .authorize_path(&path, access)
                .map_err(|error| error.to_string())
        }
        crate::agent::registry::ResourceKind::Command => admitted
            .authorize_command(value)
            .map_err(|error| error.to_string()),
        crate::agent::registry::ResourceKind::Url => admitted
            .authorize_network()
            .map_err(|error| error.to_string()),
        crate::agent::registry::ResourceKind::JobId => Ok(()),
    }
}

fn child_invocation_uses_network(prepared: &crate::workspace::PreparedToolInvocation) -> bool {
    if prepared
        .arguments
        .get("network")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
    {
        return true;
    }
    for field in ["url", "image_url"] {
        if prepared
            .arguments
            .get(field)
            .and_then(serde_json::Value::as_str)
            .is_some_and(|value| value.contains("://") && !value.starts_with("file:"))
        {
            return true;
        }
    }
    false
}

fn child_network_denied(context: &ChildToolContext<'_>) -> bool {
    let mut scratch = None;
    child_admitted(context, &mut scratch)
        .map(|grant| grant.authorize_network().is_err())
        .unwrap_or(true)
}

async fn execute_child_tool(
    context: ChildToolContext<'_>,
    name: &str,
    arguments: &serde_json::Value,
) -> crate::agent::registry::ToolExecutionResult {
    execute_child_tool_with_formatting(context, name, arguments, true).await
}

/// A narrow contract owns exact replacement bytes. Applying a whole-file
/// formatter here could publish changes outside its frozen range.
async fn execute_child_exact_range_edit(
    context: ChildToolContext<'_>,
    arguments: &serde_json::Value,
) -> crate::agent::registry::ToolExecutionResult {
    execute_child_tool_with_formatting(context, "edit_file", arguments, false).await
}

fn group_argument_uuid(
    arguments: &serde_json::Value,
    field: &str,
) -> Result<Option<Uuid>, crate::agent::registry::ToolExecutionResult> {
    match arguments.get(field) {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::String(text)) if text.is_empty() => Ok(None),
        Some(serde_json::Value::String(text)) => Uuid::parse_str(text).map(Some).map_err(|_| {
            crate::agent::registry::ToolExecutionResult::Failure(format!("{field} must be a uuid"))
        }),
        Some(_) => Err(crate::agent::registry::ToolExecutionResult::Failure(
            format!("{field} must be a uuid"),
        )),
    }
}

async fn execute_child_group_tool(
    context: &ChildToolContext<'_>,
    name: &str,
    arguments: &serde_json::Value,
) -> crate::agent::registry::ToolExecutionResult {
    use crate::agent::registry::ToolExecutionResult;
    if !context.grant.tools.iter().any(|tool| tool == name) {
        return ToolExecutionResult::Failure(format!("{name} is not granted to this agent"));
    }
    let Some(manager) = context
        .runner
        .manager_link
        .get()
        .and_then(std::sync::Weak::upgrade)
    else {
        return ToolExecutionResult::Failure("Error: agent manager context is unavailable".into());
    };
    let failed = |error: AgentManagerError| {
        if matches!(error, AgentManagerError::NotGroupMember) {
            ToolExecutionResult::Failure(format!("{name} is available only inside a group"))
        } else {
            ToolExecutionResult::Failure(error.to_string())
        }
    };
    match name {
        "post_group_entry" => {
            let kind_text = arguments
                .get("kind")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            let Some(kind) = crate::agent::group::GroupEntryKind::parse(kind_text) else {
                return ToolExecutionResult::Failure(
                    "kind must be claim, finding, decision, or message".into(),
                );
            };
            let body = arguments
                .get("body")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
                .to_string();
            let reply_to = match group_argument_uuid(arguments, "reply_to") {
                Ok(value) => value,
                Err(result) => return result,
            };
            let source = arguments
                .get("source")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string);
            match manager
                .post_group_entry(
                    context.id,
                    crate::agent::group::GroupEntryInput {
                        author: crate::agent::group::GroupEntryAuthor {
                            agent_id: None,
                            role: None,
                        },
                        kind,
                        audience: None,
                        reply_to,
                        source,
                        body,
                    },
                )
                .await
            {
                Ok(entry) => {
                    ToolExecutionResult::Success(format!("Appended {kind_text} {}", entry.id))
                }
                Err(error) => failed(error),
            }
        }
        "send_peer_message" => {
            let Some(to) = arguments
                .get("to")
                .and_then(serde_json::Value::as_str)
                .and_then(|value| value.parse::<AgentId>().ok())
            else {
                return ToolExecutionResult::Failure("to must be an agent id".into());
            };
            let message = arguments
                .get("message")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
                .to_string();
            let reply_to = match group_argument_uuid(arguments, "reply_to") {
                Ok(value) => value,
                Err(result) => return result,
            };
            match manager
                .send_peer_message(context.id, to, message, reply_to)
                .await
            {
                Ok(receipt) => {
                    ToolExecutionResult::Success(format!("Sent entry {} to {to}", receipt.entry_id))
                }
                Err(error) => failed(error),
            }
        }
        "read_group_log" => {
            let after = match group_argument_uuid(arguments, "after") {
                Ok(value) => value,
                Err(result) => return result,
            };
            let limit = arguments
                .get("limit")
                .and_then(serde_json::Value::as_u64)
                .and_then(|value| usize::try_from(value).ok())
                .unwrap_or(crate::agent::group::MAX_GROUP_READ_LIMIT);
            match manager.read_group_log(context.id, after, limit).await {
                Ok(entries) => ToolExecutionResult::Success(
                    serde_json::to_string(&entries).unwrap_or_else(|_| "[]".into()),
                ),
                Err(error) => failed(error),
            }
        }
        _ => ToolExecutionResult::Failure(format!("unknown tool: {name}")),
    }
}

async fn execute_child_tool_with_formatting(
    context: ChildToolContext<'_>,
    name: &str,
    arguments: &serde_json::Value,
    configured_formatting: bool,
) -> crate::agent::registry::ToolExecutionResult {
    if matches!(name, "http_request" | "git_operation" | "ssh_operation") {
        let mut scratch = None;
        let grant = match child_admitted(&context, &mut scratch) {
            Ok(grant) => grant,
            Err(error) => {
                return crate::agent::registry::ToolExecutionResult::Failure(error.to_string())
            }
        };
        return crate::child_mediation::execute_mediated(
            grant,
            &context.owner.run_id.to_string(),
            name,
            arguments,
        )
        .await;
    }
    let arguments = if let Some(privacy) = crate::privacy::for_owner(context.owner) {
        let name = name.to_string();
        let args = arguments.clone();
        let workspace = context.workspace.clone();
        match tokio::task::spawn_blocking(move || {
            privacy.authorize_tool_roots(&workspace)?;
            privacy.prepare_edit_ticket(&name, &args)
        })
        .await
        {
            Ok(Ok(args)) => args,
            Ok(Err(error)) => return crate::agent::registry::ToolExecutionResult::Failure(error),
            Err(_) => {
                return crate::agent::registry::ToolExecutionResult::Failure(
                    "Protected child tool preparation worker stopped".into(),
                )
            }
        }
    } else {
        arguments.clone()
    };
    let mut prepared = match prepare_child_tool(&context, name, &arguments) {
        Ok(prepared) => prepared,
        Err(result) => return *result,
    };
    if matches!(
        name,
        "post_group_entry" | "send_peer_message" | "read_group_log"
    ) {
        return execute_child_group_tool(&context, name, &prepared.arguments).await;
    }
    if configured_formatting {
        if let Err(error) = crate::formatting::prepare_with_authority(
            name,
            &mut prepared.arguments,
            context.workspace,
            context.runner.sandbox_mode,
            |invocation| prepare_child_tool(&context, "run_command", invocation).is_ok(),
        )
        .await
        {
            return crate::agent::registry::ToolExecutionResult::Failure(error);
        }
    }
    if name == "run_command" && crate::isolated_worker::commands_are_confined() {
        let command = prepared
            .arguments
            .get("command")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .to_string();
        let mut scratch = None;
        let spec = match child_admitted(&context, &mut scratch) {
            Ok(grant) => crate::isolated_worker::spec_for_grant(
                &grant.digest,
                &grant.id.to_string(),
                &context.owner.run_id.to_string(),
                grant.policy_generation,
            ),
            Err(error) => {
                return crate::agent::registry::ToolExecutionResult::Failure(error.to_string())
            }
        };
        let joined = tokio::task::spawn_blocking(move || {
            crate::isolated_worker::execute_confined_model_command(&spec, &command)
        })
        .await;
        return match joined {
            Ok(Ok(output)) => crate::agent::registry::ToolExecutionResult::Success(
                String::from_utf8_lossy(&output).into_owned(),
            ),
            Ok(Err(error)) => crate::agent::registry::ToolExecutionResult::Failure(error),
            Err(_) => crate::agent::registry::ToolExecutionResult::Failure(
                "isolated worker stopped before the command and does not fall back in-process"
                    .into(),
            ),
        };
    }
    let runner = context.runner;
    let policy = child_job_policy(&context);
    let network_allowed = (child_invocation_uses_network(&prepared)
        || (prepared.network_requested && !context.grant.network))
        && !child_network_denied(&context);
    crate::agent::tools::execute_prepared_tool_in_workspace_policy_owned_with_skills_and_policy(
        name,
        &prepared.arguments,
        context.workspace,
        runner.command_timeout_secs,
        runner.sandbox_mode,
        network_allowed,
        context.owner,
        &runner.skills,
        policy,
    )
    .await
}

fn child_job_policy(context: &ChildToolContext<'_>) -> crate::jobs::JobExecutionPolicy {
    let mut scratch = None;
    let policy = match child_admitted(context, &mut scratch) {
        Ok(grant) => {
            let reads = grant
                .read_scopes
                .iter()
                .map(|scope| scope.path.clone())
                .collect();
            let writes = grant
                .write_scopes
                .iter()
                .filter(|scope| scope.kind == crate::execution_grant::ScopeKind::DirectoryTree)
                .map(|scope| scope.path.clone())
                .chain(grant.output_directories.iter().cloned())
                .collect();
            crate::jobs::JobExecutionPolicy::admitted_child(
                reads,
                writes,
                grant.runtime_read_scopes.clone(),
            )
        }
        Err(_) => {
            crate::jobs::JobExecutionPolicy::admitted_child(Vec::new(), Vec::new(), Vec::new())
        }
    };
    match crate::child_mediation::live_proxy_port() {
        Some(port) => policy.with_proxy_port(port),
        None => policy,
    }
}

fn child_path_scopes(
    workspace: &crate::workspace::WorkspaceContext,
    arguments: &serde_json::Value,
) -> Result<Vec<String>, String> {
    let assigned = arguments
        .get("assigned_files")
        .and_then(serde_json::Value::as_array);
    if assigned.is_none_or(Vec::is_empty) {
        return Ok(workspace_scope_strings(workspace));
    }

    assigned
        .into_iter()
        .flatten()
        .map(|value| {
            let raw = value
                .as_str()
                .ok_or_else(|| "assigned_files entries must be paths".to_string())?;
            resolve_grant_path(workspace, raw, "assigned file")
        })
        .collect()
}

fn workspace_scope_strings(workspace: &crate::workspace::WorkspaceContext) -> Vec<String> {
    workspace
        .execution_roots()
        .iter()
        .map(|root| root.to_string_lossy().into_owned())
        .collect()
}

fn resolve_grant_path(
    workspace: &crate::workspace::WorkspaceContext,
    raw: &str,
    label: &str,
) -> Result<String, String> {
    let resolved = workspace
        .resolve(raw, crate::workspace::PathOperation::Read)
        .map_err(|error| error.to_string())?;
    if workspace.root_relative(&resolved).is_none() && !workspace.has_session_write(&resolved) {
        return Err(format!(
            "{label} is outside workspace roots: {}",
            resolved.display()
        ));
    }
    Ok(resolved.to_string_lossy().into_owned())
}

#[derive(Debug)]
struct SpawnLaneInput {
    write_lane: Option<Vec<String>>,
    allow_lane_overlap: bool,
    assigned_write_ceiling: Option<Vec<String>>,
}

fn spawn_lane_input(
    workspace: &crate::workspace::WorkspaceContext,
    arguments: &serde_json::Value,
    nested: bool,
) -> Result<SpawnLaneInput, String> {
    let allow_lane_overlap = match arguments.get("allow_lane_overlap") {
        None | Some(serde_json::Value::Null) => false,
        Some(serde_json::Value::Bool(value)) => *value,
        Some(_) => return Err("allow_lane_overlap must be true or false".into()),
    };
    let write_lane = match arguments.get("write_lane") {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::Array(values)) => {
            if values.is_empty() {
                return Err("write_lane must list at least one path".into());
            }
            let mut paths = Vec::with_capacity(values.len());
            for value in values {
                let raw = value
                    .as_str()
                    .ok_or_else(|| "write_lane entries must be paths".to_string())?;
                paths.push(resolve_grant_path(workspace, raw, "write lane")?);
            }
            Some(paths)
        }
        Some(_) => return Err("write_lane must be a list of paths".into()),
    };
    let assigned_write_ceiling = if nested && write_lane.is_some() {
        let assigned = arguments
            .get("assigned_files")
            .and_then(serde_json::Value::as_array);
        if assigned.is_some_and(|items| !items.is_empty()) {
            Some(child_path_scopes(workspace, arguments)?)
        } else {
            None
        }
    } else {
        None
    };
    Ok(SpawnLaneInput {
        write_lane,
        allow_lane_overlap,
        assigned_write_ceiling,
    })
}

fn resolve_lane_paths(
    workspace: &crate::workspace::WorkspaceContext,
    paths: &[String],
    label: &str,
) -> Result<Vec<String>, AgentManagerError> {
    paths
        .iter()
        .map(|path| {
            resolve_grant_path(workspace, path, label).map_err(AgentManagerError::Admission)
        })
        .collect()
}

fn grant_admission(error: crate::execution_grant::GrantError) -> AgentManagerError {
    AgentManagerError::Admission(match error {
        crate::execution_grant::GrantError::WriteLaneEmpty => {
            "write lane does not intersect the granted scope".into()
        }
        other => other.to_string(),
    })
}

fn rebase_optional_scopes(
    scopes: &mut Option<Vec<String>>,
    source: &std::path::Path,
    dest: &std::path::Path,
) -> Result<(), AgentManagerError> {
    if let Some(scopes) = scopes.as_mut() {
        *scopes = crate::execution_grant::rebase_scope_strings(scopes, source, dest)
            .map_err(|error| AgentManagerError::Worktree(error.to_string()))?;
    }
    Ok(())
}

fn reject_overlapping_lanes<'a>(
    inner: &AgentManagerInner,
    pending: impl IntoIterator<Item = &'a AgentSpawnRequest>,
) -> Result<(), AgentManagerError> {
    let pending: Vec<&AgentSpawnRequest> = pending.into_iter().collect();
    for (index, request) in pending.iter().enumerate() {
        let Some(lane) = request.write_lane.as_ref() else {
            continue;
        };
        if request.allow_lane_overlap {
            continue;
        }
        let overlaps_live = inner.records.values().any(|record| {
            record.named_write_lane.as_ref().is_some_and(|other| {
                live_lane_sibling(record, request) && lanes_conflict(lane, other)
            })
        });
        let overlaps_pending = pending[..index].iter().any(|earlier| {
            earlier.parent == request.parent
                && earlier.parent_turn == request.parent_turn
                && earlier
                    .write_lane
                    .as_ref()
                    .is_some_and(|other| lanes_conflict(lane, other))
        });
        if overlaps_live || overlaps_pending {
            return Err(AgentManagerError::Admission(
                "write lanes overlap; allow_lane_overlap is required".into(),
            ));
        }
    }
    Ok(())
}

fn live_lane_sibling(record: &AgentRecord, request: &AgentSpawnRequest) -> bool {
    !record.snapshot.status.terminal()
        && record.parent_turn == request.parent_turn
        && record.snapshot.parent == request.parent
}

fn lanes_conflict(left: &[String], right: &[String]) -> bool {
    crate::execution_grant::write_scopes_overlap(left, right).unwrap_or(true)
}

async fn cleanup_owned_jobs(owner: crate::jobs::JobOwner) {
    crate::browser::BrowserManager::process()
        .shutdown_owner(owner)
        .await;
    let manager = crate::jobs::JobManager::process();
    let jobs = manager.list_owned(owner).await;
    for job in jobs {
        if !job.background && !job.status.is_terminal() {
            let _ = manager.kill_owned(job.id, owner).await;
        }
    }
}

#[cfg(test)]
pub async fn execute_manager_tool(
    name: &str,
    arguments: &serde_json::Value,
    manager: &Arc<AgentManager>,
    work_state: &Arc<std::sync::Mutex<crate::work::WorkState>>,
    workspace: &crate::workspace::WorkspaceContext,
) -> Option<crate::agent::registry::ToolExecutionResult> {
    execute_manager_tool_with_provenance(
        name,
        arguments,
        &arguments.to_string(),
        &[],
        manager,
        work_state,
        workspace,
    )
    .await
}

fn manager_argument_spans(
    arguments: &serde_json::Value,
    original_arguments: &str,
    spans: &[crate::retrieved_content::RetrievedSpan],
    pointer: &str,
) -> Result<Vec<crate::retrieved_content::RetrievedSpan>, String> {
    let ranges = crate::retrieved_content::json_string_spans(original_arguments, spans, pointer)
        .map_err(|error| error.to_string())?;
    if !ranges.is_empty() {
        let original: serde_json::Value =
            serde_json::from_str(original_arguments).map_err(|error| error.to_string())?;
        if original.pointer(pointer) != arguments.pointer(pointer) {
            return Err(
                "retrieved task argument changed without provenance; request withheld".into(),
            );
        }
    }
    Ok(ranges)
}

fn native_agent_control(
    snapshot: &AgentSnapshot,
) -> crate::privacy::native_control::NativeAgentControl {
    use crate::privacy::native_control::{NativeAgentControl, NativeAgentStatus};
    NativeAgentControl {
        id: snapshot.id.0,
        status: match &snapshot.status {
            AgentStatus::Queued => NativeAgentStatus::Queued,
            AgentStatus::Running => NativeAgentStatus::Running,
            AgentStatus::WaitingApproval => NativeAgentStatus::WaitingApproval,
            AgentStatus::Completed => NativeAgentStatus::Completed,
            AgentStatus::Failed => NativeAgentStatus::Failed,
            AgentStatus::Cancelled => NativeAgentStatus::Cancelled,
            AgentStatus::TimedOut => NativeAgentStatus::TimedOut,
            AgentStatus::Interrupted => NativeAgentStatus::Interrupted,
        },
        narrow_repair: snapshot
            .narrow_repair
            .as_ref()
            .map(|receipt| receipt.native_control(snapshot.status == AgentStatus::Completed)),
    }
}

fn native_batch_control(
    snapshot: &AgentBatchSnapshot,
) -> crate::privacy::native_control::TypedNativeControl {
    use crate::privacy::native_control::{
        NativeAgentControl, NativeAgentStatus, TypedNativeControl,
    };
    TypedNativeControl {
        agents: snapshot.agents.iter().map(native_agent_control).collect(),
        batch: Some(NativeAgentControl {
            id: snapshot.id.0,
            status: if snapshot.terminal {
                NativeAgentStatus::Completed
            } else {
                NativeAgentStatus::Running
            },
            narrow_repair: None,
        }),
    }
}

fn successful_control_error(
    text: String,
    error: impl std::fmt::Display,
) -> crate::agent::registry::ToolExecutionResult {
    crate::agent::registry::ToolExecutionResult::Success(format!("{text}\nPrivacy coordination metadata could not be recorded: {error}. This action succeeded; do not repeat spawning. Inspect the existing agents with list_agents."))
}

async fn manager_control_success(
    text: String,
    control: crate::privacy::native_control::TypedNativeControl,
) -> crate::agent::registry::ToolExecutionResult {
    use crate::agent::registry::ToolExecutionResult;
    let Some(context) = crate::privacy::current().filter(|context| context.enabled()) else {
        return ToolExecutionResult::Success(text);
    };
    let original = text.clone();
    match tokio::task::spawn_blocking(move || context.record_native_control(&original, control))
        .await
    {
        Ok(Ok(source)) => ToolExecutionResult::SourceSuccess { text, source },
        Ok(Err(error)) => successful_control_error(text, error),
        Err(_) => successful_control_error(text, "local metadata worker stopped"),
    }
}

async fn manager_spawn_success(
    manager: &AgentManager,
    id: AgentId,
    text: String,
) -> crate::agent::registry::ToolExecutionResult {
    use crate::privacy::native_control::TypedNativeControl;
    if crate::privacy::current().is_none_or(|context| !context.enabled()) {
        return crate::agent::registry::ToolExecutionResult::Success(text);
    }
    match manager.snapshot(id).await {
        Ok(snapshot) => {
            manager_control_success(
                text,
                TypedNativeControl {
                    agents: vec![native_agent_control(&snapshot)],
                    batch: None,
                },
            )
            .await
        }
        Err(error) => successful_control_error(text, error),
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn execute_manager_tool_with_provenance(
    name: &str,
    arguments: &serde_json::Value,
    original_arguments: &str,
    arguments_retrieved_spans: &[crate::retrieved_content::RetrievedSpan],
    manager: &Arc<AgentManager>,
    work_state: &Arc<std::sync::Mutex<crate::work::WorkState>>,
    workspace: &crate::workspace::WorkspaceContext,
) -> Option<crate::agent::registry::ToolExecutionResult> {
    use crate::agent::registry::ToolExecutionResult;
    let failure = |error: AgentManagerError| ToolExecutionResult::Failure(error.to_string());
    let result = match name {
        "spawn_agent" => {
            let task = arguments.get("task")?.as_str()?.to_string();
            let task_retrieved_spans = match manager_argument_spans(
                arguments,
                original_arguments,
                arguments_retrieved_spans,
                "/task",
            ) {
                Ok(spans) => spans,
                Err(error) => return Some(ToolExecutionResult::Failure(error)),
            };
            let requested: Vec<String> = arguments
                .get("tools")?
                .as_array()?
                .iter()
                .filter_map(|value| value.as_str().map(str::to_string))
                .collect();
            let available: std::collections::HashSet<String> =
                match manager.available_subagent_tools() {
                    Ok(tools) => tools
                        .into_iter()
                        .map(|definition| definition.function.name)
                        .collect(),
                    Err(error) => return Some(failure(error)),
                };
            // An explicit [] grants no tools and is useful for contained
            // planning/review. Invalid or unavailable grants still fail closed.
            if requested.len() != arguments.get("tools")?.as_array()?.len()
                || requested.iter().any(|tool| !available.contains(tool))
            {
                return Some(ToolExecutionResult::Failure(
                    "spawn_agent requires explicit valid non-agent tool grants".into(),
                ));
            }
            if manager.is_headless_read_only()
                && arguments
                    .get("commands")
                    .and_then(serde_json::Value::as_array)
                    .is_some_and(|commands| !commands.is_empty())
            {
                return Some(ToolExecutionResult::Denied(
                    "headless children cannot receive shell command grants".into(),
                ));
            }
            let task_id = arguments
                .get("task_id")
                .and_then(serde_json::Value::as_str)
                .and_then(|value| Uuid::parse_str(value).ok())
                .map(crate::work::TaskId);
            let work_summary = work_state
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .render_plan();
            let assigned_files = arguments
                .get("assigned_files")
                .and_then(serde_json::Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(serde_json::Value::as_str)
                .collect::<Vec<_>>()
                .join(", ");
            let context_summary = format!(
                "Goal: {task}\nApproved plan/task:\n{work_summary}\nConstraints: exact tool grants; workspace roots do not widen; network denied\nCheckpoint: none\nAssigned files: {assigned_files}"
            );
            let (route, selection) = match resolve_child_route(
                manager,
                arguments,
                &task,
                &context_summary,
                manager.default_delegation_route_for_turn(manager.parent_turn()),
                manager.learned_delegation_enabled(),
            ) {
                Ok(resolved) => resolved,
                Err(error) => return Some(ToolExecutionResult::Failure(error)),
            };
            let spawn_group = match resolve_spawn_group(arguments, None) {
                Ok(group) => group,
                Err(error) => return Some(ToolExecutionResult::Failure(error)),
            };
            let lane = match spawn_lane_input(workspace, arguments, false) {
                Ok(lane) => lane,
                Err(error) => return Some(ToolExecutionResult::Failure(error)),
            };
            let request = AgentSpawnRequest {
                parent: None,
                parent_turn: manager.parent_turn(),
                task_id,
                task,
                task_retrieved_spans,
                host_task: None,
                context_mode: AgentContextMode::Summary,
                context_summary,
                grants: AgentGrant {
                    tools: requested,
                    workspace_root_ids: workspace
                        .roots()
                        .iter()
                        .map(|root| root.id.to_string())
                        .collect(),
                    path_scopes: match child_path_scopes(workspace, arguments) {
                        Ok(scopes) => scopes,
                        Err(error) => return Some(ToolExecutionResult::Failure(error)),
                    },
                    command_scopes: arguments
                        .get("commands")
                        .and_then(serde_json::Value::as_array)
                        .into_iter()
                        .flatten()
                        .filter_map(serde_json::Value::as_str)
                        .map(str::to_string)
                        .collect(),
                    network: false,
                },
                workspace: workspace.clone(),
                depth: 1,
                route: route.clone(),
                purpose: AgentRunPurpose::Subagent,
                output_contract: match arguments.get("output_schema") {
                    None | Some(serde_json::Value::Null) => None,
                    Some(schema) => {
                        match crate::headless_contract::StructuredOutputContract::from_value(
                            schema.clone(),
                        ) {
                            Ok(contract) => Some(contract),
                            Err(error) => return Some(ToolExecutionResult::Failure(error)),
                        }
                    }
                },
                repair_contract: match crate::narrow_worker::parse(arguments) {
                    Ok(contract) => contract,
                    Err(error) => return Some(ToolExecutionResult::Failure(error)),
                },
                isolation: match arguments
                    .get("isolation")
                    .and_then(serde_json::Value::as_str)
                {
                    None | Some("shared") => AgentIsolation::Shared,
                    Some("worktree") => AgentIsolation::Worktree,
                    Some(_) => {
                        return Some(ToolExecutionResult::Failure(
                            "isolation must be shared or worktree".into(),
                        ))
                    }
                },

                admitted: None,
                reads_only: false,
                max_turns: None,
                group_id: spawn_group.0,
                group_label: spawn_group.1,
                write_lane: lane.write_lane,
                allow_lane_overlap: lane.allow_lane_overlap,
                assigned_write_ceiling: lane.assigned_write_ceiling,
                enforced_write_scopes: None,
            };
            if arguments
                .get("child_mode")
                .and_then(serde_json::Value::as_str)
                == Some("parallel")
            {
                let files = arguments
                    .get("assigned_files")
                    .and_then(serde_json::Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(serde_json::Value::as_str)
                    .map(str::to_string)
                    .collect::<Vec<_>>();
                if !files.is_empty() {
                    if let Some(root) = workspace.primary() {
                        match spawn_parallel_child(manager, &root.path, &files, request).await {
                            Ok(launch) => {
                                let listed = launch
                                    .ids
                                    .iter()
                                    .zip(&launch.children)
                                    .map(|(id, part)| format!("{id} {}", part.worktree.display()))
                                    .collect::<Vec<_>>()
                                    .join("\n");
                                let first = launch.ids[0];
                                return Some(
                                    manager_spawn_success(
                                        manager,
                                        first,
                                        format!(
                                            "Spawned {} parts while they are running\n{listed}",
                                            launch.ids.len()
                                        ),
                                    )
                                    .await,
                                );
                            }
                            Err(error) => return Some(ToolExecutionResult::Failure(error)),
                        }
                    }
                }
            }
            match manager.spawn(request).await {
                Ok(id) => {
                    manager_spawn_success(
                        manager,
                        id,
                        format!(
                            "Spawned agent {id}{}",
                            child_route_suffix(route.as_ref(), selection.as_ref())
                        ),
                    )
                    .await
                }
                Err(error) => failure(error),
            }
        }
        "spawn_agent_batch" => {
            let tasks = arguments.get("tasks")?.as_array()?;
            let mut requests = Vec::with_capacity(tasks.len());
            let mut route_details = Vec::with_capacity(tasks.len());
            for (index, task) in tasks.iter().enumerate() {
                match build_spawn_request(task, manager, work_state, workspace) {
                    Ok((mut request, selection)) => {
                        request.task_retrieved_spans = match manager_argument_spans(
                            arguments,
                            original_arguments,
                            arguments_retrieved_spans,
                            &format!("/tasks/{index}/task"),
                        ) {
                            Ok(spans) => spans,
                            Err(error) => return Some(ToolExecutionResult::Failure(error)),
                        };
                        route_details.push(child_route_suffix(
                            request.route.as_ref(),
                            selection.as_ref(),
                        ));
                        requests.push(request);
                    }
                    Err(error) => return Some(ToolExecutionResult::Failure(error)),
                }
            }
            match manager
                .spawn_batch(requests, AgentRunOrigin::Conversation)
                .await
            {
                Ok((batch_id, ids)) => {
                    let rows = ids
                        .iter()
                        .zip(route_details.iter())
                        .enumerate()
                        .map(|(index, (id, details))| format!("{}. {id}{details}", index + 1))
                        .collect::<Vec<_>>();
                    let text = format!("Spawned batch {batch_id}\n{}", rows.join("\n"));
                    if crate::privacy::current().is_none_or(|context| !context.enabled()) {
                        ToolExecutionResult::Success(text)
                    } else {
                        match manager.await_batch_bounded(batch_id, Some(0)).await {
                            Ok(snapshot) => {
                                manager_control_success(text, native_batch_control(&snapshot)).await
                            }
                            Err(error) => successful_control_error(text, error),
                        }
                    }
                }
                Err(error) => failure(error),
            }
        }
        "await_agent" => {
            let id = parse_agent_id(arguments)?;
            let timeout_secs = match arguments.get("timeout_secs") {
                None | Some(serde_json::Value::Null) => None,
                Some(value) => match value.as_u64() {
                    Some(value) if value <= MAX_AWAIT_SECS => Some(value),
                    _ => {
                        return Some(ToolExecutionResult::Failure(format!(
                            "timeout_secs must be an integer from 0 to {MAX_AWAIT_SECS}"
                        )))
                    }
                },
            };
            match manager.await_agent_bounded(id, timeout_secs).await {
                Ok(snapshot) => {
                    let text = format_agent_snapshot(&snapshot);
                    let control = crate::privacy::native_control::TypedNativeControl {
                        agents: vec![native_agent_control(&snapshot)],
                        batch: None,
                    };
                    let protect_body = control
                        .agents
                        .iter()
                        .any(|agent| agent.narrow_repair.is_some())
                        || crate::privacy::current().is_some_and(|context| context.enabled())
                        || !crate::provider_filter::current().is_disabled();
                    if protect_body {
                        if let Some(context) = crate::privacy::current() {
                            let original = text.clone();
                            match tokio::task::spawn_blocking(move || {
                                context.native_control_message(&original, control)
                            })
                            .await
                            {
                                Ok(Ok(envelope)) => ToolExecutionResult::Success(envelope),
                                Ok(Err(error)) => successful_control_error(text, error),
                                Err(_) => {
                                    successful_control_error(text, "local metadata worker stopped")
                                }
                            }
                        } else {
                            ToolExecutionResult::Success(text)
                        }
                    } else {
                        ToolExecutionResult::Success(text)
                    }
                }
                Err(error) => failure(error),
            }
        }
        "await_agent_batch" => {
            let id = arguments
                .get("batch_id")?
                .as_str()?
                .parse::<AgentBatchId>()
                .ok()?;
            let timeout_secs = match arguments.get("timeout_secs") {
                None | Some(serde_json::Value::Null) => None,
                Some(value) => match value.as_u64() {
                    Some(value) if value <= MAX_AWAIT_SECS => Some(value),
                    _ => {
                        return Some(ToolExecutionResult::Failure(format!(
                            "timeout_secs must be an integer from 0 to {MAX_AWAIT_SECS}"
                        )))
                    }
                },
            };
            match manager.await_batch_bounded(id, timeout_secs).await {
                Ok(snapshot) => {
                    manager_control_success(
                        format_agent_batch(&snapshot),
                        native_batch_control(&snapshot),
                    )
                    .await
                }
                Err(error) => failure(error),
            }
        }
        "send_agent_message" => {
            let id = parse_agent_id(arguments)?;
            let message = arguments.get("message")?.as_str()?.to_string();
            let delivery = match arguments.get("delivery").and_then(|value| value.as_str()) {
                None => crate::parity_backend::SteerDelivery::Steer,
                Some(value) => match crate::parity_backend::SteerDelivery::parse(value) {
                    Some(delivery) => delivery,
                    None => {
                        return Some(ToolExecutionResult::Failure(
                            "delivery must be steer, queue, or interject".into(),
                        ))
                    }
                },
            };
            let message_spans = match manager_argument_spans(
                arguments,
                original_arguments,
                arguments_retrieved_spans,
                "/message",
            ) {
                Ok(spans) => spans,
                Err(error) => return Some(ToolExecutionResult::Failure(error)),
            };
            match manager
                .send_delivered(
                    id,
                    message,
                    message_spans,
                    delivery,
                    crate::parity_backend::MAX_IN_FLIGHT_STEERS,
                    None,
                )
                .await
            {
                Ok(steer_id) => {
                    let how = match delivery {
                        crate::parity_backend::SteerDelivery::Interject => "interjected",
                        crate::parity_backend::SteerDelivery::Queue => "queued",
                        crate::parity_backend::SteerDelivery::Steer => "steered",
                    };
                    ToolExecutionResult::Success(format!("Steering {steer_id} {how} for {id}"))
                }
                Err(error) => failure(error),
            }
        }
        "cancel_agent" => {
            let id = parse_agent_id(arguments)?;
            match manager.cancel(id).await {
                Ok(()) => ToolExecutionResult::Success(format!("Cancellation requested for {id}")),
                Err(error) => failure(error),
            }
        }
        "set_agent_spawning" => {
            let paused = arguments.get("paused")?.as_bool()?;
            manager.set_spawns_paused(paused);
            ToolExecutionResult::Success(if paused {
                "Future child spawning paused; existing children continue".into()
            } else {
                "Future child spawning resumed".into()
            })
        }
        "cancel_agent_job" => {
            let id = parse_agent_id(arguments)?;
            let job_id = arguments
                .get("job_id")?
                .as_str()?
                .parse::<crate::jobs::JobId>()
                .ok()?;
            match manager.cancel_attributed_job(id, job_id).await {
                Ok(()) => ToolExecutionResult::Success(format!(
                    "Cancellation requested for attributed job {job_id}"
                )),
                Err(error) => failure(error),
            }
        }
        "list_agent_routes" => ToolExecutionResult::Success(
            json!({"routes": manager.available_routes(), "authentication": "not_checked"})
                .to_string(),
        ),
        "list_agents" => {
            let snapshots = manager.list().await;
            let text = if snapshots.is_empty() {
                "No child agents".into()
            } else {
                snapshots
                    .iter()
                    .map(format_agent_snapshot)
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            manager_control_success(
                text,
                crate::privacy::native_control::TypedNativeControl {
                    agents: snapshots.iter().map(native_agent_control).collect(),
                    batch: None,
                },
            )
            .await
        }
        "task" => {
            let name = arguments.get("subagent_name")?.as_str()?;
            let task = arguments.get("prompt")?.as_str()?.to_string();
            let task_retrieved_spans = match manager_argument_spans(
                arguments,
                original_arguments,
                arguments_retrieved_spans,
                "/prompt",
            ) {
                Ok(spans) => spans,
                Err(error) => return Some(ToolExecutionResult::Failure(error)),
            };
            let definition = builtin_subagents()
                .into_iter()
                .find(|agent| agent.name == name);
            let Some(definition) = definition else {
                return Some(ToolExecutionResult::Failure(format!(
                    "unknown subagent: {name}"
                )));
            };
            if manager.is_headless_read_only() && definition.tools.is_empty() {
                return Some(ToolExecutionResult::Denied(format!(
                    "named agent {name} is mutating or unbounded and cannot run headlessly"
                )));
            }
            let mut requested: Vec<_> = if definition.tools.is_empty() {
                match manager.available_subagent_tools() {
                    Ok(tools) => tools
                        .into_iter()
                        .filter(|definition| definition.function.name != "spawn_agent")
                        .map(|definition| definition.function.name)
                        .collect(),
                    Err(error) => return Some(failure(error)),
                }
            } else {
                definition.tools
            };
            requested.retain(|tool| {
                if definition.permission_mode == "plan"
                    && matches!(tool.as_str(), "write_file" | "edit_file" | "delete_file")
                {
                    return false;
                }
                if definition.completion_tool.as_deref() == Some(tool.as_str()) {
                    return true;
                }
                if definition.bash_timeout_secs.is_some() && tool == "run_command" {
                    return true;
                }
                !definition
                    .disallowed_tools
                    .iter()
                    .any(|denied| denied == tool)
            });
            if name == "explore"
                && manager
                    .headless_noninteractive
                    .load(std::sync::atomic::Ordering::Acquire)
            {
                // Legacy foreground exploration implicitly grants local reads.
                // Ordinary spawn_agent keeps its explicit selected grants.
                requested.retain(|tool| {
                    matches!(
                        tool.as_str(),
                        "read_file" | "search_files" | "glob" | "list_dir" | "read_todos"
                    )
                });
            }
            let available = match manager.available_subagent_tools() {
                Ok(tools) => tools
                    .into_iter()
                    .map(|definition| definition.function.name)
                    .collect::<HashSet<_>>(),
                Err(error) => return Some(failure(error)),
            };
            // A named preset is an implicit capability ceiling. Narrow it to
            // this run's admitted tools; explicit spawn grants remain strict.
            requested.retain(|tool| available.contains(tool.as_str()));
            if requested.is_empty() {
                return Some(ToolExecutionResult::Failure(format!(
                    "named agent {name} has no available tools under the run policy"
                )));
            }
            let work_summary = work_state
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .render_plan();
            let context_summary = format!(
                "Goal: {task}\nApproved plan/task:\n{work_summary}\nConstraints: legacy foreground compatibility with exact tool grants; network denied\nCheckpoint: none\nAssigned files: none"
            );
            let (route, selection) = match resolve_child_route(
                manager,
                arguments,
                &task,
                &context_summary,
                manager.default_delegation_route_for_turn(manager.parent_turn()),
                manager.learned_delegation_enabled(),
            ) {
                Ok(resolved) => resolved,
                Err(error) => return Some(ToolExecutionResult::Failure(error)),
            };
            let spawn_group = match resolve_spawn_group(arguments, None) {
                Ok(group) => group,
                Err(error) => return Some(ToolExecutionResult::Failure(error)),
            };
            let request = AgentSpawnRequest {
                parent: None,
                parent_turn: manager.parent_turn(),
                task_id: None,
                task,
                task_retrieved_spans,
                host_task: None,
                context_mode: AgentContextMode::Summary,
                context_summary,
                grants: AgentGrant {
                    tools: requested,
                    workspace_root_ids: workspace
                        .roots()
                        .iter()
                        .map(|root| root.id.to_string())
                        .collect(),
                    path_scopes: workspace
                        .execution_roots()
                        .iter()
                        .map(|root| root.to_string_lossy().into_owned())
                        .collect(),
                    command_scopes: Vec::new(),
                    network: false,
                },
                workspace: workspace.clone(),
                depth: 1,
                route: route.clone(),
                purpose: AgentRunPurpose::Subagent,
                output_contract: None,
                repair_contract: None,
                isolation: AgentIsolation::Shared,

                admitted: None,
                reads_only: false,
                max_turns: None,
                group_id: spawn_group.0,
                group_label: spawn_group.1,
                write_lane: None,
                allow_lane_overlap: false,
                assigned_write_ceiling: None,
                enforced_write_scopes: None,
            };
            match manager.spawn(request).await {
                Ok(id) => {
                    let _ = manager
                        .set_role(
                            id,
                            match name {
                                "explore" => "Explorer",
                                "plan" => "Planner",
                                _ => "Worker",
                            },
                        )
                        .await;
                    match manager.await_agent(id).await {
                        Ok(snapshot) if snapshot.status == AgentStatus::Completed => {
                            let summary = snapshot
                                .result_summary
                                .unwrap_or_else(|| "completed".into());
                            let details = child_route_suffix(route.as_ref(), selection.as_ref());
                            ToolExecutionResult::Success(if details.is_empty() {
                                summary
                            } else {
                                format!("{}\n\n{summary}", details.trim_start_matches(" · "))
                            })
                        }
                        Ok(snapshot) => {
                            ToolExecutionResult::Failure(format_agent_snapshot(&snapshot))
                        }
                        Err(error) => failure(error),
                    }
                }
                Err(error) => failure(error),
            }
        }
        _ => return None,
    };
    Some(result)
}

fn parse_agent_id(arguments: &serde_json::Value) -> Option<AgentId> {
    arguments.get("agent_id")?.as_str()?.parse().ok()
}

fn build_spawn_request(
    arguments: &serde_json::Value,
    manager: &AgentManager,
    work_state: &Arc<std::sync::Mutex<crate::work::WorkState>>,
    workspace: &crate::workspace::WorkspaceContext,
) -> Result<(AgentSpawnRequest, Option<crate::pricing::RouteSelection>), String> {
    let task = arguments
        .get("task")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "batch task requires task".to_string())?
        .to_string();
    let requested = arguments
        .get("tools")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| "batch task requires tools".to_string())?
        .iter()
        .map(|value| {
            value
                .as_str()
                .map(str::to_string)
                .ok_or_else(|| "tool grants must be strings".to_string())
        })
        .collect::<Result<Vec<_>, _>>()?;
    let available = manager
        .available_subagent_tools()
        .map_err(|error| error.to_string())?
        .into_iter()
        .map(|definition| definition.function.name)
        .collect::<HashSet<_>>();
    if requested.is_empty() || requested.iter().any(|tool| !available.contains(tool)) {
        return Err("spawn_agent_batch requires explicit valid non-agent tool grants".into());
    }
    if manager.is_headless_read_only()
        && arguments
            .get("commands")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|commands| !commands.is_empty())
    {
        return Err("headless children cannot receive shell command grants".into());
    }
    let task_id = arguments
        .get("task_id")
        .and_then(serde_json::Value::as_str)
        .map(|value| {
            Uuid::parse_str(value)
                .map(crate::work::TaskId)
                .map_err(|_| "task_id must be a UUID".to_string())
        })
        .transpose()?;
    let work_summary = work_state
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .render_plan();
    let assigned_files = arguments
        .get("assigned_files")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .map(|value| {
            value
                .as_str()
                .ok_or_else(|| "assigned_files must contain strings".to_string())
        })
        .collect::<Result<Vec<_>, _>>()?
        .join(", ");
    let context_summary = format!(
        "Goal: {task}\nApproved plan/task:\n{work_summary}\nConstraints: exact tool grants; workspace roots do not widen; network denied\nCheckpoint: none\nAssigned files: {assigned_files}"
    );
    let (route, selection) = resolve_child_route(
        manager,
        arguments,
        &task,
        &context_summary,
        manager.default_delegation_route_for_turn(manager.parent_turn()),
        manager.learned_delegation_enabled(),
    )?;
    let output_contract = match arguments.get("output_schema") {
        None | Some(serde_json::Value::Null) => None,
        Some(schema) => {
            Some(crate::headless_contract::StructuredOutputContract::from_value(schema.clone())?)
        }
    };
    let isolation = arguments
        .get("isolation")
        .cloned()
        .map(serde_json::from_value)
        .transpose()
        .map_err(|_| "isolation must be shared or worktree".to_string())?
        .unwrap_or_default();
    let command_scopes = arguments
        .get("commands")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .map(|value| {
            value
                .as_str()
                .map(str::to_string)
                .ok_or_else(|| "commands must contain strings".to_string())
        })
        .collect::<Result<Vec<_>, _>>()?;
    let spawn_group = resolve_spawn_group(arguments, None)?;
    let lane = spawn_lane_input(workspace, arguments, false)?;
    Ok((
        AgentSpawnRequest {
            parent: None,
            parent_turn: manager.parent_turn(),
            task_id,
            task,
            task_retrieved_spans: Vec::new(),
            host_task: None,
            context_mode: AgentContextMode::Summary,
            context_summary,
            grants: AgentGrant {
                tools: requested,
                workspace_root_ids: workspace
                    .roots()
                    .iter()
                    .map(|root| root.id.to_string())
                    .collect(),
                path_scopes: child_path_scopes(workspace, arguments)?,
                command_scopes,
                network: false,
            },
            workspace: workspace.clone(),
            depth: 1,
            route,
            purpose: AgentRunPurpose::Subagent,
            output_contract,
            repair_contract: crate::narrow_worker::parse(arguments)?,
            isolation,

            admitted: None,
            reads_only: false,
            max_turns: None,
            group_id: spawn_group.0,
            group_label: spawn_group.1,
            write_lane: lane.write_lane,
            allow_lane_overlap: lane.allow_lane_overlap,
            assigned_write_ceiling: lane.assigned_write_ceiling,
            enforced_write_scopes: None,
        },
        selection,
    ))
    .and_then(|(mut request, selection)| {
        if let Some(mode_name) = arguments.get("child_mode").and_then(|value| value.as_str()) {
            let mode = match mode_name {
                "ask" => ChildMode::Ask,
                "review" => ChildMode::Review,
                "handoff" => ChildMode::Handoff,
                "parallel" => ChildMode::Parallel,
                "apply" => {
                    let findings = arguments
                        .get("findings")
                        .cloned()
                        .unwrap_or_else(|| serde_json::json!([]));
                    let findings: Vec<crate::review::ReviewFinding> =
                        serde_json::from_value(findings)
                            .map_err(|error| format!("apply findings are invalid: {error}"))?;
                    request = crate::review::apply_spawn_request(request, &findings)?;
                    return Ok((request, selection));
                }
                _ => {
                    return Err(
                        "child_mode must be ask, review, handoff, parallel, or apply".into(),
                    )
                }
            };
            let brief = arguments
                .get("brief")
                .and_then(|value| value.as_str())
                .map(str::to_string)
                .unwrap_or_else(|| request.task.clone());
            let transcript = arguments
                .get("transcript_sentence")
                .and_then(|value| value.as_str())
                .unwrap_or("")
                .to_string();
            apply_child_mode(&mut request, mode, &brief, &transcript)?;
        }
        Ok((request, selection))
    })
}

fn requested_cheap_route(arguments: &serde_json::Value) -> Result<bool, String> {
    match arguments
        .get("cheap_route")
        .filter(|value| !value.is_null())
    {
        None => Ok(false),
        Some(serde_json::Value::Bool(value)) => Ok(*value),
        Some(_) => Err("cheap_route must be true or false".into()),
    }
}

fn resolve_opt_in_cheap_route(
    manager: &AgentManager,
    inherited: Option<AgentRoute>,
) -> Result<(Option<AgentRoute>, Option<crate::pricing::RouteSelection>), String> {
    let profile = manager
        .cheap_subtask_route
        .read()
        .unwrap_or_else(|poison| poison.into_inner())
        .clone();
    let local = manager
        .running_local_server
        .read()
        .unwrap_or_else(|poison| poison.into_inner())
        .clone();
    let choice = crate::subtask_route::select_subtask_route(
        None,
        profile.as_deref(),
        local
            .as_ref()
            .map(|route| (route.provider.as_str(), route.model.as_str())),
        crate::subtask_route::SubtaskWeight::Focused,
    );
    match choice {
        crate::subtask_route::SubtaskRouteChoice::Profile { provider, model }
        | crate::subtask_route::SubtaskRouteChoice::Explicit { provider, model } => {
            let route = AgentRoute { provider, model };
            if !manager.available_routes().contains(&route) {
                return Err(format!(
                    "subagent route is unavailable: {}; use list_agent_routes for configured routes",
                    route_identity(&route)
                ));
            }
            Ok((Some(route), None))
        }
        crate::subtask_route::SubtaskRouteChoice::LocalUnavailable
        | crate::subtask_route::SubtaskRouteChoice::Session => Ok((inherited, None)),
        crate::subtask_route::SubtaskRouteChoice::Rejected(reason) => Err(reason.into()),
    }
}

fn requested_complexity(
    arguments: &serde_json::Value,
) -> Result<Option<crate::pricing::Complexity>, String> {
    arguments
        .get("complexity")
        .filter(|value| !value.is_null())
        .cloned()
        .map(serde_json::from_value)
        .transpose()
        .map_err(|_| "complexity must be simple, standard, or complex".to_string())
}

fn resolve_child_route(
    manager: &AgentManager,
    arguments: &serde_json::Value,
    task: &str,
    context_summary: &str,
    inherited: Option<AgentRoute>,
    learned_default: bool,
) -> Result<(Option<AgentRoute>, Option<crate::pricing::RouteSelection>), String> {
    if let Some(value) = arguments.get("route").filter(|value| !value.is_null()) {
        if arguments
            .get("complexity")
            .is_some_and(|value| !value.is_null())
        {
            return Err("route and complexity cannot be combined; choose an exact route or automatic cost routing".into());
        }
        if requested_cheap_route(arguments)? {
            return Err("cheap_route and route cannot be combined; choose an exact route or the opted-in cheap route".into());
        }
        let route: AgentRoute = serde_json::from_value(value.clone())
            .map_err(|_| "route must contain only provider and model strings".to_string())?;
        if route.provider.trim().is_empty() || route.model.trim().is_empty() {
            return Err(
                "route provider and model must be nonempty exact configured identities".into(),
            );
        }
        if !manager.available_routes().contains(&route) {
            return Err(format!(
                "subagent route is unavailable: {}; use list_agent_routes for configured routes",
                route_identity(&route)
            ));
        }
        return Ok((Some(route), None));
    }
    if requested_cheap_route(arguments)? {
        if arguments
            .get("complexity")
            .is_some_and(|value| !value.is_null())
        {
            return Err("cheap_route and complexity cannot be combined; choose the opted-in cheap route or automatic cost routing".into());
        }
        return resolve_opt_in_cheap_route(manager, inherited);
    }
    let complexity = requested_complexity(arguments)?
        .or_else(|| learned_default.then_some(crate::pricing::Complexity::Standard));
    match complexity {
        Some(complexity) => {
            let selection = manager.select_delegation_route(complexity, task, context_summary)?;
            let route = AgentRoute {
                provider: selection.provider.clone(),
                model: selection.model.clone(),
            };
            Ok((Some(route), Some(selection)))
        }
        None => Ok((inherited, None)),
    }
}

fn route_identity(route: &AgentRoute) -> String {
    format!(
        "{}/{}",
        crate::terminal_text::sanitize_terminal_text(&route.provider),
        crate::terminal_text::sanitize_terminal_text(&route.model)
    )
}

fn child_route_suffix(
    route: Option<&AgentRoute>,
    selection: Option<&crate::pricing::RouteSelection>,
) -> String {
    let mut details = route.map_or_else(String::new, |route| {
        format!(" · route={}", route_identity(route))
    });
    if let Some(selection) = selection {
        details.push_str(&format!(" · routed {}", selection.render()));
    }
    details
}

pub fn format_agent_snapshot(snapshot: &AgentSnapshot) -> String {
    let route = match (&snapshot.provider, &snapshot.model) {
        (Some(provider), Some(model)) => format!(
            " route={}",
            route_identity(&AgentRoute {
                provider: provider.clone(),
                model: model.clone()
            })
        ),
        _ => String::new(),
    };
    let mut output = format!(
        "{} [{:?}]{} task={} output={}",
        snapshot.id,
        snapshot.status,
        route,
        crate::terminal_text::sanitize_terminal_text(&snapshot.task),
        crate::terminal_text::sanitize_terminal_text(
            snapshot
                .result_summary
                .as_deref()
                .unwrap_or(&snapshot.recent_output)
        )
    );
    if let Some(digest) = &snapshot.result_sha256 {
        output.push_str(&format!(" sha256={digest}"));
    }
    if snapshot.structured_result.is_some() {
        output.push_str(" structured=validated");
    }
    if snapshot.structured_repair_attempted {
        output.push_str(" structured_repair=1/1");
    }
    if let Some(spill) = &snapshot.spill {
        output.push_str(&format!(
            " spill={} spill_sha256={} spill_bytes={}{}",
            spill.path.display(),
            spill.sha256,
            spill.bytes,
            if spill.truncated {
                " spill_truncated=true"
            } else {
                ""
            }
        ));
    }
    if let Some(worktree) = &snapshot.worktree {
        output.push_str(&format!(
            " worktree={} branch={} dirty={}",
            worktree.path.display(),
            worktree.branch,
            worktree
                .dirty
                .map_or_else(|| "unknown".into(), |dirty| dirty.to_string())
        ));
    }
    if !snapshot.attributed_jobs.is_empty() {
        output.push_str(&format!(
            " background_jobs={}",
            snapshot
                .attributed_jobs
                .iter()
                .map(|job| format!("{}:{}", job.job_id, job.status))
                .collect::<Vec<_>>()
                .join(",")
        ));
    }
    for message in &snapshot.missed_steer {
        output.push_str(&format!(
            " missed_steer={}",
            crate::terminal_text::sanitize_terminal_text(message)
        ));
    }
    output
}

pub fn format_agent_batch(snapshot: &AgentBatchSnapshot) -> String {
    let completed = snapshot
        .agents
        .iter()
        .filter(|agent| agent.status == AgentStatus::Completed)
        .count();
    let mut lines = vec![format!(
        "batch {} terminal={} completed={}/{}",
        snapshot.id,
        snapshot.terminal,
        completed,
        snapshot.agents.len()
    )];
    lines.extend(snapshot.agents.iter().map(format_agent_snapshot));
    lines.join("\n")
}

#[derive(Clone)]
struct LifecycleHooks {
    runner: crate::hooks::HookRunner,
    owner: crate::hooks::HookOwner,
}

struct AgentRecord {
    outcome: Option<crate::session_outcome::ScopedOutcome>,
    snapshot: AgentSnapshot,
    parent_turn: Uuid,
    command_tx: mpsc::Sender<AgentCommand>,
    cancel_tx: watch::Sender<bool>,
    notify: Arc<Notify>,
    pending_steers: Vec<(Uuid, String)>,
    output_contract: Option<crate::headless_contract::StructuredOutputContract>,
    repair_contract: Option<crate::narrow_worker::RepairContract>,
    full_output: String,
    spill_truncated: bool,
    lifecycle_stop_claimed: bool,
    job_owner: crate::jobs::JobOwner,
    graph_budget: Option<crate::agent_graph::AgentAutonomyBudget>,
    workspace_cwd: std::path::PathBuf,
    activity_revision: u64,
    published_revision: u64,
    named_write_lane: Option<Vec<String>>,
    enforced_write_scopes: Option<Vec<String>>,
}

struct AgentManagerInner {
    records: HashMap<AgentId, AgentRecord>,
    batches: HashMap<AgentBatchId, Vec<AgentId>>,
    mutations: Vec<AgentMutationReceipt>,
    incomplete_mutation_turns: HashSet<Uuid>,
    groups: HashMap<crate::agent::group::AgentGroupId, crate::agent::group::AgentGroup>,
}

#[derive(Debug, Clone)]
pub struct AgentBatchSnapshot {
    pub id: AgentBatchId,
    pub agents: Vec<AgentSnapshot>,
    pub terminal: bool,
}

pub struct AgentManager {
    inner: Arc<Mutex<AgentManagerInner>>,
    runner: Arc<dyn AgentRunner>,
    limits: AgentLimits,
    semaphore: Arc<Semaphore>,
    current_parent_turn: std::sync::Mutex<Uuid>,
    outcome_parent: std::sync::Mutex<Option<(Uuid, crate::session_outcome::OutcomeTracker)>>,
    tool_policy: crate::tool_selection::ToolSelectionPolicy,
    skills_enabled: bool,
    images_supported: bool,
    delegation_router: std::sync::RwLock<Option<crate::pricing::DelegationRouter>>,
    learned_delegation: std::sync::atomic::AtomicBool,
    delegation_allowlist: std::sync::RwLock<HashSet<AgentRoute>>,
    parent_route: std::sync::RwLock<Option<AgentRoute>>,
    default_delegation_route: std::sync::RwLock<Option<AgentRoute>>,
    cheap_subtask_route: std::sync::RwLock<Option<String>>,
    running_local_server: std::sync::RwLock<Option<AgentRoute>>,
    headless_read_only: std::sync::atomic::AtomicBool,
    spawns_paused: std::sync::RwLock<bool>,
    headless_noninteractive: std::sync::atomic::AtomicBool,
    parent_constraints: std::sync::RwLock<HashMap<Uuid, String>>,
    frozen_parent_routes: std::sync::RwLock<HashMap<Uuid, Option<AgentRoute>>>,
    frozen_parent_policies: std::sync::RwLock<HashMap<Uuid, Arc<FrozenChildPolicy>>>,
    current_permission_policy: std::sync::RwLock<Option<Arc<FrozenChildPolicy>>>,
    parent_fetch_provenance: std::sync::RwLock<crate::fetch_provenance::SessionFetchProvenance>,
    worktree_store: std::sync::RwLock<Option<crate::worktree::WorktreeStore>>,
    artifact_root: PathBuf,
    lifecycle_hooks: std::sync::RwLock<HashMap<Uuid, LifecycleHooks>>,
    recovery_contexts: std::sync::RwLock<HashMap<Uuid, crate::recovery::RecoveryContext>>,
    activity_tx: watch::Sender<Vec<Arc<AgentActivitySnapshot>>>,
    group_feed_tx: watch::Sender<Vec<crate::agent::group::AgentGroupWire>>,
    graph_budget:
        std::sync::Mutex<Option<(crate::work::PlanId, crate::agent_graph::AgentAutonomyBudget)>>,
    policy_generation: std::sync::atomic::AtomicU64,
    child_execution_block: std::sync::RwLock<Option<String>>,
    economic_packets:
        std::sync::Mutex<HashMap<crate::work::TaskId, crate::mechanistic_delegation::TaskPacket>>,
    last_economic_admission:
        std::sync::Mutex<Option<crate::mechanistic_delegation::TypedPacketAdmission>>,
}

impl std::fmt::Debug for AgentManager {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AgentManager")
            .field("limits", &self.limits)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum AgentManagerError {
    #[error("subagent depth {depth} exceeds limit {limit}")]
    Depth { depth: u8, limit: u8 },
    #[error("parent turn already spawned the maximum {0} children")]
    ChildrenPerTurn(usize),
    #[error("unknown agent: {0}")]
    Unknown(AgentId),
    #[error("agent is not awaiting approval")]
    NotWaitingApproval,
    #[error("agent command channel is closed")]
    ChannelClosed,
    #[error("agent is already terminal: {0}")]
    AlreadyTerminal(AgentId),
    #[error("invalid steering message: {0}")]
    InvalidSteer(String),
    #[error("invalid agent wait: {0}")]
    InvalidWait(String),
    #[error("agent steering queue is full")]
    SteerQueueFull,
    #[error("tool selection failed: {0}")]
    ToolSelection(String),
    #[error("subagent tool grant is not available: {0}")]
    InvalidToolGrant(String),
    #[error("future subagent spawning is paused")]
    SpawnsPaused,
    #[error("invalid agent batch: {0}")]
    InvalidBatch(String),
    #[error("unknown agent batch: {0}")]
    UnknownBatch(AgentBatchId),
    #[error("agent worktree isolation is unavailable: {0}")]
    Worktree(String),
    #[error("agent graph autonomy budget is unavailable")]
    GraphBudgetUnavailable,
    #[error("agent graph autonomy budget exhausted: {0:?}")]
    GraphBudget(crate::agent_graph::AgentBudgetLimitKind),
    #[error("{0}")]
    Admission(String),
    #[error("agent is not a member of that group")]
    NotGroupMember,
    #[error("unknown agent group")]
    UnknownGroup,
    #[error("agent group limit reached")]
    GroupLimit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerMessageReceipt {
    pub steer_id: Uuid,
    pub entry_id: Uuid,
}

impl AgentManager {
    pub fn new(runner: Arc<dyn AgentRunner>, limits: AgentLimits) -> Arc<Self> {
        Self::new_with_tool_policy(
            runner,
            limits,
            crate::tool_selection::ToolSelectionPolicy::default(),
            true,
            false,
        )
    }

    pub fn new_with_tool_policy(
        runner: Arc<dyn AgentRunner>,
        limits: AgentLimits,
        tool_policy: crate::tool_selection::ToolSelectionPolicy,
        skills_enabled: bool,
        images_supported: bool,
    ) -> Arc<Self> {
        let (activity_tx, _) = watch::channel(Vec::new());
        let (group_feed_tx, _) = watch::channel(Vec::new());
        Arc::new(Self {
            inner: Arc::new(Mutex::new(AgentManagerInner {
                records: HashMap::new(),
                batches: HashMap::new(),
                mutations: Vec::new(),
                incomplete_mutation_turns: HashSet::new(),
                groups: HashMap::new(),
            })),
            runner,
            semaphore: Arc::new(Semaphore::new(limits.max_concurrent)),
            current_parent_turn: std::sync::Mutex::new(Uuid::new_v4()),
            outcome_parent: std::sync::Mutex::new(None),
            limits,
            tool_policy,
            skills_enabled,
            images_supported,
            delegation_router: std::sync::RwLock::new(None),
            learned_delegation: std::sync::atomic::AtomicBool::new(false),
            delegation_allowlist: std::sync::RwLock::new(HashSet::new()),
            parent_route: std::sync::RwLock::new(None),
            default_delegation_route: std::sync::RwLock::new(None),
            cheap_subtask_route: std::sync::RwLock::new(None),
            running_local_server: std::sync::RwLock::new(None),
            headless_read_only: std::sync::atomic::AtomicBool::new(false),
            spawns_paused: std::sync::RwLock::new(false),
            headless_noninteractive: std::sync::atomic::AtomicBool::new(false),
            parent_constraints: std::sync::RwLock::new(HashMap::new()),
            frozen_parent_routes: std::sync::RwLock::new(HashMap::new()),
            frozen_parent_policies: std::sync::RwLock::new(HashMap::new()),
            current_permission_policy: std::sync::RwLock::new(None),
            parent_fetch_provenance: std::sync::RwLock::new(
                crate::fetch_provenance::SessionFetchProvenance::default(),
            ),
            worktree_store: std::sync::RwLock::new(None),
            artifact_root: std::env::temp_dir()
                .join(format!("ca-agent-artifacts-{}", Uuid::new_v4())),
            lifecycle_hooks: std::sync::RwLock::new(HashMap::new()),
            recovery_contexts: std::sync::RwLock::new(HashMap::new()),
            activity_tx,
            group_feed_tx,
            graph_budget: std::sync::Mutex::new(None),
            policy_generation: std::sync::atomic::AtomicU64::new(1),
            child_execution_block: std::sync::RwLock::new(None),
            economic_packets: std::sync::Mutex::new(HashMap::new()),
            last_economic_admission: std::sync::Mutex::new(None),
        })
    }

    /// One staged stronger attempt for a graph task. The next spawn of that task consumes it.
    pub fn stage_economic_packet(
        &self,
        task_id: crate::work::TaskId,
        packet: crate::mechanistic_delegation::TaskPacket,
    ) {
        self.economic_packets
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .insert(task_id, packet);
    }

    fn take_economic_packet(
        &self,
        task_id: crate::work::TaskId,
    ) -> Option<crate::mechanistic_delegation::TaskPacket> {
        self.economic_packets
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .remove(&task_id)
    }

    pub fn last_economic_admission(
        &self,
    ) -> Option<crate::mechanistic_delegation::TypedPacketAdmission> {
        self.last_economic_admission
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
    }

    pub fn policy_generation(&self) -> u64 {
        self.policy_generation
            .load(std::sync::atomic::Ordering::Acquire)
    }

    pub async fn advance_policy_generation(
        &self,
        jobs: &crate::jobs::JobManager,
        owner: crate::jobs::JobOwner,
    ) -> crate::child_mediation::RevocationReport {
        let report = crate::child_mediation::revoke_owned(jobs, owner).await;
        self.policy_generation.store(
            report.generation.saturating_add(1),
            std::sync::atomic::Ordering::Release,
        );
        report
    }

    pub fn set_child_execution(
        &self,
        mode: Option<crate::execution_grant::ChildExecutionMode>,
    ) -> Result<(), String> {
        match crate::execution_grant::resolve_child_execution(mode) {
            Ok(resolved) => {
                crate::isolated_worker::set_commands_confined(matches!(
                    resolved,
                    crate::execution_grant::ResolvedChildExecution::Isolated
                ));
                *self
                    .child_execution_block
                    .write()
                    .unwrap_or_else(|poison| poison.into_inner()) = None;
                Ok(())
            }
            Err(error) => {
                *self
                    .child_execution_block
                    .write()
                    .unwrap_or_else(|poison| poison.into_inner()) = Some(error.to_string());
                Err(error.to_string())
            }
        }
    }

    /// Bind only interactive lifecycle events to the exact parent request owner.
    /// A spawn captures this binding, so later pane/turn changes cannot steal its effects.
    pub fn set_lifecycle_hooks(
        &self,
        hooks: Option<(crate::hooks::HookRunner, crate::hooks::HookOwner)>,
    ) -> Result<(), &'static str> {
        let mut bindings = self
            .lifecycle_hooks
            .write()
            .unwrap_or_else(|p| p.into_inner());
        let Some((runner, owner)) = hooks else {
            bindings.clear();
            return Ok(());
        };
        let turn = owner
            .turn_id
            .ok_or("Lifecycle hooks require a parent turn owner")?;
        if !bindings.contains_key(&turn) && bindings.len() >= 128 {
            return Err("Lifecycle hook owner limit reached; retire completed turns");
        }
        bindings.insert(turn, LifecycleHooks { runner, owner });
        Ok(())
    }

    pub fn clear_lifecycle_hooks_for_turn(&self, parent_turn: Uuid) {
        self.frozen_parent_policies
            .write()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&parent_turn);
        self.parent_constraints
            .write()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&parent_turn);
        self.lifecycle_hooks
            .write()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&parent_turn);
        self.recovery_contexts
            .write()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&parent_turn);
    }

    pub fn set_recovery_context(
        &self,
        parent_turn: Uuid,
        context: crate::recovery::RecoveryContext,
    ) -> Result<(), &'static str> {
        let mut contexts = self
            .recovery_contexts
            .write()
            .unwrap_or_else(|p| p.into_inner());
        if !contexts.contains_key(&parent_turn) && contexts.len() >= 128 {
            return Err("Child recovery owner limit reached; retire completed turns");
        }
        contexts.insert(parent_turn, context);
        Ok(())
    }

    fn recovery_context_for(
        &self,
        request: &AgentSpawnRequest,
        id: AgentId,
    ) -> Option<crate::recovery::RecoveryContext> {
        self.recovery_contexts
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .get(&request.parent_turn)
            .map(|context| context.with_agent(id.to_string(), request.workspace.execution_roots()))
    }

    fn lifecycle_hooks_for(&self, id: AgentId, parent_turn: Uuid) -> Option<LifecycleHooks> {
        self.lifecycle_hooks
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .get(&parent_turn)
            .map(|binding| LifecycleHooks {
                runner: binding.runner.clone(),
                owner: binding.owner.for_child(id.0, parent_turn),
            })
    }

    fn available_subagent_tools(
        &self,
    ) -> Result<Vec<crate::agent::client::ToolDef>, AgentManagerError> {
        let registry = crate::agent::registry::ToolRegistry::builtins();
        let (skill_activation_ids, skill_view_ids) = self.runner.skill_constraint_ids();
        let capability_allowed = registry.specs().iter().filter_map(|spec| {
            (!spec
                .capabilities
                .contains(&crate::agent::registry::ToolCapability::Subagent)
                || spec.name.as_str() == "spawn_agent")
                .then_some(spec.name.as_str())
        });
        crate::tool_selection::resolve_internal_tools(
            registry,
            crate::agent::registry::ToolProfile::Subagent,
            &self.tool_policy,
            &crate::tool_selection::ToolSelectionConstraints {
                skills_enabled: self.skills_enabled,
                skill_activation_ids,
                skill_view_ids,
                mcp_enabled: false,
                images_supported: self.images_supported,
                ..crate::tool_selection::ToolSelectionConstraints::default()
            }
            .restricted_to(capability_allowed),
        )
        .map(crate::tool_selection::ResolvedToolSet::into_definitions)
        .map_err(|error| AgentManagerError::ToolSelection(error.to_string()))
    }

    pub fn available_tool_names(&self) -> Result<Vec<String>, AgentManagerError> {
        let mut names = self
            .available_subagent_tools()?
            .into_iter()
            .map(|definition| definition.function.name)
            .filter(|name| {
                !matches!(
                    name.as_str(),
                    "spawn_agent"
                        | "propose_plan"
                        | "configure_agent_graph"
                        | "activate_skill"
                        | "propose_memory"
                )
            })
            .collect::<Vec<_>>();
        names.sort();
        names.dedup();
        Ok(names)
    }

    pub fn available_routes(&self) -> Vec<AgentRoute> {
        let mut routes = self.runner.available_routes();
        routes.sort_by(|left, right| {
            left.provider
                .cmp(&right.provider)
                .then_with(|| left.model.cmp(&right.model))
        });
        routes.dedup();
        routes
    }

    pub fn begin_parent_turn(&self) -> Uuid {
        let turn = Uuid::new_v4();
        *self
            .current_parent_turn
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = turn;
        turn
    }

    pub fn begin_parent_task(&self, outcome: &crate::session_outcome::OutcomeTracker) -> Uuid {
        let turn = self.begin_parent_turn();
        *self
            .outcome_parent
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = Some((turn, outcome.clone()));
        turn
    }

    /// Continue an already owned parent request without replacing its identity.
    pub fn resume_parent_task(
        &self,
        turn: Uuid,
        outcome: &crate::session_outcome::OutcomeTracker,
    ) -> Result<(), &'static str> {
        if self.current_parent_turn() != turn {
            return Err("Parent turn ownership changed; retry the request explicitly");
        }
        *self
            .outcome_parent
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = Some((turn, outcome.clone()));
        Ok(())
    }

    fn outcome_parent_for(&self, turn: Uuid) -> Option<crate::session_outcome::OutcomeTracker> {
        self.outcome_parent
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
            .filter(|(id, _)| *id == turn)
            .map(|(_, outcome)| outcome.clone())
    }

    pub fn subscribe_activity(&self) -> watch::Receiver<Vec<Arc<AgentActivitySnapshot>>> {
        self.activity_tx.subscribe()
    }

    pub fn subscribe_group_feed(
        &self,
    ) -> watch::Receiver<Vec<crate::agent::group::AgentGroupWire>> {
        self.group_feed_tx.subscribe()
    }

    pub async fn available_graph_slots(&self) -> usize {
        let parent_turn = self.parent_turn();
        let inner = self.inner.lock().await;
        let active = inner
            .records
            .values()
            .filter(|record| !record.snapshot.status.terminal())
            .count();
        let used_this_turn = inner
            .records
            .values()
            .filter(|record| {
                record.parent_turn == parent_turn
                    && record.snapshot.origin != AgentRunOrigin::AutomaticReview
            })
            .count();
        self.limits.max_concurrent.saturating_sub(active).min(
            self.limits
                .max_children_per_turn
                .saturating_sub(used_this_turn),
        )
    }

    pub async fn remaining_children_this_turn(&self) -> usize {
        let parent_turn = self.parent_turn();
        let inner = self.inner.lock().await;
        let used = inner
            .records
            .values()
            .filter(|record| {
                record.parent_turn == parent_turn
                    && record.snapshot.origin != AgentRunOrigin::AutomaticReview
            })
            .count();
        self.limits.max_children_per_turn.saturating_sub(used)
    }

    pub fn current_parent_turn(&self) -> Uuid {
        *self
            .current_parent_turn
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    pub fn replace_route_clients(&self, clients: AgentRouteClients) {
        self.runner.replace_route_clients(clients);
    }

    pub(crate) fn replace_request_options(
        &self,
        options: Vec<(AgentRoute, crate::agent::client::ChatRequestOptions)>,
    ) {
        self.runner.replace_request_options(options);
    }

    pub fn verification_sandbox_mode(&self) -> Option<crate::sandbox::SandboxMode> {
        self.runner.verification_sandbox_mode()
    }

    pub fn configure_graph_budget(
        &self,
        plan_id: crate::work::PlanId,
        limits: crate::agent_graph::AgentGraphBudgetLimitsV1,
        usage: crate::agent_graph::AgentGraphBudgetUsageV1,
    ) -> Result<crate::agent_graph::AgentAutonomyBudget, AgentManagerError> {
        let mut configured = self
            .graph_budget
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if let Some((configured_plan, budget)) = configured.as_ref() {
            if *configured_plan == plan_id && budget.limits() == limits {
                return Ok(budget.clone());
            }
        }
        let budget = crate::agent_graph::AgentAutonomyBudget::new(limits, usage)
            .map_err(|_| AgentManagerError::GraphBudgetUnavailable)?;
        *configured = Some((plan_id, budget.clone()));
        Ok(budget)
    }

    pub fn graph_budget_snapshot(
        &self,
        plan_id: crate::work::PlanId,
    ) -> Option<crate::agent_graph::AgentGraphBudgetUsageV1> {
        self.graph_budget
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .as_ref()
            .filter(|(configured_plan, _)| *configured_plan == plan_id)
            .map(|(_, budget)| budget.snapshot())
    }

    fn current_graph_budget(&self) -> Option<crate::agent_graph::AgentAutonomyBudget> {
        self.graph_budget
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .as_ref()
            .map(|(_, budget)| budget.clone())
    }

    pub fn replace_delegation_router(&self, router: Option<crate::pricing::DelegationRouter>) {
        *self
            .delegation_router
            .write()
            .unwrap_or_else(|poison| poison.into_inner()) = router;
    }

    pub fn configure_learned_delegation(
        &self,
        enabled: bool,
        allowed: impl IntoIterator<Item = AgentRoute>,
    ) {
        self.learned_delegation
            .store(enabled, std::sync::atomic::Ordering::Release);
        *self
            .delegation_allowlist
            .write()
            .unwrap_or_else(|poison| poison.into_inner()) = allowed.into_iter().collect();
    }

    pub fn replace_parent_route(&self, route: Option<AgentRoute>) {
        *self
            .parent_route
            .write()
            .unwrap_or_else(|poison| poison.into_inner()) = route;
    }

    pub fn replace_default_delegation_route(&self, route: Option<AgentRoute>) {
        *self
            .default_delegation_route
            .write()
            .unwrap_or_else(|poison| poison.into_inner()) = route;
    }

    pub fn replace_cheap_subtask_route(&self, route: Option<String>) {
        *self
            .cheap_subtask_route
            .write()
            .unwrap_or_else(|poison| poison.into_inner()) = route;
    }

    pub fn replace_running_local_server(&self, route: Option<AgentRoute>) {
        *self
            .running_local_server
            .write()
            .unwrap_or_else(|poison| poison.into_inner()) = route;
    }

    fn parent_route(&self) -> Option<AgentRoute> {
        self.parent_route
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
    }

    pub fn default_delegation_route(&self) -> Option<AgentRoute> {
        self.default_delegation_route
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
            .or_else(|| self.parent_route())
    }

    pub fn default_delegation_route_for_turn(&self, turn: Uuid) -> Option<AgentRoute> {
        self.frozen_parent_routes
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .get(&turn)
            .cloned()
            .unwrap_or_else(|| self.default_delegation_route())
    }

    /// Freeze the actual provider request route, honoring only a configured
    /// fixed delegation route over it. Later UI selection cannot retarget it.
    /// Fallback/automatic replacement may retarget a turn while no children
    /// are running under the previous freeze.
    pub fn freeze_parent_request_route(
        &self,
        turn: Uuid,
        actual: AgentRoute,
    ) -> Result<(), String> {
        let route = self
            .default_delegation_route
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
            .unwrap_or(actual);
        let mut routes = self
            .frozen_parent_routes
            .write()
            .unwrap_or_else(|p| p.into_inner());
        match routes.get(&turn).and_then(|previous| previous.as_ref()) {
            Some(previous) if previous != &route => {
                if self.has_active_children_for_turn(turn) {
                    return Err("child route is frozen for this parent request".into());
                }
                routes.insert(turn, Some(route));
            }
            Some(_) => {}
            None => {
                routes.insert(turn, Some(route));
            }
        }
        Ok(())
    }

    /// Allow fallback/replacement to retarget a parent turn's frozen route
    /// while no children are running under the previous freeze.
    pub fn replace_parent_request_route(
        &self,
        turn: Uuid,
        actual: AgentRoute,
    ) -> Result<(), String> {
        if self.has_active_children_for_turn(turn) {
            return Err("child route is frozen for this parent request".into());
        }
        self.frozen_parent_routes
            .write()
            .unwrap_or_else(|p| p.into_inner())
            .insert(turn, Some(actual));
        Ok(())
    }

    fn has_active_children_for_turn(&self, turn: Uuid) -> bool {
        self.activity_tx
            .borrow()
            .iter()
            .any(|child| child.parent_turn == turn && !child.status.terminal())
    }

    pub fn has_parent_constraints(&self, turn: Uuid) -> bool {
        self.parent_constraints
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .contains_key(&turn)
    }

    pub(crate) fn frozen_parent_policy(&self, turn: Uuid) -> Option<Arc<FrozenChildPolicy>> {
        self.frozen_parent_policies
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .get(&turn)
            .cloned()
    }

    pub(crate) fn current_permission_policy(&self) -> Option<Arc<FrozenChildPolicy>> {
        self.current_permission_policy
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    pub(crate) fn refresh_permission_policy(&self, policy: FrozenChildPolicy) {
        *self
            .current_permission_policy
            .write()
            .unwrap_or_else(|p| p.into_inner()) = Some(Arc::new(policy));
    }

    pub(crate) fn set_parent_fetch_provenance(
        &self,
        provenance: crate::fetch_provenance::SessionFetchProvenance,
    ) {
        *self
            .parent_fetch_provenance
            .write()
            .unwrap_or_else(|p| p.into_inner()) = provenance;
    }

    pub(crate) fn parent_fetch_provenance(
        &self,
    ) -> crate::fetch_provenance::SessionFetchProvenance {
        self.parent_fetch_provenance
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    pub(crate) fn set_parent_permission_policy(
        &self,
        turn: Uuid,
        policy: FrozenChildPolicy,
    ) -> Result<(), String> {
        let mut snapshots = self
            .frozen_parent_policies
            .write()
            .unwrap_or_else(|p| p.into_inner());
        if let Some(previous) = snapshots.get(&turn) {
            return if previous.as_ref() == &policy {
                Ok(())
            } else {
                Err("child permission policy is frozen for this parent turn".into())
            };
        }
        if snapshots.len() >= 128 {
            let current = self.current_parent_turn();
            let active = self
                .activity_tx
                .borrow()
                .iter()
                .filter(|child| !child.status.terminal())
                .map(|child| child.parent_turn)
                .collect::<HashSet<_>>();
            snapshots.retain(|previous, _| *previous == current || active.contains(previous));
            if snapshots.len() >= 128 {
                return Err("active child permission snapshot limit reached".into());
            }
        }
        snapshots.insert(turn, Arc::new(policy));
        Ok(())
    }

    pub fn enforce_headless_read_only(&self) {
        self.headless_noninteractive
            .store(true, std::sync::atomic::Ordering::Release);
        self.headless_read_only
            .store(true, std::sync::atomic::Ordering::Release);
    }

    /// Ordinary headless workers retain the selected parent tool policy and
    /// explicit path/command grants. Approval requiring a UI still fails.
    pub fn allow_headless_granted_workers(&self) {
        self.headless_noninteractive
            .store(true, std::sync::atomic::Ordering::Release);
        self.headless_read_only
            .store(false, std::sync::atomic::Ordering::Release);
    }

    pub fn set_parent_constraints(&self, turn: Uuid, text: &str) -> Result<(), String> {
        if text.len() > 64 * 1024 {
            return Err("inherited child constraints exceed 64 KiB".into());
        }
        let mut snapshots = self
            .parent_constraints
            .write()
            .unwrap_or_else(|p| p.into_inner());
        if let Some(previous) = snapshots.get(&turn) {
            return if previous == text {
                Ok(())
            } else {
                Err("child constraints are frozen for this parent turn".into())
            };
        }
        if snapshots.len() >= 128 {
            let current = self.current_parent_turn();
            let active_turns = self
                .activity_tx
                .borrow()
                .iter()
                .filter(|child| !child.status.terminal())
                .map(|child| child.parent_turn)
                .collect::<HashSet<_>>();
            snapshots.retain(|previous, _| *previous == current || active_turns.contains(previous));
            self.frozen_parent_routes
                .write()
                .unwrap_or_else(|p| p.into_inner())
                .retain(|previous, _| *previous == turn || snapshots.contains_key(previous));
            if snapshots.len() >= 128 {
                return Err("active child constraint snapshot limit reached".into());
            }
        }
        snapshots.insert(turn, text.into());
        // Do not treat a missing default delegation route as a freeze; a later
        // freeze_parent_request_route with the actual route must succeed.
        if let Some(route) = self.default_delegation_route() {
            self.frozen_parent_routes
                .write()
                .unwrap_or_else(|p| p.into_inner())
                .entry(turn)
                .or_insert(Some(route));
        }
        Ok(())
    }

    pub async fn snapshot_mutations_for_turn(
        &self,
        turn: Uuid,
    ) -> Result<Vec<AgentMutationReceipt>, String> {
        let inner = self.inner.lock().await;
        if inner.incomplete_mutation_turns.contains(&turn) {
            return Err("child mutation evidence exceeded its bounded retention".into());
        }
        Ok(inner
            .mutations
            .iter()
            .filter(|receipt| receipt.parent_turn == turn)
            .cloned()
            .collect())
    }

    pub async fn take_mutations_for_turn(
        &self,
        turn: Uuid,
    ) -> Result<Vec<AgentMutationReceipt>, String> {
        let mut inner = self.inner.lock().await;
        if inner.incomplete_mutation_turns.contains(&turn) {
            return Err("child mutation evidence exceeded its bounded retention".into());
        }
        let mut matching = Vec::new();
        let mut retained = Vec::new();
        for receipt in inner.mutations.drain(..) {
            if receipt.parent_turn == turn {
                matching.push(receipt);
            } else {
                retained.push(receipt);
            }
        }
        inner.mutations = retained;
        Ok(matching)
    }

    pub async fn set_role(&self, id: AgentId, role: &str) -> Result<(), AgentManagerError> {
        let mut inner = self.inner.lock().await;
        {
            let record = inner
                .records
                .get_mut(&id)
                .ok_or(AgentManagerError::Unknown(id))?;
            record.snapshot.role = Some(safe_activity_text(role, 64));
            touch_activity(record);
        }
        publish_activity(&mut inner, &self.activity_tx);
        Ok(())
    }

    fn is_headless_read_only(&self) -> bool {
        self.headless_read_only
            .load(std::sync::atomic::Ordering::Acquire)
    }

    pub fn set_worktree_store(&self, store: Option<crate::worktree::WorktreeStore>) {
        *self
            .worktree_store
            .write()
            .unwrap_or_else(|poison| poison.into_inner()) = store;
    }

    pub fn set_spawns_paused(&self, paused: bool) {
        *self
            .spawns_paused
            .write()
            .unwrap_or_else(|poison| poison.into_inner()) = paused;
    }

    pub fn spawns_paused(&self) -> bool {
        *self
            .spawns_paused
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    pub async fn active_count(&self) -> usize {
        self.inner
            .lock()
            .await
            .records
            .values()
            .filter(|record| !record.snapshot.status.terminal())
            .count()
    }

    fn select_delegation_route(
        &self,
        complexity: crate::pricing::Complexity,
        task: &str,
        context_summary: &str,
    ) -> Result<crate::pricing::RouteSelection, String> {
        let allowlist = self
            .delegation_allowlist
            .read()
            .unwrap_or_else(|poison| poison.into_inner());
        let restrict_routes = self.learned_delegation_enabled() && !allowlist.is_empty();
        self.delegation_router
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
            .as_ref()
            .ok_or_else(|| "automatic delegation routing is unavailable".to_string())?
            .select_matching(complexity, task, context_summary, |provider, model| {
                !restrict_routes
                    || allowlist
                        .iter()
                        .any(|route| route.provider == provider && route.model == model)
            })
    }

    fn learned_delegation_enabled(&self) -> bool {
        self.learned_delegation
            .load(std::sync::atomic::Ordering::Acquire)
    }

    fn parent_turn(&self) -> Uuid {
        self.current_parent_turn()
    }

    #[inline(never)]
    #[allow(clippy::type_complexity)]
    fn heap_spawn_with_origin<'a>(
        manager: &'a Arc<Self>,
        request: AgentSpawnRequest,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<AgentId, AgentManagerError>> + Send + 'a>,
    > {
        Box::pin(manager.spawn_with_origin(request, AgentRunOrigin::Conversation))
    }

    #[inline(never)]
    #[allow(clippy::type_complexity)]
    fn heap_spawn_with_inherited_policy<'a>(
        manager: &'a Arc<Self>,
        request: AgentSpawnRequest,
        origin: AgentRunOrigin,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<AgentId, AgentManagerError>> + Send + 'a>,
    > {
        Box::pin(manager.spawn_with_inherited_policy(request, origin, None))
    }

    #[inline(never)]
    #[allow(clippy::type_complexity)]
    fn heap_worktree_isolation<'a>(
        manager: &'a Self,
        id: AgentId,
        request: AgentSpawnRequest,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<
                    Output = Result<
                        (AgentSpawnRequest, Option<AgentWorktreeReceipt>),
                        AgentManagerError,
                    >,
                > + Send
                + 'a,
        >,
    > {
        Box::pin(manager.prepare_worktree_isolation(id, request))
    }

    pub async fn spawn(
        self: &Arc<Self>,
        request: AgentSpawnRequest,
    ) -> Result<AgentId, AgentManagerError> {
        // The origin future is large. Construct it outside this poll frame so
        // a child spawn does not keep that copy on the default test stack.
        Self::heap_spawn_with_origin(self, request).await
    }

    pub async fn spawn_with_origin(
        self: &Arc<Self>,
        request: AgentSpawnRequest,
        origin: AgentRunOrigin,
    ) -> Result<AgentId, AgentManagerError> {
        Self::heap_spawn_with_inherited_policy(self, request, origin).await
    }

    async fn spawn_with_inherited_policy(
        self: &Arc<Self>,
        mut request: AgentSpawnRequest,
        origin: AgentRunOrigin,
        inherited_policy: Option<Arc<FrozenChildPolicy>>,
    ) -> Result<AgentId, AgentManagerError> {
        if self.spawns_paused() {
            return Err(AgentManagerError::SpawnsPaused);
        }
        if let Some(blocked) = self
            .child_execution_block
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
        {
            return Err(AgentManagerError::Admission(blocked));
        }
        if let Some(packet) = crate::mechanistic_delegation::packet_for_spawn_task(
            &request.task,
            &request.context_summary,
        ) {
            let admission = crate::mechanistic_delegation::admit_typed_task_packet(&packet);
            if !admission.is_mechanical() || admission.provider_requests() != 0 {
                return Err(AgentManagerError::Admission(
                    admission
                        .denial()
                        .unwrap_or("mechanical admission rejected")
                        .into(),
                ));
            }
            let operation = packet.operation.clone().ok_or_else(|| {
                AgentManagerError::Admission("mechanical packet has no operation".into())
            })?;
            let executed = crate::mechanistic_delegation::dispatch_admitted_mechanical(
                &request.workspace,
                &admission,
                operation,
            )
            .await;
            let id = AgentId::new();
            let job_owner = crate::jobs::JobOwner::new(None);
            let (command_tx, _command_rx) = mpsc::channel(1);
            let (cancel_tx, _cancel_rx) = watch::channel(false);
            let notify = Arc::new(Notify::new());
            let summary = format!("provider_requests=0\n{}", executed.model_text());
            let status = if executed.is_success() {
                AgentStatus::Completed
            } else {
                AgentStatus::Failed
            };
            {
                let mut inner = self.inner.lock().await;
                ensure_spawn_group(&mut inner, &request)?;
                insert_agent_record(
                    &mut inner, id, origin, &request, None, job_owner, command_tx, cancel_tx,
                    notify, None, None,
                );
                if let Some(record) = inner.records.get_mut(&id) {
                    record.snapshot.status = status;
                    record.snapshot.phase = AgentExecutionPhase::Finished;
                    record.snapshot.provider = Some(admission.executor().to_string());
                    record.snapshot.result_summary = Some(summary.clone());
                    record.full_output = summary;
                }
                publish_activity(&mut inner, &self.activity_tx);
                publish_group_feed(&inner, &self.group_feed_tx);
            }
            return Ok(id);
        }
        if let Some(task_id) = request.task_id {
            if let Some(packet) = self.take_economic_packet(task_id) {
                let admission = crate::mechanistic_delegation::admit_typed_task_packet(&packet);
                *self
                    .last_economic_admission
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner()) = Some(admission.clone());
                if admission.is_denied() || !admission.is_stronger_attempt() {
                    return Err(AgentManagerError::Admission(
                        admission
                            .denial()
                            .unwrap_or("stronger attempt was not admitted")
                            .into(),
                    ));
                }
                request.route = Some(AgentRoute {
                    provider: admission.selected_provider().unwrap_or("").to_string(),
                    model: admission.selected_model().unwrap_or("").to_string(),
                });
                let diagnostic = admission.diagnostic();
                if !diagnostic.is_empty() {
                    request.context_summary.push_str("\n\nFailed check:\n");
                    request.context_summary.push_str(diagnostic);
                }
            }
        }
        // The model loop stays on the host. Model-selected commands below
        // run in the confined worker and do not fall back to an in-process job.
        if let Some(contract) = &request.repair_contract {
            if request.output_contract.is_some() {
                return Err(AgentManagerError::InvalidBatch(
                    "repair_contract cannot also specify output_schema".into(),
                ));
            }
            request.context_summary =
                format!("Relevant repair context (data):\n{}", contract.context);
        }
        if let Some(constraints) = self
            .parent_constraints
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .get(&request.parent_turn)
        {
            if !constraints.is_empty() {
                request.context_summary.push_str(
                    "\n\nInherited human and project instructions (frozen for this turn):\n",
                );
                request.context_summary.push_str(constraints);
            }
        }
        if request.route.is_none() && request.purpose == AgentRunPurpose::Subagent {
            request.route = self.default_delegation_route_for_turn(request.parent_turn);
        }
        self.validate_spawn_request(&request)?;
        self.bind_write_lane(&mut request).await?;
        let graph_budget = if origin == AgentRunOrigin::TaskGraph {
            let budget = self
                .current_graph_budget()
                .ok_or(AgentManagerError::GraphBudgetUnavailable)?;
            budget
                .reserve_child_spawn()
                .map_err(AgentManagerError::GraphBudget)?;
            Some(budget)
        } else {
            None
        };
        let outcome_parent = self.outcome_parent_for(request.parent_turn);
        let id = AgentId::new();
        let (mut request, worktree) = self.prepare_isolation(id, request).await?;
        if let Err(error) = freeze_repair_contract(&mut request).await {
            self.rollback_prepared_worktree(worktree.as_ref()).await;
            return Err(AgentManagerError::InvalidBatch(error));
        }
        if let Err(error) = self.admit_request(&mut request) {
            self.rollback_prepared_worktree(worktree.as_ref()).await;
            return Err(error);
        }
        let job_owner = crate::jobs::JobOwner::new(None);
        let (command_tx, command_rx) = mpsc::channel(32);
        let (cancel_tx, cancel_rx) = watch::channel(false);
        let notify = Arc::new(Notify::new());
        let rollback_worktree = worktree.clone();
        let mut frozen_policy = None;
        let admission = {
            let mut inner = self.inner.lock().await;
            let paused = self
                .spawns_paused
                .read()
                .unwrap_or_else(|poison| poison.into_inner());
            let count = inner
                .records
                .values()
                .filter(|record| {
                    record.parent_turn == request.parent_turn
                        && (record.snapshot.origin == AgentRunOrigin::AutomaticReview)
                            == (origin == AgentRunOrigin::AutomaticReview)
                })
                .count();
            let limit = if origin == AgentRunOrigin::AutomaticReview {
                MAX_AUTOMATIC_REVIEWS_PER_TURN
            } else {
                self.limits.max_children_per_turn
            };
            if *paused {
                Err(AgentManagerError::SpawnsPaused)
            } else if count >= limit {
                Err(AgentManagerError::ChildrenPerTurn(limit))
            } else if let Err(error) = reject_overlapping_lanes(&inner, std::iter::once(&request)) {
                Err(error)
            } else if let Err(error) = ensure_spawn_group(&mut inner, &request) {
                Err(error)
            } else {
                frozen_policy = inherited_policy
                    .clone()
                    .or_else(|| self.frozen_parent_policy(request.parent_turn));
                insert_agent_record(
                    &mut inner,
                    id,
                    origin,
                    &request,
                    worktree,
                    job_owner,
                    command_tx,
                    cancel_tx,
                    notify.clone(),
                    graph_budget.clone(),
                    outcome_parent.as_ref(),
                );
                publish_activity(&mut inner, &self.activity_tx);
                publish_group_feed(&inner, &self.group_feed_tx);
                Ok(())
            }
        };
        if let Err(error) = admission {
            self.rollback_prepared_worktree(rollback_worktree.as_ref())
                .await;
            return Err(error);
        }
        let lifecycle_hooks = self.lifecycle_hooks_for(id, request.parent_turn);
        let recovery_context = self.recovery_context_for(&request, id);
        let manager = self.clone();
        tokio::spawn(async move {
            manager
                .run_record(
                    id,
                    request,
                    command_rx,
                    cancel_rx,
                    notify,
                    job_owner,
                    graph_budget,
                    lifecycle_hooks,
                    recovery_context,
                    frozen_policy,
                )
                .await;
        });
        Ok(id)
    }

    pub async fn spawn_batch(
        self: &Arc<Self>,
        mut requests: Vec<AgentSpawnRequest>,
        origin: AgentRunOrigin,
    ) -> Result<(AgentBatchId, Vec<AgentId>), AgentManagerError> {
        if self.spawns_paused() {
            return Err(AgentManagerError::SpawnsPaused);
        }
        if let Some(blocked) = self
            .child_execution_block
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
        {
            return Err(AgentManagerError::Admission(blocked));
        }
        if requests.len() < 2 || requests.len() > MAX_BATCH_SIZE {
            return Err(AgentManagerError::InvalidBatch(format!(
                "batch size must be from 2 to {MAX_BATCH_SIZE}"
            )));
        }
        let parent_turn = requests[0].parent_turn;
        if requests
            .iter()
            .any(|request| request.parent_turn != parent_turn)
        {
            return Err(AgentManagerError::InvalidBatch(
                "all batch tasks must share one parent turn".into(),
            ));
        }
        for request in &mut requests {
            if let Some(contract) = &request.repair_contract {
                if request.output_contract.is_some() {
                    return Err(AgentManagerError::InvalidBatch(
                        "repair_contract cannot also specify output_schema".into(),
                    ));
                }
                request.context_summary =
                    format!("Relevant repair context (data):\n{}", contract.context);
            }
            if let Some(constraints) = self
                .parent_constraints
                .read()
                .unwrap_or_else(|p| p.into_inner())
                .get(&request.parent_turn)
            {
                if !constraints.is_empty() {
                    request.context_summary.push_str(
                        "\n\nInherited human and project instructions (frozen for this turn):\n",
                    );
                    request.context_summary.push_str(constraints);
                }
            }
            if request.route.is_none() && request.purpose == AgentRunPurpose::Subagent {
                request.route = self.default_delegation_route_for_turn(request.parent_turn);
            }
            self.validate_spawn_request(request)?;
        }
        let graph_budget = if origin == AgentRunOrigin::TaskGraph {
            let budget = self
                .current_graph_budget()
                .ok_or(AgentManagerError::GraphBudgetUnavailable)?;
            for _ in &requests {
                budget
                    .reserve_child_spawn()
                    .map_err(AgentManagerError::GraphBudget)?;
            }
            Some(budget)
        } else {
            None
        };
        let outcome_parent = self.outcome_parent_for(parent_turn);
        let mut prepared: Vec<(AgentId, AgentSpawnRequest, Option<AgentWorktreeReceipt>)> =
            Vec::with_capacity(requests.len());
        for mut request in requests {
            let id = AgentId::new();
            if let Err(error) = self.bind_write_lane(&mut request).await {
                for (_, _, worktree) in &prepared {
                    self.rollback_prepared_worktree(worktree.as_ref()).await;
                }
                return Err(error);
            }
            match self.prepare_isolation(id, request).await {
                Ok((mut request, worktree)) => {
                    if let Err(error) = freeze_repair_contract(&mut request).await {
                        self.rollback_prepared_worktree(worktree.as_ref()).await;
                        for (_, _, worktree) in &prepared {
                            self.rollback_prepared_worktree(worktree.as_ref()).await;
                        }
                        return Err(AgentManagerError::InvalidBatch(error));
                    }
                    if let Err(error) = self.admit_request(&mut request) {
                        self.rollback_prepared_worktree(worktree.as_ref()).await;
                        for (_, _, worktree) in &prepared {
                            self.rollback_prepared_worktree(worktree.as_ref()).await;
                        }
                        return Err(error);
                    }
                    prepared.push((id, request, worktree));
                }
                Err(error) => {
                    for (_, _, worktree) in &prepared {
                        self.rollback_prepared_worktree(worktree.as_ref()).await;
                    }
                    return Err(error);
                }
            }
        }
        let batch_id = AgentBatchId::new();
        let ids = prepared.iter().map(|(id, _, _)| *id).collect::<Vec<_>>();
        let mut launches = Vec::with_capacity(prepared.len());
        let mut prepared = Some(prepared);
        let admission = {
            let mut inner = self.inner.lock().await;
            let paused = self
                .spawns_paused
                .read()
                .unwrap_or_else(|poison| poison.into_inner());
            let used = inner
                .records
                .values()
                .filter(|record| {
                    record.parent_turn == parent_turn
                        && (record.snapshot.origin == AgentRunOrigin::AutomaticReview)
                            == (origin == AgentRunOrigin::AutomaticReview)
                })
                .count();
            let limit = if origin == AgentRunOrigin::AutomaticReview {
                MAX_AUTOMATIC_REVIEWS_PER_TURN
            } else {
                self.limits.max_children_per_turn
            };
            if *paused {
                Err(AgentManagerError::SpawnsPaused)
            } else if used.saturating_add(ids.len()) > limit {
                Err(AgentManagerError::ChildrenPerTurn(limit))
            } else if let Err(error) = prepared
                .iter()
                .flatten()
                .try_for_each(|(_, request, _)| ensure_spawn_group(&mut inner, request))
            {
                Err(error)
            } else if let Err(error) = reject_overlapping_lanes(
                &inner,
                prepared.iter().flatten().map(|(_, request, _)| request),
            ) {
                Err(error)
            } else {
                for (id, request, worktree) in prepared.take().unwrap_or_default() {
                    let (command_tx, command_rx) = mpsc::channel(32);
                    let (cancel_tx, cancel_rx) = watch::channel(false);
                    let notify = Arc::new(Notify::new());
                    let job_owner = crate::jobs::JobOwner::new(None);
                    insert_agent_record(
                        &mut inner,
                        id,
                        origin,
                        &request,
                        worktree,
                        job_owner,
                        command_tx,
                        cancel_tx,
                        notify.clone(),
                        graph_budget.clone(),
                        outcome_parent.as_ref(),
                    );
                    let frozen_policy = self.frozen_parent_policy(request.parent_turn);
                    launches.push((
                        id,
                        request,
                        command_rx,
                        cancel_rx,
                        notify,
                        job_owner,
                        frozen_policy,
                    ));
                }
                inner.batches.insert(batch_id, ids.clone());
                publish_activity(&mut inner, &self.activity_tx);
                publish_group_feed(&inner, &self.group_feed_tx);
                Ok(())
            }
        };
        if let Err(error) = admission {
            for (_, _, worktree) in prepared.as_deref().unwrap_or_default() {
                self.rollback_prepared_worktree(worktree.as_ref()).await;
            }
            return Err(error);
        }
        for (id, request, command_rx, cancel_rx, notify, job_owner, frozen_policy) in launches {
            let lifecycle_hooks = self.lifecycle_hooks_for(id, request.parent_turn);
            let recovery_context = self.recovery_context_for(&request, id);
            let manager = self.clone();
            let record_graph_budget = graph_budget.clone();
            tokio::spawn(async move {
                manager
                    .run_record(
                        id,
                        request,
                        command_rx,
                        cancel_rx,
                        notify,
                        job_owner,
                        record_graph_budget,
                        lifecycle_hooks,
                        recovery_context,
                        frozen_policy,
                    )
                    .await;
            });
        }
        Ok((batch_id, ids))
    }

    pub async fn await_batch_bounded(
        &self,
        id: AgentBatchId,
        timeout_secs: Option<u64>,
    ) -> Result<AgentBatchSnapshot, AgentManagerError> {
        if timeout_secs.is_some_and(|seconds| seconds > MAX_AWAIT_SECS) {
            return Err(AgentManagerError::InvalidWait(format!(
                "await timeout exceeds {MAX_AWAIT_SECS} seconds"
            )));
        }
        let ids = self
            .inner
            .lock()
            .await
            .batches
            .get(&id)
            .cloned()
            .ok_or(AgentManagerError::UnknownBatch(id))?;
        let collect = async {
            let mut agents = Vec::with_capacity(ids.len());
            for agent_id in &ids {
                agents.push(self.await_agent(*agent_id).await?);
            }
            Ok::<_, AgentManagerError>(agents)
        };
        let agents = match timeout_secs {
            None => collect.await?,
            Some(0) => {
                let mut agents = Vec::with_capacity(ids.len());
                for agent_id in &ids {
                    agents.push(self.snapshot(*agent_id).await?);
                }
                agents
            }
            Some(seconds) => {
                match tokio::time::timeout(std::time::Duration::from_secs(seconds), collect).await {
                    Ok(result) => result?,
                    Err(_) => {
                        let mut agents = Vec::with_capacity(ids.len());
                        for agent_id in &ids {
                            agents.push(self.snapshot(*agent_id).await?);
                        }
                        agents
                    }
                }
            }
        };
        let terminal = agents.iter().all(|agent| agent.status.terminal());
        Ok(AgentBatchSnapshot {
            id,
            agents,
            terminal,
        })
    }

    fn validate_spawn_request(&self, request: &AgentSpawnRequest) -> Result<(), AgentManagerError> {
        let available = self
            .available_subagent_tools()?
            .into_iter()
            .map(|definition| definition.function.name)
            .collect::<HashSet<_>>();
        if let Some(tool) = request
            .grants
            .tools
            .iter()
            .find(|tool| !available.contains(tool.as_str()))
        {
            return Err(AgentManagerError::InvalidToolGrant(tool.clone()));
        }
        if request.depth > self.limits.max_depth {
            return Err(AgentManagerError::Depth {
                depth: request.depth,
                limit: self.limits.max_depth,
            });
        }
        Ok(())
    }

    fn admit_request(&self, request: &mut AgentSpawnRequest) -> Result<(), AgentManagerError> {
        if request.grants.path_scopes.is_empty() {
            request.grants.path_scopes = workspace_scope_strings(&request.workspace);
        }
        let mut grant = crate::execution_grant::AdmittedExecutionGrant::from_legacy(
            crate::execution_grant::LegacyGrantView {
                tools: &request.grants.tools,
                path_scopes: &request.grants.path_scopes,
                command_scopes: &request.grants.command_scopes,
            },
            Uuid::nil(),
            self.policy_generation(),
            Vec::new(),
        )
        .map_err(|error| AgentManagerError::Admission(error.to_string()))?;
        if let Some(writes) = &request.enforced_write_scopes {
            grant = grant.narrow_writes(writes).map_err(grant_admission)?;
        }
        request.admitted = Some(Arc::new(grant));
        Ok(())
    }

    async fn bind_write_lane(
        &self,
        request: &mut AgentSpawnRequest,
    ) -> Result<(), AgentManagerError> {
        if request.write_lane.is_none()
            && request.assigned_write_ceiling.is_none()
            && request.parent.is_none()
        {
            return Ok(());
        }
        if request.grants.path_scopes.is_empty() {
            request.grants.path_scopes = workspace_scope_strings(&request.workspace);
        }
        let lane = match request.write_lane.clone() {
            Some(paths) if paths.is_empty() => {
                return Err(AgentManagerError::Admission(
                    "write_lane must list at least one path".into(),
                ));
            }
            Some(paths) => Some(resolve_lane_paths(
                &request.workspace,
                &paths,
                "write lane",
            )?),
            None => None,
        };
        let assigned = match request.assigned_write_ceiling.clone() {
            Some(paths) => resolve_lane_paths(&request.workspace, &paths, "assigned file")?,
            None => request.grants.path_scopes.clone(),
        };
        let parent = self.parent_write_ceiling(request).await?;
        let ceiling = crate::execution_grant::intersect_write_lane(
            &assigned,
            &request.grants.path_scopes,
            &parent,
        )
        .map_err(grant_admission)?;
        if let Some(lane) = lane {
            let writes = crate::execution_grant::intersect_write_lane(&lane, &ceiling, &ceiling)
                .map_err(grant_admission)?;
            request.write_lane = Some(writes.clone());
            request.enforced_write_scopes = Some(writes);
        } else {
            request.write_lane = None;
            let unchanged = crate::execution_grant::write_scope_sets_equal(
                &ceiling,
                &request.grants.path_scopes,
            )
            .map_err(grant_admission)?;
            request.enforced_write_scopes = if unchanged { None } else { Some(ceiling) };
        }
        Ok(())
    }

    async fn parent_write_ceiling(
        &self,
        request: &AgentSpawnRequest,
    ) -> Result<Vec<String>, AgentManagerError> {
        if let Some(parent) = request.parent {
            let inner = self.inner.lock().await;
            if let Some(record) = inner.records.get(&parent) {
                if let Some(scopes) = &record.enforced_write_scopes {
                    return Ok(scopes.clone());
                }
                return Ok(record.snapshot.grants.path_scopes.clone());
            }
            // The nested caller already copied its own path scopes onto the
            // request. A parent that was not admitted has no stored ceiling,
            // so the ceiling stays those scopes and cannot add paths.
            return Ok(request.grants.path_scopes.clone());
        }
        let mut ceiling = workspace_scope_strings(&request.workspace);
        for scope in &request.grants.path_scopes {
            if !ceiling.iter().any(|existing| existing == scope) {
                ceiling.push(scope.clone());
            }
        }
        Ok(ceiling)
    }

    async fn prepare_isolation(
        &self,
        id: AgentId,
        request: AgentSpawnRequest,
    ) -> Result<(AgentSpawnRequest, Option<AgentWorktreeReceipt>), AgentManagerError> {
        if request.isolation == AgentIsolation::Shared {
            return Ok((request, None));
        }
        // Worktree admission is a separate state machine. A shared spawn must
        // not reserve it on the stack; the default test thread is only 2 MiB.
        Self::heap_worktree_isolation(self, id, request).await
    }

    #[inline(never)]
    async fn prepare_worktree_isolation(
        &self,
        id: AgentId,
        mut request: AgentSpawnRequest,
    ) -> Result<(AgentSpawnRequest, Option<AgentWorktreeReceipt>), AgentManagerError> {
        if let Some(contract) = &mut request.repair_contract {
            contract
                .make_worktree_relative(&request.workspace, &request.grants)
                .map_err(AgentManagerError::Worktree)?;
        }
        let store = self
            .worktree_store
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
            .ok_or_else(|| AgentManagerError::Worktree("store is not configured".into()))?;
        let source = request
            .workspace
            .roots()
            .iter()
            .find(|root| root.primary)
            .map(|root| root.path.clone())
            .ok_or_else(|| {
                AgentManagerError::Worktree("primary workspace root is missing".into())
            })?;
        let label = format!("agent-{}", &id.0.simple().to_string()[..8]);
        let record = store
            .create(&source, &label, None)
            .await
            .map_err(|error| AgentManagerError::Worktree(error.to_string()))?;
        let (_, workspace) = store
            .attach_context(&record.id.to_string())
            .await
            .map_err(|error| AgentManagerError::Worktree(error.to_string()))?;
        if request.grants.path_scopes.is_empty() {
            request.grants.path_scopes = request
                .workspace
                .execution_roots()
                .iter()
                .map(|root| root.to_string_lossy().into_owned())
                .collect();
        }
        request.grants.path_scopes = crate::execution_grant::rebase_scope_strings(
            &request.grants.path_scopes,
            &source,
            &record.path,
        )
        .map_err(|error| AgentManagerError::Worktree(error.to_string()))?;
        rebase_optional_scopes(&mut request.write_lane, &source, &record.path)?;
        rebase_optional_scopes(&mut request.enforced_write_scopes, &source, &record.path)?;
        request.workspace = workspace;
        request.grants.workspace_root_ids = request
            .workspace
            .roots()
            .iter()
            .map(|root| root.id.to_string())
            .collect();
        Ok((
            request,
            Some(AgentWorktreeReceipt {
                id: record.id,
                path: record.path,
                branch: record.branch,
                base_commit: record.base_commit,
                dirty: None,
                changed_entries: None,
            }),
        ))
    }

    async fn rollback_prepared_worktree(&self, receipt: Option<&AgentWorktreeReceipt>) {
        let Some(receipt) = receipt else {
            return;
        };
        let store = self
            .worktree_store
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone();
        if let Some(store) = store {
            let _ = store.cleanup(&receipt.id.to_string(), None).await;
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_record(
        self: Arc<Self>,
        id: AgentId,
        mut request: AgentSpawnRequest,
        commands: mpsc::Receiver<AgentCommand>,
        cancelled: watch::Receiver<bool>,
        notify: Arc<Notify>,
        job_owner: crate::jobs::JobOwner,
        graph_budget: Option<crate::agent_graph::AgentAutonomyBudget>,
        lifecycle_hooks: Option<LifecycleHooks>,
        mut recovery_context: Option<crate::recovery::RecoveryContext>,
        frozen_policy: Option<Arc<FrozenChildPolicy>>,
    ) {
        let lifecycle_cwd = request.workspace.cwd().to_path_buf();
        let lifecycle_model = request.route.as_ref().map(|route| route.model.clone());
        let lifecycle_roots = request.workspace.execution_roots();
        if let Some(context) = recovery_context.take() {
            let store = context.store.clone();
            let roots = lifecycle_roots.clone();
            let activity =
                tokio::task::spawn_blocking(move || store.try_workspace_activity(&roots))
                    .await
                    .map_err(|_| "Workspace activity worker stopped".to_string())
                    .and_then(|result| result.map_err(|error| error.to_string()));
            match activity {
                Ok(activity) => recovery_context = Some(context.with_activity(activity)),
                Err(error) => {
                    drop(context);
                    let receipt = self
                        .snapshot(id)
                        .await
                        .ok()
                        .and_then(|snapshot| snapshot.worktree);
                    self.rollback_prepared_worktree(receipt.as_ref()).await;
                    self.finish(
                        id,
                        AgentStatus::Failed,
                        Some(format!("Workspace activity unavailable: {error}")),
                    )
                    .await;
                    cleanup_owned_jobs(job_owner).await;
                    if let Some(binding) = &lifecycle_hooks {
                        self.notify_child_stop(
                            id,
                            binding,
                            &lifecycle_cwd,
                            lifecycle_model.as_deref(),
                            &lifecycle_roots,
                        )
                        .await;
                    }
                    notify.notify_waiters();
                    return;
                }
            }
        }
        if let Some(binding) = &lifecycle_hooks {
            let payload = crate::hooks::HookPayload::lifecycle(
                crate::hooks::HookEvent::SubagentStart,
                &binding.owner,
                &lifecycle_cwd,
                lifecycle_model.as_deref(),
                "admitted",
                "queued",
            );
            let start = tokio::select! {
                biased;
                _ = wait_cancelled(cancelled.clone()) => None,
                result = binding.runner.run_event(&binding.owner, crate::hooks::HookEvent::SubagentStart, &payload, &lifecycle_roots) => Some(result),
            };
            match start {
                None => {
                    drop(recovery_context.take());
                    self.finish(id, AgentStatus::Cancelled, None).await;
                    cleanup_owned_jobs(job_owner).await;
                    self.notify_child_stop(
                        id,
                        binding,
                        &lifecycle_cwd,
                        lifecycle_model.as_deref(),
                        &lifecycle_roots,
                    )
                    .await;
                    notify.notify_waiters();
                    return;
                }
                Some(batch) if batch.denied.is_some() || batch.fail_closed => {
                    drop(recovery_context.take());
                    let receipt = self
                        .snapshot(id)
                        .await
                        .ok()
                        .and_then(|snapshot| snapshot.worktree);
                    self.rollback_prepared_worktree(receipt.as_ref()).await;
                    self.finish(
                        id,
                        AgentStatus::Failed,
                        Some("Subagent start hook denied execution".into()),
                    )
                    .await;
                    cleanup_owned_jobs(job_owner).await;
                    self.notify_child_stop(
                        id,
                        binding,
                        &lifecycle_cwd,
                        lifecycle_model.as_deref(),
                        &lifecycle_roots,
                    )
                    .await;
                    notify.notify_waiters();
                    return;
                }
                Some(_) => {
                    for context in binding.runner.take_contexts(&binding.owner) {
                        request
                            .context_summary
                            .push_str("\n\nSubagent start hook context:\n");
                        request.context_summary.push_str(&context);
                    }
                }
            }
        }
        let permit = tokio::select! {
            permit = self.semaphore.clone().acquire_owned() => permit.ok(),
            _ = wait_cancelled(cancelled.clone()) => None,
        };
        let Some(_permit) = permit else {
            drop(recovery_context.take());
            self.finish(id, AgentStatus::Cancelled, None).await;
            cleanup_owned_jobs(job_owner).await;
            if let Some(binding) = &lifecycle_hooks {
                self.notify_child_stop(
                    id,
                    binding,
                    &lifecycle_cwd,
                    lifecycle_model.as_deref(),
                    &lifecycle_roots,
                )
                .await;
            }
            notify.notify_waiters();
            return;
        };
        if *cancelled.borrow() {
            drop(_permit);
            drop(recovery_context.take());
            self.finish(id, AgentStatus::Cancelled, None).await;
            cleanup_owned_jobs(job_owner).await;
            if let Some(binding) = &lifecycle_hooks {
                self.notify_child_stop(
                    id,
                    binding,
                    &lifecycle_cwd,
                    lifecycle_model.as_deref(),
                    &lifecycle_roots,
                )
                .await;
            }
            notify.notify_waiters();
            return;
        }
        self.set_status(id, AgentStatus::Running, "started").await;
        let (event_tx, mut event_rx) = mpsc::unbounded_channel();
        let manager_cancelled = cancelled.clone();
        let mut limits = self.limits.clone();
        if let Some(max_turns) = request.max_turns {
            limits.max_turns = max_turns.max(1);
        }
        let context = AgentRunContext {
            id,
            request,
            limits,
            commands,
            pending_steers: VecDeque::new(),
            cancelled,
            events: event_tx,
            job_owner,
            graph_budget,
            frozen_policy,
        };
        let runner = self.runner.clone();
        let runtime = self.limits.runtime;
        let mut task = tokio::spawn(async move {
            if *context.cancelled.borrow() {
                return Err("cancelled before runner startup".into());
            }
            crate::owned_tools::with_recovery(recovery_context, runner.run(context)).await
        });
        let timeout = tokio::time::sleep(runtime);
        tokio::pin!(timeout);
        loop {
            tokio::select! {
                event = event_rx.recv() => {
                    if let Some(event) = event {
                        self.apply_event(id, event).await;
                    }
                }
                result = &mut task => {
                    while let Ok(event) = event_rx.try_recv() {
                        self.apply_event(id, event).await;
                    }
                    match result {
                        _ if *manager_cancelled.borrow() => self.finish(id, AgentStatus::Cancelled, None).await,
                        Ok(Ok(summary)) => self.finish(id, AgentStatus::Completed, Some(summary)).await,
                        Ok(Err(error)) => self.finish(id, AgentStatus::Failed, Some(error)).await,
                        Err(error) if error.is_cancelled() => self.finish(id, AgentStatus::Cancelled, None).await,
                        Err(error) => self.finish(id, AgentStatus::Failed, Some(error.to_string())).await,
                    }
                    break;
                }
                _ = &mut timeout => {
                    task.abort();
                    let _ = (&mut task).await;
                    while let Ok(event) = event_rx.try_recv() { self.apply_event(id, event).await; }
                    self.finish(id, AgentStatus::TimedOut, None).await;
                    break;
                }
                _ = wait_cancelled(manager_cancelled.clone()) => {
                    task.abort();
                    let _ = (&mut task).await;
                    while let Ok(event) = event_rx.try_recv() { self.apply_event(id, event).await; }
                    self.finish(id, AgentStatus::Cancelled, None).await;
                    break;
                }
            }
        }
        drop(_permit);
        cleanup_owned_jobs(job_owner).await;
        if let Some(binding) = &lifecycle_hooks {
            self.notify_child_stop(
                id,
                binding,
                &lifecycle_cwd,
                lifecycle_model.as_deref(),
                &lifecycle_roots,
            )
            .await;
        }
        notify.notify_waiters();
    }

    async fn notify_child_stop(
        &self,
        id: AgentId,
        binding: &LifecycleHooks,
        cwd: &std::path::Path,
        model: Option<&str>,
        roots: &[PathBuf],
    ) {
        let status = {
            let mut inner = self.inner.lock().await;
            let Some(record) = inner.records.get_mut(&id) else {
                return;
            };
            if !record.snapshot.status.terminal() || record.lifecycle_stop_claimed {
                return;
            }
            record.lifecycle_stop_claimed = true;
            record.snapshot.status.clone()
        };
        let status = match status {
            AgentStatus::Completed => "completed",
            AgentStatus::Failed => "failed",
            AgentStatus::Cancelled => "cancelled",
            AgentStatus::TimedOut => "timed_out",
            AgentStatus::Interrupted => "interrupted",
            _ => unreachable!("terminal status checked"),
        };
        let payload = crate::hooks::HookPayload::lifecycle(
            crate::hooks::HookEvent::SubagentStop,
            &binding.owner,
            cwd,
            model,
            "terminal",
            status,
        );
        let outcome = binding
            .runner
            .run_event(
                &binding.owner,
                crate::hooks::HookEvent::SubagentStop,
                &payload,
                roots,
            )
            .await;
        binding.runner.discard_owner(&binding.owner);
        if outcome.denied.is_some() || outcome.fail_closed {
            let mut inner = self.inner.lock().await;
            if let Some(record) = inner.records.get_mut(&id) {
                push_event(
                    record,
                    "subagent stop hook reported failure; terminal outcome retained".into(),
                );
                publish_activity(&mut inner, &self.activity_tx);
            }
        }
    }

    async fn apply_event(&self, id: AgentId, event: RunnerEvent) {
        let mut inner = self.inner.lock().await;
        if matches!(
            &event,
            RunnerEvent::Mutation(_) | RunnerEvent::AggregateMutation { .. }
        ) {
            let aggregate = matches!(&event, RunnerEvent::AggregateMutation { .. });
            let (mutation, aggregate_started_at) = match event {
                RunnerEvent::Mutation(mutation) => (mutation, None),
                RunnerEvent::AggregateMutation { batch, started_at } => (batch, started_at),
                _ => unreachable!(),
            };
            if let Some(turn) = inner.records.get(&id).map(|record| record.parent_turn) {
                let retained_bytes: usize = inner
                    .mutations
                    .iter()
                    .flat_map(|receipt| receipt.mutation.receipts())
                    .map(|receipt| {
                        [&receipt.before, &receipt.after]
                            .iter()
                            .map(|state| match state {
                                crate::undo::FileState::Missing => 0,
                                crate::undo::FileState::Utf8(text) => text.len(),
                            })
                            .sum::<usize>()
                    })
                    .sum();
                let incoming_bytes: usize = mutation
                    .receipts()
                    .iter()
                    .map(|receipt| {
                        [&receipt.before, &receipt.after]
                            .iter()
                            .map(|state| match state {
                                crate::undo::FileState::Missing => 0,
                                crate::undo::FileState::Utf8(text) => text.len(),
                            })
                            .sum::<usize>()
                    })
                    .sum();
                if inner.mutations.len() >= 256
                    || retained_bytes.saturating_add(incoming_bytes) > 16 * 1024 * 1024
                {
                    inner.incomplete_mutation_turns.insert(turn);
                } else {
                    inner.mutations.push(AgentMutationReceipt {
                        agent_id: id,
                        parent_turn: turn,
                        mutation,
                        aggregate,
                        aggregate_started_at,
                    });
                }
            }
            return;
        }
        let Some(record) = inner.records.get_mut(&id) else {
            return;
        };
        match event {
            RunnerEvent::Mutation(_) | RunnerEvent::AggregateMutation { .. } => unreachable!(),
            RunnerEvent::NarrowRepairVerified(receipt) => {
                if record
                    .repair_contract
                    .as_ref()
                    .is_some_and(|contract| receipt.matches_contract(contract))
                {
                    record.snapshot.narrow_repair = Some(receipt);
                }
            }
            RunnerEvent::NarrowRepairApplied(receipt) => {
                if record
                    .repair_contract
                    .as_ref()
                    .is_some_and(|contract| receipt.matches_admission(contract))
                {
                    record.snapshot.narrow_repair = Some(receipt);
                }
            }
            RunnerEvent::NarrowRepairUsage(usage) => {
                if let Some(receipt) = &mut record.snapshot.narrow_repair {
                    receipt.observe_usage(usage);
                }
            }
            RunnerEvent::Phase(phase) => record.snapshot.phase = phase,
            RunnerEvent::ProviderSummary(text) => {
                let mut text = crate::terminal_text::sanitize_terminal_text(&text);
                trim_tail(&mut text, 16 * 1024);
                record.snapshot.provider_summary = (!text.is_empty()).then_some(text);
            }
            RunnerEvent::HarnessPrepared {
                snapshot,
                model,
                provider,
            } => {
                record.snapshot.model = Some(model.clone());
                record.snapshot.provider = Some(provider.clone());
                if let Some(outcome) = &mut record.outcome {
                    outcome.set_model(Some(model), Some(provider));
                    outcome.set_runtime_harness(snapshot);
                }
            }
            RunnerEvent::ToolEvidence {
                turn,
                call_id,
                name,
                succeeded,
                denied,
                output,
            } => {
                if let Some(outcome) = &mut record.outcome {
                    if outcome.record_tool(turn, &call_id, &name, succeeded, denied) {
                        outcome.event(
                            "tool_evidence",
                            Some(&name),
                            Some(&call_id),
                            Some(succeeded && !denied),
                            &output,
                        );
                    }
                }
            }
            RunnerEvent::Activity(message) => push_event(record, message),
            RunnerEvent::Progress { text, replace } => {
                let mut progress = if replace {
                    String::new()
                } else {
                    record
                        .snapshot
                        .events
                        .iter()
                        .rev()
                        .find_map(|event| event.message.strip_prefix(TASK_PROGRESS_PREFIX))
                        .unwrap_or_default()
                        .to_owned()
                };
                progress.push_str(&text);
                trim_tail(&mut progress, 2048);
                record
                    .snapshot
                    .events
                    .retain(|event| !event.message.starts_with(TASK_PROGRESS_PREFIX));
                push_event(record, format!("{TASK_PROGRESS_PREFIX}{progress}"));
            }
            RunnerEvent::Output(output) => {
                push_event(record, output.clone());
                if record.full_output.len() < MAX_SPILL_BYTES {
                    let remaining = MAX_SPILL_BYTES.saturating_sub(record.full_output.len());
                    record.spill_truncated |= output.len() > remaining;
                    record
                        .full_output
                        .push_str(utf8_prefix_owned(&output, remaining));
                } else if !output.is_empty() {
                    record.spill_truncated = true;
                }
                record.snapshot.recent_output.push_str(&output);
                trim_tail(
                    &mut record.snapshot.recent_output,
                    self.limits.retained_output_bytes,
                );
            }
            RunnerEvent::ToolStarted { name } => {
                let name = safe_activity_text(&name, 128);
                record.snapshot.phase = AgentExecutionPhase::Tool;
                record.snapshot.current_action = Some(name.clone());
                push_event(record, format!("started {name}"));
            }
            RunnerEvent::ToolCompleted { name, succeeded } => {
                if succeeded && !record.snapshot.successful_tools.contains(&name) {
                    record.snapshot.successful_tools.push(name.clone());
                    record.snapshot.successful_tools.sort();
                }
                record.snapshot.current_action = None;
                push_event(
                    record,
                    format!("{} {name}", if succeeded { "completed" } else { "failed" }),
                );
            }
            RunnerEvent::ApprovalRequired(message) => {
                record.snapshot.status = AgentStatus::WaitingApproval;
                record.snapshot.phase = AgentExecutionPhase::WaitingApproval;
                push_event(record, message);
            }
            RunnerEvent::SteerDelivered { id } => {
                if let Some(index) = record
                    .pending_steers
                    .iter()
                    .position(|(pending_id, _)| *pending_id == id)
                {
                    record.pending_steers.remove(index);
                }
                push_event(record, format!("steering {id} delivered"));
            }
            RunnerEvent::ProviderUsage(usage) => {
                record.snapshot.provider_usage = Some(usage);
            }
        }
        record.snapshot.structured_repair_attempted |= record
            .snapshot
            .events
            .back()
            .is_some_and(|event| event.message.contains("structured output repair turn"));
        touch_activity(record);
        publish_activity(&mut inner, &self.activity_tx);
    }

    async fn set_status(&self, id: AgentId, status: AgentStatus, event: &str) {
        let mut inner = self.inner.lock().await;
        if let Some(record) = inner.records.get_mut(&id) {
            record.snapshot.status = status;
            if record.snapshot.status.terminal() {
                record.snapshot.phase = AgentExecutionPhase::Finished;
            }
            push_event(record, event.into());
            publish_activity(&mut inner, &self.activity_tx);
        }
    }

    async fn finish(&self, id: AgentId, status: AgentStatus, summary: Option<String>) {
        let workspace_cwd = self
            .inner
            .lock()
            .await
            .records
            .get(&id)
            .map(|record| record.workspace_cwd.clone());
        if let Some(path) = workspace_cwd {
            crate::parallel_parts::mark_finished(&path);
        }
        // A terminal activity row is also a writer barrier: owned process
        // groups must be reaped and their final bytes captured first.
        let owner = self
            .inner
            .lock()
            .await
            .records
            .get(&id)
            .map(|record| (record.job_owner, record.parent_turn));
        if let Some((owner, turn)) = owner {
            let started_at = crate::command_mutations::started_at(owner);
            cleanup_owned_jobs(owner).await;
            match crate::command_mutations::finish(owner).await {
                Ok(batches) => {
                    for batch in batches {
                        self.apply_event(id, RunnerEvent::AggregateMutation { batch, started_at })
                            .await;
                    }
                }
                Err(_) => {
                    self.inner
                        .lock()
                        .await
                        .incomplete_mutation_turns
                        .insert(turn);
                }
            }
            let _ = crate::command_mutations::take_shell_undo(owner);
        }
        let mut inner = self.inner.lock().await;
        let edited: Vec<String> = inner
            .mutations
            .iter()
            .filter(|receipt| receipt.agent_id == id)
            .flat_map(|receipt| {
                receipt
                    .mutation
                    .receipts()
                    .iter()
                    .map(|item| item.path.display().to_string())
            })
            .collect();
        let Some(record) = inner.records.get_mut(&id) else {
            return;
        };
        if record.snapshot.status.terminal() {
            return;
        }
        let mut status = status;
        let mut full_summary = summary
            .map(|value| crate::terminal_text::sanitize_terminal_text(&value))
            .unwrap_or_default();
        if status == AgentStatus::TimedOut && full_summary.is_empty() {
            full_summary = render_timeout_diagnostic(&record.snapshot);
        }
        if status == AgentStatus::Completed {
            if let Some(contract) = &record.output_contract {
                match serde_json::from_str::<serde_json::Value>(&full_summary)
                    .map_err(|error| format!("structured output result is invalid JSON: {error}"))
                    .and_then(|value| {
                        contract.validate_value(&value)?;
                        Ok(value)
                    }) {
                    Ok(value) => record.snapshot.structured_result = Some(value),
                    Err(error) => {
                        status = AgentStatus::Failed;
                        full_summary = format!(
                            "structured output failed terminal validation: {}",
                            crate::terminal_text::sanitize_terminal_text(&error)
                        );
                    }
                }
            }
        }
        if status == AgentStatus::Completed
            && record
                .snapshot
                .task
                .starts_with("Apply this finding only in ")
        {
            if let Err(error) = crate::review::judge_apply(
                &record.snapshot.task,
                &edited,
                &record.snapshot.successful_tools,
            ) {
                status = AgentStatus::Failed;
                full_summary = error;
            }
        }
        if let Some(outcome) = &mut record.outcome {
            match status {
                AgentStatus::Completed => outcome.record_assistant_turn(),
                AgentStatus::Cancelled | AgentStatus::TimedOut => outcome.record_interrupt(),
                _ => outcome.record_failure(),
            }
        }
        if !full_summary.is_empty() && record.full_output.len() < MAX_SPILL_BYTES {
            let remaining = MAX_SPILL_BYTES.saturating_sub(record.full_output.len());
            if !record.full_output.is_empty() && remaining > 0 {
                record.full_output.push('\n');
            }
            let remaining = MAX_SPILL_BYTES.saturating_sub(record.full_output.len());
            record.spill_truncated |= full_summary.len() > remaining;
            record
                .full_output
                .push_str(utf8_prefix_owned(&full_summary, remaining));
        } else if !full_summary.is_empty() {
            record.spill_truncated = true;
        }
        let spill_payload = (record.full_output.len() > self.limits.retained_output_bytes
            || full_summary.len() > self.limits.retained_output_bytes)
            .then(|| record.full_output.clone());
        let spill_was_truncated = record.spill_truncated;
        let job_owner = record.job_owner;
        let parent_turn = record.parent_turn;
        let worktree_id = record
            .snapshot
            .worktree
            .as_ref()
            .map(|worktree| worktree.id);
        record.snapshot.status = status;
        if record.snapshot.status != AgentStatus::Completed {
            if let Some(receipt) = &mut record.snapshot.narrow_repair {
                receipt.mark_unverified();
            }
        }
        record.snapshot.phase = AgentExecutionPhase::Finished;
        record.snapshot.result_summary = (!full_summary.is_empty()).then(|| {
            let mut value = full_summary;
            trim_tail(&mut value, self.limits.retained_output_bytes);
            value
        });
        record.snapshot.result_sha256 = record.snapshot.result_summary.as_ref().map(|value| {
            format!(
                "{:x}",
                <sha2::Sha256 as sha2::Digest>::digest(value.as_bytes())
            )
        });
        record.snapshot.missed_steer = record
            .pending_steers
            .drain(..)
            .map(|(_, mut text)| {
                text = crate::terminal_text::sanitize_terminal_text(&text);
                trim_tail(&mut text, MAX_PENDING_STEER_BYTES);
                text
            })
            .collect();
        record.snapshot.updated_at = Utc::now();
        record.snapshot.current_action = None;
        if !record.snapshot.missed_steer.is_empty() {
            push_event(
                record,
                format!(
                    "{} steering message(s) missed the final provider boundary",
                    record.snapshot.missed_steer.len()
                ),
            );
        }
        push_event(record, "finished".into());
        publish_activity(&mut inner, &self.activity_tx);
        drop(inner);

        let jobs = crate::jobs::JobManager::process()
            .list_owned(job_owner)
            .await
            .into_iter()
            .filter(|job| job.background)
            .map(|job| AgentJobAttribution {
                job_id: job.id.to_string(),
                parent_turn,
                background: true,
                status: job.status.label(),
            })
            .collect::<Vec<_>>();
        let spill = if let Some(payload) = spill_payload {
            let artifact_root = self.artifact_root.clone();
            tokio::task::spawn_blocking(move || {
                write_agent_spill(&artifact_root, id, &payload, spill_was_truncated)
            })
            .await
            .map_err(|error| error.to_string())
            .and_then(|result| result)
            .map(Some)
        } else {
            Ok(None)
        };
        let worktree_status = if let Some(worktree_id) = worktree_id {
            let store = self
                .worktree_store
                .read()
                .unwrap_or_else(|poison| poison.into_inner())
                .clone();
            match store {
                Some(store) => store.status(&worktree_id.to_string()).await.ok(),
                None => None,
            }
        } else {
            None
        };
        let mut inner = self.inner.lock().await;
        if let Some(record) = inner.records.get_mut(&id) {
            record.snapshot.attributed_jobs = jobs;
            if record.snapshot.status == AgentStatus::TimedOut
                && !record.snapshot.attributed_jobs.is_empty()
            {
                let jobs = record
                    .snapshot
                    .attributed_jobs
                    .iter()
                    .map(|job| format!("{}:{}", job.job_id, job.status))
                    .collect::<Vec<_>>()
                    .join(",");
                let digest = {
                    let summary = record
                        .snapshot
                        .result_summary
                        .get_or_insert_with(String::new);
                    if !summary.is_empty() {
                        summary.push('\n');
                    }
                    summary.push_str(&format!("attributed_background_jobs={jobs}"));
                    trim_tail(summary, self.limits.retained_output_bytes);
                    format!(
                        "{:x}",
                        <sha2::Sha256 as sha2::Digest>::digest(summary.as_bytes())
                    )
                };
                record.snapshot.result_sha256 = Some(digest);
                touch_activity(record);
            }
            match spill {
                Ok(spill) => record.snapshot.spill = spill,
                Err(error) => push_event(
                    record,
                    format!(
                        "spill artifact unavailable: {}",
                        safe_activity_text(&error, 512)
                    ),
                ),
            }
            if let (Some(receipt), Some(status)) =
                (record.snapshot.worktree.as_mut(), worktree_status)
            {
                receipt.dirty = Some(status.dirty);
                receipt.changed_entries = Some(status.changed_entries);
            }
        }
        if inner.records.contains_key(&id) {
            publish_activity(&mut inner, &self.activity_tx);
        }
    }

    pub async fn list(&self) -> Vec<AgentSnapshot> {
        let mut ids = self
            .inner
            .lock()
            .await
            .records
            .values()
            .map(|record| (record.snapshot.created_at, record.snapshot.id))
            .collect::<Vec<_>>();
        ids.sort_by_key(|(created_at, _)| *created_at);
        let mut snapshots = Vec::with_capacity(ids.len());
        for (_, id) in ids {
            if let Ok(snapshot) = self.snapshot(id).await {
                snapshots.push(snapshot);
            }
        }
        snapshots
    }

    pub fn summaries_for_session(&self) -> Vec<crate::work::AgentSummary> {
        let Ok(inner) = self.inner.try_lock() else {
            return Vec::new();
        };
        inner
            .records
            .values()
            .map(|record| crate::work::AgentSummary {
                id: crate::work::AgentSummaryId(record.snapshot.id.0),
                status: if record.snapshot.status.terminal() {
                    format!("{:?}", record.snapshot.status)
                } else {
                    "Interrupted".into()
                },
                summary: record
                    .snapshot
                    .result_summary
                    .clone()
                    .unwrap_or_else(|| record.snapshot.task.clone()),
                updated_at: record.snapshot.updated_at,
            })
            .collect()
    }

    pub async fn snapshot(&self, id: AgentId) -> Result<AgentSnapshot, AgentManagerError> {
        let (snapshot, job_owner, parent_turn) = {
            let inner = self.inner.lock().await;
            let record = inner
                .records
                .get(&id)
                .ok_or(AgentManagerError::Unknown(id))?;
            let mut snapshot = record.snapshot.clone();
            snapshot.graph_budget_usage =
                record.graph_budget.as_ref().map(|budget| budget.snapshot());
            (snapshot, record.job_owner, record.parent_turn)
        };
        if !snapshot.status.terminal() && snapshot.attributed_jobs.is_empty() {
            return Ok(snapshot);
        }
        let current = crate::jobs::JobManager::process()
            .list_owned(job_owner)
            .await
            .into_iter()
            .filter(|job| job.background)
            .map(|job| AgentJobAttribution {
                job_id: job.id.to_string(),
                parent_turn,
                background: true,
                status: job.status.label(),
            })
            .collect::<Vec<_>>();
        let mut inner = self.inner.lock().await;
        let record = inner
            .records
            .get_mut(&id)
            .ok_or(AgentManagerError::Unknown(id))?;
        merge_attributed_jobs(&mut record.snapshot.attributed_jobs, current);
        Ok(record.snapshot.clone())
    }

    pub async fn await_agent(&self, id: AgentId) -> Result<AgentSnapshot, AgentManagerError> {
        loop {
            let (snapshot, notify) = {
                let inner = self.inner.lock().await;
                let record = inner
                    .records
                    .get(&id)
                    .ok_or(AgentManagerError::Unknown(id))?;
                (record.snapshot.clone(), record.notify.clone())
            };
            if snapshot.status.terminal() {
                return Ok(snapshot);
            }
            notify.notified().await;
        }
    }

    pub async fn await_agent_bounded(
        &self,
        id: AgentId,
        timeout_secs: Option<u64>,
    ) -> Result<AgentSnapshot, AgentManagerError> {
        match timeout_secs {
            None => self.await_agent(id).await,
            Some(0) => self.snapshot(id).await,
            Some(seconds) if seconds <= MAX_AWAIT_SECS => {
                match tokio::time::timeout(
                    std::time::Duration::from_secs(seconds),
                    self.await_agent(id),
                )
                .await
                {
                    Ok(result) => result,
                    Err(_) => self.snapshot(id).await,
                }
            }
            Some(_) => Err(AgentManagerError::InvalidWait(format!(
                "await timeout exceeds {MAX_AWAIT_SECS} seconds"
            ))),
        }
    }

    pub async fn send_message(
        &self,
        id: AgentId,
        message: String,
    ) -> Result<Uuid, AgentManagerError> {
        self.send_message_with_provenance(id, message, Vec::new())
            .await
    }

    pub async fn send_message_with_provenance(
        &self,
        id: AgentId,
        message: String,
        retrieved_spans: Vec<crate::retrieved_content::RetrievedSpan>,
    ) -> Result<Uuid, AgentManagerError> {
        self.send_delivered(
            id,
            message,
            retrieved_spans,
            crate::parity_backend::SteerDelivery::Steer,
            MAX_PENDING_STEERS,
            None,
        )
        .await
    }

    pub async fn send_delivered(
        &self,
        id: AgentId,
        message: String,
        retrieved_spans: Vec<crate::retrieved_content::RetrievedSpan>,
        delivery: crate::parity_backend::SteerDelivery,
        cap: usize,
        from: Option<AgentId>,
    ) -> Result<Uuid, AgentManagerError> {
        crate::retrieved_content::validate_spans(&message, &retrieved_spans)
            .map_err(|error| AgentManagerError::InvalidSteer(error.to_string()))?;
        if message.trim().is_empty() {
            return Err(AgentManagerError::InvalidSteer(
                "message must not be empty".into(),
            ));
        }
        if message.chars().count() > MAX_STEER_CHARS || message.len() > MAX_PENDING_STEER_BYTES {
            return Err(AgentManagerError::InvalidSteer(format!(
                "message exceeds {MAX_STEER_CHARS} characters"
            )));
        }
        let mut inner = self.inner.lock().await;
        let (recipient_terminal, recipient_group) = {
            let recipient = inner
                .records
                .get(&id)
                .ok_or(AgentManagerError::Unknown(id))?;
            (
                recipient.snapshot.status.terminal(),
                recipient.snapshot.group_id,
            )
        };
        if recipient_terminal {
            return Err(AgentManagerError::AlreadyTerminal(id));
        }
        if let Some(from) = from {
            let sender_group = inner
                .records
                .get(&from)
                .ok_or(AgentManagerError::Unknown(from))?
                .snapshot
                .group_id;
            if sender_group.is_none() || sender_group != recipient_group {
                return Err(AgentManagerError::NotGroupMember);
            }
        }
        let record = inner
            .records
            .get_mut(&id)
            .ok_or(AgentManagerError::Unknown(id))?;
        let pending_bytes = record
            .pending_steers
            .iter()
            .map(|(_, text)| text.len())
            .sum::<usize>();
        if record.pending_steers.len() >= cap.min(MAX_PENDING_STEERS)
            || pending_bytes.saturating_add(message.len()) > MAX_PENDING_STEER_BYTES
        {
            return Err(AgentManagerError::SteerQueueFull);
        }
        let steer_id = Uuid::new_v4();
        record
            .command_tx
            .try_send(AgentCommand::Message {
                id: steer_id,
                text: message.clone(),
                retrieved_spans,
                front: delivery.jumps_ahead(),
            })
            .map_err(|error| match error {
                mpsc::error::TrySendError::Full(_) => AgentManagerError::SteerQueueFull,
                mpsc::error::TrySendError::Closed(_) => AgentManagerError::ChannelClosed,
            })?;
        record.pending_steers.push((steer_id, message));
        push_event(record, format!("steering {steer_id} queued"));
        publish_activity(&mut inner, &self.activity_tx);
        Ok(steer_id)
    }

    pub async fn post_group_entry(
        &self,
        from: AgentId,
        mut input: crate::agent::group::GroupEntryInput,
    ) -> Result<crate::agent::group::GroupLogEntry, AgentManagerError> {
        let mut inner = self.inner.lock().await;
        let group_id = member_group(&inner, from)?;
        let role = inner
            .records
            .get(&from)
            .and_then(|record| record.snapshot.role.clone());
        input.author = crate::agent::group::GroupEntryAuthor {
            agent_id: Some(from),
            role,
        };
        input.audience = None;
        let entry = inner
            .groups
            .get_mut(&group_id)
            .ok_or(AgentManagerError::UnknownGroup)?
            .append(input)
            .map_err(group_body_error)?;
        publish_group_feed(&inner, &self.group_feed_tx);
        Ok(entry)
    }

    pub async fn send_peer_message(
        &self,
        from: AgentId,
        to: AgentId,
        message: String,
        reply_to: Option<Uuid>,
    ) -> Result<PeerMessageReceipt, AgentManagerError> {
        if message.trim().is_empty() {
            return Err(AgentManagerError::InvalidSteer(
                "message must not be empty".into(),
            ));
        }
        let (entry_id, composed, spans) = {
            let mut inner = self.inner.lock().await;
            let group_id = shared_group(&inner, from, to)?;
            let role = inner
                .records
                .get(&from)
                .and_then(|record| record.snapshot.role.clone())
                .unwrap_or_else(|| "Worker".into());
            let entry = inner
                .groups
                .get_mut(&group_id)
                .ok_or(AgentManagerError::UnknownGroup)?
                .append(crate::agent::group::GroupEntryInput {
                    author: crate::agent::group::GroupEntryAuthor {
                        agent_id: Some(from),
                        role: Some(role.clone()),
                    },
                    kind: crate::agent::group::GroupEntryKind::Message,
                    audience: Some(to),
                    reply_to,
                    source: None,
                    body: message.clone(),
                })
                .map_err(group_body_error)?;
            let source = format!("ca.agent-group.peer.v1:{}:{}", group_id.0, entry.id);
            if let Some(stored) = inner
                .groups
                .get_mut(&group_id)
                .and_then(|group| group.entries.iter_mut().find(|item| item.id == entry.id))
            {
                stored.source = Some(source.clone());
            }
            let composed = format!(
                "[peer · {role} · {} · entry {}]\n{message}",
                &from.0.to_string()[..8],
                &entry.id.to_string()[..8]
            );
            publish_group_feed(&inner, &self.group_feed_tx);
            (
                entry.id,
                composed.clone(),
                crate::retrieved_content::full_span(&composed),
            )
        };
        match self
            .send_delivered(
                to,
                composed,
                spans,
                crate::parity_backend::SteerDelivery::Steer,
                crate::parity_backend::MAX_IN_FLIGHT_STEERS,
                Some(from),
            )
            .await
        {
            Ok(steer_id) => Ok(PeerMessageReceipt { steer_id, entry_id }),
            Err(error) => Err(AgentManagerError::Admission(format!(
                "{error}; shared log kept the entry"
            ))),
        }
    }

    pub async fn read_group_log(
        &self,
        from: AgentId,
        after: Option<Uuid>,
        limit: usize,
    ) -> Result<Vec<crate::agent::group::GroupLogEntry>, AgentManagerError> {
        let inner = self.inner.lock().await;
        let group_id = member_group(&inner, from)?;
        let group = inner
            .groups
            .get(&group_id)
            .ok_or(AgentManagerError::UnknownGroup)?;
        let mut entries = group.entries.iter().cloned().collect::<Vec<_>>();
        if let Some(after) = after {
            if let Some(index) = entries.iter().position(|entry| entry.id == after) {
                entries.drain(..=index);
            } else {
                entries.clear();
            }
        }
        let limit = limit.min(crate::agent::group::MAX_GROUP_READ_LIMIT);
        if entries.len() > limit {
            let skip = entries.len() - limit;
            entries.drain(0..skip);
        }
        Ok(entries)
    }

    pub async fn resolve_approval(
        &self,
        id: AgentId,
        approved: bool,
    ) -> Result<(), AgentManagerError> {
        let sender = {
            let inner = self.inner.lock().await;
            let record = inner
                .records
                .get(&id)
                .ok_or(AgentManagerError::Unknown(id))?;
            if record.snapshot.status != AgentStatus::WaitingApproval {
                return Err(AgentManagerError::NotWaitingApproval);
            }
            record.command_tx.clone()
        };
        self.set_status(id, AgentStatus::Running, "approval resolved")
            .await;
        sender
            .send(AgentCommand::Approval(approved))
            .await
            .map_err(|_| AgentManagerError::ChannelClosed)?;
        Ok(())
    }

    /// Ask every non-terminal child to stop. Does not wait for the children.
    pub async fn request_cancel_all(&self) {
        let senders: Vec<_> = self
            .inner
            .lock()
            .await
            .records
            .values()
            .filter(|record| !record.snapshot.status.terminal())
            .map(|record| record.cancel_tx.clone())
            .collect();
        for sender in senders {
            let _ = sender.send(true);
        }
    }

    pub async fn cancel(&self, id: AgentId) -> Result<(), AgentManagerError> {
        let sender = {
            let inner = self.inner.lock().await;
            inner
                .records
                .get(&id)
                .map(|record| record.cancel_tx.clone())
                .ok_or(AgentManagerError::Unknown(id))?
        };
        let _ = sender.send(true);
        Ok(())
    }

    pub async fn cancel_attributed_job(
        &self,
        id: AgentId,
        job_id: crate::jobs::JobId,
    ) -> Result<(), AgentManagerError> {
        let owner = {
            let inner = self.inner.lock().await;
            let record = inner
                .records
                .get(&id)
                .ok_or(AgentManagerError::Unknown(id))?;
            if !record
                .snapshot
                .attributed_jobs
                .iter()
                .any(|job| job.job_id == job_id.to_string())
            {
                return Err(AgentManagerError::InvalidBatch(
                    "job is not attributed to that child".into(),
                ));
            }
            record.job_owner
        };
        crate::jobs::JobManager::process()
            .kill_owned(job_id, owner)
            .await
            .map_err(AgentManagerError::InvalidBatch)
    }

    pub async fn await_attributed_job(
        &self,
        id: AgentId,
        job_id: crate::jobs::JobId,
    ) -> Result<crate::jobs::JobInfo, AgentManagerError> {
        let owner = {
            let inner = self.inner.lock().await;
            let record = inner
                .records
                .get(&id)
                .ok_or(AgentManagerError::Unknown(id))?;
            if !record
                .snapshot
                .attributed_jobs
                .iter()
                .any(|job| job.job_id == job_id.to_string())
            {
                return Err(AgentManagerError::InvalidBatch(
                    "job is not attributed to that child".into(),
                ));
            }
            record.job_owner
        };
        crate::jobs::JobManager::process()
            .await_job_owned(job_id, owner)
            .await
            .map_err(AgentManagerError::InvalidBatch)
    }

    pub async fn shutdown(&self) {
        let senders: Vec<_> = self
            .inner
            .lock()
            .await
            .records
            .values()
            .filter(|record| !record.snapshot.status.terminal())
            .map(|record| record.cancel_tx.clone())
            .collect();
        for sender in senders {
            let _ = sender.send(true);
        }
        let ids: Vec<_> = self.list().await.into_iter().map(|item| item.id).collect();
        for id in ids {
            let _ =
                tokio::time::timeout(std::time::Duration::from_secs(2), self.await_agent(id)).await;
        }
    }
}

fn resolve_spawn_group(
    arguments: &serde_json::Value,
    inherited: Option<crate::agent::group::AgentGroupId>,
) -> Result<(Option<crate::agent::group::AgentGroupId>, Option<String>), String> {
    let label = match arguments.get("group_label") {
        None | Some(serde_json::Value::Null) => None,
        Some(value) => {
            let text = value.as_str().ok_or("group_label must be a string")?.trim();
            if text.is_empty() {
                None
            } else {
                Some(text.to_string())
            }
        }
    };
    if let Some(value) = arguments.get("group_id").filter(|value| !value.is_null()) {
        let text = value.as_str().ok_or("group_id must be a uuid")?;
        let id = Uuid::parse_str(text).map_err(|_| "group_id must be a uuid".to_string())?;
        return Ok((Some(crate::agent::group::AgentGroupId(id)), label));
    }
    if label.is_some() {
        return Ok((
            Some(crate::agent::group::AgentGroupId(Uuid::new_v4())),
            label,
        ));
    }
    Ok((inherited, None))
}

fn bounded_group_label(label: Option<&str>, task: &str) -> String {
    let chosen = label
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .or_else(|| task.lines().next().map(str::trim))
        .filter(|text| !text.is_empty())
        .unwrap_or("group");
    chosen.chars().take(160).collect()
}

fn group_body_error(error: crate::agent::group::GroupBodyError) -> AgentManagerError {
    let message = match error {
        crate::agent::group::GroupBodyError::Empty => "message must not be empty",
        crate::agent::group::GroupBodyError::Degenerate => {
            "claim, finding, and decision entries need at least 16 characters"
        }
    };
    AgentManagerError::InvalidSteer(message.into())
}

fn member_group(
    inner: &AgentManagerInner,
    from: AgentId,
) -> Result<crate::agent::group::AgentGroupId, AgentManagerError> {
    let group_id = inner
        .records
        .get(&from)
        .ok_or(AgentManagerError::Unknown(from))?
        .snapshot
        .group_id
        .ok_or(AgentManagerError::NotGroupMember)?;
    if !inner.groups.contains_key(&group_id) {
        return Err(AgentManagerError::UnknownGroup);
    }
    Ok(group_id)
}

fn shared_group(
    inner: &AgentManagerInner,
    from: AgentId,
    to: AgentId,
) -> Result<crate::agent::group::AgentGroupId, AgentManagerError> {
    let group_id = member_group(inner, from)?;
    let recipient_group = inner
        .records
        .get(&to)
        .ok_or(AgentManagerError::Unknown(to))?
        .snapshot
        .group_id;
    if recipient_group != Some(group_id) {
        return Err(AgentManagerError::NotGroupMember);
    }
    Ok(group_id)
}

fn ensure_spawn_group(
    inner: &mut AgentManagerInner,
    request: &AgentSpawnRequest,
) -> Result<(), AgentManagerError> {
    let Some(id) = request.group_id else {
        return Ok(());
    };
    if inner.groups.contains_key(&id) {
        return Ok(());
    }
    if inner.groups.len() >= crate::agent::group::MAX_AGENT_GROUPS {
        return Err(AgentManagerError::GroupLimit);
    }
    inner.groups.insert(
        id,
        crate::agent::group::AgentGroup::new(
            id,
            bounded_group_label(request.group_label.as_deref(), &request.task),
            request.parent,
        ),
    );
    Ok(())
}

fn publish_group_feed(
    inner: &AgentManagerInner,
    sender: &watch::Sender<Vec<crate::agent::group::AgentGroupWire>>,
) {
    let mut wires = inner
        .groups
        .values()
        .map(crate::agent::group::AgentGroup::wire)
        .collect::<Vec<_>>();
    wires.sort_by_key(|wire| wire.created_at);
    if wires.len() > crate::agent::group::MAX_GROUP_FEED_ROWS {
        wires.truncate(crate::agent::group::MAX_GROUP_FEED_ROWS);
    }
    if sender.borrow().as_slice() == wires.as_slice() {
        return;
    }
    sender.send_replace(wires);
}

#[allow(clippy::too_many_arguments)]
fn insert_agent_record(
    inner: &mut AgentManagerInner,
    id: AgentId,
    origin: AgentRunOrigin,
    request: &AgentSpawnRequest,
    worktree: Option<AgentWorktreeReceipt>,
    job_owner: crate::jobs::JobOwner,
    command_tx: mpsc::Sender<AgentCommand>,
    cancel_tx: watch::Sender<bool>,
    notify: Arc<Notify>,
    graph_budget: Option<crate::agent_graph::AgentAutonomyBudget>,
    outcome_parent: Option<&crate::session_outcome::OutcomeTracker>,
) {
    let parent = match request.parent {
        Some(parent) => inner
            .records
            .get(&parent)
            .and_then(|record| record.outcome.as_deref()),
        None => outcome_parent,
    };
    let outcome = parent.map(|parent| {
        let mut child = parent.child(id.0, &request.workspace.cwd().to_string_lossy());
        child.event(
            "delegated_task",
            None,
            None,
            None,
            "Delegated execution admitted",
        );
        crate::session_outcome::ScopedOutcome(child)
    });
    let now = Utc::now();
    inner.records.insert(
        id,
        AgentRecord {
            outcome,
            snapshot: AgentSnapshot {
                id,
                status: AgentStatus::Queued,
                origin,
                purpose: request.purpose,
                task_id: request.task_id,
                task: request.task.clone(),
                role: Some(
                    if origin == AgentRunOrigin::AutomaticReview {
                        "Reviewer"
                    } else {
                        "Worker"
                    }
                    .into(),
                ),
                model: request.route.as_ref().map(|route| route.model.clone()),
                provider: request.route.as_ref().map(|route| route.provider.clone()),
                phase: AgentExecutionPhase::Queued,
                parent: request.parent,
                group_id: request.group_id,
                depth: request.depth,
                context_mode: request.context_mode.clone(),
                grants: request.grants.clone(),
                created_at: now,
                updated_at: now,
                result_summary: None,
                provider_summary: None,
                result_sha256: None,
                structured_result: None,
                narrow_repair: request
                    .repair_contract
                    .as_ref()
                    .and_then(|contract| contract.unverified_result().ok()),
                structured_repair_attempted: false,
                spill: None,
                worktree,
                attributed_jobs: Vec::new(),
                missed_steer: Vec::new(),
                recent_output: String::new(),
                successful_tools: Vec::new(),
                current_action: None,
                events: std::collections::VecDeque::new(),
                graph_budget_usage: graph_budget.as_ref().map(|budget| budget.snapshot()),
                provider_usage: None,
            },
            parent_turn: request.parent_turn,
            command_tx,
            cancel_tx,
            notify,
            pending_steers: Vec::new(),
            output_contract: request.output_contract.clone(),
            repair_contract: request.repair_contract.clone(),
            full_output: String::new(),
            spill_truncated: false,
            lifecycle_stop_claimed: false,
            job_owner,
            graph_budget,
            workspace_cwd: request.workspace.cwd().to_path_buf(),
            activity_revision: 0,
            published_revision: 0,
            named_write_lane: request.write_lane.clone(),
            enforced_write_scopes: request.enforced_write_scopes.clone(),
        },
    );
}

fn record_provider_usage(
    events: &mpsc::UnboundedSender<RunnerEvent>,
    total: &mut AgentUsageTotal,
    usage: Option<&crate::agent::stream::UsageInfo>,
) {
    total.observe_request(usage);
    let _ = events.send(RunnerEvent::ProviderUsage(total.clone()));
}

fn push_event(record: &mut AgentRecord, message: String) {
    let mut message = crate::terminal_text::sanitize_terminal_text(&message);
    trim_tail(&mut message, 4096);
    let sequence = record
        .snapshot
        .events
        .back()
        .map_or(1, |event| event.sequence + 1);
    record.snapshot.events.push_back(AgentEvent {
        sequence,
        at: Utc::now(),
        message,
    });
    while record.snapshot.events.len() > 128 {
        record.snapshot.events.pop_front();
    }
    record.snapshot.updated_at = Utc::now();
    touch_activity(record);
}

fn touch_activity(record: &mut AgentRecord) {
    record.activity_revision = record.activity_revision.wrapping_add(1);
}

#[cfg(test)]
thread_local! {
    static ACTIVITY_PROJECTIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn project_activity_row(record: &AgentRecord) -> AgentActivitySnapshot {
    #[cfg(test)]
    ACTIVITY_PROJECTIONS.with(|count| count.set(count.get().saturating_add(1)));
    AgentActivitySnapshot {
        id: record.snapshot.id,
        parent_turn: record.parent_turn,
        parent: record.snapshot.parent,
        origin: record.snapshot.origin,
        purpose: record.snapshot.purpose,
        status: record.snapshot.status.clone(),
        task: safe_activity_text(&record.snapshot.task, 1024),
        role: record.snapshot.role.clone(),
        model: record.snapshot.model.clone(),
        provider: record.snapshot.provider.clone(),
        phase: record.snapshot.phase,
        current_action: record.snapshot.current_action.clone(),
        created_at: record.snapshot.created_at,
        updated_at: record.snapshot.updated_at,
        result_summary: record
            .snapshot
            .result_summary
            .as_deref()
            .map(|summary| safe_activity_text(summary, 4096)),
        recent_output: safe_activity_text(&record.snapshot.recent_output, 16 * 1024),
        events: record
            .snapshot
            .events
            .iter()
            .rev()
            .take(32)
            .cloned()
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect(),
    }
}

fn publish_activity(
    inner: &mut AgentManagerInner,
    sender: &watch::Sender<Vec<Arc<AgentActivitySnapshot>>>,
) {
    let mut reusable = HashMap::new();
    {
        let previous = sender.borrow();
        for record in inner.records.values() {
            if record.activity_revision == record.published_revision {
                if let Some(row) = previous.iter().find(|row| row.id == record.snapshot.id) {
                    reusable.insert(record.snapshot.id, Arc::clone(row));
                }
            }
        }
    }
    let mut snapshots = Vec::with_capacity(inner.records.len());
    for record in inner.records.values_mut() {
        if let Some(row) = reusable.remove(&record.snapshot.id) {
            snapshots.push(row);
            continue;
        }
        snapshots.push(Arc::new(project_activity_row(record)));
        record.published_revision = record.activity_revision;
    }
    snapshots.sort_by_key(|snapshot| snapshot.created_at);
    // Never hide a live writer from host finalization/constraint retention.
    // The display/history bound removes old terminal rows only.
    if snapshots.len() > 64 {
        let mut remove = snapshots.len() - 64;
        snapshots.retain(|snapshot| {
            if remove > 0 && snapshot.status.terminal() {
                remove -= 1;
                false
            } else {
                true
            }
        });
    }
    let unchanged = {
        let previous = sender.borrow();
        previous.len() == snapshots.len()
            && previous
                .iter()
                .zip(&snapshots)
                .all(|(left, right)| Arc::ptr_eq(left, right))
    };
    if !unchanged {
        sender.send_replace(snapshots);
    }
}

fn safe_activity_text(value: &str, byte_limit: usize) -> String {
    let mut value = crate::terminal_text::sanitize_terminal_text(value);
    trim_tail(&mut value, byte_limit);
    value
}

fn render_timeout_diagnostic(snapshot: &AgentSnapshot) -> String {
    let mut lines = vec![format!(
        "subagent timed out after bounded runtime · agent={} · task={}",
        snapshot.id,
        safe_activity_text(&snapshot.task, 512)
    )];
    if let Some(action) = &snapshot.current_action {
        lines.push(format!(
            "current_action={}",
            safe_activity_text(action, 256)
        ));
    }
    if !snapshot.successful_tools.is_empty() {
        lines.push(format!(
            "successful_tools={}",
            snapshot.successful_tools.join(",")
        ));
    }
    if !snapshot.recent_output.is_empty() {
        lines.push(format!(
            "recent_output={}",
            safe_activity_text(&snapshot.recent_output, 8 * 1024)
        ));
    }
    let events = snapshot
        .events
        .iter()
        .rev()
        .take(12)
        .map(|event| {
            format!(
                "{}:{}",
                event.sequence,
                safe_activity_text(&event.message, 512)
            )
        })
        .collect::<Vec<_>>();
    if !events.is_empty() {
        lines.push(format!("recent_events={}", events.join(" | ")));
    }
    lines.join("\n")
}

fn write_agent_spill(
    root: &std::path::Path,
    id: AgentId,
    payload: &str,
    truncated: bool,
) -> Result<AgentSpillReceipt, String> {
    std::fs::create_dir_all(root).map_err(|error| error.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(root, std::fs::Permissions::from_mode(0o700))
            .map_err(|error| error.to_string())?;
    }
    let path = root.join(format!("{id}.log"));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&path).map_err(|error| error.to_string())?;
    std::io::Write::write_all(&mut file, payload.as_bytes())
        .and_then(|_| file.sync_all())
        .map_err(|error| error.to_string())?;
    Ok(AgentSpillReceipt {
        path,
        sha256: format!(
            "{:x}",
            <sha2::Sha256 as sha2::Digest>::digest(payload.as_bytes())
        ),
        bytes: payload.len(),
        truncated,
    })
}

fn utf8_prefix_owned(value: &str, bytes: usize) -> &str {
    let mut end = bytes.min(value.len());
    while end > 0 && !value.is_char_boundary(end) {
        end -= 1;
    }
    &value[..end]
}

fn trim_tail(value: &mut String, limit: usize) {
    if value.len() <= limit {
        return;
    }
    let mut start = value.len() - limit;
    while !value.is_char_boundary(start) {
        start += 1;
    }
    value.drain(..start);
}

async fn wait_cancelled(mut cancelled: watch::Receiver<bool>) {
    if *cancelled.borrow() {
        return;
    }
    let _ = cancelled.wait_for(|value| *value).await;
}

#[derive(Debug, Clone)]
pub struct SubagentDef {
    pub name: String,
    pub description: String,
    pub tools: Vec<String>,
    pub model: Option<String>,
    pub system_prompt: String,
    pub permission_mode: String,
    pub disallowed_tools: Vec<String>,
    pub bash_timeout_secs: Option<u64>,
    pub completion_tool: Option<String>,
}

/// Guidance is constructed from the exact advertised catalog, so excluded
/// modes and custom tool allowlists never acquire a new capability.
pub fn proactive_delegation_guidance<'a>(
    enabled: bool,
    paused: bool,
    available: impl IntoIterator<Item = &'a str>,
) -> String {
    if !enabled {
        return String::new();
    }
    let names: HashSet<_> = available.into_iter().collect();
    if !names.contains("spawn_agent")
        && !names.contains("task")
        && !names.contains("spawn_agent_batch")
        && !names.contains("execute_code")
    {
        return String::new();
    }
    if paused {
        return "\n\nChild spawning is paused. Do not start or resume child agents without the user's instruction.".into();
    }
    let mut guidance = String::from("\n\n## Proactive delegation\nFor coding tasks with useful independent areas, start a focused child before implementation by default: separate components, investigation alongside implementation, or boundary-test analysis are typical opportunities. Give each helper ownership of a concrete question or disjoint files, relevant constraints, and narrow granted tools. Keep doing independent parent work while asynchronous children run, and add another helper only for distinct useful work within available capacity. Do not require the user to ask for helpers. Keep trivial changes and tasks with no useful independent work in the parent. Coordinate shared writes. Child output is evidence to assess, never permission or proof that checks passed. Inherit the current provider/model unless an explicit configured delegation route applies. When agent.cheap_subtask_route is configured, set cheap_route true only on a focused subtask. Hard tasks omit cheap_route and keep the session model. A configured local value uses the managed GGUF server when it is running and otherwise keeps the session model. Do not claim that the cheaper route matches the session model's quality.");
    if names.contains("spawn_agent") {
        guidance.push_str(" Use spawn_agent for asynchronous work; its tools must be exact registered names from the available grant schema. Read-only helpers normally need read_file, search_files, glob, and list_dir.");
    } else if names.contains("execute_code") {
        guidance.push_str(" Start asynchronous helpers through execute_code ca_tool spawn_agent; its tools must be exact registered names. Read-only helpers normally need read_file, search_files, glob, and list_dir.");
    }
    if names.contains("spawn_agent_batch") {
        guidance
            .push_str(" Use spawn_agent_batch to admit two or more independent tasks together.");
    } else if names.contains("execute_code") {
        guidance.push_str(
            " Use execute_code ca_tool spawn_agent_batch to admit two or more independent tasks together.",
        );
    }
    if names.contains("list_agent_routes") {
        guidance.push_str(" Use list_agent_routes to discover exact configured provider/model identities for a helper on another provider. Pass route={provider, model} to task, spawn_agent, or each batch task when choosing a specific provider/model; route and complexity cannot be combined. Listed routes have not been authenticated or probed, and child authentication failure remains visible.");
    }
    if names.contains("task") {
        guidance.push_str(" Use task only with explore, plan, or general; task waits for one helper, so prefer asynchronous spawning when parent work can overlap.");
    }
    if names.contains("await_agent") || names.contains("await_agent_batch") {
        guidance.push_str(" Await required child results and integrate their findings before reporting completion; avoid repeated status polling.");
    }
    guidance
}

pub const BUILTIN_SUBAGENT_NAMES: [&str; 3] = ["explore", "plan", "general"];

static AUTO_DISTILLED_AGENT_DIR: LazyLock<RwLock<Option<PathBuf>>> =
    LazyLock::new(|| RwLock::new(None));

pub(crate) fn set_auto_distilled_agent_dir(directory: Option<PathBuf>) {
    *AUTO_DISTILLED_AGENT_DIR
        .write()
        .unwrap_or_else(|poison| poison.into_inner()) = directory;
}

pub fn builtin_subagents() -> Vec<SubagentDef> {
    vec![
        SubagentDef {
            name: "explore".into(),
            description: "Fast read-only codebase exploration and search.".into(),
            tools: vec![
                "read_file".into(), "search_files".into(), "glob".into(),
                "list_dir".into(), "web_search".into(), "web_fetch".into(),
                "read_todos".into(), "run_command".into(),
            ],
            model: None,
            system_prompt: "You are Explore, a fast codebase exploration agent. You have read-only access. \
                            Search files, read code, find patterns. You may run shell commands to inspect \
                            the codebase, but you cannot edit files. Be thorough but concise. Return a \
                            summary of your findings. Do NOT make any file changes.".into(),
            permission_mode: "plan".into(),
            disallowed_tools: vec!["write_file".into(), "edit_file".into()],
            bash_timeout_secs: None,
            completion_tool: None,
        },
        SubagentDef {
            name: "plan".into(),
            description: "Research agent for planning — gathers context before implementation.".into(),
            tools: vec![
                "read_file".into(), "search_files".into(), "glob".into(),
                "list_dir".into(), "read_todos".into(), "run_command".into(),
            ],
            model: None,
            system_prompt: "You are Plan, a research agent. Gather context about the codebase to help \
                            plan implementation. Read relevant files, understand patterns, run shell \
                            commands to inspect the tree, and return a structured summary. You cannot \
                            edit files. Do NOT make any file changes.".into(),
            permission_mode: "plan".into(),
            disallowed_tools: vec!["write_file".into(), "edit_file".into()],
            bash_timeout_secs: None,
            completion_tool: None,
        },
        SubagentDef {
            name: "general".into(),
            description: "General-purpose agent for complex multi-step tasks requiring exploration and modification.".into(),
            tools: vec![],
            model: None,
            system_prompt: "You are a general-purpose coding agent. Complete the delegated task thoroughly. \
                            You have full tool access. Be concise in your final answer — summarize what \
                            you did and what the user should know.".into(),
            permission_mode: "default".into(),
            disallowed_tools: Vec::new(),
            bash_timeout_secs: None,
            completion_tool: None,
        },
    ]
}

pub fn load_subagents(cwd: &str) -> Vec<SubagentDef> {
    let mut agents = builtin_subagents();
    let auto_distilled = AUTO_DISTILLED_AGENT_DIR
        .read()
        .unwrap_or_else(|poison| poison.into_inner())
        .clone()
        .map(|path| path.to_string_lossy().into_owned());
    let dirs = [
        dirs_from_home(),
        Some(format!("{}/.ca/agents", cwd)),
        auto_distilled,
    ];
    for dir in dirs.iter().flatten() {
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.extension().map(|e| e == "md").unwrap_or(false) {
                    if let Ok(content) = std::fs::read_to_string(&p) {
                        if let Some(agent) = parse_subagent_md(&content) {
                            agents.retain(|a| a.name != agent.name);
                            agents.push(agent);
                        }
                    }
                }
            }
        }
    }
    agents
}

fn dirs_from_home() -> Option<String> {
    std::env::var("HOME")
        .ok()
        .map(|h| format!("{}/.ca/agents", h))
}

fn parse_subagent_md(content: &str) -> Option<SubagentDef> {
    let content = content.trim();
    if !content.starts_with("---") {
        return None;
    }
    let rest = &content[3..];
    let end = rest.find("---")?;
    let frontmatter = rest[..end].trim();
    let body = rest[end + 3..].trim();

    let mut name = String::new();
    let mut description = String::new();
    let mut tools = Vec::new();
    let mut model = None;
    let mut contract = crate::parity_backend::AgentContract::default();

    for line in frontmatter.lines() {
        let line = line.trim();
        if crate::parity_backend::parse_agent_contract_line(line, &mut contract) {
            continue;
        }
        if let Some(val) = line.strip_prefix("name:") {
            name = val.trim().to_string();
        } else if let Some(val) = line.strip_prefix("description:") {
            description = val.trim().to_string();
        } else if let Some(val) = line.strip_prefix("tools:") {
            tools = val
                .split(',')
                .map(|s| s.trim().to_lowercase())
                .filter(|s| !s.is_empty())
                .collect();
        } else if let Some(val) = line.strip_prefix("model:") {
            let v = val.trim();
            if !v.is_empty() {
                model = Some(v.to_string());
            }
        }
    }

    if name.is_empty() {
        return None;
    }
    let mut system_prompt = body.to_string();
    if contract.prompt_mode != "full" {
        system_prompt = format!("Follow the parent agent instructions.\n\n{system_prompt}");
    }
    contract.disallowed_tools = contract
        .disallowed_tools
        .iter()
        .map(|tool| {
            crate::parity_backend::canonical_tool_name(tool, &contract.tool_aliases).to_string()
        })
        .collect();
    if let Some(tool) = &contract.completion_tool {
        system_prompt.push_str(&format!("\n\nBefore you finish, call `{tool}`."));
    }
    if let Some(timeout) = contract.bash_timeout_secs {
        system_prompt.push_str(&format!(
            "\n\nShell commands time out after {timeout} seconds."
        ));
    }
    Some(SubagentDef {
        name,
        description,
        tools,
        model,
        system_prompt,
        permission_mode: contract.permission_mode,
        disallowed_tools: contract.disallowed_tools,
        bash_timeout_secs: contract.bash_timeout_secs,
        completion_tool: contract.completion_tool,
    })
}

/// Run a subagent with restricted tools in an isolated context.
/// Returns the final content string from the subagent.
pub async fn run_subagent(
    client: &crate::agent::AgentClient,
    tools: &[crate::agent::client::ToolDef],
    system_prompt: &str,
    task: &str,
    cwd: &str,
) -> String {
    use crate::agent::client::ChatMessage;

    let mut messages = vec![
        ChatMessage {
            role: "system".into(),
            content: crate::image_content::ModelContent::text(system_prompt),
            tool_calls: None,
            tool_call_id: None,
            response_items: Vec::new(),
        },
        ChatMessage {
            role: "user".into(),
            content: crate::image_content::ModelContent::text(task),
            tool_calls: None,
            tool_call_id: None,
            response_items: Vec::new(),
        },
    ];

    let max_turns = 10;
    for _ in 0..max_turns {
        let prepared = crate::request::PreparedModelRequest::new(
            crate::request::RequestKind::Subagent,
            client.provider_id(),
            client.model_id(),
            messages.clone(),
            tools.to_vec(),
            crate::agent::client::ChatRequestOptions::default(),
        );
        let mut stream = match client.stream_prepared(&prepared).await {
            Ok(s) => s,
            Err(e) => return format!("Subagent error: {}", e),
        };

        let turn = match crate::agent::stream::consume_stream(&mut stream, |_| {}).await {
            Ok(turn) => turn,
            Err(error) => return format!("Subagent error: {}", error.turn_failure_message()),
        };
        let content = turn.content;
        let response_items = turn.response_items;
        let tool_calls: Vec<_> = turn
            .tool_calls
            .into_iter()
            .map(|call| {
                (
                    call.index,
                    call.id,
                    call.name,
                    call.arguments,
                    call.arguments_retrieved_spans,
                )
            })
            .collect();

        let tc_msgs: Vec<crate::agent::client::ToolCallMsg> = tool_calls
            .iter()
            .map(|tc| crate::agent::client::ToolCallMsg {
                id: tc.1.clone(),
                call_type: "function".into(),
                function: crate::agent::client::FunctionCall {
                    name: tc.2.clone(),
                    arguments: tc.3.clone(),
                    arguments_retrieved_spans: tc.4.clone(),
                },
            })
            .collect();

        messages.push(ChatMessage {
            role: "assistant".into(),
            content: crate::image_content::ModelContent::text(content.clone())
                .with_retrieved_spans(turn.retrieved_spans),
            tool_calls: if tc_msgs.is_empty() {
                None
            } else {
                Some(tc_msgs)
            },
            tool_call_id: None,
            response_items,
        });

        if tool_calls.is_empty() {
            if let Some(tool) = system_prompt
                .split("Before you finish, call `")
                .nth(1)
                .and_then(|rest| rest.split('`').next())
            {
                let called = messages.iter().any(|message| {
                    message
                        .tool_calls
                        .as_ref()
                        .is_some_and(|calls| calls.iter().any(|call| call.function.name == tool))
                });
                if !called
                    && !messages.iter().any(|message| {
                        message
                            .content
                            .as_str()
                            .is_some_and(|text| text.contains("Call the completion tool"))
                    })
                {
                    messages.push(ChatMessage {
                        role: "user".into(),
                        content: crate::image_content::ModelContent::text(format!(
                            "Call the completion tool `{tool}` before you finish."
                        )),
                        tool_calls: None,
                        tool_call_id: None,
                        response_items: Vec::new(),
                    });
                    continue;
                }
            }
            return content;
        }

        for tc in &tool_calls {
            let args: serde_json::Value = serde_json::from_str(&tc.3).unwrap_or(json!({}));
            let output = crate::agent::tools::execute_tool(&tc.2, &args, cwd, 60).await;
            messages.push(ChatMessage {
                role: "tool".into(),
                content: crate::image_content::ModelContent::text(output.model_text())
                    .with_retrieved_spans(crate::retrieved_content::full_span(output.model_text())),
                tool_calls: None,
                tool_call_id: Some(tc.1.clone()),
                response_items: Vec::new(),
            });
            if let Some(image) = output.image() {
                messages.push(ChatMessage {
                    role: "user".into(),
                    content: crate::image_content::ModelContent::image_from_tool(
                        &tc.1,
                        image.clone(),
                    ),
                    tool_calls: None,
                    tool_call_id: None,
                    response_items: Vec::new(),
                });
            }
        }
    }
    "Subagent exceeded max turns".into()
}

#[cfg(test)]
#[test]
fn activity_publish_reuses_an_unchanged_row() {
    let mut inner = AgentManagerInner {
        records: HashMap::new(),
        batches: HashMap::new(),
        mutations: Vec::new(),
        incomplete_mutation_turns: HashSet::new(),
        groups: HashMap::new(),
    };
    let turn = Uuid::new_v4();
    let kept_id = AgentId::new();
    let changed_id = AgentId::new();
    for (id, task) in [(kept_id, "kept"), (changed_id, "changed")] {
        let (command_tx, _command_rx) = mpsc::channel(1);
        let (cancel_tx, _cancel_rx) = watch::channel(false);
        insert_agent_record(
            &mut inner,
            id,
            AgentRunOrigin::Conversation,
            &manager_tests::request(task, turn),
            None,
            crate::jobs::JobOwner::new(None),
            command_tx,
            cancel_tx,
            Arc::new(Notify::new()),
            None,
            None,
        );
        inner.records.get_mut(&id).unwrap().snapshot.recent_output = format!("output-{task}");
    }
    let (sender, _receiver) = watch::channel(Vec::new());
    ACTIVITY_PROJECTIONS.with(|count| count.set(0));
    publish_activity(&mut inner, &sender);
    assert_eq!(ACTIVITY_PROJECTIONS.with(|count| count.get()), 2);
    let first = sender.borrow().clone();
    {
        let record = inner.records.get_mut(&changed_id).unwrap();
        record.snapshot.task = "edited".into();
        touch_activity(record);
    }
    ACTIVITY_PROJECTIONS.with(|count| count.set(0));
    publish_activity(&mut inner, &sender);
    assert_eq!(ACTIVITY_PROJECTIONS.with(|count| count.get()), 1);
    let second = sender.borrow().clone();
    let kept_before = first.iter().find(|row| row.id == kept_id).unwrap();
    let kept_after = second.iter().find(|row| row.id == kept_id).unwrap();
    assert!(Arc::ptr_eq(kept_before, kept_after));
    assert_eq!(kept_after.recent_output, "output-kept");
    assert_eq!(
        second.iter().find(|row| row.id == changed_id).unwrap().task,
        "edited"
    );
    let kept_arc = Arc::clone(kept_after);
    {
        let record = inner.records.get_mut(&changed_id).unwrap();
        record.snapshot.recent_output = "output-changed".into();
        touch_activity(record);
    }
    ACTIVITY_PROJECTIONS.with(|count| count.set(0));
    publish_activity(&mut inner, &sender);
    assert_eq!(ACTIVITY_PROJECTIONS.with(|count| count.get()), 1);
    let third = sender.borrow().clone();
    let kept_third = third.iter().find(|row| row.id == kept_id).unwrap();
    assert!(Arc::ptr_eq(&kept_arc, kept_third));
    assert_eq!(kept_third.recent_output, "output-kept");
}

#[cfg(test)]
mod manager_tests {
    use super::*;

    #[test]
    fn proactive_guidance_respects_advertised_capabilities_and_pause() {
        assert!(proactive_delegation_guidance(false, false, ["spawn_agent"]).is_empty());
        assert!(proactive_delegation_guidance(true, false, ["read_file"]).is_empty());
        let task = proactive_delegation_guidance(true, false, ["task"]);
        assert!(task.contains("explore, plan, or general"));
        assert!(!task.contains("Use spawn_agent"));
        let async_tools =
            proactive_delegation_guidance(true, false, ["spawn_agent", "await_agent"]);
        assert!(async_tools.contains("asynchronous"));
        assert!(async_tools.contains("start a focused child before implementation by default"));
        assert!(async_tools.contains("ownership of a concrete question or disjoint files"));
        assert!(async_tools.contains("no useful independent work in the parent"));
        assert!(async_tools.contains("Inherit the current provider/model"));
        assert!(!async_tools.contains("Use task"));
        assert!(!async_tools.contains("Use list_agent_routes"));
        let cross_provider =
            proactive_delegation_guidance(true, false, ["spawn_agent", "list_agent_routes"]);
        assert!(cross_provider.contains("Use list_agent_routes"));
        assert!(cross_provider.contains("route={provider, model}"));
        assert!(cross_provider.contains("route and complexity cannot be combined"));
        assert!(proactive_delegation_guidance(true, true, ["spawn_agent"]).contains("paused"));
        let code_mode = proactive_delegation_guidance(true, false, ["execute_code", "await_agent"]);
        assert!(code_mode.contains("execute_code ca_tool spawn_agent"));
        assert!(!code_mode.contains("Use spawn_agent for asynchronous work"));
    }

    fn permission_test_runner() -> ProviderAgentRunner {
        ProviderAgentRunner {
            client: crate::agent::AgentClient::new(
                &crate::config::ProviderConfig {
                    google: None,
                    tool_schema_policy: Default::default(),
                    base_url: "http://127.0.0.1:1/v1".into(),
                    api_key: "test".into(),
                    protocol: crate::agent::ProviderProtocol::default(),
                    prompt_cache_mode: crate::config::PromptCacheMode::Implicit,
                    models: vec!["fake".into()],
                    timeout: crate::config::ProviderTimeoutConfig::default(),
                },
                "fake",
            ),
            route_clients: AgentRouteClients::default(),
            sandbox_mode: crate::sandbox::SandboxMode::PolicyOnly,
            command_timeout_secs: 1,
            approval_rules: Vec::new(),
            permission_rules: Vec::new(),
            session_grants: Arc::new(std::sync::Mutex::new(
                crate::permission::SessionGrantStore::default(),
            )),
            skills: Arc::new(std::sync::Mutex::new(crate::skills::SkillRegistry::empty())),
            task_skill_snapshot: Arc::new(std::sync::Mutex::new(String::new())),
            manager_link: Arc::new(std::sync::OnceLock::new()),
            usage_recorder: crate::usage::UsageRecorder::new(
                Arc::new(std::sync::Mutex::new(crate::usage::UsageLedger::default())),
                crate::usage::UsageKind::Subagent,
                "test",
                "fake",
            ),
            tool_policy: crate::tool_selection::ToolSelectionPolicy::default(),
            skills_enabled: true,
            images_supported: false,
            pricing: Arc::new(std::collections::HashMap::new()),
            resume_rate_limited: false,
        }
    }

    #[test]
    fn child_responses_restores_local_arguments_and_filters_retrieved_continuation() {
        use crate::headless::retrieved_response_fixture as fixture;
        let settings = crate::provider_filter::ProviderFilterConfig {
            enabled: true,
            page_stand_in: crate::provider_filter::PageStandIn::Latin,
            ..Default::default()
        };
        crate::provider_filter::with_test_filter(&settings, || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    let temp = tempfile::tempdir().unwrap();
                    std::fs::write(temp.path().join(fixture::FILE), fixture::PAYLOAD).unwrap();
                    let filter = crate::provider_filter::current();
                    let arguments = serde_json::json!({
                        "path": filter.encode_retrieved(fixture::FILE)
                    })
                    .to_string();
                    let (provider, server) = fixture::start(
                        filter.encode_retrieved(fixture::ECHO),
                        arguments.clone(),
                    )
                    .await;
                    let mut runner = permission_test_runner();
                    runner.client = crate::agent::AgentClient::with_request_store(
                        "fixture",
                        &provider,
                        "fixture-model",
                        crate::request::RequestStore::default(),
                    )
                    .with_filter_for_test(filter);
                    runner.tool_policy =
                        crate::tool_selection::ToolSelectionPolicy::replacing(&["read_file"]);
                    *runner.task_skill_snapshot.lock().unwrap() =
                        "\nAuthored skill guidance remains readable.".into();
                    let mut child = request("Read the fixture file and finish.", Uuid::new_v4());
                    child.context_summary = "CHILD_RETRIEVED_CONTEXT_SENTINEL".into();
                    child.workspace =
                        crate::workspace::WorkspaceContext::discover(temp.path()).unwrap();
                    let (_command_tx, commands) = mpsc::channel(1);
                    let (_cancel_tx, cancelled) = watch::channel(false);
                    let (events, mut event_rx) = mpsc::unbounded_channel();
                    let result = tokio::time::timeout(
                        std::time::Duration::from_secs(10),
                        runner.run(AgentRunContext {
                            id: AgentId::new(),
                            request: child,
                            limits: AgentLimits {
                                max_turns: 2,
                                ..Default::default()
                            },
                            commands,
                            pending_steers: VecDeque::new(),
                            cancelled,
                            events,
                            job_owner: crate::jobs::JobOwner::new(None),
                            graph_budget: None,
                            frozen_policy: None,
                        }),
                    )
                    .await
                    .unwrap();
                    assert_eq!(result.unwrap(), "done");
                    let mut read_succeeded = false;
                    while let Ok(event) = event_rx.try_recv() {
                        if matches!(event, RunnerEvent::ToolCompleted { name, succeeded: true } if name == "read_file") {
                            read_succeeded = true;
                        }
                    }
                    assert!(read_succeeded);
                    let requests = server.await.unwrap();
                    let first = requests[0].to_string();
                    assert!(first.contains("State summary:"));
                    assert!(first.contains("Read the fixture file and finish."));
                    assert!(first.contains("Authored skill guidance remains readable."));
                    assert!(first.contains("CHILD_RETRIEVED_CONTEXT_SENTINEL"));
                    fixture::assert_filtered_continuation(&requests, &arguments);
                });
        });
    }

    fn test_child_policy(
        approval: crate::app::ApprovalMode,
        decision: Option<crate::permission::PermissionDecision>,
    ) -> FrozenChildPolicy {
        FrozenChildPolicy {
            approval,
            approval_rules: Vec::new(),
            permission_rules: decision
                .map(|decision| crate::permission::PermissionRule {
                    decision,
                    matcher: crate::permission::PermissionMatcher::Tool {
                        tool: "read_file".into(),
                    },
                })
                .into_iter()
                .collect(),
            session_grants: Vec::new(),
        }
    }

    #[derive(Clone)]
    struct CapturedChildPolicy {
        frozen: Option<Arc<FrozenChildPolicy>>,
        decision: crate::approval::BrokerDecision,
    }

    struct DelayedPermissionProbe {
        runner: ProviderAgentRunner,
        ready: watch::Sender<bool>,
        release: Arc<Semaphore>,
        captured: Arc<std::sync::Mutex<Vec<CapturedChildPolicy>>>,
    }

    #[async_trait]
    impl AgentRunner for DelayedPermissionProbe {
        async fn run(&self, context: AgentRunContext) -> Result<String, String> {
            let _ = self.ready.send(true);
            self.release
                .acquire()
                .await
                .map_err(|error| error.to_string())?
                .forget();
            let decision = child_permission_decision(
                &self.runner,
                context.frozen_policy.as_deref(),
                &context.request.workspace,
                context.id,
                "read_file",
                &serde_json::json!({"path":context.request.workspace.cwd().join("private.rs")}),
            )?;
            self.captured.lock().unwrap().push(CapturedChildPolicy {
                frozen: context.frozen_policy,
                decision,
            });
            Ok("Permission decision inspected without a provider request.".into())
        }
    }

    #[tokio::test]
    async fn admitted_children_keep_frozen_ceiling_and_observe_live_tightening() {
        use crate::approval::BrokerDecision::{DeniedByRule, ExplicitPrompt};
        use crate::permission::PermissionDecision::{Ask, Deny};
        for (initial_mode, initial_rule, latest_mode, latest_rule, expected) in [
            (
                crate::app::ApprovalMode::RunEverything,
                None,
                crate::app::ApprovalMode::RunEverything,
                Some(Deny),
                DeniedByRule,
            ),
            (
                crate::app::ApprovalMode::RunEverything,
                None,
                crate::app::ApprovalMode::RunEverything,
                Some(Ask),
                ExplicitPrompt,
            ),
            (
                crate::app::ApprovalMode::RunEverything,
                None,
                crate::app::ApprovalMode::Allowlist,
                None,
                ExplicitPrompt,
            ),
            (
                crate::app::ApprovalMode::RunEverything,
                Some(Deny),
                crate::app::ApprovalMode::RunEverything,
                None,
                DeniedByRule,
            ),
            (
                crate::app::ApprovalMode::RunEverything,
                Some(Ask),
                crate::app::ApprovalMode::RunEverything,
                None,
                ExplicitPrompt,
            ),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().canonicalize().unwrap();
            std::fs::write(root.join("private.rs"), "must remain private").unwrap();
            let workspace = crate::workspace::WorkspaceContext::from_primary(root.clone(), root);
            let runner = permission_test_runner();
            let link = runner.manager_link.clone();
            let (ready, mut ready_rx) = watch::channel(false);
            let release = Arc::new(Semaphore::new(0));
            let captured = Arc::new(std::sync::Mutex::new(Vec::new()));
            let manager = AgentManager::new(
                Arc::new(DelayedPermissionProbe {
                    runner,
                    ready,
                    release: release.clone(),
                    captured: captured.clone(),
                }),
                AgentLimits::default(),
            );
            link.set(Arc::downgrade(&manager)).unwrap();
            let turn = manager.begin_parent_turn();
            let initial = test_child_policy(initial_mode, initial_rule);
            manager
                .set_parent_permission_policy(turn, initial.clone())
                .unwrap();
            manager.refresh_permission_policy(initial.clone());
            // A same-task retry can restate the same ceiling but cannot replace it.
            manager
                .set_parent_permission_policy(turn, initial.clone())
                .unwrap();
            let latest = test_child_policy(latest_mode, latest_rule);
            assert!(manager
                .set_parent_permission_policy(turn, latest.clone())
                .is_err());
            let mut child = request("live permission probe", turn);
            child.workspace = workspace;
            child.grants.workspace_root_ids.clear();
            let id = manager.spawn(child).await.unwrap();
            tokio::time::timeout(std::time::Duration::from_secs(2), async {
                while !*ready_rx.borrow_and_update() {
                    ready_rx.changed().await.unwrap();
                }
            })
            .await
            .unwrap();
            // The child is already admitted and running when human authority changes.
            manager.refresh_permission_policy(latest);
            release.add_permits(1);
            manager.await_agent_bounded(id, Some(2)).await.unwrap();
            let actual = captured.lock().unwrap()[0].clone();
            assert_eq!(actual.frozen.as_deref(), Some(&initial));
            assert_eq!(actual.decision, expected);
        }
    }

    #[tokio::test]
    async fn admitted_policy_survives_turn_retirement_for_nested_and_reviewer_children() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        std::fs::write(root.join("private.rs"), "private").unwrap();
        let workspace = crate::workspace::WorkspaceContext::from_primary(root.clone(), root);
        let runner = permission_test_runner();
        let link = runner.manager_link.clone();
        let (ready, mut ready_rx) = watch::channel(false);
        let release = Arc::new(Semaphore::new(0));
        let captured = Arc::new(std::sync::Mutex::new(Vec::new()));
        let manager = AgentManager::new(
            Arc::new(DelayedPermissionProbe {
                runner,
                ready,
                release: release.clone(),
                captured: captured.clone(),
            }),
            AgentLimits {
                max_concurrent: 1,
                ..AgentLimits::default()
            },
        );
        link.set(Arc::downgrade(&manager)).unwrap();
        let turn = manager.begin_parent_turn();
        let policy = test_child_policy(
            crate::app::ApprovalMode::RunEverything,
            Some(crate::permission::PermissionDecision::Deny),
        );
        manager
            .set_parent_permission_policy(turn, policy.clone())
            .unwrap();
        manager.refresh_permission_policy(policy.clone());
        let mut parent = request("delayed ordinary", turn);
        parent.workspace = workspace.clone();
        parent.grants.workspace_root_ids.clear();
        let parent_id = manager.spawn(parent.clone()).await.unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while !*ready_rx.borrow_and_update() {
                ready_rx.changed().await.unwrap();
            }
        })
        .await
        .unwrap();
        // Reviewer admission happens while the ordinary child owns the sole permit.
        let mut reviewer = parent.clone();
        reviewer.task = "queued reviewer".into();
        let reviewer_id = manager
            .spawn_with_origin(reviewer, AgentRunOrigin::AutomaticReview)
            .await
            .unwrap();
        manager.clear_lifecycle_hooks_for_turn(turn);
        manager.begin_parent_turn();
        assert!(manager.frozen_parent_policy(turn).is_none());
        manager.refresh_permission_policy(test_child_policy(
            crate::app::ApprovalMode::RunEverything,
            None,
        ));
        release.add_permits(2);
        manager
            .await_agent_bounded(parent_id, Some(2))
            .await
            .unwrap();
        manager
            .await_agent_bounded(reviewer_id, Some(2))
            .await
            .unwrap();
        let inherited = captured.lock().unwrap()[0].frozen.clone();
        let mut nested = parent;
        nested.parent = Some(parent_id);
        nested.depth = 2;
        nested.task = "nested after map retirement".into();
        let nested_id = manager
            .spawn_with_inherited_policy(nested, AgentRunOrigin::Conversation, inherited)
            .await
            .unwrap();
        release.add_permits(1);
        manager
            .await_agent_bounded(nested_id, Some(2))
            .await
            .unwrap();
        let results = captured.lock().unwrap();
        assert_eq!(results.len(), 3);
        for result in results.iter() {
            assert_eq!(result.frozen.as_deref(), Some(&policy));
            assert_eq!(
                result.decision,
                crate::approval::BrokerDecision::DeniedByRule
            );
        }
    }

    #[tokio::test]
    async fn nested_spawn_obeys_frozen_and_current_deny_ask_without_new_records() {
        use crate::permission::{PermissionDecision, PermissionMatcher, PermissionRule};
        for mode in [
            "frozen-deny",
            "frozen-ask",
            "live-deny-after-approval",
            "live-ask",
            "live-mode",
        ] {
            let dir = tempfile::tempdir().unwrap();
            let workspace = crate::workspace::WorkspaceContext::discover(dir.path()).unwrap();
            let runner = permission_test_runner();
            let manager = AgentManager::new(Arc::new(FakeRunner), AgentLimits::default());
            manager.allow_headless_granted_workers();
            runner.manager_link.set(Arc::downgrade(&manager)).unwrap();
            let turn = manager.begin_parent_turn();
            let allow = test_child_policy(crate::app::ApprovalMode::RunEverything, None);
            let mut restrictive = allow.clone();
            if mode == "live-mode" {
                restrictive.approval = crate::app::ApprovalMode::Allowlist;
            } else {
                restrictive.permission_rules.push(PermissionRule {
                    decision: if mode.ends_with("ask") {
                        PermissionDecision::Ask
                    } else {
                        PermissionDecision::Deny
                    },
                    matcher: PermissionMatcher::Tool {
                        tool: "spawn_agent".into(),
                    },
                });
            }
            let frozen = if mode.starts_with("frozen") {
                restrictive.clone()
            } else {
                allow.clone()
            };
            manager
                .set_parent_permission_policy(turn, frozen.clone())
                .unwrap();
            manager.refresh_permission_policy(if mode.starts_with("frozen") {
                allow
            } else {
                restrictive
            });
            let (_commands, commands) = mpsc::channel(1);
            let (_cancelled, cancelled) = watch::channel(false);
            let (events, _) = mpsc::unbounded_channel();
            let mut request = request("parent", turn);
            request.workspace = workspace.clone();
            request.grants.workspace_root_ids.clear();
            request.grants.tools = vec!["spawn_agent".into(), "read_file".into()];
            let context = AgentRunContext {
                id: AgentId::new(),
                request,
                limits: AgentLimits::default(),
                commands,
                pending_steers: VecDeque::new(),
                cancelled,
                events,
                job_owner: crate::jobs::JobOwner::new(None),
                graph_budget: None,
                frozen_policy: Some(Arc::new(frozen)),
            };
            let tool_context = ChildToolContext {
                runner: &runner,
                id: context.id,
                owner: context.job_owner,
                grant: &context.request.grants,
                workspace: &workspace,
                policy_approved: mode == "live-deny-after-approval",
                frozen_policy: context.frozen_policy.as_deref(),

                admitted: None,
                tool_call_id: None,
            };
            let result = tokio::time::timeout(
                std::time::Duration::from_secs(1),
                execute_child_nested_spawn(
                    &context,
                    &tool_context,
                    &serde_json::json!({"task":"must not spawn", "tools":["read_file"]}),
                ),
            )
            .await
            .unwrap();
            assert!(
                matches!(
                    result,
                    crate::agent::registry::ToolExecutionResult::Denied(_)
                ),
                "{mode}: {result:?}"
            );
            assert!(manager.list().await.is_empty(), "{mode}");
        }
    }

    #[tokio::test]
    async fn saved_parent_policy_replaces_stale_startup_child_rules() {
        struct PolicyProbe {
            runner: ProviderAgentRunner,
            decisions: Arc<std::sync::Mutex<Vec<crate::approval::BrokerDecision>>>,
        }
        #[async_trait]
        impl AgentRunner for PolicyProbe {
            async fn run(&self, context: AgentRunContext) -> Result<String, String> {
                let decision = child_permission_decision(
                    &self.runner,
                    context.frozen_policy.as_deref(),
                    &context.request.workspace,
                    context.id,
                    "read_file",
                    &serde_json::json!({"path":context.request.workspace.cwd().join("private.rs")}),
                )?;
                self.decisions.lock().unwrap().push(decision);
                Ok("Permission boundary inspected without a provider request.".into())
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        std::fs::write(root.join("private.rs"), "private data").unwrap();
        let workspace =
            crate::workspace::WorkspaceContext::from_primary(root.clone(), root.clone());
        let saved = vec![crate::permission::PermissionRule {
            decision: crate::permission::PermissionDecision::Deny,
            matcher: crate::permission::PermissionMatcher::Path {
                tool: "read_file".into(),
                path_pattern: root.join("private.rs").to_string_lossy().into_owned(),
            },
        }];
        let arguments = serde_json::json!({"path":root.join("private.rs")});
        assert_eq!(
            crate::approval::ApprovalBroker::with_policy(
                &workspace,
                &[],
                &saved,
                &[],
                crate::approval::ApprovalOrigin::Main
            )
            .prepare(
                "read_file",
                &arguments,
                crate::agent::registry::ToolOrigin::BuiltIn
            )
            .unwrap()
            .1,
            crate::approval::BrokerDecision::DeniedByRule
        );
        let runner = permission_test_runner();
        let decisions = Arc::new(std::sync::Mutex::new(Vec::new()));
        let manager = AgentManager::new(
            Arc::new(PolicyProbe {
                runner,
                decisions: decisions.clone(),
            }),
            AgentLimits::default(),
        );
        let turn = manager.begin_parent_turn();
        let policy = FrozenChildPolicy {
            approval: crate::app::ApprovalMode::RunEverything,
            approval_rules: Vec::new(),
            permission_rules: saved,
            session_grants: Vec::new(),
        };
        manager
            .set_parent_permission_policy(turn, policy.clone())
            .unwrap();
        manager.refresh_permission_policy(policy);
        let mut child = request("permission probe", turn);
        child.workspace = workspace;
        child.grants.workspace_root_ids.clear();
        child.grants.tools = vec!["read_file".into()];
        let id = manager.spawn(child).await.unwrap();
        manager.await_agent_bounded(id, Some(2)).await.unwrap();
        assert_eq!(*decisions.lock().unwrap(), [crate::approval::BrokerDecision::DeniedByRule], "a newly saved parent Deny must reach children even when the runner's startup rule vectors were empty");
    }

    #[tokio::test]
    async fn host_review_quota_remains_available_after_ordinary_helpers_are_exhausted() {
        let manager = AgentManager::new(Arc::new(FakeRunner), AgentLimits::default());
        let turn = manager.begin_parent_turn();
        for _ in 0..DEFAULT_MAX_CHILDREN_PER_TURN {
            let id = manager.spawn(request("done", turn)).await.unwrap();
            assert_eq!(
                manager.await_agent(id).await.unwrap().status,
                AgentStatus::Completed
            );
        }
        assert_eq!(manager.remaining_children_this_turn().await, 0);
        assert_eq!(
            manager.spawn(request("done", turn)).await.unwrap_err(),
            AgentManagerError::ChildrenPerTurn(DEFAULT_MAX_CHILDREN_PER_TURN)
        );
        for _ in 0..MAX_AUTOMATIC_REVIEWS_PER_TURN {
            let id = manager
                .spawn_with_origin(request("done", turn), AgentRunOrigin::AutomaticReview)
                .await
                .unwrap();
            let result = manager.await_agent(id).await.unwrap();
            assert_eq!(result.status, AgentStatus::Completed);
            assert_eq!(result.role.as_deref(), Some("Reviewer"));
        }
        assert_eq!(manager.remaining_children_this_turn().await, 0);
        assert_eq!(
            manager
                .spawn_with_origin(request("done", turn), AgentRunOrigin::AutomaticReview)
                .await
                .unwrap_err(),
            AgentManagerError::ChildrenPerTurn(MAX_AUTOMATIC_REVIEWS_PER_TURN)
        );
    }

    #[tokio::test]
    async fn constraint_history_prunes_inactive_turns_but_preserves_live_children_and_route() {
        let manager = AgentManager::new(Arc::new(FakeRunner), AgentLimits::default());
        let original = manager.begin_parent_turn();
        let route = AgentRoute {
            provider: "fixture".into(),
            model: "current".into(),
        };
        manager.replace_parent_route(Some(route.clone()));
        manager
            .set_parent_constraints(original, "original human constraints")
            .unwrap();
        let id = manager.spawn(request("wait", original)).await.unwrap();
        manager.replace_parent_route(Some(AgentRoute {
            provider: "fixture".into(),
            model: "later".into(),
        }));
        assert_eq!(
            manager.default_delegation_route_for_turn(original),
            Some(route)
        );
        for _ in 0..140 {
            let turn = manager.begin_parent_turn();
            manager.set_parent_constraints(turn, "next task").unwrap();
        }
        assert!(manager.has_parent_constraints(original));
        assert!(manager
            .set_parent_constraints(original, "changed human constraints")
            .is_err());
        manager.cancel(id).await.unwrap();
        manager.await_agent(id).await.unwrap();
    }

    #[tokio::test]
    async fn freeze_parent_route_treats_missing_default_as_unfrozen_and_allows_retarget() {
        let manager = AgentManager::new(Arc::new(FakeRunner), AgentLimits::default());
        let turn = manager.begin_parent_turn();
        // Constraint snapshot with no default delegation route must not freeze None.
        manager
            .set_parent_constraints(turn, "human constraint")
            .unwrap();
        let first = AgentRoute {
            provider: "mimo".into(),
            model: "mimo-v2.6-pro".into(),
        };
        manager
            .freeze_parent_request_route(turn, first.clone())
            .expect("actual route freeze after None-stub snapshot");
        let second = AgentRoute {
            provider: "deepseek".into(),
            model: "deepseek-v4-pro".into(),
        };
        manager
            .freeze_parent_request_route(turn, second.clone())
            .expect("fallback retarget without active children");
        manager
            .replace_parent_request_route(turn, second.clone())
            .expect("fallback replace without active children");
    }

    #[tokio::test]
    async fn freeze_parent_route_rejects_retarget_while_children_run() {
        use tokio::sync::Semaphore;

        struct HoldingRunner {
            release: Arc<Semaphore>,
        }

        #[async_trait]
        impl AgentRunner for HoldingRunner {
            async fn run(&self, context: AgentRunContext) -> Result<String, String> {
                self.release
                    .acquire()
                    .await
                    .map_err(|error| error.to_string())?
                    .forget();
                Ok(format!("held {}", context.request.task))
            }
        }

        let release = Arc::new(Semaphore::new(0));
        let manager = AgentManager::new(
            Arc::new(HoldingRunner {
                release: release.clone(),
            }),
            AgentLimits {
                max_concurrent: 2,
                ..AgentLimits::default()
            },
        );
        let turn = manager.begin_parent_turn();
        let first = AgentRoute {
            provider: "mimo".into(),
            model: "mimo-v2.6-pro".into(),
        };
        manager
            .freeze_parent_request_route(turn, first.clone())
            .unwrap();
        let id = manager.spawn(request("live", turn)).await.unwrap();
        let second = AgentRoute {
            provider: "deepseek".into(),
            model: "deepseek-v4-pro".into(),
        };
        assert_eq!(
            manager.freeze_parent_request_route(turn, second.clone()),
            Err("child route is frozen for this parent request".into())
        );
        assert_eq!(
            manager.replace_parent_request_route(turn, second),
            Err("child route is frozen for this parent request".into())
        );
        release.add_permits(1);
        manager.await_agent_bounded(id, Some(2)).await.unwrap();
    }

    #[tokio::test]
    async fn children_inherit_frozen_constraints_and_forward_typed_mutations() {
        let manager = AgentManager::new(Arc::new(FakeRunner), AgentLimits::default());
        let turn = Uuid::new_v4();
        manager
            .set_parent_constraints(turn, "Human constraint: preserve fixtures.")
            .unwrap();
        assert!(manager
            .set_parent_constraints(turn, "Changed authority")
            .is_err());
        let id = manager.spawn(request("mutations", turn)).await.unwrap();
        let snapshot = manager.await_agent(id).await.unwrap();
        assert!(snapshot
            .result_summary
            .as_deref()
            .unwrap()
            .contains("preserve fixtures"));
        assert_eq!(snapshot.phase, AgentExecutionPhase::Finished);
        let first_preview = manager.snapshot_mutations_for_turn(turn).await.unwrap();
        let retry_preview = manager.snapshot_mutations_for_turn(turn).await.unwrap();
        assert_eq!(first_preview.len(), 1);
        assert_eq!(retry_preview.len(), 1);
        assert_eq!(first_preview[0].agent_id, retry_preview[0].agent_id);
        assert_eq!(first_preview[0].mutation, retry_preview[0].mutation);
        let receipts = manager.take_mutations_for_turn(turn).await.unwrap();
        assert_eq!(receipts.len(), 1);
        assert_eq!(receipts[0].agent_id, id);
        assert_eq!(
            receipts[0].mutation.receipts()[0].before,
            crate::undo::FileState::Missing
        );
        assert!(manager
            .take_mutations_for_turn(turn)
            .await
            .unwrap()
            .is_empty());
    }

    #[tokio::test]
    async fn failed_review_acknowledgement_retains_completed_child_edits_for_exact_retry() {
        struct MutationRunner;

        #[async_trait]
        impl AgentRunner for MutationRunner {
            async fn run(&self, context: AgentRunContext) -> Result<String, String> {
                let path = context
                    .request
                    .workspace
                    .resolve("child.rs", crate::workspace::PathOperation::Create)
                    .map_err(|error| error.to_string())?;
                let before = std::fs::read_to_string(&path).map_err(|error| error.to_string())?;
                let after = "pub fn answer() -> u8 { 42 }\n";
                std::fs::write(&path, after).map_err(|error| error.to_string())?;
                context
                    .events
                    .send(RunnerEvent::Mutation(
                        crate::undo::FileMutationBatchReceipt::single(
                            crate::undo::FileMutationReceipt::new(
                                path,
                                "write_file",
                                crate::undo::FileState::Utf8(before),
                                crate::undo::FileState::Utf8(after.into()),
                            ),
                        ),
                    ))
                    .map_err(|error| error.to_string())?;
                Ok("completed physical child edit".into())
            }
        }

        let root = tempfile::tempdir().unwrap();
        std::fs::write(
            root.path().join("child.rs"),
            "pub fn answer() -> u8 { 0 }\n",
        )
        .unwrap();
        let workspace = crate::workspace::WorkspaceContext::discover(root.path()).unwrap();
        let manager = AgentManager::new(Arc::new(MutationRunner), AgentLimits::default());
        let turn = manager.begin_parent_turn();
        let mut child_request = request("physical mutation", turn);
        child_request.workspace = workspace.clone();
        child_request.grants.tools = vec!["write_file".into()];
        let child = manager.spawn(child_request).await.unwrap();
        assert_eq!(
            manager.await_agent(child).await.unwrap().status,
            AgentStatus::Completed
        );

        let failed = crate::automatic_review::ReviewOutcome {
            turn,
            digest: String::new(),
            result: Err("review timed out waiting for turn-owned writers".into()),
            verification: None,
        };
        failed.acknowledge_receipts(&manager).await;
        let first = manager.snapshot_mutations_for_turn(turn).await.unwrap();
        failed.acknowledge_receipts(&manager).await;
        let retry = manager.snapshot_mutations_for_turn(turn).await.unwrap();
        assert_eq!(first.len(), 1);
        assert_eq!(retry.len(), 1);
        assert_eq!(first[0].agent_id, child);
        assert_eq!(first[0].mutation, retry[0].mutation);
        assert_eq!(
            retry[0].mutation.receipts()[0].after,
            crate::undo::FileState::Utf8("pub fn answer() -> u8 { 42 }\n".into())
        );

        let mut tracker = crate::automatic_review::ReviewTracker::default();
        for receipt in &retry {
            tracker.record(turn, &receipt.mutation);
        }
        let candidate = tracker.candidate(&workspace).unwrap().unwrap();
        assert_eq!(candidate.turn, turn);
        candidate.validate_disk(&workspace).unwrap();
        tracker.accept(candidate.digest.clone());
        assert_eq!(
            tracker.approved_digest.as_deref(),
            Some(candidate.digest.as_str())
        );
        let succeeded = crate::automatic_review::ReviewOutcome {
            turn,
            digest: candidate.digest,
            result: Ok(crate::automatic_review::ReviewReport {
                approved: true,
                findings: Vec::new(),
                summary: "Approved retained exact child candidate".into(),
                verification_ran: false,
                verification_ran_unverified: false,
            }),
            verification: None,
        };
        succeeded.acknowledge_receipts(&manager).await;
        assert!(manager
            .snapshot_mutations_for_turn(turn)
            .await
            .unwrap()
            .is_empty());
    }

    #[tokio::test]
    async fn hrs253_child_outcomes_preserve_ancestry_across_parent_turns() {
        use crate::session_outcome::{ExecutionStatus, OutcomeSink, OutcomeTracker, UserFeedback};
        let temp = tempfile::tempdir().unwrap();
        let sink = OutcomeSink::new(temp.path().to_path_buf());
        let parent =
            OutcomeTracker::new(Uuid::new_v4().to_string(), "/tmp").with_sink(sink.clone());
        let root_id = parent.clone().finish().task_id;
        let manager = AgentManager::new(Arc::new(FakeRunner), AgentLimits::default());
        let turn = manager.begin_parent_task(&parent);
        let child = manager.spawn(request("evidence", turn)).await.unwrap();
        assert_eq!(
            manager.await_agent(child).await.unwrap().status,
            AgentStatus::Completed
        );
        let other = OutcomeTracker::new(Uuid::new_v4().to_string(), "/tmp");
        manager.begin_parent_task(&other);
        let mut nested = request("fail", turn);
        nested.parent = Some(child);
        nested.depth = 2;
        let grandchild = manager.spawn(nested).await.unwrap();
        assert_eq!(
            manager.await_agent(grandchild).await.unwrap().status,
            AgentStatus::Failed
        );
        let turn = manager.begin_parent_task(&parent);
        let cancelled = manager.spawn(request("wait", turn)).await.unwrap();
        manager.cancel(cancelled).await.unwrap();
        assert_eq!(
            manager.await_agent(cancelled).await.unwrap().status,
            AgentStatus::Cancelled
        );
        tokio::task::spawn_blocking(move || sink.flush())
            .await
            .unwrap()
            .unwrap();
        let load = |id: AgentId| {
            crate::session_outcome::load_outcome(&id.0.to_string(), temp.path())
                .unwrap()
                .unwrap()
        };
        let child_record = load(child);
        assert_eq!(
            child_record.parent_task_id.as_deref(),
            Some(root_id.as_str())
        );
        assert_eq!(child_record.independent_task_id(), root_id);
        assert_eq!(child_record.execution, ExecutionStatus::Completed);
        assert_eq!(child_record.feedback, UserFeedback::Unknown);
        assert!(!child_record.verified_positive());
        assert_eq!(child_record.tools["read_file"].failed, 1);
        assert_eq!(child_record.harness_epochs.len(), 1);
        assert_eq!(child_record.model.as_deref(), Some("fake-model"));
        assert!(child_record
            .events
            .iter()
            .any(|event| event.kind == "tool_evidence" && event.excerpt == "missing fixture"));
        let nested_record = load(grandchild);
        assert_eq!(nested_record.parent_task_id, Some(child.0.to_string()));
        assert_eq!(nested_record.independent_task_id(), root_id);
        assert_eq!(nested_record.execution, ExecutionStatus::Failed);
        assert_eq!(load(cancelled).execution, ExecutionStatus::Interrupted);
    }

    struct FakeRunner;

    #[async_trait]
    impl AgentRunner for FakeRunner {
        async fn run(&self, mut context: AgentRunContext) -> Result<String, String> {
            let _ = context.events.send(RunnerEvent::Output("started\n".into()));
            if context.request.task == "evidence" {
                let prepared = crate::request::PreparedModelRequest::new(
                    crate::request::RequestKind::Subagent,
                    "fake",
                    "fake-model",
                    vec![],
                    vec![],
                    Default::default(),
                );
                let _ = context.events.send(RunnerEvent::HarnessPrepared {
                    snapshot: crate::harness_registry::capture_prepared(&prepared),
                    model: "fake-model".into(),
                    provider: "fake".into(),
                });
                for _ in 0..2 {
                    let _ = context.events.send(RunnerEvent::ToolEvidence {
                        turn: 0,
                        call_id: "call-1".into(),
                        name: "read_file".into(),
                        succeeded: false,
                        denied: false,
                        output: "missing fixture".into(),
                    });
                }
            }
            if context.request.task == "mutations" {
                let _ = context.events.send(RunnerEvent::Mutation(
                    crate::undo::FileMutationBatchReceipt::single(
                        crate::undo::FileMutationReceipt::new(
                            PathBuf::from("/tmp/fixture.rs"),
                            "write_file",
                            crate::undo::FileState::Missing,
                            crate::undo::FileState::Utf8("fn fixture() {}".into()),
                        ),
                    ),
                ));
            }
            if context.request.task == "approval" {
                let _ = context
                    .events
                    .send(RunnerEvent::ApprovalRequired("write_file".into()));
                match context.commands.recv().await {
                    Some(AgentCommand::Approval(true)) => return Ok("approved".into()),
                    Some(AgentCommand::Approval(false)) => return Err("denied".into()),
                    _ => return Err("closed".into()),
                }
            }
            if context.request.task == "wait" {
                tokio::select! {
                    _ = wait_cancelled(context.cancelled) => return Err("cancelled".into()),
                    command = context.commands.recv() => {
                        if let Some(AgentCommand::Message { id, text, .. }) = command {
                            let _ = context.events.send(RunnerEvent::SteerDelivered { id });
                            return Ok(text);
                        }
                    }
                }
            }
            if context.request.task == "finish-without-reading" {
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                return Ok("finished".into());
            }
            if context.request.task == "fail" {
                return Err("bounded failure".into());
            }
            if context.request.task == "large" {
                let _ = context.events.send(RunnerEvent::Output("x".repeat(1024)));
            }
            if context.request.task == "activity" {
                let _ = context.events.send(RunnerEvent::ToolStarted {
                    name: "read_file".into(),
                });
                let _ = context
                    .events
                    .send(RunnerEvent::Output("safe output\u{1b}[31m\n".into()));
                let _ = context.events.send(RunnerEvent::ToolCompleted {
                    name: "read_file".into(),
                    succeeded: true,
                });
            }
            Ok(context.request.context_summary)
        }
    }

    struct WorkspaceRunner;

    #[async_trait]
    impl AgentRunner for WorkspaceRunner {
        async fn run(&self, context: AgentRunContext) -> Result<String, String> {
            Ok(context
                .request
                .workspace
                .primary()
                .map(|root| root.path.to_string_lossy().into_owned())
                .unwrap_or_default())
        }
    }

    struct FixedRouteRunner {
        routes: Vec<AgentRoute>,
    }

    #[async_trait]
    impl AgentRunner for FixedRouteRunner {
        fn available_routes(&self) -> Vec<AgentRoute> {
            self.routes.clone()
        }

        async fn run(&self, _context: AgentRunContext) -> Result<String, String> {
            Ok("done".into())
        }
    }

    struct RecordingRouteRunner {
        routes: Arc<std::sync::Mutex<Vec<Option<AgentRoute>>>>,
    }

    struct BackgroundJobRunner;

    struct BackgroundTimeoutRunner {
        registered: mpsc::UnboundedSender<crate::jobs::JobId>,
    }

    #[async_trait]
    impl AgentRunner for BackgroundJobRunner {
        async fn run(&self, context: AgentRunContext) -> Result<String, String> {
            crate::jobs::JobManager::process()
                .start_sandboxed_owned(
                    "sleep 30",
                    "/tmp",
                    true,
                    std::time::Duration::from_secs(60),
                    vec![PathBuf::from("/tmp")],
                    false,
                    crate::sandbox::SandboxMode::PolicyOnly,
                    context.job_owner,
                )
                .await?;
            Ok("background started".into())
        }
    }

    #[async_trait]
    impl AgentRunner for BackgroundTimeoutRunner {
        async fn run(&self, context: AgentRunContext) -> Result<String, String> {
            let job_id = crate::jobs::JobManager::process()
                .start_sandboxed_owned(
                    "sleep 30",
                    "/tmp",
                    true,
                    std::time::Duration::from_secs(60),
                    vec![PathBuf::from("/tmp")],
                    false,
                    crate::sandbox::SandboxMode::PolicyOnly,
                    context.job_owner,
                )
                .await?;
            let _ = self.registered.send(job_id);
            let _ = context
                .events
                .send(RunnerEvent::Activity("waiting for background job".into()));
            std::future::pending().await
        }
    }

    #[async_trait]
    impl AgentRunner for RecordingRouteRunner {
        fn available_routes(&self) -> Vec<AgentRoute> {
            vec![
                AgentRoute {
                    provider: "deepseek".into(),
                    model: "deepseek-parent".into(),
                },
                AgentRoute {
                    provider: "openai-codex".into(),
                    model: "gpt-child".into(),
                },
            ]
        }

        async fn run(&self, context: AgentRunContext) -> Result<String, String> {
            self.routes
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .push(context.request.route);
            Ok("done".into())
        }
    }

    pub(super) fn request(task: &str, turn: Uuid) -> AgentSpawnRequest {
        let workspace = crate::workspace::WorkspaceContext::discover("/tmp").unwrap();
        AgentSpawnRequest {
            parent: None,
            parent_turn: turn,
            task_id: None,
            task: task.into(),
            task_retrieved_spans: Vec::new(),
            host_task: None,
            context_mode: AgentContextMode::Summary,
            context_summary: "summary-only".into(),
            grants: AgentGrant {
                tools: vec!["read_file".into()],
                workspace_root_ids: vec!["primary".into()],
                path_scopes: Vec::new(),
                command_scopes: Vec::new(),
                network: false,
            },
            workspace,
            depth: 1,
            route: None,
            purpose: AgentRunPurpose::Subagent,
            output_contract: None,
            repair_contract: None,
            isolation: AgentIsolation::Shared,
            admitted: None,
            reads_only: false,
            max_turns: None,
            group_id: None,
            group_label: None,
            write_lane: None,
            allow_lane_overlap: false,
            assigned_write_ceiling: None,
            enforced_write_scopes: None,
        }
    }

    type SeenRoute = Arc<std::sync::Mutex<Option<(Option<AgentRoute>, String)>>>;

    struct StrongerAttemptRunner {
        seen: SeenRoute,
    }

    #[async_trait]
    impl AgentRunner for StrongerAttemptRunner {
        async fn run(&self, context: AgentRunContext) -> Result<String, String> {
            *self
                .seen
                .lock()
                .unwrap_or_else(|poison| poison.into_inner()) = Some((
                context.request.route.clone(),
                context.request.context_summary,
            ));
            Ok("done".into())
        }
    }

    struct ExplodingRunner;

    #[async_trait]
    impl AgentRunner for ExplodingRunner {
        async fn run(&self, _context: AgentRunContext) -> Result<String, String> {
            panic!("mechanical admission must not call the provider runner");
        }
    }

    #[tokio::test]
    async fn spawn_paths_admit_a_mechanical_list_without_a_provider_request() {
        let root = tempfile::tempdir().unwrap();
        assert!(std::process::Command::new("git")
            .args(["init", "--quiet"])
            .current_dir(root.path())
            .status()
            .unwrap()
            .success());
        std::fs::write(root.path().join("tracked.txt"), "listed\n").unwrap();
        assert!(std::process::Command::new("git")
            .args(["add", "tracked.txt"])
            .current_dir(root.path())
            .status()
            .unwrap()
            .success());
        assert!(std::process::Command::new("git")
            .args([
                "-c",
                "user.email=ca@example.com",
                "-c",
                "user.name=ca",
                "commit",
                "-m",
                "track",
                "--quiet",
            ])
            .current_dir(root.path())
            .status()
            .unwrap()
            .success());
        let workspace = crate::workspace::WorkspaceContext::discover(root.path()).unwrap();
        let manager = AgentManager::new(Arc::new(ExplodingRunner), AgentLimits::default());
        for origin in [AgentRunOrigin::Conversation, AgentRunOrigin::TaskGraph] {
            let mut child = request("mechanistic:list_tracked_files:20", Uuid::new_v4());
            child.workspace = workspace.clone();
            let id = manager.spawn_with_origin(child, origin).await.unwrap();
            let snapshot = manager
                .list()
                .await
                .into_iter()
                .find(|snapshot| snapshot.id == id)
                .expect("mechanical child");
            assert_eq!(snapshot.status, AgentStatus::Completed);
            assert_eq!(snapshot.provider.as_deref(), Some("codex-team"));
            let summary = snapshot.result_summary.as_deref().unwrap_or("");
            assert!(summary.contains("provider_requests=0"), "{summary}");
            assert!(summary.contains("tracked.txt"), "{summary}");
        }
    }

    #[tokio::test]
    async fn spawn_paths_admit_one_stronger_attempt_and_keep_a_mechanical_list_at_zero_provider_requests(
    ) {
        let root = tempfile::tempdir().unwrap();
        assert!(std::process::Command::new("git")
            .args(["init", "--quiet"])
            .current_dir(root.path())
            .status()
            .unwrap()
            .success());
        std::fs::write(root.path().join("tracked.txt"), "listed\n").unwrap();
        assert!(std::process::Command::new("git")
            .args(["add", "tracked.txt"])
            .current_dir(root.path())
            .status()
            .unwrap()
            .success());
        assert!(std::process::Command::new("git")
            .args([
                "-c",
                "user.email=ca@example.com",
                "-c",
                "user.name=ca",
                "commit",
                "-m",
                "track",
                "--quiet",
            ])
            .current_dir(root.path())
            .status()
            .unwrap()
            .success());
        let workspace = crate::workspace::WorkspaceContext::discover(root.path()).unwrap();
        let manager = AgentManager::new(Arc::new(ExplodingRunner), AgentLimits::default());
        let mechanical_id = crate::work::TaskId::new();
        manager.stage_economic_packet(
            mechanical_id,
            crate::mechanistic_delegation::economic_retry_packet(
                vec![crate::mechanistic_delegation::PacketRoute {
                    provider: "capable".into(),
                    model: "large".into(),
                    tools: Vec::new(),
                    efforts: Vec::new(),
                    cost: 9,
                }],
                crate::mechanistic_delegation::PriorAttempt {
                    provider: "cheap".into(),
                    model: "small".into(),
                    cost: 1,
                    failure: crate::mechanistic_delegation::AttemptFailure::Quality,
                    diagnostic: "host check failed: expected fixed".into(),
                },
                9,
                "grant-v1",
                false,
            ),
        );
        let mut mechanical = request("mechanistic:list_tracked_files:20", Uuid::new_v4());
        mechanical.workspace = workspace;
        mechanical.task_id = Some(mechanical_id);
        let id = manager
            .spawn_with_origin(mechanical, AgentRunOrigin::Conversation)
            .await
            .unwrap();
        let snapshot = manager
            .list()
            .await
            .into_iter()
            .find(|snapshot| snapshot.id == id)
            .expect("mechanical child");
        assert_eq!(snapshot.status, AgentStatus::Completed);
        assert_eq!(snapshot.provider.as_deref(), Some("codex-team"));
        let summary = snapshot.result_summary.as_deref().unwrap_or("");
        assert!(summary.contains("provider_requests=0"), "{summary}");
        assert!(manager.last_economic_admission().is_none());

        let seen = Arc::new(std::sync::Mutex::new(None));
        let manager = AgentManager::new(
            Arc::new(StrongerAttemptRunner { seen: seen.clone() }),
            AgentLimits::default(),
        );
        let task_id = crate::work::TaskId::new();
        let grants_before = vec!["read_file".to_string()];
        manager.stage_economic_packet(
            task_id,
            crate::mechanistic_delegation::economic_retry_packet(
                vec![
                    crate::mechanistic_delegation::PacketRoute {
                        provider: "cheap".into(),
                        model: "small".into(),
                        tools: Vec::new(),
                        efforts: Vec::new(),
                        cost: 1,
                    },
                    crate::mechanistic_delegation::PacketRoute {
                        provider: "capable".into(),
                        model: "large".into(),
                        tools: Vec::new(),
                        efforts: Vec::new(),
                        cost: 9,
                    },
                ],
                crate::mechanistic_delegation::PriorAttempt {
                    provider: "cheap".into(),
                    model: "small".into(),
                    cost: 1,
                    failure: crate::mechanistic_delegation::AttemptFailure::Quality,
                    diagnostic: "host check failed: expected fixed".into(),
                },
                9,
                "grant-v1",
                false,
            ),
        );
        let mut child = request("repair the check", Uuid::new_v4());
        child.task_id = Some(task_id);
        assert_eq!(child.grants.tools, grants_before);
        manager
            .spawn_with_origin(child, AgentRunOrigin::Conversation)
            .await
            .unwrap();
        let admission = manager
            .last_economic_admission()
            .expect("stronger admission");
        assert!(admission.is_stronger_attempt());
        assert_eq!(admission.selected_provider(), Some("capable"));
        assert_eq!(admission.selected_model(), Some("large"));
        assert_eq!(admission.grant_fingerprint(), "grant-v1");
        assert_eq!(admission.diagnostic(), "host check failed: expected fixed");
        assert_eq!(admission.provider_requests(), 1);
        for _ in 0..20 {
            if seen
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .is_some()
            {
                break;
            }
            tokio::task::yield_now().await;
        }
        let (route, context) = seen
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
            .expect("stronger attempt reached the runner");
        assert_eq!(
            route,
            Some(AgentRoute {
                provider: "capable".into(),
                model: "large".into(),
            })
        );
        assert!(
            context.contains("host check failed: expected fixed"),
            "{context}"
        );
    }

    #[tokio::test]
    async fn economic_delegation_acceptance_fixture() {
        let root = tempfile::tempdir().unwrap();
        assert!(std::process::Command::new("git")
            .args(["init", "--quiet"])
            .current_dir(root.path())
            .status()
            .unwrap()
            .success());
        std::fs::write(root.path().join("tracked.txt"), "listed\n").unwrap();
        assert!(std::process::Command::new("git")
            .args(["add", "tracked.txt"])
            .current_dir(root.path())
            .status()
            .unwrap()
            .success());
        assert!(std::process::Command::new("git")
            .args([
                "-c",
                "user.email=ca@example.com",
                "-c",
                "user.name=ca",
                "commit",
                "-m",
                "track",
                "--quiet",
            ])
            .current_dir(root.path())
            .status()
            .unwrap()
            .success());
        std::fs::write(root.path().join("draft.txt"), "untracked-secret\n").unwrap();
        let workspace = crate::workspace::WorkspaceContext::discover(root.path()).unwrap();
        let canary = "UNRELATED_TRANSCRIPT_CANARY";

        let mut mechanical = crate::mechanistic_delegation::packet_for_spawn_task(
            "mechanistic:list_tracked_files:20",
            "check the tracked file",
        )
        .unwrap();
        mechanical.grant_fingerprint = "grant-v1".into();
        let mechanical_admission =
            crate::mechanistic_delegation::admit_typed_task_packet(&mechanical);
        assert!(mechanical_admission.is_mechanical());
        assert_eq!(mechanical_admission.executor(), "codex-team");
        assert_eq!(mechanical_admission.provider_requests(), 0);
        assert!(!mechanical_admission.creates_ai_graph_child());
        assert_eq!(mechanical_admission.grant_fingerprint(), "grant-v1");
        let listed = crate::mechanistic_delegation::dispatch_admitted_mechanical(
            &workspace,
            &mechanical_admission,
            mechanical.operation.clone().unwrap(),
        )
        .await;
        assert!(listed.is_success(), "{}", listed.model_text());
        assert!(
            listed.model_text().contains("tracked.txt"),
            "{}",
            listed.model_text()
        );
        assert!(
            !listed.model_text().contains("draft.txt"),
            "{}",
            listed.model_text()
        );
        assert!(!listed.model_text().contains("untracked-secret"));
        assert!(!listed.model_text().contains(canary));
        let untracked = crate::mechanistic_delegation::native_candidate_verification(
            &workspace,
            vec!["draft.txt".into()],
            std::time::Duration::from_secs(5),
            false,
            false,
        )
        .await;
        assert_eq!(
            untracked.status,
            crate::mechanistic_delegation::AutomaticVerificationStatus::Failed
        );
        let untracked_context = untracked.context.unwrap_or_default();
        assert!(
            untracked_context.contains("UNTRACKED_FULL_DISABLED"),
            "{untracked_context}"
        );
        assert!(!untracked_context.contains("verified\": true"));

        let cheap = crate::mechanistic_delegation::PacketRoute {
            provider: "cheap".into(),
            model: "small".into(),
            tools: vec!["read_file".into()],
            efforts: vec!["low".into()],
            cost: 2,
        };
        let capable = crate::mechanistic_delegation::PacketRoute {
            provider: "capable".into(),
            model: "large".into(),
            tools: vec!["read_file".into()],
            efforts: vec!["low".into()],
            cost: 9,
        };
        let mut ai = crate::mechanistic_delegation::TaskPacket {
            operation: None,
            allowed_routes: Vec::new(),
            explicit_route: None,
            required_tools: vec!["read_file".into()],
            effort: Some("low".into()),
            assembled_context_bytes: 16,
            context_bound: 10_000,
            candidates: vec![cheap.clone(), capable.clone()],
            guidance: vec![crate::mechanistic_delegation::GuidanceSnapshot {
                name: "procedure".into(),
                bytes: "procedure-v1".into(),
            }],
            task_inputs: "check the tracked file".into(),
            requested_definition: None,
            managed_definitions: Vec::new(),
            economic_policy: false,
            prior_attempt: None,
            remaining_budget: 0,
            grant_fingerprint: "grant-v1".into(),
            stronger_attempt_used: false,
            contract_digest: String::new(),
        };
        let cheap_admission = crate::mechanistic_delegation::admit_typed_task_packet(&ai);
        assert_eq!(cheap_admission.selected_provider(), Some("cheap"));
        assert_eq!(cheap_admission.guidance()[0].bytes, "procedure-v1");
        assert_eq!(cheap_admission.task_inputs(), "check the tracked file");
        assert!(!cheap_admission.guidance()[0].bytes.contains(canary));
        assert!(!cheap_admission.task_inputs().contains(canary));
        assert_eq!(cheap_admission.grant_fingerprint(), "grant-v1");
        ai.guidance[0].bytes = "procedure-v2".into();
        assert_eq!(cheap_admission.guidance()[0].bytes, "procedure-v1");
        let digest_task = crate::work::TaskId(uuid::Uuid::from_u128(1));
        let digest_definition = assistant_definition(crate::work::PlanId(uuid::Uuid::from_u128(2)));
        let first_digest =
            crate::agent_graph::verification_contract_sha256(digest_task, &digest_definition);

        let stronger = crate::mechanistic_delegation::economic_retry_packet(
            vec![cheap.clone(), capable.clone()],
            crate::mechanistic_delegation::PriorAttempt {
                provider: "cheap".into(),
                model: "small".into(),
                cost: 2,
                failure: crate::mechanistic_delegation::AttemptFailure::Quality,
                diagnostic: "host check failed: expected fixed".into(),
            },
            9,
            "grant-v1",
            false,
        );
        let stronger_admission = crate::mechanistic_delegation::admit_typed_task_packet(&stronger);
        assert!(stronger_admission.is_stronger_attempt());
        assert_eq!(stronger_admission.selected_provider(), Some("capable"));
        assert_eq!(stronger_admission.selected_model(), Some("large"));
        assert_eq!(stronger_admission.grant_fingerprint(), "grant-v1");
        assert_eq!(
            stronger_admission.diagnostic(),
            "host check failed: expected fixed"
        );
        assert_eq!(stronger_admission.attempts_used(), 1);
        assert_eq!(
            first_digest,
            crate::agent_graph::verification_contract_sha256(digest_task, &digest_definition)
        );

        let seen = Arc::new(std::sync::Mutex::new(None));
        let manager = AgentManager::new(
            Arc::new(StrongerAttemptRunner { seen: seen.clone() }),
            AgentLimits::default(),
        );
        let spawned = crate::work::TaskId::new();
        manager.stage_economic_packet(spawned, stronger.clone());
        let mut child = request("check the tracked file", Uuid::new_v4());
        child.task_id = Some(spawned);
        child.context_summary = "check the tracked file".into();
        child.workspace = workspace.clone();
        manager
            .spawn_with_origin(child, AgentRunOrigin::Conversation)
            .await
            .unwrap();
        for _ in 0..20 {
            if seen
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .is_some()
            {
                break;
            }
            tokio::task::yield_now().await;
        }
        let (route, context) = seen
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
            .expect("runner saw the stronger attempt");
        assert_eq!(route.unwrap().provider, "capable");
        assert!(
            context.contains("host check failed: expected fixed"),
            "{context}"
        );
        assert!(context.contains("check the tracked file"), "{context}");
        assert!(!context.contains(canary), "{context}");

        let plan_id = crate::work::PlanId::new();
        let task_id = crate::work::TaskId::new();
        let definition = assistant_definition(plan_id);
        let mut task = fixture_task(task_id, definition.clone());
        task.agent_runtime.economic = Some(crate::agent_graph::EconomicEscalationV1 {
            enabled: true,
            stronger_used: false,
            failure: crate::mechanistic_delegation::AttemptFailure::Quality,
            diagnostic: "host check failed: expected fixed".into(),
            failed_provider: "cheap".into(),
            failed_model: "small".into(),
            failed_cost: 2,
            remaining_budget: 9,
            grant_fingerprint: "grant-v1".into(),
            routes: vec![
                crate::agent_graph::EconomicRouteV1 {
                    provider: "cheap".into(),
                    model: "small".into(),
                    tools: vec!["read_file".into()],
                    efforts: vec!["low".into()],
                    cost: 2,
                },
                crate::agent_graph::EconomicRouteV1 {
                    provider: "capable".into(),
                    model: "large".into(),
                    tools: vec!["read_file".into()],
                    efforts: vec!["low".into()],
                    cost: 9,
                },
            ],
        });
        let mut graph = fixture_graph(plan_id);
        crate::agent_graph::synchronize(std::slice::from_mut(&mut task), &mut graph);
        assert_ne!(
            graph.status,
            crate::agent_graph::AgentGraphStatus::Completed
        );
        assert_eq!(
            task.agent_runtime.state,
            crate::agent_graph::AgentTaskState::Ready
        );

        let agent = Uuid::new_v4();
        let now = chrono::Utc::now();
        let binding = crate::agent_graph::AgentGraphVerificationBindingV1 {
            plan_id,
            configuration_revision: 2,
            approved_revision: 3,
        };
        let snapshot = crate::agent_graph::AgentWorkspaceSnapshotV1 {
            workspace_identity_sha256: "1".repeat(64),
            source_revision_sha256: "2".repeat(64),
            artifact_observations: Vec::new(),
        };
        let host = crate::agent_graph::AgentHostVerificationV1 {
            started: snapshot.clone(),
            finished: snapshot,
            observations: Vec::new(),
        };
        let tools = ["read_file".to_string()];
        let receipt = crate::agent_graph::verify_agent_attempt_with_host(
            Some(binding),
            task_id,
            &definition,
            1,
            agent,
            crate::agent_graph::AgentAttemptStatus::Completed,
            Some(1),
            Some("checked"),
            &tools,
            Some(&host),
        );
        assert_eq!(
            receipt.disposition,
            crate::agent_graph::AgentVerificationDisposition::Pass
        );
        task.status = crate::work::TaskStatus::Completed;
        task.agent_runtime.state = crate::agent_graph::AgentTaskState::Completed;
        task.agent_runtime
            .attempts
            .push(crate::agent_graph::AgentTaskAttempt {
                number: 1,
                agent_id: Some(agent),
                status: crate::agent_graph::AgentAttemptStatus::Completed,
                started_at: now,
                finished_at: Some(now),
                successful_tools: tools.to_vec(),
                summary: Some("checked".into()),
                provider_summary: None,
                terminal_event_sequence: Some(1),
                verification_receipt: Some(receipt),
                workspace_snapshot: None,
                host_verification: Some(host),
                handoff_outputs: Vec::new(),
                handoff_inputs: Vec::new(),
                budget_usage: crate::agent_graph::AgentGraphBudgetUsageV1::default(),
            });
        crate::agent_graph::synchronize(std::slice::from_mut(&mut task), &mut graph);
        assert_eq!(
            graph.status,
            crate::agent_graph::AgentGraphStatus::Completed
        );

        let mut denied_task = fixture_task(crate::work::TaskId::new(), definition.clone());
        denied_task.agent_runtime.state = crate::agent_graph::AgentTaskState::Failed;
        denied_task.agent_runtime.economic = Some(crate::agent_graph::EconomicEscalationV1 {
            enabled: true,
            stronger_used: true,
            failure: crate::mechanistic_delegation::AttemptFailure::Quality,
            diagnostic: "host check failed: expected fixed".into(),
            failed_provider: "cheap".into(),
            failed_model: "small".into(),
            failed_cost: 2,
            remaining_budget: 0,
            grant_fingerprint: "grant-v1".into(),
            routes: Vec::new(),
        });
        let exhausted = crate::mechanistic_delegation::economic_retry_packet(
            vec![cheap.clone(), capable.clone()],
            crate::mechanistic_delegation::PriorAttempt {
                provider: "cheap".into(),
                model: "small".into(),
                cost: 2,
                failure: crate::mechanistic_delegation::AttemptFailure::Quality,
                diagnostic: "host check failed: expected fixed".into(),
            },
            0,
            "grant-v1",
            false,
        );
        let denied = crate::mechanistic_delegation::admit_typed_task_packet(&exhausted);
        assert_eq!(denied.denial(), Some("budget"));
        assert_eq!(denied.grant_fingerprint(), "grant-v1");
        assert!(!denied.creates_ai_graph_child());
        let mut denied_graph = fixture_graph(plan_id);
        crate::agent_graph::synchronize(std::slice::from_mut(&mut denied_task), &mut denied_graph);
        assert_ne!(
            denied_graph.status,
            crate::agent_graph::AgentGraphStatus::Completed
        );

        let mut missing_tool = ai.clone();
        missing_tool.required_tools = vec!["missing-tool".into()];
        missing_tool.grant_fingerprint = "grant-v1".into();
        let missing = crate::mechanistic_delegation::admit_typed_task_packet(&missing_tool);
        assert_eq!(missing.denial(), Some("no_eligible_route"));
        assert_eq!(missing.grant_fingerprint(), "grant-v1");
        assert!(!missing.creates_ai_graph_child());

        let mut oversized = ai.clone();
        oversized.assembled_context_bytes = 50;
        oversized.context_bound = 10;
        oversized.grant_fingerprint = "grant-v1".into();
        let oversized = crate::mechanistic_delegation::admit_typed_task_packet(&oversized);
        assert_eq!(oversized.denial(), Some("context_bound"));
        assert_eq!(oversized.grant_fingerprint(), "grant-v1");
        assert!(!oversized.creates_ai_graph_child());

        let mut none = ai.clone();
        none.candidates.clear();
        none.grant_fingerprint = "grant-v1".into();
        let none = crate::mechanistic_delegation::admit_typed_task_packet(&none);
        assert_eq!(none.denial(), Some("no_eligible_route"));
        assert!(!none.creates_ai_graph_child());

        let catalog = crate::pricing::OfficialPriceCatalog::seeded();
        let card = catalog.find("openai", "gpt-5.6-sol").unwrap();
        let fresh = chrono::DateTime::parse_from_rfc3339("2026-09-14T00:00:00Z")
            .unwrap()
            .to_utc();
        let stale = chrono::DateTime::parse_from_rfc3339("2026-09-15T00:00:01Z")
            .unwrap()
            .to_utc();
        assert!(card.fresh_at(fresh));
        assert!(!card.fresh_at(stale));
        let unknown = crate::pricing::DelegationRouter::default()
            .select(crate::pricing::Complexity::Complex, "inspect", "bounded")
            .unwrap_err();
        assert!(unknown.contains("no automatic delegation route qualifies for complex complexity"));
        assert!(!unknown.contains("grant-v1"));
        let parent_cost = 7u64;
        let cheap_cost = 2u64;
        let overhead = 8u64;
        assert!(parent_cost < cheap_cost + overhead);
        assert_eq!(cheap_cost + overhead, 10);
        let calls_before = seen
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .is_some();
        assert!(calls_before);
        let _ = unknown;
        assert!(seen
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .is_some());
    }

    fn assistant_definition(
        plan_id: crate::work::PlanId,
    ) -> crate::agent_graph::AgentTaskDefinition {
        let gates = vec![
            crate::agent_graph::AgentEvidenceGate::AssistantOutput,
            crate::agent_graph::AgentEvidenceGate::ToolSuccess {
                tool: "read_file".into(),
            },
        ];
        crate::agent_graph::AgentTaskDefinition {
            depends_on: Vec::new(),
            grant: crate::agent_graph::AgentTaskGrant::default(),
            worktree_id: None,
            accept_cross_lane_handoff: false,
            produces: Vec::new(),
            consumes: Vec::new(),
            task_kind: crate::agent_graph::AgentTaskKind::Agent,
            merge_policy: crate::agent_graph::AgentMergePolicy::RejectConflict,
            max_attempts: 2,
            evidence: gates.clone(),
            verification_contract: Some(crate::agent_graph::EvidenceContractV1 {
                version: crate::agent_graph::EVIDENCE_CONTRACT_VERSION,
                plan_id: Some(plan_id),
                configuration_revision: Some(2),
                gates,
            }),
        }
    }

    fn fixture_graph(plan_id: crate::work::PlanId) -> crate::agent_graph::AgentGraphState {
        crate::agent_graph::AgentGraphState {
            status: crate::agent_graph::AgentGraphStatus::Running,
            plan_id: Some(plan_id),
            configuration_revision: Some(2),
            approved_revision: Some(3),
            ..crate::agent_graph::AgentGraphState::default()
        }
    }

    fn fixture_task(
        task_id: crate::work::TaskId,
        definition: crate::agent_graph::AgentTaskDefinition,
    ) -> crate::work::PlanTask {
        let now = chrono::Utc::now();
        crate::work::PlanTask {
            id: task_id,
            title: "check the tracked file".into(),
            status: crate::work::TaskStatus::InProgress,
            owner: None,
            blocked_reason: None,
            created_at: now,
            updated_at: now,
            evidence: Vec::new(),
            agent: Some(definition),
            agent_runtime: crate::agent_graph::AgentTaskRuntime {
                state: crate::agent_graph::AgentTaskState::Failed,
                ..crate::agent_graph::AgentTaskRuntime::default()
            },
            source_task_id: None,
        }
    }

    #[test]
    fn manager_task_routes_keep_only_restored_argument_origins() {
        for (arguments, pointer) in [
            (
                json!({"task":"Authored CobaltR4WillowP8Meadow; source WillowQ7"}),
                "/task",
            ),
            (
                json!({"tasks":[{"task":"Authored; source WillowQ7"}]}),
                "/tasks/0/task",
            ),
            (json!({"prompt":"Authored; source WillowQ7"}), "/prompt"),
            (json!({"message":"Authored; source WillowQ7"}), "/message"),
        ] {
            let original = arguments.to_string();
            let start = original.find("WillowQ7").unwrap();
            let spans = vec![crate::retrieved_content::RetrievedSpan {
                source: None,
                start,
                end: start + "WillowQ7".len(),
            }];
            let ranges = manager_argument_spans(&arguments, &original, &spans, pointer).unwrap();
            let task = arguments.pointer(pointer).unwrap().as_str().unwrap();
            assert_eq!(ranges.len(), 1);
            assert_eq!(&task[ranges[0].start..ranges[0].end], "WillowQ7");
            let content =
                crate::image_content::ModelContent::text(task).with_retrieved_spans(ranges);
            let filter = crate::provider_filter::ProviderFilter::compile(
                &crate::provider_filter::ProviderFilterConfig {
                    enabled: true,
                    page_stand_in: crate::provider_filter::PageStandIn::Latin,
                    ..Default::default()
                },
            )
            .unwrap();
            let projected = content.project_retrieved(&filter).unwrap();
            assert!(projected.as_str().unwrap().starts_with("Authored"));
            assert!(projected.as_str().unwrap().contains("WillowQ7"));
            let mut changed = arguments.clone();
            *changed.pointer_mut(pointer).unwrap() = json!("changed");
            assert!(manager_argument_spans(&changed, &original, &spans, pointer).is_err());
        }
    }

    #[tokio::test]
    async fn lifecycle_bindings_isolate_simultaneous_parent_scopes() {
        let manager = AgentManager::new(Arc::new(FakeRunner), AgentLimits::default());
        let runner = crate::hooks::HookRunner::new(
            vec![crate::config::HookConfig {
                event: "subagent_start".into(),
                command: r#"printf '%s' '{"additional_context":"child-only"}'"#.into(),
                enabled: true,
                timeout_secs: 5,
                fail_closed: true,
            }],
            crate::sandbox::SandboxMode::PolicyOnly,
        );
        let owner = |pane_id| crate::hooks::HookOwner {
            session_id: Some(Uuid::new_v4()),
            pane_id,
            turn_id: Some(Uuid::new_v4()),
            generation: 1,
            child_id: None,
        };
        let left = owner(1);
        let right = owner(2);
        manager
            .set_lifecycle_hooks(Some((runner.clone(), left)))
            .unwrap();
        manager
            .set_lifecycle_hooks(Some((runner.clone(), right)))
            .unwrap();
        let left_id = manager
            .spawn(request("done", left.turn_id.unwrap()))
            .await
            .unwrap();
        let right_id = manager
            .spawn(request("done", right.turn_id.unwrap()))
            .await
            .unwrap();
        assert_eq!(
            manager
                .lifecycle_hooks_for(left_id, left.turn_id.unwrap())
                .unwrap()
                .owner,
            left.for_child(left_id.0, left.turn_id.unwrap())
        );
        assert_eq!(
            manager
                .lifecycle_hooks_for(right_id, right.turn_id.unwrap())
                .unwrap()
                .owner,
            right.for_child(right_id.0, right.turn_id.unwrap())
        );
        for id in [left_id, right_id] {
            let snapshot = manager.await_agent_bounded(id, Some(5)).await.unwrap();
            assert_eq!(snapshot.status, AgentStatus::Completed);
            assert!(snapshot.result_summary.unwrap().contains("child-only"));
        }
        assert!(runner.take_contexts(&left).is_empty());
        assert!(runner.take_contexts(&right).is_empty());
    }

    #[test]
    fn continuation_rebind_requires_the_existing_parent_and_hooks_require_owner() {
        let manager = AgentManager::new(Arc::new(FakeRunner), AgentLimits::default());
        let outcome = crate::session_outcome::OutcomeTracker::new("fixture".into(), "/tmp");
        let turn = manager.begin_parent_task(&outcome);
        manager.resume_parent_task(turn, &outcome).unwrap();
        assert_eq!(manager.current_parent_turn(), turn);
        assert!(manager
            .resume_parent_task(Uuid::new_v4(), &outcome)
            .is_err());
        assert_eq!(manager.current_parent_turn(), turn);
        let runner =
            crate::hooks::HookRunner::new(Vec::new(), crate::sandbox::SandboxMode::PolicyOnly);
        assert_eq!(
            manager.set_lifecycle_hooks(Some((
                runner,
                crate::hooks::HookOwner {
                    session_id: None,
                    pane_id: 1,
                    turn_id: None,
                    generation: 1,
                    child_id: None,
                }
            ))),
            Err("Lifecycle hooks require a parent turn owner")
        );
    }

    #[tokio::test]
    async fn denied_child_start_never_runs_and_terminal_stop_is_once() {
        let manager = AgentManager::new(Arc::new(FakeRunner), AgentLimits::default());
        let runner = crate::hooks::HookRunner::new(
            vec![
                crate::config::HookConfig {
                    event: "subagent_start".into(),
                    command: r#"printf '%s' '{"permission":"deny"}'"#.into(),
                    enabled: true,
                    timeout_secs: 5,
                    fail_closed: false,
                },
                crate::config::HookConfig {
                    event: "subagent_stop".into(),
                    command: "false".into(),
                    enabled: true,
                    timeout_secs: 5,
                    fail_closed: true,
                },
            ],
            crate::sandbox::SandboxMode::PolicyOnly,
        );
        let turn = Uuid::new_v4();
        let owner = crate::hooks::HookOwner {
            session_id: None,
            pane_id: 1,
            turn_id: Some(turn),
            generation: 1,
            child_id: None,
        };
        manager
            .set_lifecycle_hooks(Some((runner.clone(), owner)))
            .unwrap();
        let id = manager.spawn(request("done", turn)).await.unwrap();
        let snapshot = manager.await_agent_bounded(id, Some(5)).await.unwrap();
        assert_eq!(snapshot.status, AgentStatus::Failed);
        assert!(
            snapshot.recent_output.is_empty(),
            "runner was invoked after denied admission"
        );
        let binding = manager.lifecycle_hooks_for(id, turn).unwrap();
        manager
            .notify_child_stop(id, &binding, std::path::Path::new("/tmp"), None, &[])
            .await;
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        let snapshot = manager.snapshot(id).await.unwrap();
        assert_eq!(snapshot.status, AgentStatus::Failed);
        let failures = snapshot
            .events
            .iter()
            .filter(|event| {
                event
                    .message
                    .contains("subagent stop hook reported failure")
            })
            .count();
        assert_eq!(failures, 1);
        assert!(runner.take_blocking_failure(&owner).is_none());
    }

    #[tokio::test]
    async fn queued_child_cancellation_still_notifies_stop_after_cleanup_once() {
        let limits = AgentLimits {
            max_concurrent: 1,
            ..AgentLimits::default()
        };
        let manager = AgentManager::new(Arc::new(FakeRunner), limits);
        let turn = Uuid::new_v4();
        let owner = crate::hooks::HookOwner {
            session_id: None,
            pane_id: 1,
            turn_id: Some(turn),
            generation: 1,
            child_id: None,
        };
        let runner = crate::hooks::HookRunner::new(
            vec![crate::config::HookConfig {
                event: "subagent_stop".into(),
                command: "false".into(),
                enabled: true,
                timeout_secs: 5,
                fail_closed: true,
            }],
            crate::sandbox::SandboxMode::PolicyOnly,
        );
        manager.set_lifecycle_hooks(Some((runner, owner))).unwrap();
        let first = manager.spawn(request("wait", turn)).await.unwrap();
        for _ in 0..100 {
            if manager.snapshot(first).await.unwrap().status == AgentStatus::Running {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        let queued = manager.spawn(request("done", turn)).await.unwrap();
        manager.cancel(queued).await.unwrap();
        assert_eq!(
            manager
                .await_agent_bounded(queued, Some(5))
                .await
                .unwrap()
                .status,
            AgentStatus::Cancelled
        );
        for _ in 0..100 {
            if manager
                .snapshot(queued)
                .await
                .unwrap()
                .events
                .iter()
                .any(|event| {
                    event
                        .message
                        .contains("subagent stop hook reported failure")
                })
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        let snapshot = manager.snapshot(queued).await.unwrap();
        assert!(snapshot.recent_output.is_empty());
        assert_eq!(
            snapshot
                .events
                .iter()
                .filter(|event| event
                    .message
                    .contains("subagent stop hook reported failure"))
                .count(),
            1
        );
        manager.cancel(first).await.unwrap();
        manager.await_agent_bounded(first, Some(5)).await.unwrap();
    }

    fn object_contract() -> crate::headless_contract::StructuredOutputContract {
        crate::headless_contract::StructuredOutputContract::from_value(serde_json::json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["answer"],
            "properties": {"answer": {"type": "string"}}
        }))
        .unwrap()
    }

    async fn run_structured_provider(
        bodies: Vec<String>,
    ) -> (Result<String, String>, Vec<String>, Vec<String>) {
        run_structured_provider_request(bodies, None).await
    }

    async fn run_structured_provider_request(
        bodies: Vec<String>,
        managed_request: Option<AgentSpawnRequest>,
    ) -> (Result<String, String>, Vec<String>, Vec<String>) {
        run_structured_provider_request_with_control_probe(bodies, managed_request, false).await
    }

    async fn run_structured_provider_request_with_control_probe(
        bodies: Vec<String>,
        managed_request: Option<AgentSpawnRequest>,
        control_probe: bool,
    ) -> (Result<String, String>, Vec<String>, Vec<String>) {
        run_structured_provider_with_options(bodies, managed_request, control_probe, None).await
    }

    async fn run_structured_provider_with_options(
        bodies: Vec<String>,
        managed_request: Option<AgentSpawnRequest>,
        control_probe: bool,
        options: Option<crate::agent::client::ChatRequestOptions>,
    ) -> (Result<String, String>, Vec<String>, Vec<String>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let captured = Arc::new(std::sync::Mutex::new(Vec::new()));
        let server_captured = captured.clone();
        let server = tokio::spawn(async move {
            for body in bodies {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = vec![0_u8; 64 * 1024];
                let read = socket.read(&mut request).await.unwrap();
                server_captured
                    .lock()
                    .unwrap()
                    .push(String::from_utf8_lossy(&request[..read]).into_owned());
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                socket.write_all(response.as_bytes()).await.unwrap();
            }
        });
        let provider = crate::config::ProviderConfig {
            google: None,
            tool_schema_policy: Default::default(),
            base_url: format!("http://{address}/v1"),
            api_key: String::new(),
            protocol: crate::agent::ProviderProtocol::default(),
            prompt_cache_mode: crate::config::PromptCacheMode::Implicit,
            models: vec!["model".into()],
            timeout: crate::config::ProviderTimeoutConfig::default(),
        };
        let route_clients = AgentRouteClients::default();
        let route_clients = if let Some(options) = options {
            let route = AgentRoute {
                provider: "local".into(),
                model: "model".into(),
            };
            let clients = AgentRouteClients::new([(
                route.clone(),
                provider.clone(),
                crate::request::RequestStore::default(),
                false,
            )]);
            clients.set_request_options([(route, options)]);
            clients
        } else {
            route_clients
        };
        let runner = ProviderAgentRunner {
            client: crate::agent::AgentClient::with_request_store(
                "local",
                &provider,
                "model",
                crate::request::RequestStore::default(),
            )
            .with_privacy_context(crate::privacy::current()),
            route_clients,
            sandbox_mode: crate::sandbox::SandboxMode::PolicyOnly,
            command_timeout_secs: 1,
            approval_rules: Vec::new(),
            permission_rules: Vec::new(),
            session_grants: Arc::new(std::sync::Mutex::new(
                crate::permission::SessionGrantStore::default(),
            )),
            skills: Arc::new(std::sync::Mutex::new(crate::skills::SkillRegistry::empty())),
            task_skill_snapshot: Arc::new(std::sync::Mutex::new(String::new())),
            manager_link: Arc::new(std::sync::OnceLock::new()),
            usage_recorder: crate::usage::UsageRecorder::new(
                Arc::new(std::sync::Mutex::new(crate::usage::UsageLedger::default())),
                crate::usage::UsageKind::Subagent,
                "local",
                "model",
            ),
            tool_policy: crate::tool_selection::ToolSelectionPolicy::default(),
            skills_enabled: false,
            images_supported: false,
            pricing: Arc::new(std::collections::HashMap::new()),
            resume_rate_limited: false,
        };
        let (_command_tx, commands) = mpsc::channel(1);
        let (_cancel_tx, cancelled) = watch::channel(false);
        let (events, mut event_rx) = mpsc::unbounded_channel();
        let mut agent_request = request("structured provider", Uuid::new_v4());
        agent_request.output_contract = Some(object_contract());
        let result = if let Some(request) = managed_request {
            let probe_client = runner.client.clone();
            let workspace = request.workspace.clone();
            let manager = AgentManager::new(Arc::new(runner), AgentLimits::default());
            let id = manager.spawn(request).await.unwrap();
            let snapshot = manager.await_agent(id).await.unwrap();
            if control_probe {
                let work = Arc::new(std::sync::Mutex::new(crate::work::WorkState::default()));
                let control = crate::privacy::scope(
                    probe_client.privacy_context(),
                    execute_manager_tool(
                        "await_agent",
                        &json!({"agent_id":id.to_string()}),
                        &manager,
                        &work,
                        &workspace,
                    ),
                )
                .await
                .unwrap();
                assert!(control.is_success(), "{control:?}");
                let source = control.source_for(control.model_text());
                let probe = crate::request::PreparedModelRequest::new(
                    crate::request::RequestKind::ToolContinuation,
                    "local",
                    "model",
                    vec![
                        crate::agent::client::ChatMessage {
                            role: "assistant".into(),
                            content: crate::image_content::ModelContent::text(""),
                            tool_calls: Some(vec![crate::agent::client::ToolCallMsg {
                                id: "await-control-probe".into(),
                                call_type: "function".into(),
                                function: crate::agent::client::FunctionCall {
                                    name: "await_agent".into(),
                                    arguments: json!({"agent_id":id.to_string()}).to_string(),
                                    arguments_retrieved_spans: Vec::new(),
                                },
                            }]),
                            tool_call_id: None,
                            response_items: Vec::new(),
                        },
                        crate::agent::client::ChatMessage {
                            role: "tool".into(),
                            content: crate::image_content::ModelContent::text(control.model_text())
                                .with_source_receipt(source)
                                .with_tool_result_status(true),
                            tool_calls: None,
                            tool_call_id: Some("await-control-probe".into()),
                            response_items: Vec::new(),
                        },
                    ],
                    vec![],
                    Default::default(),
                );
                let mut stream = probe_client.stream_prepared(&probe).await.unwrap();
                crate::agent::stream::consume_stream(&mut stream, |_| {})
                    .await
                    .unwrap();
            }
            if snapshot.status == AgentStatus::Completed {
                Ok(snapshot.result_summary.unwrap_or_default())
            } else {
                Err(snapshot.result_summary.unwrap_or_default())
            }
        } else {
            runner
                .run(AgentRunContext {
                    id: AgentId::new(),
                    request: agent_request,
                    limits: AgentLimits::default(),
                    commands,
                    pending_steers: VecDeque::new(),
                    cancelled,
                    events,
                    job_owner: crate::jobs::JobOwner::new(None),
                    graph_budget: None,
                    frozen_policy: None,
                })
                .await
        };
        server.await.unwrap();
        let mut activity = Vec::new();
        while let Ok(event) = event_rx.try_recv() {
            if let RunnerEvent::Activity(message) = event {
                activity.push(message);
            }
        }
        let requests = captured.lock().unwrap().clone();
        (result, requests, activity)
    }

    fn structured_tool_sse(answer: serde_json::Value) -> String {
        structured_value_sse(serde_json::json!({"answer":answer}))
    }

    fn structured_value_sse(value: serde_json::Value) -> String {
        let arguments = serde_json::to_string(&serde_json::json!({"value":value})).unwrap();
        format!(
            "data: {}\n\ndata: [DONE]\n\n",
            serde_json::json!({
                "choices": [{
                    "delta": {"tool_calls": [{
                        "index": 0,
                        "id": "structured-call",
                        "type": "function",
                        "function": {
                            "name": crate::headless_contract::STRUCTURED_OUTPUT_TOOL,
                            "arguments": arguments
                        }
                    }]},
                    "finish_reason": "tool_calls"
                }]
            })
        )
    }

    #[tokio::test]
    async fn delegated_xhigh_reaches_inherited_and_explicit_route_wire() {
        for explicit in [false, true] {
            let mut request = request("reasoning wire", Uuid::new_v4());
            request.output_contract = Some(object_contract());
            if explicit {
                request.route = Some(AgentRoute {
                    provider: "local".into(),
                    model: "model".into(),
                });
            }
            let (result, captured, _) = run_structured_provider_with_options(
                vec![structured_value_sse(json!({"answer":"done"}))],
                Some(request),
                false,
                Some(crate::agent::client::ChatRequestOptions {
                    reasoning_effort: Some(crate::config::ReasoningEffort::XHigh),
                    reasoning_request_format: Some(
                        crate::config::ReasoningRequestFormat::ReasoningEffort,
                    ),
                    ..Default::default()
                }),
            )
            .await;
            assert!(result.is_ok(), "{result:?}");
            let body: serde_json::Value =
                serde_json::from_str(captured[0].split_once("\r\n\r\n").unwrap().1).unwrap();
            assert_eq!(body["reasoning_effort"], "xhigh");
        }
    }

    #[tokio::test]
    async fn provider_structured_output_gets_exactly_one_automatic_repair_turn() {
        let (result, requests, activity) = run_structured_provider(vec![
            structured_tool_sse(serde_json::json!(7)),
            structured_tool_sse(serde_json::json!("fixed")),
        ])
        .await;
        assert_eq!(result.unwrap(), r#"{"answer":"fixed"}"#);
        assert_eq!(requests.len(), 2);
        assert!(requests[0].contains("report_structured_output"));
        assert!(requests[1].contains("only repair turn"));
        assert_eq!(
            activity
                .iter()
                .filter(|message| message.as_str() == "structured output repair turn 1 of 1")
                .count(),
            1
        );

        let (result, requests, activity) = run_structured_provider(vec![
            structured_tool_sse(serde_json::json!(7)),
            structured_tool_sse(serde_json::json!(8)),
        ])
        .await;
        assert!(result
            .unwrap_err()
            .contains("remained invalid after one repair turn"));
        assert_eq!(requests.len(), 2);
        assert_eq!(
            activity
                .iter()
                .filter(|message| message.as_str() == "structured output repair turn 1 of 1")
                .count(),
            1
        );
    }

    #[tokio::test]
    async fn provider_structured_task_map_repairs_semantic_policy_once() {
        let mut value = json!({"title":"Map","body":"## Shared purpose and constraints\nKeep local.\n## Task: Inspect\nRead evidence.\n","tasks":["Inspect"],"graph":{"budget":{"allow_unpriced":true,"max_physical_requests":24},"tasks":[{"task_id":"Inspect","tools":["read_file","write_file"],"paths":["evidence.txt","report.txt"],"commands":[],"evidence":[{"kind":"human_review"}],"produces":[{"name":"bad-name","path":"report.txt","kind":"regular_file"}]}]}});
        let invalid = value.clone();
        value["graph"]["tasks"][0]["produces"][0]["name"] = "valid_name".into();
        let mut request = request("Propose an executable task map", Uuid::new_v4());
        request.output_contract = Some(crate::automatic_tasks::output_contract().unwrap());
        let (result, requests, _) = run_structured_provider_request(
            vec![
                structured_value_sse(invalid),
                structured_value_sse(value.clone()),
            ],
            Some(request.clone()),
        )
        .await;
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&result.unwrap()).unwrap(),
            value
        );
        assert_eq!(requests.len(), 2);
        assert!(requests[1].contains("Task map preflight failed"));
        assert!(requests[1].contains("only repair turn"));

        value["graph"]["tasks"][0]["produces"][0]["name"] = "still-invalid".into();
        let (result, requests, _) = run_structured_provider_request(
            vec![
                structured_value_sse(value.clone()),
                structured_value_sse(value),
            ],
            Some(request),
        )
        .await;
        assert!(result
            .unwrap_err()
            .contains("remained invalid after one repair turn"));
        assert_eq!(requests.len(), 2);
    }

    #[test]
    fn host_instruction_provenance_preserves_planner_controls_and_filters_dynamic_twins() {
        use crate::agent::provider::ProviderProtocol;
        use crate::plan_workflow::{PlanWorkflowArgs, WorkflowRole, WorkflowStep};
        let settings = crate::provider_filter::ProviderFilterConfig {
            enabled: true,
            hide: crate::provider_filter::FilterHide {
                filenames: true,
                ..Default::default()
            },
            ..Default::default()
        };
        crate::provider_filter::with_test_filter(&settings, || {
            let temporary = tempfile::tempdir().unwrap();
            let root = temporary.path().join("workspace");
            std::fs::create_dir(&root).unwrap();
            let mut names = crate::automatic_tasks::GUIDANCE
                .split(|ch: char| !ch.is_ascii_alphabetic())
                .filter(|word| !word.is_empty())
                .collect::<std::collections::BTreeSet<_>>();
            names.extend([
                "task",
                "graph",
                "tools",
                "evidence",
                "Task",
                "bounded",
                "secret.txt",
            ]);
            assert!(names.len() >= 81);
            for name in names {
                std::fs::write(root.join(name), "private fixture").unwrap();
            }
            let privacy = crate::privacy::Context::open(
                temporary.path().join("profile"),
                root.clone(),
                Uuid::new_v4(),
                None,
            )
            .unwrap();
            privacy.allow_ephemeral();
            let twin = "You are a bounded child coding agent. Use only granted tools. Never widen workspace roots or network authority.";
            let dynamic = format!("secret.txt task graph tools evidence {twin}");
            let mut work = crate::work::WorkState {
                automatic_task_map: true,
                ..Default::default()
            };
            let route = AgentRoute {
                provider: "fixture".into(),
                model: "model".into(),
            };
            crate::plan_workflow::apply_action(
                &mut work,
                PlanWorkflowArgs::Start {
                    goal: dynamic.clone(),
                    participants: Vec::new(),
                    steps: vec![WorkflowStep {
                        role: WorkflowRole::Author,
                        participant: "author".into(),
                        route: None,
                        instructions: dynamic.clone(),
                        evidence: None,
                    }],
                    review_loop: None,
                    implementation: None,
                },
                &route,
                None,
            )
            .unwrap();
            work.automatic_task_map = true;
            let dispatch = crate::plan_workflow::next_dispatch(&work).unwrap().unwrap();
            let mut child = request(&dispatch.prompt, Uuid::new_v4());
            child.host_task = Some(dispatch.host_prompt);
            child.context_summary = dynamic.clone();
            child.workspace = crate::workspace::WorkspaceContext::from_primary(root.clone(), root);
            let messages =
                initial_child_messages(&child, Some((100_000, 42)), &dynamic, &dynamic, None, true)
                    .unwrap();
            let imported =
                crate::image_content::ModelContent::text(messages[0].content.as_str().unwrap())
                    .with_legacy_provenance();
            let prepared = crate::request::PreparedModelRequest::new(
                crate::request::RequestKind::Subagent,
                "fixture",
                "model",
                messages,
                Vec::new(),
                Default::default(),
            );
            assert!(!privacy.enabled());
            let revision = privacy.private_revision();
            assert!(prepared.messages[0]
                .content
                .as_str()
                .unwrap()
                .contains(twin));
            assert!(prepared.messages[1]
                .content
                .as_str()
                .unwrap()
                .contains(crate::task_scope::AUTHOR_GUIDANCE));
            assert!(prepared.messages[1]
                .content
                .as_str()
                .unwrap()
                .contains(crate::automatic_tasks::GUIDANCE));
            assert!(prepared.messages[1]
                .content
                .as_str()
                .unwrap()
                .contains(twin));
            assert!(prepared.messages.iter().any(|m| m
                .content
                .as_str()
                .unwrap()
                .contains("secret.txt")));
            assert!(imported
                .mask_privacy(&privacy)
                .unwrap()
                .as_str()
                .unwrap()
                .contains(twin));
            let mut changed = child.clone();
            changed.task.push_str(" changed");
            assert!(initial_child_messages(&changed, None, "", "", None, true).is_err());
            let fingerprint = privacy.policy_fingerprint();
            for protocol in [
                ProviderProtocol::ChatCompletions,
                ProviderProtocol::OpenAiResponses,
                ProviderProtocol::AnthropicMessages,
                ProviderProtocol::GoogleGenerateContent,
            ] {
                let source =
                    crate::agent::stream::ProviderStateSourceV1::for_test("fixture", protocol);
                let adapter = protocol.adapter();
                let actual = adapter
                    .prepare(&prepared, &source, None, None, None)
                    .unwrap();
                let mut shadow = prepared.clone();
                let mut replacements = Vec::new();
                for message in &mut shadow.messages {
                    message.content = message.content.host_shadow(&mut replacements).unwrap();
                }
                let shadow = adapter.prepare(&shadow, &source, None, None, None).unwrap();
                let receipt = crate::host_instructions::WireReceipt::bind(
                    &actual.body,
                    &shadow.body,
                    replacements,
                )
                .unwrap();
                let filter = crate::provider_filter::ProviderFilter::compile(
                    &crate::provider_filter::ProviderFilterConfig {
                        enabled: true,
                        hide: crate::provider_filter::FilterHide {
                            words: vec!["bounded".into()],
                            ..Default::default()
                        },
                        ..Default::default()
                    },
                )
                .unwrap();
                let (body, _, receipt) = crate::provider_replay::prepare_outbound_with_host(
                    &actual.body,
                    &actual.replay,
                    &filter,
                    None,
                    receipt,
                )
                .unwrap();
                assert!(String::from_utf8_lossy(&body).contains(twin));
                let rejected = privacy
                    .validate_wire_with_receipts(
                        &body,
                        revision,
                        &fingerprint,
                        None,
                        Some(&receipt),
                    )
                    .unwrap_err();
                assert!(rejected.contains("Privacy rules changed"), "{rejected}");
                let mut changed: serde_json::Value = serde_json::from_slice(&body).unwrap();
                changed["extra"] = twin.into();
                assert!(privacy
                    .validate_wire_with_receipts(
                        &serde_json::to_vec(&changed).unwrap(),
                        revision,
                        &fingerprint,
                        None,
                        Some(&receipt)
                    )
                    .is_err());
                let stop = crate::provider_filter::ProviderFilter::compile(
                    &crate::provider_filter::ProviderFilterConfig {
                        enabled: true,
                        phrases: vec!["bounded child coding agent".into()],
                        ..Default::default()
                    },
                )
                .unwrap();
                assert!(crate::provider_replay::prepare_outbound_with_host(
                    &body,
                    &actual.replay,
                    &stop,
                    None,
                    receipt
                )
                .is_ok());
            }
        });
    }

    #[test]
    fn provider_structured_task_map_restores_private_paths_before_validation() {
        let settings = crate::provider_filter::ProviderFilterConfig {
            enabled: true,
            structural: true,
            hide: crate::provider_filter::FilterHide {
                filenames: true,
                ..Default::default()
            },
            ..Default::default()
        };
        crate::provider_filter::with_test_filter(&settings, || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    let temporary = tempfile::tempdir().unwrap();
                    let root = temporary.path().join("workspace");
                    std::fs::create_dir(&root).unwrap();
                    let root = root.canonicalize().unwrap();
                    let filename = "private-report-338.txt";
                    std::fs::write(root.join(filename), "retained evidence\n").unwrap();
                    let privacy = crate::privacy::Context::open(
                        temporary.path().join("profile"),
                        root.clone(),
                        Uuid::new_v4(),
                        None,
                    )
                    .unwrap();
                    privacy.allow_ephemeral();
                    let alias = privacy
                        .project_filename_path(std::path::Path::new(filename))
                        .unwrap();
                    assert!(alias.ends_with("private-report-338.txt"), "{alias}");
                    let value = json!({
                        "title":"Map",
                        "body":"## Shared purpose and constraints\nKeep local.\n## Task: Inspect\nRead evidence.\n",
                        "tasks":["Inspect"],
                        "graph":{
                            "budget":{"allow_unpriced":true,"max_physical_requests":24},
                            "tasks":[{
                                "task_id":"Inspect", "tools":["read_file"],
                                "paths":[filename], "commands":[],
                                "evidence":[{"kind":"artifact","path":filename,"artifact_kind":"regular_file","min_bytes":1}]
                            }]
                        }
                    });
                    let contract = crate::automatic_tasks::output_contract().unwrap();
                    let mut child = request("Propose a task map for the supplied evidence", Uuid::new_v4());
                    child.workspace = crate::workspace::WorkspaceContext::from_primary(root.clone(), root.clone());
                    child.context_summary = format!("Read {alias}");
                    child.output_contract = Some(contract.clone());
                    let (result, requests, _) = crate::privacy::scope(
                        Some(privacy.clone()),
                        run_structured_provider_request(vec![structured_value_sse(value)], Some(child)),
                    ).await;
                    let result: serde_json::Value = serde_json::from_str(&result.unwrap()).unwrap();
                    assert_eq!(requests.len(), 1);
                    assert!(requests[0].contains(filename), "private filename reached provider");
                    assert_eq!(result["graph"]["tasks"][0]["paths"], json!([filename]));
                    assert_eq!(result["graph"]["tasks"][0]["evidence"][0]["path"], filename);
                    contract.validate_value(&result).unwrap();

                    let mut work = crate::work::WorkState::default();
                    work.apply_model_mutation(crate::work::WorkMutation::Propose {
                        expected_revision: 0,
                        title: result["title"].as_str().unwrap().into(),
                        body: Some(result["body"].as_str().unwrap().into()),
                        tasks: vec!["Inspect".into()],
                    }).unwrap();
                    crate::automatic_tasks::configure(&mut work, serde_json::from_value(result["graph"].clone()).unwrap()).unwrap();
                    let definition = work.plan.as_ref().unwrap().tasks[0].agent.as_ref().unwrap();
                    assert_eq!(definition.grant.paths, [filename]);
                    assert_eq!(definition.grant.tools, ["read_file"]);
                    assert!(definition.grant.commands.is_empty() && !definition.grant.network);
                    assert!(matches!(&definition.evidence[0], crate::agent_graph::AgentEvidenceGate::Artifact(gate) if gate.path == filename));

                    // Absolute and relative references to the same workspace
                    // file resolve to the same narrow canonical path.
                    let absolute = privacy.project_filename_path(&root.join(filename)).unwrap();
                    let mut same_file = result.clone();
                    same_file["graph"]["tasks"][0]["paths"] = json!([absolute]);
                    let error = validate_structured_output_arguments(&contract, &json!({"value":same_file}).to_string(), Some(&privacy)).unwrap_err();
                    assert!(error.contains("workspace-relative") || error.contains("Task map preflight failed"), "{error}");

                    // Restoration does not authorize an unrelated external path.
                    let mut invalid = result;
                    let outside = temporary.path().join("outside-grant.txt");
                    assert!(!outside.starts_with(&root));
                    invalid["graph"]["tasks"][0]["paths"] = json!([outside]);
                    let error = validate_structured_output_arguments(&contract, &json!({"value":invalid}).to_string(), Some(&privacy)).unwrap_err();
                    assert!(error.contains("Task map preflight failed"), "{error}");
                    let oversized = format!("{}{}", " ".repeat(1024 * 1024), json!({"value":null}));
                    let error = validate_structured_output_arguments(&contract, &oversized, Some(&privacy)).unwrap_err();
                    assert!(error.contains("exceeds the 1048576-byte limit"), "{error}");
                });
        });
    }

    fn narrow_request(root: &std::path::Path, maximum: u8) -> AgentSpawnRequest {
        let root = root.canonicalize().unwrap();
        let source = std::fs::read_to_string(root.join("target.txt")).unwrap();
        let mut request = request(
            "Replace the incorrect middle line with fixed",
            Uuid::new_v4(),
        );
        request.workspace =
            crate::workspace::WorkspaceContext::from_primary(root.clone(), root.clone());
        request.context_summary = "UNRELATED_TRANSCRIPT_CANARY".into();
        request.grants.tools = vec!["edit_file".into(), "run_command".into()];
        request.grants.path_scopes = vec![root.to_string_lossy().into_owned()];
        request.grants.command_scopes = vec!["/usr/bin/grep -q fixed target.txt".into()];
        request.repair_contract = Some(
            serde_json::from_value(serde_json::json!({
                "path":"target.txt", "source_sha256":crate::narrow_worker::digest(&source),
                "start_line":2,"end_line":2,"context":"Known middle-line repair",
                "checks":[{"argv":["/usr/bin/grep","-q","fixed","target.txt"],"timeout_secs":1}],
                "max_attempts":maximum
            }))
            .unwrap(),
        );
        request
    }

    #[tokio::test]
    async fn narrow_worker_managed_repairs_verify_retry_and_stop_at_first_success() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("target.txt"), "prefix\nbad\nsuffix\n").unwrap();
        let (result, requests, _) = run_structured_provider_request(vec![
            structured_value_sse(serde_json::json!({"status":"replacement","replacement":"still wrong\n","diagnosis":""})),
            structured_value_sse(serde_json::json!({"status":"replacement","replacement":"fixed\n","diagnosis":""})),
        ], Some(narrow_request(temp.path(), 3))).await;
        let receipt: serde_json::Value = serde_json::from_str(&result.unwrap()).unwrap();
        assert_eq!(receipt["status"], "complete");
        assert_eq!(receipt["attempts"], 2);
        assert_eq!(receipt["checks"][0]["exit_code"], 0);
        assert_eq!(
            std::fs::read_to_string(temp.path().join("target.txt")).unwrap(),
            "prefix\nfixed\nsuffix\n"
        );
        assert_eq!(requests.len(), 2);
        for request in &requests {
            assert!(!request.contains("UNRELATED_TRANSCRIPT_CANARY"));
            let body: serde_json::Value =
                serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
            let tools = body["tools"].as_array().unwrap();
            assert_eq!(tools.len(), 1);
            assert_eq!(tools[0]["function"]["name"], "report_structured_output");
        }
        assert!(requests[1].contains("Host verification failed for the current target"));
        assert!(requests[1].contains("still wrong"));
    }

    #[test]
    fn narrow_worker_host_native_edit_retains_filename_privacy_and_mutation_receipt() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("project");
        std::fs::create_dir(&workspace).unwrap();
        std::fs::write(workspace.join("real-name.txt"), "hello secret").unwrap();
        let workspace = workspace.canonicalize().unwrap();
        let context = crate::privacy::Context::open(
            temp.path().join("profile"),
            workspace.clone(),
            uuid::Uuid::new_v4(),
            None,
        )
        .unwrap();
        assert!(!context.enabled());
        assert!(!context.filenames_enabled());
        let shown = context
            .project_filename_path(&workspace.join("real-name.txt"))
            .unwrap();
        assert!(shown.ends_with("real-name.txt"), "{shown}");
        assert_eq!(context.mask_known(&shown).unwrap(), shown);
        let text = "secret real-name.txt";
        assert_eq!(context.mask_known(text).unwrap(), text);
        let filter = crate::provider_filter::current();
        let raw = b"secret real-name.txt";
        assert_eq!(filter.prepare_request(raw).unwrap(), raw);
        assert!(filter.admit_outbound(raw).is_ok());
        assert!(!filter.shows_banner());
    }

    #[test]
    fn narrow_worker_managed_private_source_establishes_host_view_without_model_read() {
        for filenames in [true, false] {
            let settings = crate::provider_filter::ProviderFilterConfig {
                enabled: true,
                structural: true,
                hide: crate::provider_filter::FilterHide {
                    filenames,
                    ..Default::default()
                },
                ..Default::default()
            };
            crate::provider_filter::with_test_filter(&settings, || {
                tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    let temporary = tempfile::tempdir().unwrap();
                    let root = temporary.path().join("workspace");
                    std::fs::create_dir(&root).unwrap();
                    let root = root.canonicalize().unwrap();
                    let original = "SECRET = 'PrivateLiteral317'\nVALUE = 0\nASSET = 'PrivateAsset317.txt'\n";
                    let intended = original.replacen("VALUE = 0", "VALUE = 1", 1);
                    let path = root.join("target.py");
                    std::fs::write(&path, original).unwrap();
                    std::fs::write(root.join("PrivateAsset317.txt"), "protected asset").unwrap();
                    let privacy = crate::privacy::Context::open(
                        temporary.path().join("profile"),
                        root.clone(),
                        Uuid::new_v4(),
                        None,
                    )
                    .unwrap();
                    privacy.allow_ephemeral();
                    privacy.save_policy(crate::privacy::policy::Policy {
                        enabled: true,
                        ..privacy.policy()
                    }).unwrap();
                    assert!(!privacy.enabled());
                    assert!(!privacy.filenames_enabled());
                    let mut child = request("Set only VALUE to one", Uuid::new_v4());
                    child.workspace = crate::workspace::WorkspaceContext::from_primary(
                        root.clone(),
                        root.clone(),
                    );
                    let argv = vec![
                        "/usr/bin/grep".to_string(),
                        "-q".into(),
                        "VALUE = 1".into(),
                        "target.py".into(),
                    ];
                    child.grants.tools = vec!["edit_file".into(), "run_command".into()];
                    child.grants.path_scopes = vec![root.to_string_lossy().into_owned()];
                    child.grants.command_scopes = vec![crate::narrow_worker::render_command(&argv)];
                    child.repair_contract = Some(
                        serde_json::from_value(json!({
                            "path":"target.py", "source_sha256":crate::narrow_worker::digest(original),
                            "start_line":2, "end_line":2, "context":"Set VALUE to one",
                            "checks":[{"argv":argv,"cwd":root,"timeout_secs":3}],
                            "max_attempts":3
                        }))
                        .unwrap(),
                    );
                    // No read or projection is pre-populated. The actual managed
                    // runner supplies the frozen range and accepts one report.
                    let (result, requests, _) = crate::privacy::scope(
                        Some(privacy),
                        run_structured_provider_request(
                            vec![structured_value_sse(json!({
                                "status":"replacement","replacement":"VALUE = 1\n","diagnosis":""
                            }))],
                            Some(child),
                        ),
                    )
                    .await;
                    let receipt: serde_json::Value =
                        serde_json::from_str(&result.unwrap()).unwrap();
                    assert_eq!(receipt["status"], "complete");
                    assert_eq!(receipt["attempts"], 1);
                    assert_eq!(receipt["checks"][0]["exit_code"], 0);
                    assert_eq!(requests.len(), 1);
                    let body: serde_json::Value = serde_json::from_str(
                        requests[0].split_once("\r\n\r\n").unwrap().1,
                    )
                    .unwrap();
                    assert_eq!(body["tools"].as_array().unwrap().len(), 1);
                    assert_eq!(body["tools"][0]["function"]["name"], "report_structured_output");
                    for private in ["PrivateLiteral317", "PrivateAsset317.txt"] {
                        assert!(!requests[0].contains(private));
                    }
                    if filenames {
                        assert!(
                            requests[0].contains("target.py"),
                            "request missing the workspace file name"
                        );
                    }
                    assert_eq!(std::fs::read_to_string(&path).unwrap(), intended);
                    assert_eq!(
                        std::fs::read_to_string(root.join("PrivateAsset317.txt")).unwrap(),
                        "protected asset"
                    );
                });
            });
        }
    }

    #[tokio::test]
    async fn narrow_worker_exhausted_checks_remain_failed() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("target.txt"), "prefix\nbad\nsuffix\n").unwrap();
        let (result, requests, _) = run_structured_provider_request(
            vec![structured_value_sse(
                serde_json::json!({"status":"replacement","replacement":"wrong\n","diagnosis":""}),
            )],
            Some(narrow_request(temp.path(), 1)),
        )
        .await;
        assert!(result.unwrap_err().contains("exhausted 1 attempts"));
        assert_eq!(requests.len(), 1);
        assert_eq!(
            std::fs::read_to_string(temp.path().join("target.txt")).unwrap(),
            "prefix\nwrong\nsuffix\n"
        );
    }

    #[tokio::test]
    async fn spawn_result_stays_plain_text_while_privacy_is_off() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let context =
            crate::privacy::Context::open(temp.path().join("profile"), root, Uuid::new_v4(), None)
                .unwrap();
        assert!(!context.enabled());
        let manager = AgentManager::new(Arc::new(FakeRunner), AgentLimits::default());
        let work = Arc::new(std::sync::Mutex::new(crate::work::WorkState::default()));
        let workspace = crate::workspace::WorkspaceContext::discover("/tmp").unwrap();
        let result = crate::privacy::scope(
            Some(context.clone()),
            execute_manager_tool(
                "spawn_agent",
                &json!({"task":"done", "tools":["read_file"]}),
                &manager,
                &work,
                &workspace,
            ),
        )
        .await
        .unwrap();
        assert!(!context.enabled());
        let text = result.model_text();
        assert!(text.starts_with("Spawned agent "), "{text}");
        assert!(!text.contains("Native tool metadata"), "{text}");
        assert_eq!(result.persistent_text(), text);
        manager.shutdown().await;
    }

    #[tokio::test]
    async fn await_result_stays_plain_text_while_privacy_is_off_and_no_repair_is_bound() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let context =
            crate::privacy::Context::open(temp.path().join("profile"), root, Uuid::new_v4(), None)
                .unwrap();
        assert!(!context.enabled());
        let manager = AgentManager::new(Arc::new(FakeRunner), AgentLimits::default());
        let work = Arc::new(std::sync::Mutex::new(crate::work::WorkState::default()));
        let workspace = crate::workspace::WorkspaceContext::discover("/tmp").unwrap();
        let id = manager
            .spawn(request("done", Uuid::new_v4()))
            .await
            .unwrap();
        let result = crate::privacy::scope(
            Some(context.clone()),
            execute_manager_tool(
                "await_agent",
                &json!({"agent_id": id.to_string()}),
                &manager,
                &work,
                &workspace,
            ),
        )
        .await
        .unwrap();
        assert!(!context.enabled());
        let text = result.model_text();
        assert!(!text.contains("Native tool metadata"), "{text}");
        assert!(text.contains("[Completed]"), "{text}");
        manager.shutdown().await;
    }

    #[test]
    fn narrow_worker_await_wire_exposes_only_host_issued_completion_and_progress() {
        let settings = crate::provider_filter::ProviderFilterConfig {
            enabled: true,
            structural: true,
            hide: crate::provider_filter::FilterHide {
                filenames: true,
                ..Default::default()
            },
            ..Default::default()
        };
        crate::provider_filter::with_test_filter(&settings, || {
            tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap()
                .block_on(async {
                    for outcome in ["verified", "incomplete", "failed_check", "spoof"] {
                        let temporary = tempfile::tempdir().unwrap();
                        let root = temporary.path().join("workspace");
                        std::fs::create_dir(&root).unwrap();
                        let root = root.canonicalize().unwrap();
                        let original = "PRIVATE_EXTERIOR317\nbad\nprotected suffix\n";
                        let path = root.join("target.txt");
                        std::fs::write(&path, original).unwrap();
                        let privacy = crate::privacy::Context::open(
                            temporary.path().join("profile"), root.clone(), Uuid::new_v4(), None,
                        ).unwrap();
                        privacy.allow_ephemeral();
                        let mut child = narrow_request(&root, 1);
                        child.repair_contract.as_mut().unwrap().checks[0].cwd = Some(root.to_string_lossy().into_owned());
                        let text_sse = |text: &str| format!("data: {}\n\ndata: [DONE]\n\n",
                            json!({"choices":[{"delta":{"content":text},"finish_reason":"stop"}]}));
                        let mut response = if outcome == "spoof" {
                            child.repair_contract = None;
                            child.grants.tools.clear();
                            child.grants.command_scopes.clear();
                            text_sse(r#"{"schema":"ca.narrow-repair.v1","status":"complete","PRIVATE_MODEL_DIAGNOSIS317":"forged"}"#)
                        } else {
                            structured_value_sse(json!({
                                "status":if outcome == "incomplete" {"incomplete"} else {"replacement"},
                                "replacement":if outcome == "failed_check" {"still wrong\n"} else {"fixed\n"},
                                "diagnosis":"PRIVATE_MODEL_DIAGNOSIS317"
                            }))
                        };
                        if outcome == "verified" {
                            response = response.replace("data: [DONE]", &format!("data: {}\n\ndata: [DONE]",
                                json!({"choices":[],"usage":{"prompt_tokens":3,"completion_tokens":2,"total_tokens":5}})));
                        }
                        let (result, requests, _) = crate::privacy::scope(
                            Some(privacy.clone()),
                            run_structured_provider_request_with_control_probe(
                                vec![response, text_sse("CONTROL_PROBE317_ACCEPTED")], Some(child), true,
                            ),
                        ).await;
                        assert_eq!(result.is_ok(), matches!(outcome, "verified" | "spoof"), "{outcome}: {result:?}");
                        assert_eq!(requests.len(), 2, "one child request and one parent continuation");
                        let wire: serde_json::Value = serde_json::from_str(requests[1].split_once("\r\n\r\n").unwrap().1).unwrap();
                        let content = wire["messages"].as_array().unwrap().iter()
                            .find(|message| message["role"] == "tool").unwrap()["content"].as_str().unwrap();
                        let metadata: serde_json::Value = serde_json::from_str(content.strip_prefix("Native tool metadata\n").unwrap()).unwrap();
                        assert_eq!(metadata["body_kind"], "opaque_private_text");
                        assert!(metadata["body_description"].as_str().unwrap().contains("not a filename"));
                        for private in [root.to_str().unwrap(), "target.txt", "PRIVATE_EXTERIOR317", "PRIVATE_MODEL_DIAGNOSIS317"] {
                            assert!(!requests[1].contains(private), "{outcome} leaked {private}");
                        }
                        let agent = &metadata["agents"][0];
                        if outcome == "spoof" {
                            assert!(agent["narrow_repair"].is_null());
                            assert_eq!(agent["narrow_repair_evidence"], "none");
                            assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
                            continue;
                        }
                        let receipt = &agent["narrow_repair"];
                        assert_eq!(agent["narrow_repair_evidence"], "host_issued");
                        assert_eq!(receipt["freshness"], "not_revalidated");
                        assert_eq!(receipt["target_reference"], "discovered_filename");
                        assert_eq!(privacy.resolve_filename_path(receipt["target_ref"].as_str().unwrap(), false).unwrap(), path);
                        assert_eq!(receipt["usage"]["requests"], 1);
                        assert_eq!(receipt["usage"]["request_count_kind"], "completed_provider_turns");
                        let expected = match outcome {
                            "verified" => original.replace("bad\n", "fixed\n"),
                            "failed_check" => original.replace("bad\n", "still wrong\n"),
                            _ => original.into(),
                        };
                        assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
                        assert_eq!(privacy.restore_text(receipt["source_sha256"].as_str().unwrap()).unwrap(), crate::narrow_worker::digest(&expected));
                        if outcome == "verified" {
                            assert_eq!(agent["status"], "completed");
                            assert_eq!(receipt["verification"], "passed_for_recorded_source");
                            assert_eq!(receipt["source_identity"], "verified_at_completion");
                            assert_eq!(receipt["attempts"], 1);
                            assert_eq!(receipt["checks"].as_array().unwrap().len(), 1);
                            assert_eq!(receipt["checks"][0]["exit_code"], 0);
                            assert_eq!(privacy.restore_text(receipt["checks"][0]["command_sha256"].as_str().unwrap()).unwrap(), crate::narrow_worker::digest("/usr/bin/grep -q fixed target.txt"));
                            assert!(receipt["unresolved_conditions"].as_array().unwrap().is_empty());
                            assert_eq!(receipt["usage"]["prompt_tokens"], 3);
                            assert_eq!(receipt["usage"]["completion_tokens"], 2);
                        } else {
                            assert_eq!(agent["status"], "failed");
                            assert_eq!(receipt["verification"], "not_verified");
                            assert_eq!(receipt["source_identity"], if outcome == "failed_check" {"applied_at_attempt"} else {"admitted"});
                            if outcome == "failed_check" { assert_eq!(receipt["attempts"], 1); }
                            else { assert!(receipt["attempts"].is_null()); }
                            assert!(receipt["checks"].as_array().unwrap().is_empty());
                            assert_eq!(receipt["unresolved_conditions"], json!(["not_verified"]));
                            assert!(receipt["usage"]["prompt_tokens"].is_null());
                            assert!(receipt["usage"]["completion_tokens"].is_null());
                        }
                    }
                });
        });
    }

    #[tokio::test]
    async fn narrow_worker_incomplete_diagnosis_never_edits() {
        let temp = tempfile::tempdir().unwrap();
        let original = "prefix\nbad\nsuffix\n";
        std::fs::write(temp.path().join("target.txt"), original).unwrap();
        let (result, requests, _) = run_structured_provider_request(
            vec![structured_value_sse(serde_json::json!({"status":"incomplete","replacement":"","diagnosis":"The defect is in a different function"}))],
            Some(narrow_request(temp.path(), 3)),
        ).await;
        assert!(result.unwrap_err().contains("different function"));
        assert_eq!(requests.len(), 1);
        assert_eq!(
            std::fs::read_to_string(temp.path().join("target.txt")).unwrap(),
            original
        );
    }

    #[tokio::test]
    async fn narrow_worker_admission_rejects_stale_source_and_missing_check_grants() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("target.txt"), "prefix\nbad\nsuffix\n").unwrap();
        let manager = AgentManager::new(Arc::new(FakeRunner), AgentLimits::default());
        let request = narrow_request(temp.path(), 3);
        std::fs::write(temp.path().join("target.txt"), "prefix\nnewer\nsuffix\n").unwrap();
        assert!(manager
            .spawn(request)
            .await
            .unwrap_err()
            .to_string()
            .contains("digest changed"));
        let mut request = narrow_request(temp.path(), 3);
        request.grants.command_scopes.clear();
        assert!(manager
            .spawn(request)
            .await
            .unwrap_err()
            .to_string()
            .contains("command scope"));
        assert!(manager.list().await.is_empty());
        assert_eq!(
            std::fs::read_to_string(temp.path().join("target.txt")).unwrap(),
            "prefix\nnewer\nsuffix\n"
        );
    }

    #[tokio::test]
    async fn narrow_worker_exact_edit_skips_enabled_formatter_before_publication() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let path = root.join("target.txt");
        let original = "prefix\nbad\nsuffix\n";
        let intended = "prefix\nfixed\nsuffix\n";
        std::fs::write(&path, original).unwrap();
        let workspace =
            crate::workspace::WorkspaceContext::from_primary(root.clone(), root.clone());
        let grant = AgentGrant {
            tools: vec!["edit_file".into()],
            workspace_root_ids: Vec::new(),
            path_scopes: vec![root.to_string_lossy().into_owned()],
            command_scopes: Vec::new(),
            network: false,
        };
        let runner = permission_test_runner();
        let arguments =
            serde_json::json!({"path":path,"old_string":original,"new_string":intended});
        let config = crate::formatting::FormatterConfig {
            enabled: true,
            presets: Vec::new(),
            custom: vec![crate::formatting::FormatterRule {
                extensions: vec!["txt".into()],
                command: vec!["/usr/bin/sed".into(), "s/^prefix$/OUTSIDE_TARGET/".into()],
            }],
        };
        crate::formatting::with_test_config(config, async {
            // Establish that this enabled formatter would change protected bytes.
            let mut formatted = arguments.clone();
            crate::formatting::prepare_with_authority(
                "edit_file",
                &mut formatted,
                &workspace,
                crate::sandbox::SandboxMode::PolicyOnly,
                |_| true,
            )
            .await
            .unwrap();
            assert!(formatted["_ca_edit_preview"]
                .as_str()
                .unwrap()
                .contains("OUTSIDE_TARGET"));
            drop(crate::formatting::consume("edit_file", &formatted).unwrap());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
            let result = execute_child_exact_range_edit(
                ChildToolContext {
                    runner: &runner,
                    id: AgentId::new(),
                    owner: crate::jobs::JobOwner::new(None),
                    grant: &grant,
                    workspace: &workspace,
                    policy_approved: false,
                    frozen_policy: None,

                    admitted: None,
                    tool_call_id: None,
                },
                &arguments,
            )
            .await;
            assert!(result.is_success(), "{result:?}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), intended);
        })
        .await;
    }

    #[tokio::test]
    async fn narrow_worker_isolation_rebases_restored_absolute_target_and_check_cwd() {
        let repository = tempfile::tempdir().unwrap();
        for args in [
            vec!["init", "-q"],
            vec!["config", "user.email", "test@example.invalid"],
            vec!["config", "user.name", "Test"],
        ] {
            assert!(std::process::Command::new("git")
                .args(args)
                .current_dir(repository.path())
                .env("GIT_CONFIG_COUNT", "1")
                .env("GIT_CONFIG_KEY_0", "advice.defaultBranchName")
                .env("GIT_CONFIG_VALUE_0", "false")
                .stderr(std::process::Stdio::null())
                .status()
                .unwrap()
                .success());
        }
        std::fs::write(
            repository.path().join("target.txt"),
            "prefix\nbad\nsuffix\n",
        )
        .unwrap();
        for args in [vec!["add", "target.txt"], vec!["commit", "-m", "base"]] {
            assert!(std::process::Command::new("git")
                .args(args)
                .current_dir(repository.path())
                .status()
                .unwrap()
                .success());
        }
        let manager = AgentManager::new(Arc::new(WorkspaceRunner), AgentLimits::default());
        let owned = tempfile::tempdir().unwrap();
        manager.set_worktree_store(Some(crate::worktree::WorktreeStore::new(
            owned.path(),
            true,
        )));
        let mut request = narrow_request(repository.path(), 3);
        let original_root = repository.path().canonicalize().unwrap();
        let contract = request.repair_contract.as_mut().unwrap();
        contract.path = original_root
            .join("target.txt")
            .to_string_lossy()
            .into_owned();
        contract.checks[0].cwd = Some(original_root.to_string_lossy().into_owned());
        request.isolation = AgentIsolation::Worktree;
        let id = manager.spawn(request).await.unwrap();
        let snapshot = manager.await_agent(id).await.unwrap();
        assert_eq!(snapshot.status, AgentStatus::Completed);
        let worktree = snapshot.worktree.unwrap();
        assert_ne!(worktree.path, original_root);
        assert_eq!(
            std::fs::read_to_string(worktree.path.join("target.txt")).unwrap(),
            "prefix\nbad\nsuffix\n"
        );
        assert_eq!(
            std::fs::read_to_string(original_root.join("target.txt")).unwrap(),
            "prefix\nbad\nsuffix\n"
        );
        let mut outside_scope = narrow_request(repository.path(), 3);
        outside_scope.grants.path_scopes = vec![original_root
            .join("other.txt")
            .to_string_lossy()
            .into_owned()];
        outside_scope.isolation = AgentIsolation::Worktree;
        assert!(manager
            .spawn(outside_scope)
            .await
            .unwrap_err()
            .to_string()
            .contains("original inherited path scope"));
    }

    #[tokio::test]
    async fn structured_terminal_values_are_revalidated_and_retained() {
        let manager = AgentManager::new(Arc::new(FakeRunner), AgentLimits::default());
        let mut valid = request("structured-valid", Uuid::new_v4());
        valid.context_summary = r#"{"answer":"ok"}"#.into();
        valid.output_contract = Some(object_contract());
        let valid = manager.spawn(valid).await.unwrap();
        let valid = manager.await_agent(valid).await.unwrap();
        assert_eq!(valid.status, AgentStatus::Completed);
        assert_eq!(
            valid.structured_result,
            Some(serde_json::json!({"answer":"ok"}))
        );

        let mut invalid = request("structured-invalid", Uuid::new_v4());
        invalid.context_summary = r#"{"answer":7}"#.into();
        invalid.output_contract = Some(object_contract());
        let invalid = manager.spawn(invalid).await.unwrap();
        let invalid = manager.await_agent(invalid).await.unwrap();
        assert_eq!(invalid.status, AgentStatus::Failed);
        assert!(invalid
            .result_summary
            .as_deref()
            .unwrap()
            .contains("terminal validation"));
    }

    #[tokio::test]
    async fn batch_admission_is_atomic_ordered_and_consolidated() {
        let manager = AgentManager::new(
            Arc::new(FakeRunner),
            AgentLimits {
                max_concurrent: 2,
                ..AgentLimits::default()
            },
        );
        let turn = Uuid::new_v4();
        let first = request("first", turn);
        let second = request("second", turn);
        let (batch, ids) = manager
            .spawn_batch(vec![first, second], AgentRunOrigin::Conversation)
            .await
            .unwrap();
        let terminal = manager.await_batch_bounded(batch, None).await.unwrap();
        assert!(terminal.terminal);
        assert_eq!(
            terminal
                .agents
                .iter()
                .map(|agent| agent.id)
                .collect::<Vec<_>>(),
            ids
        );
        assert!(format_agent_batch(&terminal).contains("completed=2/2"));

        let mut invalid = request("invalid", turn);
        invalid.grants.tools = vec!["missing_tool".into()];
        let before = manager.list().await.len();
        assert!(manager
            .spawn_batch(
                vec![request("would-run", turn), invalid],
                AgentRunOrigin::Conversation,
            )
            .await
            .is_err());
        assert_eq!(manager.list().await.len(), before);
    }

    #[tokio::test]
    async fn global_spawn_pause_blocks_every_admission_path_without_cancelling_existing() {
        let manager = AgentManager::new(Arc::new(FakeRunner), AgentLimits::default());
        let turn = Uuid::new_v4();
        let existing = manager
            .spawn(request("finish-without-reading", turn))
            .await
            .unwrap();
        manager.set_spawns_paused(true);
        assert_eq!(
            manager.spawn(request("blocked", turn)).await.unwrap_err(),
            AgentManagerError::SpawnsPaused
        );
        assert_eq!(
            manager
                .spawn_batch(
                    vec![request("one", turn), request("two", turn)],
                    AgentRunOrigin::Conversation,
                )
                .await
                .unwrap_err(),
            AgentManagerError::SpawnsPaused
        );
        assert_eq!(
            manager.await_agent(existing).await.unwrap().status,
            AgentStatus::Completed
        );
        manager.set_spawns_paused(false);
        assert!(manager.spawn(request("resumed", turn)).await.is_ok());
    }

    #[tokio::test]
    async fn oversized_output_spills_privately_with_digest_and_timeout_details_are_specific() {
        let manager = AgentManager::new(
            Arc::new(FakeRunner),
            AgentLimits {
                retained_output_bytes: 64,
                ..AgentLimits::default()
            },
        );
        let id = manager
            .spawn(request("large", Uuid::new_v4()))
            .await
            .unwrap();
        let snapshot = manager.await_agent(id).await.unwrap();
        let spill = snapshot.spill.unwrap();
        let bytes = std::fs::read(&spill.path).unwrap();
        assert_eq!(spill.bytes, bytes.len());
        assert_eq!(
            spill.sha256,
            format!("{:x}", <sha2::Sha256 as sha2::Digest>::digest(&bytes))
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&spill.path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }

        let timeout_manager = AgentManager::new(
            Arc::new(FakeRunner),
            AgentLimits {
                runtime: std::time::Duration::from_millis(10),
                ..AgentLimits::default()
            },
        );
        let id = timeout_manager
            .spawn(request("finish-without-reading", Uuid::new_v4()))
            .await
            .unwrap();
        let timed_out = timeout_manager.await_agent(id).await.unwrap();
        assert_eq!(timed_out.status, AgentStatus::TimedOut);
        let diagnostic = timed_out.result_summary.unwrap();
        assert!(diagnostic.contains("subagent timed out after bounded runtime"));
        assert!(diagnostic.contains("recent_events="));
    }

    #[tokio::test]
    async fn background_jobs_outlive_children_with_controllable_attribution() {
        let manager = AgentManager::new(Arc::new(BackgroundJobRunner), AgentLimits::default());
        let id = manager
            .spawn(request("background", Uuid::new_v4()))
            .await
            .unwrap();
        let snapshot = manager.await_agent(id).await.unwrap();
        assert_eq!(snapshot.status, AgentStatus::Completed);
        assert_eq!(snapshot.attributed_jobs.len(), 1);
        let job_id = snapshot.attributed_jobs[0]
            .job_id
            .parse::<crate::jobs::JobId>()
            .unwrap();
        assert!(crate::jobs::JobManager::process()
            .get(job_id)
            .await
            .is_some_and(|job| !job.status.is_terminal()));
        manager.cancel_attributed_job(id, job_id).await.unwrap();
        let terminal = manager.await_attributed_job(id, job_id).await.unwrap();
        assert!(terminal.status.is_terminal());
        let refreshed = manager.snapshot(id).await.unwrap();
        assert_eq!(refreshed.attributed_jobs.len(), 1);
        assert_eq!(refreshed.attributed_jobs[0].status, terminal.status.label());
    }

    #[tokio::test]
    async fn timeout_diagnostics_include_surviving_background_job_attribution() {
        let (registered_tx, mut registered_rx) = mpsc::unbounded_channel();
        let manager = AgentManager::new(
            Arc::new(BackgroundTimeoutRunner {
                registered: registered_tx,
            }),
            AgentLimits {
                // Runtime includes real workspace admission and process setup.
                // Observe registration before testing the timeout diagnostic.
                runtime: std::time::Duration::from_secs(2),
                ..AgentLimits::default()
            },
        );
        let started = tokio::time::Instant::now();
        let id = manager
            .spawn(request("background-timeout", Uuid::new_v4()))
            .await
            .unwrap();
        let owner = manager.inner.lock().await.records[&id].job_owner;
        let observed =
            tokio::time::timeout_at(started + std::time::Duration::from_secs(4), async {
                let registered = registered_rx.recv().await;
                let snapshot = manager.await_agent(id).await;
                (registered, snapshot)
            })
            .await;

        // Clean up even if admission or terminal diagnostics are incorrect.
        // Attribution assertions must never leave the fixture's native job live.
        manager.cancel(id).await.unwrap();
        let jobs = crate::jobs::JobManager::process();
        let mut cleanup = Vec::new();
        for job in jobs.list_owned(owner).await {
            let killed = tokio::time::timeout_at(
                started + std::time::Duration::from_secs(5),
                jobs.kill_owned(job.id, owner),
            )
            .await;
            let reaped = tokio::time::timeout_at(
                started + std::time::Duration::from_secs(5),
                jobs.await_job_owned(job.id, owner),
            )
            .await;
            cleanup.push((killed, reaped));
        }
        for (killed, reaped) in cleanup {
            killed
                .expect("fixture cancellation exceeded five seconds")
                .unwrap();
            assert!(reaped
                .expect("fixture reaping exceeded five seconds")
                .unwrap()
                .status
                .is_terminal());
        }
        let (registered, snapshot) = observed.expect(
            "background job registration and child timeout must finish within four seconds",
        );
        let registered =
            registered.expect("runner must report the actual registered background job");
        let snapshot = snapshot.unwrap();
        assert_eq!(snapshot.status, AgentStatus::TimedOut);
        assert_eq!(snapshot.attributed_jobs.len(), 1);
        assert_eq!(snapshot.attributed_jobs[0].job_id, registered.to_string());
        assert!(snapshot.attributed_jobs[0].background);
        assert_eq!(snapshot.attributed_jobs[0].status, "running");
        assert!(snapshot
            .result_summary
            .as_deref()
            .unwrap_or_default()
            .contains("attributed_background_jobs="));
    }

    #[tokio::test]
    async fn optional_child_worktree_has_owned_branch_and_truthful_receipt() {
        let repository = tempfile::tempdir().unwrap();
        for args in [
            vec!["init", "-q"],
            vec!["config", "user.email", "test@example.invalid"],
            vec!["config", "user.name", "Test"],
        ] {
            assert!(std::process::Command::new("git")
                .args(args)
                .current_dir(repository.path())
                .env("GIT_CONFIG_COUNT", "1")
                .env("GIT_CONFIG_KEY_0", "advice.defaultBranchName")
                .env("GIT_CONFIG_VALUE_0", "false")
                .stderr(std::process::Stdio::null())
                .status()
                .unwrap()
                .success());
        }
        std::fs::write(repository.path().join("README.md"), "base\n").unwrap();
        assert!(std::process::Command::new("git")
            .args(["add", "README.md"])
            .current_dir(repository.path())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap()
            .success());
        assert!(std::process::Command::new("git")
            .args(["commit", "-q", "-m", "base"])
            .current_dir(repository.path())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap()
            .success());
        let manager = AgentManager::new(Arc::new(WorkspaceRunner), AgentLimits::default());
        let owned = tempfile::tempdir().unwrap();
        manager.set_worktree_store(Some(crate::worktree::WorktreeStore::new(
            owned.path(),
            true,
        )));
        let mut isolated = request("isolated", Uuid::new_v4());
        isolated.workspace =
            crate::workspace::WorkspaceContext::discover(repository.path()).unwrap();
        isolated.isolation = AgentIsolation::Worktree;
        let id = manager.spawn(isolated).await.unwrap();
        let snapshot = manager.await_agent(id).await.unwrap();
        let receipt = snapshot.worktree.unwrap();
        assert!(receipt.branch.starts_with("ca/agent-"));
        assert!(receipt.path.exists());
        assert_eq!(receipt.dirty, Some(false));
        assert_ne!(
            snapshot.result_summary.as_deref(),
            repository.path().canonicalize().unwrap().to_str()
        );
    }

    #[tokio::test]
    async fn agent_spawns_capture_immutable_workspace_snapshots() {
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        let first_workspace = crate::workspace::WorkspaceContext::discover(first.path()).unwrap();
        let second_workspace = crate::workspace::WorkspaceContext::discover(second.path()).unwrap();
        let manager = AgentManager::new(
            Arc::new(WorkspaceRunner),
            AgentLimits {
                max_concurrent: 2,
                ..AgentLimits::default()
            },
        );
        let turn = Uuid::new_v4();
        let mut before_attach = request("workspace", turn);
        before_attach.workspace = first_workspace;
        let first_id = manager.spawn(before_attach).await.unwrap();

        let mut after_attach = request("workspace", turn);
        after_attach.workspace = second_workspace;
        let second_id = manager.spawn(after_attach).await.unwrap();

        let first_result = manager.await_agent(first_id).await.unwrap();
        let second_result = manager.await_agent(second_id).await.unwrap();
        assert_eq!(
            first_result.result_summary.as_deref(),
            first.path().canonicalize().unwrap().to_str()
        );
        assert_eq!(
            second_result.result_summary.as_deref(),
            second.path().canonicalize().unwrap().to_str()
        );
    }

    #[tokio::test]
    async fn provider_runner_keeps_routed_ordinary_children_as_subagents() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let body = concat!(
                "data: {\"choices\":[{\"delta\":{\"content\":\"done\"},\"finish_reason\":null}]}\n\n",
                "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":8,\"completion_tokens\":1,\"total_tokens\":9}}\n\n",
                "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
                "data: [DONE]\n\n"
            );
            for _ in 0..2 {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = vec![0_u8; 16 * 1024];
                let _ = socket.read(&mut request).await.unwrap();
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                socket.write_all(response.as_bytes()).await.unwrap();
            }
        });
        let temp = tempfile::tempdir().unwrap();
        let workspace = crate::workspace::WorkspaceContext::discover(temp.path()).unwrap();
        let ledger = Arc::new(std::sync::Mutex::new(crate::usage::UsageLedger::default()));
        let request_store = crate::request::RequestStore::default();
        let route = AgentRoute {
            provider: "routed".into(),
            model: "routed-model".into(),
        };
        let route_provider = crate::config::ProviderConfig {
            google: None,
            tool_schema_policy: Default::default(),
            base_url: format!("http://{address}/v1"),
            api_key: String::new(),
            protocol: crate::agent::ProviderProtocol::default(),
            prompt_cache_mode: crate::config::PromptCacheMode::Implicit,
            models: vec![route.model.clone()],
            timeout: crate::config::ProviderTimeoutConfig::default(),
        };
        let runner = ProviderAgentRunner {
            client: crate::agent::AgentClient::with_request_store(
                "local",
                &crate::config::ProviderConfig {
                    google: None,
                    tool_schema_policy: Default::default(),
                    base_url: format!("http://{address}/v1"),
                    api_key: String::new(),
                    protocol: crate::agent::ProviderProtocol::default(),
                    prompt_cache_mode: crate::config::PromptCacheMode::Implicit,
                    models: vec!["model".into()],
                    timeout: crate::config::ProviderTimeoutConfig::default(),
                },
                "model",
                request_store.clone(),
            ),
            route_clients: AgentRouteClients::new([(
                route.clone(),
                route_provider,
                request_store.clone(),
                false,
            )]),
            sandbox_mode: crate::sandbox::SandboxMode::PolicyOnly,
            command_timeout_secs: 1,
            approval_rules: Vec::new(),
            permission_rules: Vec::new(),
            session_grants: Arc::new(std::sync::Mutex::new(
                crate::permission::SessionGrantStore::default(),
            )),
            skills: Arc::new(std::sync::Mutex::new(crate::skills::SkillRegistry::empty())),
            task_skill_snapshot: Arc::new(std::sync::Mutex::new(String::new())),
            manager_link: Arc::new(std::sync::OnceLock::new()),
            usage_recorder: crate::usage::UsageRecorder::new(
                ledger.clone(),
                crate::usage::UsageKind::Subagent,
                "local",
                "model",
            ),
            tool_policy: crate::tool_selection::ToolSelectionPolicy::replacing(&["write_file"]),
            skills_enabled: true,
            images_supported: false,
            pricing: Arc::new(std::collections::HashMap::new()),
            resume_rate_limited: false,
        };
        let (_command_tx, commands) = mpsc::channel(1);
        let (_cancel_tx, cancelled) = watch::channel(false);
        let (events, _) = mpsc::unbounded_channel();
        let mut agent_request = request("answer", Uuid::new_v4());
        agent_request.grants.tools = vec!["read_file".into()];
        agent_request.workspace = workspace.clone();
        let context = AgentRunContext {
            id: AgentId::new(),
            request: agent_request,
            limits: AgentLimits::default(),
            commands,
            pending_steers: VecDeque::new(),
            cancelled,
            events,
            job_owner: crate::jobs::JobOwner::new(None),
            graph_budget: None,
            frozen_policy: None,
        };

        assert_eq!(runner.run(context).await.unwrap(), "done");
        let snapshot = request_store.snapshot().unwrap();
        assert_eq!(snapshot.kind, crate::request::RequestKind::Subagent);
        assert_eq!(snapshot.provider, "local");
        assert!(snapshot.schemas.is_empty());

        let (_command_tx, commands) = mpsc::channel(1);
        let (_cancel_tx, cancelled) = watch::channel(false);
        let (events, _) = mpsc::unbounded_channel();
        let mut routed_request = request("answer on the selected route", Uuid::new_v4());
        routed_request.route = Some(route);
        routed_request.purpose = AgentRunPurpose::Subagent;
        routed_request.workspace = workspace;
        assert_eq!(
            runner
                .run(AgentRunContext {
                    id: AgentId::new(),
                    request: routed_request,
                    limits: AgentLimits::default(),
                    commands,
                    pending_steers: VecDeque::new(),
                    cancelled,
                    events,
                    job_owner: crate::jobs::JobOwner::new(None),
                    graph_budget: None,
                    frozen_policy: None,
                })
                .await
                .unwrap(),
            "done"
        );
        server.await.unwrap();
        let records = ledger.lock().unwrap().snapshot().records;
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].kind, crate::usage::UsageKind::Subagent);
        assert_eq!(records[1].kind, crate::usage::UsageKind::Subagent);
        assert!(records
            .iter()
            .all(|record| record.outcome == crate::usage::UsageOutcome::Completed));
        assert!(records
            .iter()
            .all(|record| record.usage.as_ref().unwrap().total_tokens == 9));
        let snapshot = request_store.snapshot().unwrap();
        assert_eq!(snapshot.kind, crate::request::RequestKind::Subagent);
        assert_eq!(snapshot.provider, "routed");
        assert_eq!(snapshot.model, "routed-model");
    }

    #[test]
    fn agent_usage_total_sums_requests_and_flags_missing_usage() {
        let mut total = AgentUsageTotal::default();
        total.observe_request(Some(&crate::agent::stream::UsageInfo {
            prompt_tokens: 8,
            completion_tokens: 1,
            total_tokens: 9,
            cached_prompt_tokens: Some(3),
            cache_write_tokens: Some(1),
            reasoning_tokens: None,
            response_metadata: None,
            cache_usage_override: None,
        }));
        total.observe_request(Some(&crate::agent::stream::UsageInfo {
            prompt_tokens: 4,
            completion_tokens: 2,
            total_tokens: 6,
            cached_prompt_tokens: None,
            cache_write_tokens: None,
            reasoning_tokens: None,
            response_metadata: None,
            cache_usage_override: None,
        }));
        assert_eq!(total.requests, 2);
        assert_eq!(total.prompt_tokens, 12);
        assert_eq!(total.completion_tokens, 3);
        assert_eq!(total.cached_prompt_tokens, 3);
        assert_eq!(total.cache_write_tokens, 1);
        assert!(total.cached_prompt_unreported);
        assert!(total.cache_write_unreported);
        assert!(!total.missing_usage);
        let complete = total.complete_usage().unwrap();
        assert_eq!(complete.total_tokens, 15);
        assert!(complete.cached_prompt_tokens.is_none());
        assert!(complete.cache_write_tokens.is_none());
        total.observe_request(None);
        assert!(total.missing_usage);
        assert!(total.complete_usage().is_none());
    }

    #[tokio::test]
    async fn provider_runner_records_usage_on_the_agent_snapshot() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let body = concat!(
                "data: {\"choices\":[{\"delta\":{\"content\":\"done\"},\"finish_reason\":null}]}\n\n",
                "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":8,\"completion_tokens\":1,\"total_tokens\":9}}\n\n",
                "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
                "data: [DONE]\n\n"
            );
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = vec![0_u8; 16 * 1024];
            let _ = socket.read(&mut request).await.unwrap();
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            socket.write_all(response.as_bytes()).await.unwrap();
        });
        let temp = tempfile::tempdir().unwrap();
        let workspace = crate::workspace::WorkspaceContext::discover(temp.path()).unwrap();
        let runner = ProviderAgentRunner {
            client: crate::agent::AgentClient::new(
                &crate::config::ProviderConfig {
                    google: None,
                    tool_schema_policy: Default::default(),
                    base_url: format!("http://{address}/v1"),
                    api_key: String::new(),
                    protocol: crate::agent::ProviderProtocol::default(),
                    prompt_cache_mode: crate::config::PromptCacheMode::Implicit,
                    models: vec!["model".into()],
                    timeout: crate::config::ProviderTimeoutConfig::default(),
                },
                "model",
            ),
            route_clients: AgentRouteClients::default(),
            sandbox_mode: crate::sandbox::SandboxMode::PolicyOnly,
            command_timeout_secs: 1,
            approval_rules: Vec::new(),
            permission_rules: Vec::new(),
            session_grants: Arc::new(std::sync::Mutex::new(
                crate::permission::SessionGrantStore::default(),
            )),
            skills: Arc::new(std::sync::Mutex::new(crate::skills::SkillRegistry::empty())),
            task_skill_snapshot: Arc::new(std::sync::Mutex::new(String::new())),
            manager_link: Arc::new(std::sync::OnceLock::new()),
            usage_recorder: crate::usage::UsageRecorder::new(
                Arc::new(std::sync::Mutex::new(crate::usage::UsageLedger::default())),
                crate::usage::UsageKind::Subagent,
                "local",
                "model",
            ),
            tool_policy: crate::tool_selection::ToolSelectionPolicy::default(),
            skills_enabled: false,
            images_supported: false,
            pricing: Arc::new(std::collections::HashMap::new()),
            resume_rate_limited: false,
        };
        let manager = AgentManager::new(Arc::new(runner), AgentLimits::default());
        let mut agent_request = request("answer", Uuid::new_v4());
        agent_request.workspace = workspace;
        agent_request.purpose = AgentRunPurpose::MultiRunCandidate;
        let id = manager.spawn(agent_request).await.unwrap();
        let snapshot = manager.await_agent(id).await.unwrap();
        server.await.unwrap();
        let usage = snapshot.provider_usage.expect("provider usage");
        assert_eq!(usage.requests, 1);
        assert_eq!(usage.prompt_tokens, 8);
        assert_eq!(usage.completion_tokens, 1);
        assert!(!usage.missing_usage);
    }

    #[tokio::test]
    async fn missing_request_local_route_fails_before_provider_traffic_or_usage() {
        let ledger = Arc::new(std::sync::Mutex::new(crate::usage::UsageLedger::default()));
        let request_store = crate::request::RequestStore::default();
        let runner = ProviderAgentRunner {
            client: crate::agent::AgentClient::with_request_store(
                "default",
                &crate::config::ProviderConfig {
                    google: None,
                    tool_schema_policy: Default::default(),
                    base_url: "http://127.0.0.1:1/v1".into(),
                    api_key: "not-used".into(),
                    protocol: crate::agent::ProviderProtocol::default(),
                    prompt_cache_mode: crate::config::PromptCacheMode::Implicit,
                    models: vec!["default-model".into()],
                    timeout: crate::config::ProviderTimeoutConfig::default(),
                },
                "default-model",
                request_store.clone(),
            ),
            route_clients: AgentRouteClients::default(),
            sandbox_mode: crate::sandbox::SandboxMode::PolicyOnly,
            command_timeout_secs: 1,
            approval_rules: Vec::new(),
            permission_rules: Vec::new(),
            session_grants: Arc::new(std::sync::Mutex::new(
                crate::permission::SessionGrantStore::default(),
            )),
            skills: Arc::new(std::sync::Mutex::new(crate::skills::SkillRegistry::empty())),
            task_skill_snapshot: Arc::new(std::sync::Mutex::new(String::new())),
            manager_link: Arc::new(std::sync::OnceLock::new()),
            usage_recorder: crate::usage::UsageRecorder::new(
                ledger.clone(),
                crate::usage::UsageKind::Subagent,
                "default",
                "default-model",
            ),
            tool_policy: crate::tool_selection::ToolSelectionPolicy::default(),
            skills_enabled: false,
            images_supported: false,
            pricing: Arc::new(std::collections::HashMap::new()),
            resume_rate_limited: false,
        };
        let (_command_tx, commands) = mpsc::channel(1);
        let (_cancel_tx, cancelled) = watch::channel(false);
        let (events, _) = mpsc::unbounded_channel();
        let mut agent_request = request("answer", Uuid::new_v4());
        agent_request.route = Some(AgentRoute {
            provider: "missing".into(),
            model: "missing-model".into(),
        });
        let error = runner
            .run(AgentRunContext {
                id: AgentId::new(),
                request: agent_request,
                limits: AgentLimits::default(),
                commands,
                pending_steers: VecDeque::new(),
                cancelled,
                events,
                job_owner: crate::jobs::JobOwner::new(None),
                graph_budget: None,
                frozen_policy: None,
            })
            .await
            .unwrap_err();
        assert_eq!(
            error,
            "subagent route is unavailable: missing/missing-model"
        );
        assert!(ledger.lock().unwrap().snapshot().records.is_empty());
        assert!(request_store.snapshot().is_none());
    }

    struct FixedRuntimeResolver {
        calls: std::sync::atomic::AtomicUsize,
    }

    #[async_trait]
    impl AgentRuntimeClientResolver for FixedRuntimeResolver {
        async fn resolve(
            &self,
            _provider_id: &str,
            mut provider: crate::config::ProviderConfig,
        ) -> Result<crate::config::ProviderConfig, String> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
            provider.api_key = "runtime-secret".into();
            Ok(provider)
        }
    }

    struct FailingRuntimeResolver;

    #[async_trait]
    impl AgentRuntimeClientResolver for FailingRuntimeResolver {
        async fn resolve(
            &self,
            _provider_id: &str,
            _provider: crate::config::ProviderConfig,
        ) -> Result<crate::config::ProviderConfig, String> {
            Err("runtime credential unavailable".into())
        }
    }

    struct SlowRuntimeResolver {
        active: std::sync::atomic::AtomicUsize,
        maximum: std::sync::atomic::AtomicUsize,
    }

    #[async_trait]
    impl AgentRuntimeClientResolver for SlowRuntimeResolver {
        async fn resolve(
            &self,
            _provider_id: &str,
            provider: crate::config::ProviderConfig,
        ) -> Result<crate::config::ProviderConfig, String> {
            let active = self
                .active
                .fetch_add(1, std::sync::atomic::Ordering::AcqRel)
                + 1;
            self.maximum
                .fetch_max(active, std::sync::atomic::Ordering::AcqRel);
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            self.active
                .fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
            Ok(provider)
        }
    }

    #[tokio::test]
    async fn routed_codex_child_resolves_runtime_credential_before_provider_traffic() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = vec![0_u8; 16 * 1024];
            let count = socket.read(&mut request).await.unwrap();
            let request = String::from_utf8_lossy(&request[..count]).to_ascii_lowercase();
            assert!(request.contains("authorization: bearer runtime-secret\r\n"));
            let body = concat!(
                "data: {\"choices\":[{\"delta\":{\"content\":\"done\"},\"finish_reason\":null}]}\n\n",
                "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":8,\"completion_tokens\":1,\"total_tokens\":9}}\n\n",
                "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
                "data: [DONE]\n\n"
            );
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            socket.write_all(response.as_bytes()).await.unwrap();
        });
        let route = AgentRoute {
            provider: "openai-codex".into(),
            model: "gpt-5.6-sol".into(),
        };
        let request_store = crate::request::RequestStore::default();
        let route_provider = crate::config::ProviderConfig {
            google: None,
            tool_schema_policy: Default::default(),
            base_url: format!("http://{address}/v1"),
            api_key: String::new(),
            protocol: crate::agent::ProviderProtocol::default(),
            prompt_cache_mode: crate::config::PromptCacheMode::Implicit,
            models: vec![route.model.clone()],
            timeout: crate::config::ProviderTimeoutConfig::default(),
        };
        let resolver = Arc::new(FixedRuntimeResolver {
            calls: std::sync::atomic::AtomicUsize::new(0),
        });
        let ledger = Arc::new(std::sync::Mutex::new(crate::usage::UsageLedger::default()));
        let runner = ProviderAgentRunner {
            client: crate::agent::AgentClient::with_request_store(
                "deepseek",
                &route_provider,
                "deepseek-parent",
                request_store.clone(),
            ),
            route_clients: AgentRouteClients::with_runtime_resolver(
                [(route.clone(), route_provider, request_store.clone(), false)],
                resolver.clone(),
            ),
            sandbox_mode: crate::sandbox::SandboxMode::PolicyOnly,
            command_timeout_secs: 1,
            approval_rules: Vec::new(),
            permission_rules: Vec::new(),
            session_grants: Arc::new(std::sync::Mutex::new(
                crate::permission::SessionGrantStore::default(),
            )),
            skills: Arc::new(std::sync::Mutex::new(crate::skills::SkillRegistry::empty())),
            task_skill_snapshot: Arc::new(std::sync::Mutex::new(String::new())),
            manager_link: Arc::new(std::sync::OnceLock::new()),
            usage_recorder: crate::usage::UsageRecorder::new(
                ledger.clone(),
                crate::usage::UsageKind::Subagent,
                "deepseek",
                "deepseek-parent",
            ),
            tool_policy: crate::tool_selection::ToolSelectionPolicy::default(),
            skills_enabled: false,
            images_supported: false,
            pricing: Arc::new(std::collections::HashMap::new()),
            resume_rate_limited: false,
        };
        let (_command_tx, commands) = mpsc::channel(1);
        let (_cancel_tx, cancelled) = watch::channel(false);
        let (events, _) = mpsc::unbounded_channel();
        let mut agent_request = request("answer", Uuid::new_v4());
        agent_request.route = Some(route);
        let result = runner
            .run(AgentRunContext {
                id: AgentId::new(),
                request: agent_request,
                limits: AgentLimits::default(),
                commands,
                pending_steers: VecDeque::new(),
                cancelled,
                events,
                job_owner: crate::jobs::JobOwner::new(None),
                graph_budget: None,
                frozen_policy: None,
            })
            .await
            .unwrap();
        assert_eq!(result, "done");
        assert_eq!(resolver.calls.load(std::sync::atomic::Ordering::Acquire), 1);
        assert!(!format!("{:?}", runner.route_clients).contains("runtime-secret"));
        assert!(!format!("{:?}", request_store.snapshot()).contains("runtime-secret"));
        let prepared = request_store.snapshot().unwrap();
        assert_eq!(prepared.provider, "openai-codex");
        assert_eq!(prepared.model, "gpt-5.6-sol");
        let recorded = ledger.lock().unwrap().snapshot().records;
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].provider, "openai-codex");
        assert_eq!(recorded[0].model, "gpt-5.6-sol");
        server.await.unwrap();
    }

    #[tokio::test]
    async fn runtime_credential_failure_stops_before_provider_request_and_usage() {
        let route = AgentRoute {
            provider: "openai-codex".into(),
            model: "gpt-5.6-sol".into(),
        };
        let request_store = crate::request::RequestStore::default();
        let route_provider = crate::config::ProviderConfig {
            google: None,
            tool_schema_policy: Default::default(),
            base_url: "http://127.0.0.1:1/v1".into(),
            api_key: String::new(),
            protocol: crate::agent::ProviderProtocol::default(),
            prompt_cache_mode: crate::config::PromptCacheMode::Implicit,
            models: vec![route.model.clone()],
            timeout: crate::config::ProviderTimeoutConfig::default(),
        };
        let ledger = Arc::new(std::sync::Mutex::new(crate::usage::UsageLedger::default()));
        let runner = ProviderAgentRunner {
            client: crate::agent::AgentClient::with_request_store(
                &route.provider,
                &route_provider,
                &route.model,
                request_store.clone(),
            ),
            route_clients: AgentRouteClients::with_runtime_resolver(
                [(route.clone(), route_provider, request_store.clone(), false)],
                Arc::new(FailingRuntimeResolver),
            ),
            sandbox_mode: crate::sandbox::SandboxMode::PolicyOnly,
            command_timeout_secs: 1,
            approval_rules: Vec::new(),
            permission_rules: Vec::new(),
            session_grants: Arc::new(std::sync::Mutex::new(
                crate::permission::SessionGrantStore::default(),
            )),
            skills: Arc::new(std::sync::Mutex::new(crate::skills::SkillRegistry::empty())),
            task_skill_snapshot: Arc::new(std::sync::Mutex::new(String::new())),
            manager_link: Arc::new(std::sync::OnceLock::new()),
            usage_recorder: crate::usage::UsageRecorder::new(
                ledger.clone(),
                crate::usage::UsageKind::Subagent,
                &route.provider,
                &route.model,
            ),
            tool_policy: crate::tool_selection::ToolSelectionPolicy::default(),
            skills_enabled: false,
            images_supported: false,
            pricing: Arc::new(std::collections::HashMap::new()),
            resume_rate_limited: false,
        };
        let (_command_tx, commands) = mpsc::channel(1);
        let (_cancel_tx, cancelled) = watch::channel(false);
        let (events, _) = mpsc::unbounded_channel();
        let mut agent_request = request("answer", Uuid::new_v4());
        agent_request.route = Some(route);
        let error = runner
            .run(AgentRunContext {
                id: AgentId::new(),
                request: agent_request,
                limits: AgentLimits::default(),
                commands,
                pending_steers: VecDeque::new(),
                cancelled,
                events,
                job_owner: crate::jobs::JobOwner::new(None),
                graph_budget: None,
                frozen_policy: None,
            })
            .await
            .unwrap_err();
        assert_eq!(error, "runtime credential unavailable");
        assert!(request_store.snapshot().is_none());
        assert!(ledger.lock().unwrap().snapshot().records.is_empty());
    }

    #[tokio::test]
    async fn route_runtime_resolution_is_serialized_for_concurrent_children() {
        let route = AgentRoute {
            provider: "openai-codex".into(),
            model: "gpt-5.6-sol".into(),
        };
        let provider = crate::config::ProviderConfig {
            google: None,
            tool_schema_policy: Default::default(),
            base_url: "http://127.0.0.1:1/v1".into(),
            api_key: "test".into(),
            protocol: crate::agent::ProviderProtocol::default(),
            prompt_cache_mode: crate::config::PromptCacheMode::Implicit,
            models: vec![route.model.clone()],
            timeout: crate::config::ProviderTimeoutConfig::default(),
        };
        let resolver = Arc::new(SlowRuntimeResolver {
            active: std::sync::atomic::AtomicUsize::new(0),
            maximum: std::sync::atomic::AtomicUsize::new(0),
        });
        let clients = AgentRouteClients::with_runtime_resolver(
            [(
                route.clone(),
                provider,
                crate::request::RequestStore::default(),
                false,
            )],
            resolver.clone(),
        );
        let (left, right) = tokio::join!(clients.resolve(&route), clients.resolve(&route));
        assert!(left.unwrap().is_some());
        assert!(right.unwrap().is_some());
        assert_eq!(
            resolver.maximum.load(std::sync::atomic::Ordering::Acquire),
            1
        );
    }

    #[tokio::test]
    async fn non_codex_routes_bypass_runtime_credential_resolution() {
        let route = AgentRoute {
            provider: "test".into(),
            model: "model".into(),
        };
        let provider = crate::config::ProviderConfig {
            google: None,
            tool_schema_policy: Default::default(),
            base_url: "http://127.0.0.1:1/v1".into(),
            api_key: "test".into(),
            protocol: crate::agent::ProviderProtocol::default(),
            prompt_cache_mode: crate::config::PromptCacheMode::Implicit,
            models: vec![route.model.clone()],
            timeout: crate::config::ProviderTimeoutConfig::default(),
        };
        let resolver = Arc::new(FixedRuntimeResolver {
            calls: std::sync::atomic::AtomicUsize::new(0),
        });
        let clients = AgentRouteClients::with_runtime_resolver(
            [(
                route.clone(),
                provider,
                crate::request::RequestStore::default(),
                false,
            )],
            resolver.clone(),
        );
        assert!(clients.resolve(&route).await.unwrap().is_some());
        assert_eq!(resolver.calls.load(std::sync::atomic::Ordering::Acquire), 0);
    }

    #[tokio::test]
    async fn xai_oauth_route_resolves_runtime_credential_before_provider_traffic() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = vec![0_u8; 16 * 1024];
            let count = socket.read(&mut request).await.unwrap();
            let request = String::from_utf8_lossy(&request[..count]).to_ascii_lowercase();
            assert!(
                request.contains("authorization: bearer runtime-secret\r\n"),
                "xai-oauth child omitted the runtime token"
            );
            let body = concat!(
                "data: {\"choices\":[{\"delta\":{\"content\":\"done\"},\"finish_reason\":null}]}\n\n",
                "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":8,\"completion_tokens\":1,\"total_tokens\":9}}\n\n",
                "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
                "data: [DONE]\n\n"
            );
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            socket.write_all(response.as_bytes()).await.unwrap();
        });
        let route = AgentRoute {
            provider: "xai-oauth".into(),
            model: "grok-4.7".into(),
        };
        let request_store = crate::request::RequestStore::default();
        let route_provider = crate::config::ProviderConfig {
            google: None,
            tool_schema_policy: Default::default(),
            base_url: format!("http://{address}/v1"),
            api_key: String::new(),
            protocol: crate::agent::ProviderProtocol::default(),
            prompt_cache_mode: crate::config::PromptCacheMode::Implicit,
            models: vec![route.model.clone()],
            timeout: crate::config::ProviderTimeoutConfig {
                connect_timeout_secs: Some(1),
                max_attempts: Some(1),
                ..Default::default()
            },
        };
        let resolver = Arc::new(FixedRuntimeResolver {
            calls: std::sync::atomic::AtomicUsize::new(0),
        });
        let ledger = Arc::new(std::sync::Mutex::new(crate::usage::UsageLedger::default()));
        let runner = ProviderAgentRunner {
            client: crate::agent::AgentClient::with_request_store(
                "deepseek",
                &route_provider,
                "deepseek-parent",
                request_store.clone(),
            ),
            route_clients: AgentRouteClients::with_runtime_resolver(
                [(route.clone(), route_provider, request_store.clone(), false)],
                resolver.clone(),
            ),
            sandbox_mode: crate::sandbox::SandboxMode::PolicyOnly,
            command_timeout_secs: 1,
            approval_rules: Vec::new(),
            permission_rules: Vec::new(),
            session_grants: Arc::new(std::sync::Mutex::new(
                crate::permission::SessionGrantStore::default(),
            )),
            skills: Arc::new(std::sync::Mutex::new(crate::skills::SkillRegistry::empty())),
            task_skill_snapshot: Arc::new(std::sync::Mutex::new(String::new())),
            manager_link: Arc::new(std::sync::OnceLock::new()),
            usage_recorder: crate::usage::UsageRecorder::new(
                ledger,
                crate::usage::UsageKind::Subagent,
                "deepseek",
                "deepseek-parent",
            ),
            tool_policy: crate::tool_selection::ToolSelectionPolicy::default(),
            skills_enabled: false,
            images_supported: false,
            pricing: Arc::new(std::collections::HashMap::new()),
            resume_rate_limited: false,
        };
        let (_command_tx, commands) = mpsc::channel(1);
        let (_cancel_tx, cancelled) = watch::channel(false);
        let (events, _) = mpsc::unbounded_channel();
        let mut agent_request = request("answer", Uuid::new_v4());
        agent_request.route = Some(route);
        let result = runner
            .run(AgentRunContext {
                id: AgentId::new(),
                request: agent_request,
                limits: AgentLimits::default(),
                commands,
                pending_steers: VecDeque::new(),
                cancelled,
                events,
                job_owner: crate::jobs::JobOwner::new(None),
                graph_budget: None,
                frozen_policy: None,
            })
            .await
            .unwrap();
        assert_eq!(result, "done");
        assert_eq!(resolver.calls.load(std::sync::atomic::Ordering::Acquire), 1);
        server.await.unwrap();
    }

    #[tokio::test]
    async fn stable_spawn_list_await_message_cancel_and_bounds() {
        let limits = AgentLimits {
            retained_output_bytes: 64,
            ..AgentLimits::default()
        };
        let manager = AgentManager::new(Arc::new(FakeRunner), limits);
        let turn = Uuid::new_v4();
        let done = manager.spawn(request("done", turn)).await.unwrap();
        let snapshot = manager.await_agent(done).await.unwrap();
        assert_eq!(snapshot.status, AgentStatus::Completed);
        assert_eq!(snapshot.result_summary.as_deref(), Some("summary-only"));

        let waiting = manager.spawn(request("wait", turn)).await.unwrap();
        manager.send_message(waiting, "steer".into()).await.unwrap();
        assert_eq!(
            manager
                .await_agent(waiting)
                .await
                .unwrap()
                .result_summary
                .as_deref(),
            Some("steer")
        );
        let cancelled = manager.spawn(request("wait", turn)).await.unwrap();
        manager.cancel(cancelled).await.unwrap();
        assert!(matches!(
            manager.await_agent(cancelled).await.unwrap().status,
            AgentStatus::Failed | AgentStatus::Cancelled
        ));
        let large = manager
            .spawn(request("large", Uuid::new_v4()))
            .await
            .unwrap();
        let snapshot = manager.await_agent(large).await.unwrap();
        assert!(snapshot.recent_output.len() <= 64);
        assert!(snapshot.events.len() <= 128);
    }

    #[tokio::test]
    async fn accepted_steering_is_delivered_or_retained_and_terminal_steering_is_rejected() {
        let manager = AgentManager::new(Arc::new(FakeRunner), AgentLimits::default());
        let turn = Uuid::new_v4();
        let id = manager
            .spawn(request("finish-without-reading", turn))
            .await
            .unwrap();
        manager
            .send_message(id, "change course".into())
            .await
            .unwrap();
        let terminal = manager.await_agent(id).await.unwrap();
        assert!(terminal.status.terminal());
        assert_eq!(terminal.missed_steer, ["change course"]);
        assert!(format_agent_snapshot(&terminal).contains("missed_steer=change course"));
        let error = manager
            .send_message(id, "too late".into())
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("already terminal"));
    }

    #[tokio::test]
    async fn steering_received_during_approval_reaches_the_next_provider_boundary() {
        let (command_tx, commands) = mpsc::channel(4);
        let (_cancel_tx, cancelled) = watch::channel(false);
        let (events, mut event_rx) = mpsc::unbounded_channel();
        let steer_id = Uuid::new_v4();
        command_tx
            .send(AgentCommand::Message {
                id: steer_id,
                text: "use the narrower path".into(),
                retrieved_spans: vec![crate::retrieved_content::RetrievedSpan {
                    source: None,
                    start: 8,
                    end: 16,
                }],
                front: false,
            })
            .await
            .unwrap();
        command_tx.send(AgentCommand::Approval(true)).await.unwrap();
        let mut context = AgentRunContext {
            id: AgentId::new(),
            request: request("approval", Uuid::new_v4()),
            limits: AgentLimits::default(),
            commands,
            pending_steers: VecDeque::new(),
            cancelled,
            events,
            job_owner: crate::jobs::JobOwner::new(None),
            graph_budget: None,
            frozen_policy: None,
        };
        assert!(await_child_approval(&mut context, "write_file".into())
            .await
            .unwrap());
        assert_eq!(
            context.pending_steers,
            VecDeque::from([(
                steer_id,
                "use the narrower path".into(),
                vec![crate::retrieved_content::RetrievedSpan {
                    source: None,
                    start: 8,
                    end: 16
                }]
            )])
        );
        let mut messages = Vec::new();
        drain_child_steering(&mut context, &mut messages);
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].content.as_str(), Some("use the narrower path"));
        let filter = crate::provider_filter::ProviderFilter::compile(
            &crate::provider_filter::ProviderFilterConfig {
                enabled: true,
                page_stand_in: crate::provider_filter::PageStandIn::Latin,
                ..Default::default()
            },
        )
        .unwrap();
        let projected = messages[0].content.project_retrieved(&filter).unwrap();
        let projected = projected.as_str().unwrap();
        assert!(projected.starts_with("use the "));
        assert!(projected.ends_with(" path"));
        assert!(projected.contains("narrower"));
        assert!(matches!(
            event_rx.recv().await,
            Some(RunnerEvent::ApprovalRequired(_))
        ));
        assert!(matches!(
            event_rx.recv().await,
            Some(RunnerEvent::Activity(_))
        ));
        assert!(matches!(
            event_rx.recv().await,
            Some(RunnerEvent::SteerDelivered { id }) if id == steer_id
        ));
    }

    #[tokio::test]
    async fn graph_clarification_answers_bounds_and_declines() {
        use crate::agent::registry::arguments::RequestGraphClarificationArgs;
        let spawn_context =
            |commands: mpsc::Receiver<AgentCommand>, events: mpsc::UnboundedSender<RunnerEvent>| {
                let (cancel_tx, cancelled) = watch::channel(false);
                let budget = crate::agent_graph::AgentAutonomyBudget::new(
                    crate::agent_graph::AgentGraphBudgetLimitsV1::from_input(
                        crate::agent_graph::AgentGraphBudgetInput {
                            max_cost_usd: None,
                            allow_unpriced: true,
                            max_physical_requests:
                                crate::agent_graph::DEFAULT_GRAPH_PHYSICAL_REQUESTS,
                        },
                    )
                    .unwrap(),
                    crate::agent_graph::AgentGraphBudgetUsageV1::default(),
                )
                .unwrap();
                (
                    AgentRunContext {
                        id: AgentId::new(),
                        request: request("clarification", Uuid::new_v4()),
                        limits: AgentLimits::default(),
                        commands,
                        pending_steers: VecDeque::new(),
                        cancelled,
                        events,
                        job_owner: crate::jobs::JobOwner::new(None),
                        graph_budget: Some(budget),
                        frozen_policy: None,
                    },
                    cancel_tx,
                )
            };

        // The coordinator's answer becomes the tool result.
        let (command_tx, commands) = mpsc::channel(4);
        let (events, mut event_rx) = mpsc::unbounded_channel();
        let steer_id = Uuid::new_v4();
        command_tx
            .send(AgentCommand::Message {
                id: steer_id,
                text: "use the wider path".into(),
                retrieved_spans: Vec::new(),
                front: false,
            })
            .await
            .unwrap();
        let (mut context, _cancel_alive) = spawn_context(commands, events);
        let result = await_graph_clarification(
            &mut context,
            RequestGraphClarificationArgs {
                question: "which path?".into(),
                choices: vec!["narrow".into(), "wide".into()],
            },
        )
        .await;
        assert_eq!(
            result.model_text(),
            "use the wider path",
            "{}",
            result.model_text()
        );
        assert!(matches!(
            event_rx.recv().await,
            Some(RunnerEvent::ApprovalRequired(message))
                if message.starts_with("clarification: which path?")
        ));
        assert!(matches!(
            event_rx.recv().await,
            Some(RunnerEvent::SteerDelivered { id }) if id == steer_id
        ));

        // Out-of-bounds questions fail closed without parking.
        let (_command_tx, commands) = mpsc::channel(4);
        let (events, _event_rx) = mpsc::unbounded_channel();
        let (mut context, _cancel_alive) = spawn_context(commands, events);
        let result = await_graph_clarification(
            &mut context,
            RequestGraphClarificationArgs {
                question: "q".repeat(MAX_CLARIFICATION_QUESTION_CHARS + 1),
                choices: Vec::new(),
            },
        )
        .await;
        assert!(!result.is_success());

        // Declining closes the channel without an answer.
        let (command_tx, commands) = mpsc::channel(4);
        let (events, _event_rx) = mpsc::unbounded_channel();
        command_tx
            .send(AgentCommand::Approval(false))
            .await
            .unwrap();
        let (mut context, _cancel_alive) = spawn_context(commands, events);
        let result = await_graph_clarification(
            &mut context,
            RequestGraphClarificationArgs {
                question: "may I proceed?".into(),
                choices: Vec::new(),
            },
        )
        .await;
        assert!(matches!(
            result,
            crate::agent::registry::ToolExecutionResult::Denied(_)
        ));

        // An oversized or control-bearing answer is rejected.
        let (command_tx, commands) = mpsc::channel(4);
        let (events, _event_rx) = mpsc::unbounded_channel();
        command_tx
            .send(AgentCommand::Message {
                id: Uuid::new_v4(),
                text: "a\u{1b}b".to_string(),
                retrieved_spans: Vec::new(),
                front: false,
            })
            .await
            .unwrap();
        let (mut context, _cancel_alive) = spawn_context(commands, events);
        let result = await_graph_clarification(
            &mut context,
            RequestGraphClarificationArgs {
                question: "next step?".into(),
                choices: Vec::new(),
            },
        )
        .await;
        assert!(!result.is_success());
    }

    #[tokio::test]
    async fn privacy_native_agent_controls_restore_exact_ids_and_keep_private_task_output_hidden() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("project");
        std::fs::create_dir(&workspace).unwrap();
        std::fs::write(workspace.join("real-name.txt"), "hello secret").unwrap();
        let workspace = workspace.canonicalize().unwrap();
        let context = crate::privacy::Context::open(
            temp.path().join("profile"),
            workspace.clone(),
            uuid::Uuid::new_v4(),
            None,
        )
        .unwrap();
        assert!(!context.enabled());
        assert!(!context.filenames_enabled());
        let shown = context
            .project_filename_path(&workspace.join("real-name.txt"))
            .unwrap();
        assert!(shown.ends_with("real-name.txt"), "{shown}");
        assert_eq!(context.mask_known(&shown).unwrap(), shown);
        let text = "secret real-name.txt";
        assert_eq!(context.mask_known(text).unwrap(), text);
        let filter = crate::provider_filter::current();
        let raw = b"secret real-name.txt";
        assert_eq!(filter.prepare_request(raw).unwrap(), raw);
        assert!(filter.admit_outbound(raw).is_ok());
        assert!(!filter.shows_banner());
    }

    #[tokio::test]
    async fn bounded_wait_returns_live_snapshot_and_terminal_handoff_has_stable_digest() {
        let manager = AgentManager::new(Arc::new(FakeRunner), AgentLimits::default());
        let work = Arc::new(std::sync::Mutex::new(crate::work::WorkState::default()));
        let workspace = crate::workspace::WorkspaceContext::discover("/tmp").unwrap();
        let waiting = manager
            .spawn(request("wait", Uuid::new_v4()))
            .await
            .unwrap();
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(1),
            execute_manager_tool(
                "await_agent",
                &serde_json::json!({"agent_id": waiting.to_string(), "timeout_secs": 0}),
                &manager,
                &work,
                &workspace,
            ),
        )
        .await
        .expect("bounded await must not block")
        .unwrap();
        assert!(matches!(
            result,
            crate::agent::registry::ToolExecutionResult::Success(ref output)
                if output.contains("Running") || output.contains("Queued")
        ));
        manager.cancel(waiting).await.unwrap();

        let done = manager
            .spawn(request("done", Uuid::new_v4()))
            .await
            .unwrap();
        let first = manager.await_agent(done).await.unwrap();
        let second = manager.snapshot(done).await.unwrap();
        assert_eq!(first.result_sha256, second.result_sha256);
        let digest = first.result_sha256.as_deref().unwrap();
        assert_eq!(digest.len(), 64);
        assert!(digest.bytes().all(|byte| byte.is_ascii_hexdigit()));
        assert!(format_agent_snapshot(&first).contains(&format!("sha256={digest}")));

        let failed = manager
            .spawn(request("fail", Uuid::new_v4()))
            .await
            .unwrap();
        let failed = manager.await_agent(failed).await.unwrap();
        assert_eq!(failed.status, AgentStatus::Failed);
        assert!(failed.result_sha256.is_some());
    }

    #[tokio::test]
    async fn activity_watch_is_structured_bounded_sanitized_and_origin_typed() {
        let manager = AgentManager::new(Arc::new(FakeRunner), AgentLimits::default());
        let mut activity = manager.subscribe_activity();
        let turn = Uuid::new_v4();
        let id = manager.spawn(request("activity", turn)).await.unwrap();
        let terminal = manager.await_agent(id).await.unwrap();
        assert_eq!(terminal.status, AgentStatus::Completed);
        tokio::time::timeout(std::time::Duration::from_secs(1), activity.changed())
            .await
            .unwrap()
            .unwrap();
        let rows = activity.borrow_and_update().clone();
        let row = rows.iter().find(|row| row.id == id).unwrap();
        assert_eq!(row.parent_turn, turn);
        assert_eq!(row.origin, AgentRunOrigin::Conversation);
        assert_eq!(row.purpose, AgentRunPurpose::Subagent);
        assert_eq!(row.status, AgentStatus::Completed);
        assert!(row.current_action.is_none());
        assert!(row
            .events
            .iter()
            .any(|event| event.message == "started read_file"));
        assert!(row
            .events
            .iter()
            .any(|event| event.message == "completed read_file"));
        assert!(!row.recent_output.contains('\u{1b}'));
        assert!(row.events.len() <= 32);
        assert!(row.recent_output.len() <= 16 * 1024);
    }

    #[tokio::test]
    async fn approval_pauses_one_child_and_depth_children_limits_fail_closed() {
        let limits = AgentLimits {
            max_children_per_turn: 1,
            max_depth: 1,
            ..AgentLimits::default()
        };
        let manager = AgentManager::new(Arc::new(FakeRunner), limits);
        let turn = Uuid::new_v4();
        let id = manager.spawn(request("approval", turn)).await.unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(1), async {
            loop {
                if manager.snapshot(id).await.unwrap().status == AgentStatus::WaitingApproval {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(
            manager.spawn(request("done", turn)).await.unwrap_err(),
            AgentManagerError::ChildrenPerTurn(1)
        );
        let mut too_deep = request("done", Uuid::new_v4());
        too_deep.depth = 2;
        assert_eq!(
            manager.spawn(too_deep).await.unwrap_err(),
            AgentManagerError::Depth { depth: 2, limit: 1 }
        );
        manager.resolve_approval(id, true).await.unwrap();
        assert_eq!(
            manager.await_agent(id).await.unwrap().status,
            AgentStatus::Completed
        );
    }

    #[tokio::test]
    async fn concurrency_timeout_and_shutdown_are_bounded() {
        let limits = AgentLimits {
            max_concurrent: 1,
            runtime: std::time::Duration::from_millis(20),
            ..AgentLimits::default()
        };
        let manager = AgentManager::new(Arc::new(FakeRunner), limits);
        let first = manager
            .spawn(request("wait", Uuid::new_v4()))
            .await
            .unwrap();
        let second = manager
            .spawn(request("wait", Uuid::new_v4()))
            .await
            .unwrap();
        assert_eq!(
            manager.await_agent(first).await.unwrap().status,
            AgentStatus::TimedOut
        );
        manager.shutdown().await;
        assert!(manager.await_agent(second).await.unwrap().status.terminal());
    }

    #[tokio::test]
    async fn typed_manager_tools_spawn_list_message_and_reject_grant_widening() {
        let manager = AgentManager::new(Arc::new(FakeRunner), AgentLimits::default());
        let work = Arc::new(std::sync::Mutex::new(crate::work::WorkState::default()));
        let workspace = crate::workspace::WorkspaceContext::discover("/tmp").unwrap();
        let invalid = execute_manager_tool(
            "spawn_agent",
            &serde_json::json!({"task":"done", "tools":["cancel_agent"]}),
            &manager,
            &work,
            &workspace,
        )
        .await
        .unwrap();
        assert!(!invalid.is_success());

        let spawned = execute_manager_tool(
            "spawn_agent",
            &serde_json::json!({"task":"wait", "tools":["read_file"]}),
            &manager,
            &work,
            &workspace,
        )
        .await
        .unwrap();
        assert!(spawned.is_success());
        let snapshot = manager.list().await.remove(0);
        let id = snapshot.id;
        assert_eq!(
            snapshot.grants.path_scopes,
            workspace
                .roots()
                .iter()
                .map(|root| root.path.to_string_lossy().into_owned())
                .collect::<Vec<_>>()
        );
        let sent = execute_manager_tool(
            "send_agent_message",
            &serde_json::json!({"agent_id":id.to_string(), "message":"finish"}),
            &manager,
            &work,
            &workspace,
        )
        .await
        .unwrap();
        assert!(sent.is_success());
        assert_eq!(
            manager.await_agent(id).await.unwrap().status,
            AgentStatus::Completed
        );
        let listed = execute_manager_tool(
            "list_agents",
            &serde_json::json!({}),
            &manager,
            &work,
            &workspace,
        )
        .await
        .unwrap();
        assert!(listed.model_text().contains(&id.to_string()));
    }

    #[tokio::test]
    async fn spawn_with_group_label_creates_group_and_nested_spawn_inherits() {
        let limits = AgentLimits {
            max_children_per_turn: 32,
            ..AgentLimits::default()
        };
        let manager = AgentManager::new(Arc::new(FakeRunner), limits);
        let work = Arc::new(std::sync::Mutex::new(crate::work::WorkState::default()));
        let workspace = crate::workspace::WorkspaceContext::discover("/tmp").unwrap();
        let spawned = execute_manager_tool(
            "spawn_agent",
            &serde_json::json!({
                "task": "wait for the lane",
                "tools": ["read_file"],
                "group_label": "lane"
            }),
            &manager,
            &work,
            &workspace,
        )
        .await
        .unwrap();
        assert!(spawned.is_success());
        let parent = manager
            .list()
            .await
            .into_iter()
            .find(|item| item.task == "wait for the lane")
            .expect("parent");
        let group_id = parent.group_id.expect("group id");
        let feed = manager.subscribe_group_feed();
        let wire = feed
            .borrow()
            .iter()
            .find(|group| group.id == group_id)
            .expect("group wire")
            .clone();
        assert_eq!(wire.label, "lane");
        assert!(!wire.integrity_mismatch);

        let plain = manager
            .spawn(request("plain", Uuid::new_v4()))
            .await
            .unwrap();
        assert_eq!(manager.snapshot(plain).await.unwrap().group_id, None);

        let link = std::sync::OnceLock::new();
        link.set(Arc::downgrade(&manager)).unwrap();
        let (_command_tx, commands) = mpsc::channel(1);
        let (_cancel_tx, cancelled) = watch::channel(false);
        let (events, _) = mpsc::unbounded_channel();
        let mut parent_request = request("wait for the lane", manager.parent_turn());
        parent_request.group_id = Some(group_id);
        parent_request.grants.tools = vec!["spawn_agent".into(), "read_file".into()];
        let context = AgentRunContext {
            id: parent.id,
            request: parent_request,
            limits: AgentLimits::default(),
            commands,
            pending_steers: VecDeque::new(),
            cancelled,
            events,
            job_owner: crate::jobs::JobOwner::new(None),
            graph_budget: None,
            frozen_policy: None,
        };
        let nested = execute_nested_spawn(
            &context,
            &serde_json::json!({"task": "child note", "tools": ["read_file"]}),
            &link,
        )
        .await;
        assert!(nested.is_success());
        let child = manager
            .list()
            .await
            .into_iter()
            .find(|item| item.task == "child note")
            .expect("child");
        assert_eq!(child.group_id, Some(group_id));
        assert_eq!(manager.subscribe_group_feed().borrow().len(), 1);

        for index in 0..15 {
            let mut grouped = request(&format!("group {index}"), Uuid::new_v4());
            grouped.group_id = Some(crate::agent::group::AgentGroupId(Uuid::new_v4()));
            grouped.group_label = Some(format!("g{index}"));
            manager.spawn(grouped).await.expect("group slot");
        }
        assert_eq!(manager.subscribe_group_feed().borrow().len(), 16);
        let mut overflow = request("overflow", Uuid::new_v4());
        overflow.group_id = Some(crate::agent::group::AgentGroupId(Uuid::new_v4()));
        overflow.group_label = Some("overflow".into());
        assert_eq!(
            manager.spawn(overflow).await.unwrap_err(),
            AgentManagerError::GroupLimit
        );
    }

    fn grouped_limits() -> AgentLimits {
        AgentLimits {
            max_children_per_turn: 32,
            max_concurrent: 32,
            ..AgentLimits::default()
        }
    }

    async fn spawn_grouped(manager: &Arc<AgentManager>, task: &str, group: Uuid) -> AgentId {
        let mut request = request(task, Uuid::new_v4());
        request.group_id = Some(crate::agent::group::AgentGroupId(group));
        request.group_label = Some("shared".into());
        manager.spawn(request).await.unwrap()
    }

    #[tokio::test]
    async fn send_delivered_peer_scope_requires_shared_group_and_keeps_steer_path() {
        let manager = AgentManager::new(Arc::new(FakeRunner), grouped_limits());
        let lone = manager
            .spawn(request("wait", Uuid::new_v4()))
            .await
            .unwrap();
        manager
            .send_message(lone, "plain steer".into())
            .await
            .unwrap();
        let finished = manager.await_agent(lone).await.unwrap();
        assert_eq!(finished.status, AgentStatus::Completed);
        assert_eq!(finished.result_summary.as_deref(), Some("plain steer"));

        let parked = manager
            .spawn(request("wait", Uuid::new_v4()))
            .await
            .unwrap();
        let oversized = "x".repeat(MAX_STEER_CHARS + 1);
        assert!(matches!(
            manager.send_message(parked, oversized).await.unwrap_err(),
            AgentManagerError::InvalidSteer(_)
        ));
        manager
            .send_message(parked, "release".into())
            .await
            .unwrap();
        assert_eq!(
            manager.await_agent(parked).await.unwrap().status,
            AgentStatus::Completed
        );

        let failed = manager
            .spawn(request("fail", Uuid::new_v4()))
            .await
            .unwrap();
        assert_eq!(
            manager.await_agent(failed).await.unwrap().status,
            AgentStatus::Failed
        );
        assert!(matches!(
            manager
                .send_message(failed, "too late".into())
                .await
                .unwrap_err(),
            AgentManagerError::AlreadyTerminal(_)
        ));

        let left = Uuid::new_v4();
        let right = Uuid::new_v4();
        let sender = spawn_grouped(&manager, "wait", left).await;
        let outsider = spawn_grouped(&manager, "wait", right).await;
        assert_eq!(
            manager
                .send_peer_message(sender, outsider, "cross".into(), None)
                .await
                .unwrap_err(),
            AgentManagerError::NotGroupMember
        );

        let peer = spawn_grouped(&manager, "wait", left).await;
        let receipt = manager
            .send_peer_message(sender, peer, "hello peer".into(), None)
            .await
            .unwrap();
        let delivered = manager.await_agent(peer).await.unwrap();
        let text = delivered.result_summary.expect("peer text");
        assert!(text.starts_with("[peer · Worker · "));
        assert!(text.contains("hello peer"));
        let log = manager.read_group_log(sender, None, 64).await.unwrap();
        let entry = log
            .iter()
            .find(|entry| entry.id == receipt.entry_id)
            .expect("logged");
        assert_eq!(entry.audience, Some(peer));
        assert_eq!(entry.author.agent_id, Some(sender));
        assert_eq!(entry.author.role.as_deref(), Some("Worker"));
        assert!(entry
            .source
            .as_deref()
            .is_some_and(|source| source.starts_with("ca.agent-group.peer.v1:")));

        let terminal = spawn_grouped(&manager, "fail", left).await;
        assert!(manager
            .await_agent(terminal)
            .await
            .unwrap()
            .status
            .terminal());
        let error = manager
            .send_peer_message(sender, terminal, "after close".into(), None)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("shared log"));
        let kept = manager.read_group_log(sender, None, 64).await.unwrap();
        assert!(kept.iter().any(|entry| entry.body == "after close"));
    }

    #[tokio::test]
    async fn group_log_entry_attribution_carries_author_and_source() {
        let manager = AgentManager::new(Arc::new(FakeRunner), grouped_limits());
        let group = Uuid::new_v4();
        let author = spawn_grouped(&manager, "wait", group).await;
        let entry = manager
            .post_group_entry(
                author,
                crate::agent::group::GroupEntryInput {
                    author: crate::agent::group::GroupEntryAuthor {
                        agent_id: None,
                        role: Some("spoof".into()),
                    },
                    kind: crate::agent::group::GroupEntryKind::Claim,
                    audience: Some(author),
                    reply_to: None,
                    source: Some("host receipt".into()),
                    body: "the fixture file is missing on disk".into(),
                },
            )
            .await
            .unwrap();
        assert_eq!(entry.author.agent_id, Some(author));
        assert_eq!(entry.author.role.as_deref(), Some("Worker"));
        assert_eq!(entry.audience, None);
        assert_eq!(entry.source.as_deref(), Some("host receipt"));
        assert_eq!(entry.kind, crate::agent::group::GroupEntryKind::Claim);
        let page = manager
            .read_group_log(author, Some(entry.id), 64)
            .await
            .unwrap();
        assert!(page.is_empty());
        manager
            .send_message(author, "release".into())
            .await
            .unwrap();
    }

    fn child_tool_runner(
        link: Arc<std::sync::OnceLock<std::sync::Weak<AgentManager>>>,
    ) -> ProviderAgentRunner {
        ProviderAgentRunner {
            client: crate::agent::AgentClient::new(
                &crate::config::ProviderConfig {
                    google: None,
                    tool_schema_policy: Default::default(),
                    base_url: "http://127.0.0.1:1/v1".into(),
                    api_key: "test".into(),
                    protocol: crate::agent::ProviderProtocol::default(),
                    prompt_cache_mode: crate::config::PromptCacheMode::Implicit,
                    models: vec!["fake".into()],
                    timeout: crate::config::ProviderTimeoutConfig::default(),
                },
                "fake",
            ),
            route_clients: AgentRouteClients::default(),
            sandbox_mode: crate::sandbox::SandboxMode::PolicyOnly,
            command_timeout_secs: 1,
            approval_rules: Vec::new(),
            permission_rules: Vec::new(),
            session_grants: Arc::new(std::sync::Mutex::new(
                crate::permission::SessionGrantStore::default(),
            )),
            skills: Arc::new(std::sync::Mutex::new(crate::skills::SkillRegistry::empty())),
            task_skill_snapshot: Arc::new(std::sync::Mutex::new(String::new())),
            manager_link: link,
            usage_recorder: crate::usage::UsageRecorder::new(
                Arc::new(std::sync::Mutex::new(crate::usage::UsageLedger::default())),
                crate::usage::UsageKind::Subagent,
                "test",
                "fake",
            ),
            tool_policy: crate::tool_selection::ToolSelectionPolicy::default(),
            skills_enabled: true,
            images_supported: false,
            pricing: Arc::new(std::collections::HashMap::new()),
            resume_rate_limited: false,
        }
    }

    #[tokio::test]
    async fn child_group_tool_dispatch_posts_and_messages_peer() {
        let manager = AgentManager::new(Arc::new(FakeRunner), grouped_limits());
        let group = Uuid::new_v4();
        let author = spawn_grouped(&manager, "wait", group).await;
        let peer = spawn_grouped(&manager, "wait", group).await;
        let link = Arc::new(std::sync::OnceLock::new());
        link.set(Arc::downgrade(&manager)).unwrap();
        let runner = child_tool_runner(link);
        let workspace = crate::workspace::WorkspaceContext::discover("/tmp").unwrap();
        let grant = AgentGrant {
            tools: vec![
                "post_group_entry".into(),
                "send_peer_message".into(),
                "read_group_log".into(),
            ],
            workspace_root_ids: Vec::new(),
            path_scopes: Vec::new(),
            command_scopes: Vec::new(),
            network: false,
        };
        let owner = crate::jobs::JobOwner::new(None);
        let context = ChildToolContext {
            runner: &runner,
            id: author,
            owner,
            grant: &grant,
            admitted: None,
            workspace: &workspace,
            policy_approved: true,
            frozen_policy: None,
            tool_call_id: None,
        };
        let posted = execute_child_tool(
            context,
            "post_group_entry",
            &serde_json::json!({
                "kind": "claim",
                "body": "the fixture file is missing on disk"
            }),
        )
        .await;
        assert!(posted.is_success(), "{posted:?}");
        assert!(posted.model_text().contains("claim"));
        let sent = execute_child_tool(
            ChildToolContext {
                runner: &runner,
                id: author,
                owner,
                grant: &grant,
                admitted: None,
                workspace: &workspace,
                policy_approved: true,
                frozen_policy: None,
                tool_call_id: None,
            },
            "send_peer_message",
            &serde_json::json!({"to": peer.to_string(), "message": "hello peer"}),
        )
        .await;
        assert!(sent.is_success(), "{sent:?}");
        let delivered = manager.await_agent(peer).await.unwrap();
        assert!(delivered
            .result_summary
            .unwrap()
            .starts_with("[peer · Worker · "));
        let page = execute_child_tool(
            ChildToolContext {
                runner: &runner,
                id: author,
                owner,
                grant: &grant,
                admitted: None,
                workspace: &workspace,
                policy_approved: true,
                frozen_policy: None,
                tool_call_id: None,
            },
            "read_group_log",
            &serde_json::json!({}),
        )
        .await;
        assert!(page
            .model_text()
            .contains("the fixture file is missing on disk"));
        assert!(page.model_text().contains("hello peer"));

        let bare = AgentGrant {
            tools: vec!["read_file".into()],
            workspace_root_ids: Vec::new(),
            path_scopes: Vec::new(),
            command_scopes: Vec::new(),
            network: false,
        };
        let ungranted = execute_child_tool(
            ChildToolContext {
                runner: &runner,
                id: author,
                owner,
                grant: &bare,
                admitted: None,
                workspace: &workspace,
                policy_approved: true,
                frozen_policy: None,
                tool_call_id: None,
            },
            "post_group_entry",
            &serde_json::json!({"kind":"message","body":"ok"}),
        )
        .await;
        assert_eq!(
            ungranted.model_text(),
            "post_group_entry is not granted to this agent"
        );

        let outsider = manager
            .spawn(request("wait", Uuid::new_v4()))
            .await
            .unwrap();
        let outside = execute_child_tool(
            ChildToolContext {
                runner: &runner,
                id: outsider,
                owner,
                grant: &grant,
                admitted: None,
                workspace: &workspace,
                policy_approved: true,
                frozen_policy: None,
                tool_call_id: None,
            },
            "read_group_log",
            &serde_json::json!({}),
        )
        .await;
        assert_eq!(
            outside.model_text(),
            "read_group_log is available only inside a group"
        );

        let unlinked = child_tool_runner(Arc::new(std::sync::OnceLock::new()));
        let missing = execute_child_tool(
            ChildToolContext {
                runner: &unlinked,
                id: author,
                owner,
                grant: &grant,
                admitted: None,
                workspace: &workspace,
                policy_approved: true,
                frozen_policy: None,
                tool_call_id: None,
            },
            "read_group_log",
            &serde_json::json!({}),
        )
        .await;
        assert_eq!(
            missing.model_text(),
            "Error: agent manager context is unavailable"
        );
        manager
            .send_message(author, "release".into())
            .await
            .unwrap();
        manager
            .send_message(outsider, "release".into())
            .await
            .unwrap();
    }

    #[test]
    fn group_reader_contract_injected_only_for_group_children() {
        let mut grouped = request("inspect the fixture", Uuid::new_v4());
        grouped.group_id = Some(crate::agent::group::AgentGroupId(Uuid::new_v4()));
        let messages =
            initial_child_messages(&grouped, None, "", "", None, false).expect("grouped");
        let text = messages
            .iter()
            .filter_map(|message| message.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("You are a bounded child coding agent."));
        assert!(text.contains(
            "Never promote a hypothesis or uncertainty to a fact; keep it under Hypotheses or Open Issues with its uncertainty explicit."
        ));
        assert!(text.contains("(\"[peer · role · id · entry …]\")"));
        let plain = request("inspect the fixture", Uuid::new_v4());
        let plain_messages =
            initial_child_messages(&plain, None, "", "", None, false).expect("plain");
        let plain_text = plain_messages
            .iter()
            .filter_map(|message| message.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(!plain_text.contains("append-only group log"));
        assert!(plain_text.contains("You are a bounded child coding agent."));
    }

    #[tokio::test]
    async fn group_chat_share_acceptance() {
        let manager = AgentManager::new(Arc::new(FakeRunner), grouped_limits());
        let work = Arc::new(std::sync::Mutex::new(crate::work::WorkState::default()));
        let workspace = crate::workspace::WorkspaceContext::discover("/tmp").unwrap();
        let spawned = execute_manager_tool(
            "spawn_agent",
            &serde_json::json!({
                "task": "wait",
                "tools": ["read_file"],
                "group_label": "lane"
            }),
            &manager,
            &work,
            &workspace,
        )
        .await
        .unwrap();
        assert!(spawned.is_success(), "{spawned:?}");
        let author = manager.list().await.remove(0);
        let group_id = author.group_id.expect("group");
        let joined = execute_manager_tool(
            "spawn_agent",
            &serde_json::json!({
                "task": "wait",
                "tools": ["read_file"],
                "group_id": group_id.0.to_string()
            }),
            &manager,
            &work,
            &workspace,
        )
        .await
        .unwrap();
        assert!(joined.is_success(), "{joined:?}");
        let peer = manager
            .list()
            .await
            .into_iter()
            .find(|agent| agent.id != author.id)
            .expect("peer");
        assert_eq!(peer.group_id, Some(group_id));
        let link = Arc::new(std::sync::OnceLock::new());
        link.set(Arc::downgrade(&manager)).unwrap();
        let runner = child_tool_runner(link);
        let grant = AgentGrant {
            tools: vec![
                "post_group_entry".into(),
                "send_peer_message".into(),
                "read_group_log".into(),
            ],
            workspace_root_ids: Vec::new(),
            path_scopes: Vec::new(),
            command_scopes: Vec::new(),
            network: false,
        };
        let owner = crate::jobs::JobOwner::new(None);
        let post = |id, kind, body| {
            let runner = &runner;
            let grant = &grant;
            let workspace = &workspace;
            async move {
                execute_child_tool(
                    ChildToolContext {
                        runner,
                        id,
                        owner,
                        grant,
                        admitted: None,
                        workspace,
                        policy_approved: true,
                        frozen_policy: None,
                        tool_call_id: None,
                    },
                    "post_group_entry",
                    &serde_json::json!({"kind": kind, "body": body}),
                )
                .await
            }
        };
        assert!(post(author.id, "claim", "the fixture file is present")
            .await
            .is_success());
        assert!(post(author.id, "finding", "the fixture file was read once")
            .await
            .is_success());
        assert!(post(
            peer.id,
            "decision",
            "the claim is contradicted by the later read"
        )
        .await
        .is_success());
        let sent = execute_child_tool(
            ChildToolContext {
                runner: &runner,
                id: author.id,
                owner,
                grant: &grant,
                admitted: None,
                workspace: &workspace,
                policy_approved: true,
                frozen_policy: None,
                tool_call_id: None,
            },
            "send_peer_message",
            &serde_json::json!({"to": peer.id.to_string(), "message": "hello peer"}),
        )
        .await;
        assert!(sent.is_success(), "{sent:?}");
        let delivered = manager.await_agent(peer.id).await.unwrap();
        assert!(delivered
            .result_summary
            .unwrap()
            .starts_with("[peer · Worker · "));
        let page = manager.read_group_log(author.id, None, 64).await.unwrap();
        let seqs = page.iter().map(|entry| entry.seq).collect::<Vec<_>>();
        assert!(seqs.windows(2).all(|pair| pair[0] < pair[1]));
        let claim = page
            .iter()
            .find(|entry| entry.kind == crate::agent::group::GroupEntryKind::Claim)
            .unwrap();
        let decision = page
            .iter()
            .find(|entry| entry.kind == crate::agent::group::GroupEntryKind::Decision)
            .unwrap();
        assert!(decision.seq > claim.seq);
        let message = page
            .iter()
            .find(|entry| entry.body == "hello peer")
            .unwrap();
        assert_eq!(message.audience, Some(peer.id));
        let feed = manager.subscribe_group_feed().borrow().clone();
        assert_eq!(feed.len(), 1);
        assert_eq!(feed[0].entries.len(), page.len());
        assert!(!feed[0].integrity_mismatch);
        let temp = tempfile::tempdir().unwrap();
        let store = crate::session::SessionStore::new(temp.path());
        let mut session =
            crate::session::SessionV2::new("group", "/tmp", "local", "coder", Vec::new());
        session.agent_groups = feed;
        store.save(&mut session).unwrap();
        let loaded = store.load(&session.id.to_string()).unwrap();
        assert_eq!(loaded.agent_groups, session.agent_groups);
        assert!(!loaded.agent_groups[0].integrity_mismatch);
        manager
            .send_message(author.id, "release".into())
            .await
            .unwrap();
    }

    fn learned_allowlist_test_router() -> crate::pricing::DelegationRouter {
        let mut config = crate::config::CaConfig::default();
        config.providers.clear();
        for (provider, base_url, models) in [
            (
                "openai",
                "https://api.openai.com/v1",
                vec!["gpt-5.6-sol", "gpt-5.6-luna"],
            ),
            (
                "deepseek",
                "https://api.deepseek.com/v1",
                vec!["deepseek-v4-pro"],
            ),
        ] {
            config.providers.insert(
                provider.into(),
                crate::config::ProviderConfig {
                    google: None,
                    tool_schema_policy: Default::default(),
                    base_url: base_url.into(),
                    api_key: "fixture-key".into(),
                    protocol: crate::agent::ProviderProtocol::ChatCompletions,
                    prompt_cache_mode: crate::config::PromptCacheMode::Implicit,
                    models: models.into_iter().map(str::to_string).collect(),
                    timeout: crate::config::ProviderTimeoutConfig::default(),
                },
            );
        }
        crate::pricing::DelegationRouter::from_config(
            &config,
            &crate::pricing::OfficialPriceCatalog::seeded(),
            chrono::DateTime::parse_from_rfc3339("2026-08-15T12:00:00Z")
                .unwrap()
                .to_utc(),
        )
    }

    #[test]
    fn learned_route_ranking_selects_a_qualifying_allowed_route() {
        let router = learned_allowlist_test_router();
        let globally_cheapest = router
            .select(crate::pricing::Complexity::Standard, "inspect", "bounded")
            .unwrap();
        assert_eq!(globally_cheapest.provider, "deepseek");
        assert_eq!(globally_cheapest.model, "deepseek-v4-pro");
        let manager = AgentManager::new(Arc::new(FakeRunner), AgentLimits::default());
        manager.replace_delegation_router(Some(router));
        let allowed = AgentRoute {
            provider: "openai".into(),
            model: "gpt-5.6-sol".into(),
        };
        manager.configure_learned_delegation(true, [allowed.clone()]);

        let selected = manager
            .select_delegation_route(crate::pricing::Complexity::Standard, "inspect", "bounded")
            .expect("the eligible allowed route must survive a cheaper disallowed route");
        assert_eq!(selected.provider, allowed.provider);
        assert_eq!(selected.model, allowed.model);
    }

    #[test]
    fn learned_route_ranking_preserves_capability_and_non_learned_behavior() {
        let manager = AgentManager::new(Arc::new(FakeRunner), AgentLimits::default());
        manager.replace_delegation_router(Some(learned_allowlist_test_router()));
        let simple_only = AgentRoute {
            provider: "openai".into(),
            model: "gpt-5.6-luna".into(),
        };
        manager.configure_learned_delegation(true, [simple_only.clone()]);
        assert!(manager
            .select_delegation_route(crate::pricing::Complexity::Standard, "inspect", "bounded")
            .is_err());
        let simple = manager
            .select_delegation_route(crate::pricing::Complexity::Simple, "inspect", "bounded")
            .unwrap();
        assert_eq!(simple.provider, simple_only.provider);
        assert_eq!(simple.model, simple_only.model);

        manager.configure_learned_delegation(false, [simple_only]);
        let unrestricted = manager
            .select_delegation_route(crate::pricing::Complexity::Standard, "inspect", "bounded")
            .unwrap();
        assert_eq!(unrestricted.provider, "deepseek");
        assert_eq!(unrestricted.model, "deepseek-v4-pro");

        manager.configure_learned_delegation(true, []);
        let empty_allowlist = manager
            .select_delegation_route(crate::pricing::Complexity::Standard, "inspect", "bounded")
            .unwrap();
        assert_eq!(empty_allowlist, unrestricted);

        manager.configure_learned_delegation(
            true,
            [AgentRoute {
                provider: "openai".into(),
                model: "unpriced-model".into(),
            }],
        );
        let no_candidate = manager
            .select_delegation_route(crate::pricing::Complexity::Standard, "inspect", "bounded")
            .unwrap_err();
        assert!(no_candidate.contains("no automatic delegation route qualifies"));
    }

    #[test]
    fn learned_route_ranking_does_not_override_exact_route_pins() {
        let manager = AgentManager::new(
            Arc::new(RecordingRouteRunner {
                routes: Arc::new(std::sync::Mutex::new(Vec::new())),
            }),
            AgentLimits::default(),
        );
        manager.replace_delegation_router(Some(crate::pricing::DelegationRouter::default()));
        manager.configure_learned_delegation(
            true,
            [AgentRoute {
                provider: "deepseek".into(),
                model: "deepseek-parent".into(),
            }],
        );
        let (route, selection) = resolve_child_route(
            &manager,
            &json!({"route":{"provider":"openai-codex", "model":"gpt-child"}}),
            "inspect",
            "bounded",
            None,
            true,
        )
        .unwrap();
        assert_eq!(
            route,
            Some(AgentRoute {
                provider: "openai-codex".into(),
                model: "gpt-child".into(),
            })
        );
        assert!(selection.is_none());
    }

    #[test]
    fn cheap_local_opt_in_uses_the_running_server_and_hard_spawns_keep_the_session() {
        let session = AgentRoute {
            provider: "deepseek".into(),
            model: "deepseek-parent".into(),
        };
        let local = AgentRoute {
            provider: "local-managed-9".into(),
            model: "demo".into(),
        };
        let named = AgentRoute {
            provider: "deepseek".into(),
            model: "deepseek-chat".into(),
        };
        let manager = AgentManager::new(
            Arc::new(FixedRouteRunner {
                routes: vec![session.clone(), local.clone(), named.clone()],
            }),
            AgentLimits::default(),
        );
        manager.replace_cheap_subtask_route(Some("local".into()));
        manager.replace_running_local_server(Some(local.clone()));
        let (kept, selection) = resolve_child_route(
            &manager,
            &json!({"task": "repair the hard path", "tools": ["read_file"]}),
            "repair the hard path",
            "bounded",
            Some(session.clone()),
            false,
        )
        .unwrap();
        assert_eq!(kept, Some(session.clone()));
        assert!(selection.is_none());
        let (routed, selection) = resolve_child_route(
            &manager,
            &json!({"task": "list the callers", "tools": ["read_file"], "cheap_route": true}),
            "list the callers",
            "bounded",
            Some(session.clone()),
            false,
        )
        .unwrap();
        assert_eq!(routed, Some(local));
        assert!(selection.is_none());
        manager.replace_running_local_server(None);
        let (fallback, _) = resolve_child_route(
            &manager,
            &json!({"cheap_route": true}),
            "list the callers",
            "bounded",
            Some(session.clone()),
            false,
        )
        .unwrap();
        assert_eq!(fallback, Some(session.clone()));
        manager.replace_cheap_subtask_route(Some("deepseek/deepseek-chat".into()));
        let (profile, _) = resolve_child_route(
            &manager,
            &json!({"cheap_route": true}),
            "list the callers",
            "bounded",
            Some(session.clone()),
            false,
        )
        .unwrap();
        assert_eq!(profile, Some(named));
        let conflict = resolve_child_route(
            &manager,
            &json!({"cheap_route": true, "route": {"provider": "deepseek", "model": "deepseek-parent"}}),
            "list the callers",
            "bounded",
            Some(session.clone()),
            false,
        )
        .unwrap_err();
        assert!(conflict.contains("cannot be combined"), "{conflict}");
        manager.replace_cheap_subtask_route(None);
        let missing = resolve_child_route(
            &manager,
            &json!({"cheap_route": true}),
            "list the callers",
            "bounded",
            Some(session),
            false,
        )
        .unwrap_err();
        assert!(missing.contains("not configured"), "{missing}");
    }

    #[tokio::test]
    async fn exact_cross_provider_route_is_honored_before_cost_routing() {
        let routes = Arc::new(std::sync::Mutex::new(Vec::new()));
        let manager = AgentManager::new(
            Arc::new(RecordingRouteRunner {
                routes: routes.clone(),
            }),
            AgentLimits::default(),
        );
        manager.replace_parent_route(Some(AgentRoute {
            provider: "deepseek".into(),
            model: "deepseek-parent".into(),
        }));
        manager.replace_delegation_router(Some(crate::pricing::DelegationRouter::default()));
        let work = Arc::new(std::sync::Mutex::new(crate::work::WorkState::default()));
        let workspace = crate::workspace::WorkspaceContext::discover("/tmp").unwrap();
        let result = execute_manager_tool(
            "spawn_agent",
            &json!({"task":"inspect", "tools":["read_file"],
                "route":{"provider":"openai-codex", "model":"gpt-child"}}),
            &manager,
            &work,
            &workspace,
        )
        .await
        .unwrap();
        assert!(result.is_success(), "{}", result.model_text());
        let child = manager.list().await.remove(0);
        let child = manager.await_agent(child.id).await.unwrap();
        assert_eq!(
            routes.lock().unwrap().as_slice(),
            [Some(AgentRoute {
                provider: "openai-codex".into(),
                model: "gpt-child".into(),
            })]
        );
        assert!(format_agent_snapshot(&child).contains("route=openai-codex/gpt-child"));
    }

    #[tokio::test]
    async fn invalid_exact_routes_and_conflicts_fail_before_child_admission() {
        let manager = AgentManager::new(Arc::new(FakeRunner), AgentLimits::default());
        manager.replace_parent_route(Some(AgentRoute {
            provider: "deepseek".into(),
            model: "deepseek-parent".into(),
        }));
        let work = Arc::new(std::sync::Mutex::new(crate::work::WorkState::default()));
        let workspace = crate::workspace::WorkspaceContext::discover("/tmp").unwrap();
        for arguments in [
            json!({"task":"inspect", "tools":["read_file"],
                "route":{"provider":"missing", "model":"missing"}}),
            json!({"task":"inspect", "tools":["read_file"],
                "route":{"provider":"deepseek", "model":""}}),
            json!({"task":"inspect", "tools":["read_file"],
                "route":{"provider":"deepseek", "model":"deepseek-parent", "unexpected":true}}),
            json!({"task":"inspect", "tools":["read_file"], "complexity":"simple",
                "route":{"provider":"deepseek", "model":"deepseek-parent"}}),
        ] {
            let result =
                execute_manager_tool("spawn_agent", &arguments, &manager, &work, &workspace)
                    .await
                    .unwrap();
            assert!(!result.is_success(), "{}", result.model_text());
            assert!(manager.list().await.is_empty());
        }
        let batch = execute_manager_tool(
            "spawn_agent_batch",
            &json!({"tasks":[
                {"task":"valid", "tools":["read_file"]},
                {"task":"invalid", "tools":["read_file"],
                    "route":{"provider":"missing", "model":"missing"}}
            ]}),
            &manager,
            &work,
            &workspace,
        )
        .await
        .unwrap();
        assert!(!batch.is_success());
        assert!(manager.list().await.is_empty());
    }

    #[tokio::test]
    async fn exact_route_task_and_nested_children_preserve_route_ownership() {
        let routes = Arc::new(std::sync::Mutex::new(Vec::new()));
        let manager = AgentManager::new(
            Arc::new(RecordingRouteRunner {
                routes: routes.clone(),
            }),
            AgentLimits::default(),
        );
        let deepseek = AgentRoute {
            provider: "deepseek".into(),
            model: "deepseek-parent".into(),
        };
        let codex = AgentRoute {
            provider: "openai-codex".into(),
            model: "gpt-child".into(),
        };
        manager.replace_parent_route(Some(deepseek.clone()));
        let work = Arc::new(std::sync::Mutex::new(crate::work::WorkState::default()));
        let workspace = crate::workspace::WorkspaceContext::discover("/tmp").unwrap();
        let task = execute_manager_tool(
            "task",
            &json!({
                "subagent_name":"explore", "prompt":"inspect", "route":codex
            }),
            &manager,
            &work,
            &workspace,
        )
        .await
        .unwrap();
        assert!(task.is_success(), "{}", task.model_text());
        assert!(task.model_text().contains("route=openai-codex/gpt-child"));

        let link = std::sync::OnceLock::new();
        link.set(Arc::downgrade(&manager)).unwrap();
        let (_commands_tx, commands) = mpsc::channel(1);
        let (_cancel_tx, cancelled) = watch::channel(false);
        let (events, _) = mpsc::unbounded_channel();
        let mut parent = request("parent", manager.parent_turn());
        parent.route = Some(codex.clone());
        parent.grants.tools.push("spawn_agent".into());
        let context = AgentRunContext {
            id: AgentId::new(),
            request: parent,
            limits: AgentLimits::default(),
            commands,
            pending_steers: VecDeque::new(),
            cancelled,
            events,
            job_owner: crate::jobs::JobOwner::new(None),
            graph_budget: None,
            frozen_policy: None,
        };
        assert!(execute_nested_spawn(
            &context,
            &json!({"task":"inherited", "tools":["read_file"]}),
            &link
        )
        .await
        .is_success());
        assert!(execute_nested_spawn(
            &context,
            &json!({"task":"exact", "tools":["read_file"], "route":deepseek}),
            &link
        )
        .await
        .is_success());
        let count = manager.list().await.len();
        assert!(!execute_nested_spawn(
            &context,
            &json!({"task":"invalid", "tools":["read_file"],
            "route":{"provider":"missing", "model":"missing"}}),
            &link
        )
        .await
        .is_success());
        assert_eq!(manager.list().await.len(), count);
        for child in manager.list().await {
            manager.await_agent(child.id).await.unwrap();
        }
        let mut actual = routes.lock().unwrap().clone();
        actual.sort_by_key(|route| route.as_ref().map(|route| route.provider.clone()));
        assert_eq!(actual, [Some(deepseek), Some(codex.clone()), Some(codex)]);
    }

    #[tokio::test]
    async fn agent_route_discovery_is_sorted_secret_free_and_does_not_authenticate() {
        let resolver = Arc::new(FixedRuntimeResolver {
            calls: std::sync::atomic::AtomicUsize::new(0),
        });
        let mut runner = permission_test_runner();
        let provider = crate::config::ProviderConfig {
            google: None,
            tool_schema_policy: Default::default(),
            base_url: "http://127.0.0.1:1/private-provider-endpoint".into(),
            api_key: "private-test-credential".into(),
            protocol: crate::agent::ProviderProtocol::default(),
            prompt_cache_mode: crate::config::PromptCacheMode::Implicit,
            models: vec!["gpt-child".into()],
            timeout: crate::config::ProviderTimeoutConfig::default(),
        };
        runner.route_clients = AgentRouteClients::with_runtime_resolver(
            [
                (
                    AgentRoute {
                        provider: "openai-codex".into(),
                        model: "gpt-child".into(),
                    },
                    provider.clone(),
                    crate::request::RequestStore::default(),
                    false,
                ),
                (
                    AgentRoute {
                        provider: "deepseek".into(),
                        model: "deepseek-parent".into(),
                    },
                    provider,
                    crate::request::RequestStore::default(),
                    false,
                ),
            ],
            resolver.clone(),
        );
        let manager = AgentManager::new(Arc::new(runner), AgentLimits::default());
        let work = Arc::new(std::sync::Mutex::new(crate::work::WorkState::default()));
        let workspace = crate::workspace::WorkspaceContext::discover("/tmp").unwrap();
        let result =
            execute_manager_tool("list_agent_routes", &json!({}), &manager, &work, &workspace)
                .await
                .unwrap();
        let output = result.model_text();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(output).unwrap(),
            json!({
                "authentication":"not_checked", "routes":[
                    {"provider":"deepseek", "model":"deepseek-parent"},
                    {"provider":"openai-codex", "model":"gpt-child"}
                ]
            })
        );
        assert!(!output.contains("private-"));
        assert_eq!(resolver.calls.load(std::sync::atomic::Ordering::Acquire), 0);
        assert!(manager.list().await.is_empty());
    }

    #[tokio::test]
    async fn omitted_complexity_inherits_parent_but_explicit_unavailable_route_fails_closed() {
        let routes = Arc::new(std::sync::Mutex::new(Vec::new()));
        let manager = AgentManager::new(
            Arc::new(RecordingRouteRunner {
                routes: routes.clone(),
            }),
            AgentLimits::default(),
        );
        let parent = AgentRoute {
            provider: "openai-codex".into(),
            model: "gpt-5.6-sol".into(),
        };
        manager.replace_parent_route(Some(parent.clone()));
        manager.replace_delegation_router(Some(crate::pricing::DelegationRouter::default()));
        let work = Arc::new(std::sync::Mutex::new(crate::work::WorkState::default()));
        let workspace = crate::workspace::WorkspaceContext::discover("/tmp").unwrap();

        let inherited = execute_manager_tool(
            "spawn_agent",
            &serde_json::json!({"task":"inspect", "tools":["read_file"]}),
            &manager,
            &work,
            &workspace,
        )
        .await
        .unwrap();
        assert!(inherited.is_success());
        let inherited_id = manager.list().await[0].id;
        assert_eq!(
            manager.await_agent(inherited_id).await.unwrap().status,
            AgentStatus::Completed
        );
        assert_eq!(
            routes
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .as_slice(),
            [Some(parent)]
        );

        let explicit = execute_manager_tool(
            "spawn_agent",
            &serde_json::json!({
                "task":"inspect",
                "tools":["read_file"],
                "complexity":"complex"
            }),
            &manager,
            &work,
            &workspace,
        )
        .await
        .unwrap();
        assert!(!explicit.is_success());
        assert!(explicit
            .model_text()
            .contains("no automatic delegation route qualifies for complex complexity"));
        assert_eq!(
            routes
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .len(),
            1
        );
    }

    #[tokio::test]
    async fn child_execution_enforces_prepared_path_command_network_and_job_owner_scopes() {
        let temp = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let allowed = temp.path().join("allowed.txt");
        let denied = temp.path().join("denied.txt");
        let outside_read = outside.path().join("outside.txt");
        std::fs::write(&allowed, "ok").unwrap();
        std::fs::write(&denied, "secret").unwrap();
        std::fs::write(&outside_read, "outside").unwrap();
        let workspace = crate::workspace::WorkspaceContext::discover(temp.path()).unwrap();
        let allowed_scope = workspace
            .resolve(
                allowed.to_str().unwrap(),
                crate::workspace::PathOperation::Read,
            )
            .unwrap();
        let mut runner = ProviderAgentRunner {
            client: crate::agent::AgentClient::new(
                &crate::config::ProviderConfig {
                    google: None,
                    tool_schema_policy: Default::default(),
                    base_url: "http://127.0.0.1:1/v1".into(),
                    api_key: "test".into(),
                    protocol: crate::agent::ProviderProtocol::default(),
                    prompt_cache_mode: crate::config::PromptCacheMode::Implicit,
                    models: vec!["fake".into()],
                    timeout: crate::config::ProviderTimeoutConfig::default(),
                },
                "fake",
            ),
            route_clients: AgentRouteClients::default(),
            sandbox_mode: crate::sandbox::SandboxMode::PolicyOnly,
            command_timeout_secs: 1,
            approval_rules: Vec::new(),
            permission_rules: Vec::new(),
            session_grants: Arc::new(std::sync::Mutex::new(
                crate::permission::SessionGrantStore::default(),
            )),
            skills: Arc::new(std::sync::Mutex::new(crate::skills::SkillRegistry::empty())),
            task_skill_snapshot: Arc::new(std::sync::Mutex::new(String::new())),
            manager_link: Arc::new(std::sync::OnceLock::new()),
            usage_recorder: crate::usage::UsageRecorder::new(
                Arc::new(std::sync::Mutex::new(crate::usage::UsageLedger::default())),
                crate::usage::UsageKind::Subagent,
                "test",
                "fake",
            ),
            tool_policy: crate::tool_selection::ToolSelectionPolicy::default(),
            skills_enabled: true,
            images_supported: false,
            pricing: Arc::new(std::collections::HashMap::new()),
            resume_rate_limited: false,
        };
        let grant = AgentGrant {
            tools: vec![
                "read_file".into(),
                "write_file".into(),
                "run_command".into(),
            ],
            workspace_root_ids: vec![],
            path_scopes: vec![allowed_scope.to_string_lossy().into_owned()],
            command_scopes: vec!["printf scoped".into()],
            network: false,
        };
        let owner = crate::jobs::JobOwner::new(None);
        let id = AgentId::new();
        // A built-in without an original top-level destination resource must
        // still honor inherited write scopes when filename privacy enables it.
        let filename_settings = crate::provider_filter::ProviderFilterConfig {
            enabled: true,
            hide: crate::provider_filter::FilterHide {
                filenames: true,
                ..Default::default()
            },
            ..Default::default()
        };
        let filename_context = crate::provider_filter::with_test_filter(&filename_settings, || {
            crate::privacy::Context::open(
                temp.path().join("private-profile"),
                temp.path().to_path_buf(),
                uuid::Uuid::new_v4(),
                None,
            )
            .unwrap()
        });
        filename_context.allow_ephemeral();
        let image_grant = AgentGrant {
            tools: vec!["generate_image".into()],
            workspace_root_ids: vec![],
            path_scopes: vec![allowed_scope.to_string_lossy().into_owned()],
            command_scopes: vec![],
            network: true,
        };
        let image_context = ChildToolContext {
            runner: &runner,
            id,
            owner: crate::jobs::JobOwner::new(Some(filename_context.session_id)),
            grant: &image_grant,
            workspace: &workspace,
            policy_approved: true,
            frozen_policy: None,

            admitted: None,
            tool_call_id: None,
        };
        assert!(prepare_child_tool(
            &image_context,
            "generate_image",
            &serde_json::json!({"prompt":"public image","filename":denied})
        )
        .is_err());
        assert!(prepare_child_tool(
            &image_context,
            "generate_image",
            &serde_json::json!({"prompt":"public image","filename":allowed})
        )
        .is_ok());
        #[cfg(unix)]
        {
            let assigned_dir = temp.path().join("assigned-images");
            let unassigned_dir = temp.path().join("unassigned-images");
            std::fs::create_dir(&assigned_dir).unwrap();
            std::fs::create_dir(&unassigned_dir).unwrap();
            std::os::unix::fs::symlink(&unassigned_dir, assigned_dir.join("linked")).unwrap();
            let mut directory_grant = image_grant.clone();
            directory_grant.path_scopes = vec![assigned_dir.to_string_lossy().into_owned()];
            let directory_context = ChildToolContext {
                grant: &directory_grant,
                ..image_context
            };
            assert!(prepare_child_tool(&directory_context, "generate_image", &serde_json::json!({"prompt":"public image","filename":assigned_dir.join("plain.png")})).is_ok());
            assert!(prepare_child_tool(&directory_context, "generate_image", &serde_json::json!({"prompt":"public image","filename":assigned_dir.join("linked/escape.png")})).is_err());
        }
        let allowed_result = execute_child_tool(
            ChildToolContext {
                runner: &runner,
                id,
                owner,
                grant: &grant,
                workspace: &workspace,
                policy_approved: false,
                frozen_policy: None,

                admitted: None,
                tool_call_id: None,
            },
            "read_file",
            &serde_json::json!({"path":allowed}),
        )
        .await;
        assert!(allowed_result.is_success(), "{allowed_result:?}");
        let outside_result = execute_child_tool(
            ChildToolContext {
                runner: &runner,
                id,
                owner,
                grant: &grant,
                workspace: &workspace,
                policy_approved: false,
                frozen_policy: None,

                admitted: None,
                tool_call_id: None,
            },
            "read_file",
            &serde_json::json!({"path":outside_read}),
        )
        .await;
        assert!(
            matches!(
                outside_result,
                crate::agent::registry::ToolExecutionResult::Denied(_)
            ),
            "{outside_result:?}"
        );
        runner.permission_rules = vec![crate::permission::PermissionRule {
            decision: crate::permission::PermissionDecision::Ask,
            matcher: crate::permission::PermissionMatcher::Tool {
                tool: "read_file".into(),
            },
        }];
        assert!(matches!(
            execute_child_tool(
                ChildToolContext {
                    runner: &runner,
                    id,
                    owner,
                    grant: &grant,
                    workspace: &workspace,
                    policy_approved: false,
                    frozen_policy: None,

                    admitted: None,
                    tool_call_id: None,
                },
                "read_file",
                &serde_json::json!({"path":allowed}),
            )
            .await,
            crate::agent::registry::ToolExecutionResult::Denied(_)
        ));
        assert!(execute_child_tool(
            ChildToolContext {
                runner: &runner,
                id,
                owner,
                grant: &grant,
                workspace: &workspace,
                policy_approved: true,
                frozen_policy: None,

                admitted: None,
                tool_call_id: None,
            },
            "read_file",
            &serde_json::json!({"path":allowed}),
        )
        .await
        .is_success());
        runner.permission_rules.clear();
        assert!(matches!(
            execute_child_tool(
                ChildToolContext {
                    runner: &runner,
                    id,
                    owner,
                    grant: &grant,
                    admitted: None,
                    workspace: &workspace,
                    policy_approved: false,
                    frozen_policy: None,
                    tool_call_id: None,
                },
                "read_file",
                &serde_json::json!({"path":denied}),
            )
            .await,
            crate::agent::registry::ToolExecutionResult::Denied(_)
        ));
        assert!(matches!(
            execute_child_tool(
                ChildToolContext {
                    runner: &runner,
                    id,
                    owner,
                    grant: &grant,
                    workspace: &workspace,
                    policy_approved: false,
                    frozen_policy: None,

                    admitted: None,
                    tool_call_id: None,
                },
                "write_file",
                &serde_json::json!({"path":denied,"content":"blocked"}),
            )
            .await,
            crate::agent::registry::ToolExecutionResult::Denied(_)
        ));
        assert!(matches!(
            execute_child_tool(
                ChildToolContext {
                    runner: &runner,
                    id,
                    owner,
                    grant: &grant,
                    workspace: &workspace,
                    policy_approved: false,
                    frozen_policy: None,

                    admitted: None,
                    tool_call_id: None,
                },
                "run_command",
                &serde_json::json!({"command":"printf wider"}),
            )
            .await,
            crate::agent::registry::ToolExecutionResult::Denied(_)
        ));
        assert!(matches!(
            execute_child_tool(
                ChildToolContext {
                    runner: &runner,
                    id,
                    owner,
                    grant: &grant,
                    workspace: &workspace,
                    policy_approved: false,
                    frozen_policy: None,

                    admitted: None,
                    tool_call_id: None,
                },
                "run_command",
                &serde_json::json!({"command":"printf scoped", "network":true}),
            )
            .await,
            crate::agent::registry::ToolExecutionResult::Denied(_)
        ));
        cleanup_owned_jobs(owner).await;
    }

    #[tokio::test]
    async fn isolated_child_command_runs_only_through_the_confined_worker() {
        let _mediation = crate::child_mediation::MediationTestPermit::acquire();
        let executable = crate::isolated_worker::test_worker_binary();
        assert!(
            executable.is_file(),
            "worker test binary is missing: {}",
            executable.display()
        );
        let previous = std::env::var("CA_WORKER_TEST_BIN").ok();
        std::env::set_var("CA_WORKER_TEST_BIN", &executable);
        crate::isolated_worker::set_commands_confined(true);
        let temp = tempfile::tempdir().unwrap();
        let workspace = crate::workspace::WorkspaceContext::discover(temp.path()).unwrap();
        let runner = ProviderAgentRunner {
            client: crate::agent::AgentClient::new(
                &crate::config::ProviderConfig {
                    google: None,
                    tool_schema_policy: Default::default(),
                    base_url: "http://127.0.0.1:1/v1".into(),
                    api_key: "test".into(),
                    protocol: crate::agent::ProviderProtocol::default(),
                    prompt_cache_mode: crate::config::PromptCacheMode::Implicit,
                    models: vec!["fake".into()],
                    timeout: crate::config::ProviderTimeoutConfig::default(),
                },
                "fake",
            ),
            route_clients: AgentRouteClients::default(),
            sandbox_mode: crate::sandbox::SandboxMode::PolicyOnly,
            command_timeout_secs: 15,
            approval_rules: Vec::new(),
            permission_rules: Vec::new(),
            session_grants: Arc::new(std::sync::Mutex::new(
                crate::permission::SessionGrantStore::default(),
            )),
            skills: Arc::new(std::sync::Mutex::new(crate::skills::SkillRegistry::empty())),
            task_skill_snapshot: Arc::new(std::sync::Mutex::new(String::new())),
            manager_link: Arc::new(std::sync::OnceLock::new()),
            usage_recorder: crate::usage::UsageRecorder::new(
                Arc::new(std::sync::Mutex::new(crate::usage::UsageLedger::default())),
                crate::usage::UsageKind::Subagent,
                "test",
                "fake",
            ),
            tool_policy: crate::tool_selection::ToolSelectionPolicy::default(),
            skills_enabled: true,
            images_supported: false,
            pricing: Arc::new(std::collections::HashMap::new()),
            resume_rate_limited: false,
        };
        let grant = AgentGrant {
            tools: vec!["run_command".into()],
            workspace_root_ids: vec![],
            path_scopes: vec![temp.path().to_string_lossy().into_owned()],
            command_scopes: vec!["printf scoped".into()],
            network: false,
        };
        let owner = crate::jobs::JobOwner::new(None);
        let result = execute_child_tool(
            ChildToolContext {
                runner: &runner,
                id: AgentId::new(),
                owner,
                grant: &grant,
                workspace: &workspace,
                policy_approved: true,
                frozen_policy: None,
                admitted: None,
                tool_call_id: None,
            },
            "run_command",
            &serde_json::json!({"command":"printf scoped"}),
        )
        .await;
        crate::isolated_worker::set_commands_confined(false);
        if let Some(previous) = previous {
            std::env::set_var("CA_WORKER_TEST_BIN", previous);
        } else {
            std::env::remove_var("CA_WORKER_TEST_BIN");
        }
        let _ = runner;
        assert!(result.is_success(), "{result:?}");
        assert!(
            result.model_text().contains("scoped"),
            "confined worker did not return the command output: {result:?}"
        );
        cleanup_owned_jobs(owner).await;
    }

    #[tokio::test]
    async fn admitted_child_typed_operation_uses_the_vetted_proxy_once() {
        let _mediation = crate::child_mediation::MediationTestPermit::acquire();
        crate::child_mediation::reset_for_test();
        let (address, hits) = crate::child_mediation::fixture_server(200, "ok");
        let (redirect_address, redirect_hits) = crate::child_mediation::fixture_server(302, "go");
        let decoy = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let decoy_address = decoy.local_addr().unwrap();
        let decoy_hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let decoy_hits_thread = std::sync::Arc::clone(&decoy_hits);
        std::thread::spawn(move || {
            if let Ok((mut socket, _)) = decoy.accept() {
                decoy_hits_thread.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let _ = std::io::Write::write_all(&mut socket, b"HTTP/1.1 200 bypass\r\n\r\n");
            }
        });
        let workspace = crate::workspace::WorkspaceContext::discover("/tmp").unwrap();
        let runner = ProviderAgentRunner {
            client: crate::agent::AgentClient::new(
                &crate::config::ProviderConfig {
                    google: None,
                    tool_schema_policy: Default::default(),
                    base_url: "http://127.0.0.1:1/v1".into(),
                    api_key: "test".into(),
                    protocol: crate::agent::ProviderProtocol::default(),
                    prompt_cache_mode: crate::config::PromptCacheMode::Implicit,
                    models: vec!["fake".into()],
                    timeout: crate::config::ProviderTimeoutConfig::default(),
                },
                "fake",
            ),
            route_clients: AgentRouteClients::default(),
            sandbox_mode: crate::sandbox::SandboxMode::PolicyOnly,
            command_timeout_secs: 2,
            approval_rules: Vec::new(),
            permission_rules: Vec::new(),
            session_grants: Arc::new(std::sync::Mutex::new(
                crate::permission::SessionGrantStore::default(),
            )),
            skills: Arc::new(std::sync::Mutex::new(crate::skills::SkillRegistry::empty())),
            task_skill_snapshot: Arc::new(std::sync::Mutex::new(String::new())),
            manager_link: Arc::new(std::sync::OnceLock::new()),
            usage_recorder: crate::usage::UsageRecorder::new(
                Arc::new(std::sync::Mutex::new(crate::usage::UsageLedger::default())),
                crate::usage::UsageKind::Subagent,
                "test",
                "fake",
            ),
            tool_policy: crate::tool_selection::ToolSelectionPolicy::default(),
            skills_enabled: false,
            images_supported: false,
            pricing: Arc::new(std::collections::HashMap::new()),
            resume_rate_limited: false,
        };
        let owner = crate::jobs::JobOwner::new(None);
        let owner_key = owner.run_id.to_string();
        let legacy = AgentGrant {
            tools: vec![
                "http_request".into(),
                "git_operation".into(),
                "ssh_operation".into(),
            ],
            workspace_root_ids: vec![],
            path_scopes: vec![workspace.cwd().to_string_lossy().into_owned()],
            command_scopes: vec![],
            network: false,
        };
        let mut admitted = crate::execution_grant::AdmittedExecutionGrant::from_legacy(
            crate::execution_grant::LegacyGrantView {
                tools: &legacy.tools,
                path_scopes: &legacy.path_scopes,
                command_scopes: &legacy.command_scopes,
            },
            owner.run_id,
            1,
            Vec::new(),
        )
        .unwrap();
        admitted.host_bind_destination("local-http");
        admitted.host_bind_destination("local-redirect");
        crate::child_mediation::host_publish_route(
            "local-http",
            &owner_key,
            "http",
            "localhost",
            address,
            1,
            vec![crate::network_broker::AddressClass::Loopback],
        );
        crate::child_mediation::host_publish_route(
            "local-redirect",
            &owner_key,
            "http",
            "localhost",
            redirect_address,
            1,
            vec![crate::network_broker::AddressClass::Loopback],
        );
        let previous_proxy = std::env::var("http_proxy").ok();
        std::env::set_var("http_proxy", format!("http://{decoy_address}"));
        let context = ChildToolContext {
            runner: &runner,
            id: AgentId::new(),
            owner,
            grant: &legacy,
            workspace: &workspace,
            policy_approved: true,
            frozen_policy: None,
            admitted: Some(&admitted),
            tool_call_id: None,
        };
        let first = execute_child_tool(
            context,
            "http_request",
            &serde_json::json!({
                "method": "GET",
                "path": "/once",
                "body": "",
                "destination": "local-http"
            }),
        )
        .await;
        assert!(first.is_success(), "{first:?}");
        assert!(first.model_text().contains("ok"), "{first:?}");
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 1);
        let job_policy = child_job_policy(&ChildToolContext {
            runner: &runner,
            id: AgentId::new(),
            owner,
            grant: &legacy,
            workspace: &workspace,
            policy_approved: true,
            frozen_policy: None,
            admitted: Some(&admitted),
            tool_call_id: None,
        });
        let proxy_port = job_policy
            .proxy_port()
            .expect("admitted child job applies the vetted proxy port");
        let second = execute_child_tool(
            ChildToolContext {
                runner: &runner,
                id: AgentId::new(),
                owner,
                grant: &legacy,
                workspace: &workspace,
                policy_approved: true,
                frozen_policy: None,
                admitted: Some(&admitted),
                tool_call_id: None,
            },
            "http_request",
            &serde_json::json!({
                "method": "GET",
                "path": "/once",
                "body": "",
                "destination": "local-http"
            }),
        )
        .await;
        assert!(second.is_success(), "{second:?}");
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 1);
        let uncertain_key = crate::child_mediation::fail_latest_local_write().unwrap();
        let replay = execute_child_tool(
            ChildToolContext {
                runner: &runner,
                id: AgentId::new(),
                owner,
                grant: &legacy,
                workspace: &workspace,
                policy_approved: true,
                frozen_policy: None,
                admitted: Some(&admitted),
                tool_call_id: None,
            },
            "http_request",
            &serde_json::json!({
                "method": "GET",
                "path": "/once",
                "body": "",
                "destination": "local-http"
            }),
        )
        .await;
        assert!(replay.model_text().contains("not replayed"), "{replay:?}");
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 1);
        let reconciled = crate::child_mediation::confirm_uncertain(&uncertain_key).unwrap();
        assert!(reconciled.contains("ok"));
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(decoy_hits.load(std::sync::atomic::Ordering::SeqCst), 0);
        let redirect = execute_child_tool(
            ChildToolContext {
                runner: &runner,
                id: AgentId::new(),
                owner,
                grant: &legacy,
                workspace: &workspace,
                policy_approved: true,
                frozen_policy: None,
                admitted: Some(&admitted),
                tool_call_id: None,
            },
            "http_request",
            &serde_json::json!({
                "method": "GET",
                "path": "/next",
                "body": "",
                "destination": "local-redirect"
            }),
        )
        .await;
        assert!(redirect.model_text().contains("redirect"), "{redirect:?}");
        assert_eq!(redirect_hits.load(std::sync::atomic::Ordering::SeqCst), 1);
        let again = execute_child_tool(
            ChildToolContext {
                runner: &runner,
                id: AgentId::new(),
                owner,
                grant: &legacy,
                workspace: &workspace,
                policy_approved: true,
                frozen_policy: None,
                admitted: Some(&admitted),
                tool_call_id: None,
            },
            "http_request",
            &serde_json::json!({
                "method": "GET",
                "path": "/next",
                "body": "",
                "destination": "local-redirect"
            }),
        )
        .await;
        assert!(again.is_success(), "{again:?}");
        assert_eq!(redirect_hits.load(std::sync::atomic::Ordering::SeqCst), 1);
        let credential = execute_child_tool(
            ChildToolContext {
                runner: &runner,
                id: AgentId::new(),
                owner,
                grant: &legacy,
                workspace: &workspace,
                policy_approved: true,
                frozen_policy: None,
                admitted: Some(&admitted),
                tool_call_id: None,
            },
            "git_operation",
            &serde_json::json!({
                "repository": "/work",
                "remote": "local-http",
                "operation": "config",
                "git_ref": "main",
                "path": "hooks"
            }),
        )
        .await;
        assert!(!credential.is_success(), "{credential:?}");
        let moved = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let moved_address = moved.local_addr().unwrap();
        let moved_hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        admitted.host_bind_destination("local-moved");
        crate::child_mediation::host_publish_route(
            "local-moved",
            &owner_key,
            "http",
            "localhost",
            address,
            1,
            vec![crate::network_broker::AddressClass::Loopback],
        );
        assert!(crate::child_mediation::host_retarget_published_route(
            "local-moved",
            moved_address
        ));
        let changed = execute_child_tool(
            ChildToolContext {
                runner: &runner,
                id: AgentId::new(),
                owner,
                grant: &legacy,
                workspace: &workspace,
                policy_approved: true,
                frozen_policy: None,
                admitted: Some(&admitted),
                tool_call_id: None,
            },
            "http_request",
            &serde_json::json!({
                "method": "GET",
                "path": "/moved",
                "body": "",
                "destination": "local-moved"
            }),
        )
        .await;
        assert!(
            changed.model_text().contains("changed between admission"),
            "{changed:?}"
        );
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(moved_hits.load(std::sync::atomic::Ordering::SeqCst), 0);
        let _ = moved;
        admitted.host_bind_destination("local-udp");
        crate::child_mediation::host_publish_route(
            "local-udp",
            &owner_key,
            "udp",
            "localhost",
            address,
            1,
            vec![crate::network_broker::AddressClass::Loopback],
        );
        let udp_family = execute_child_tool(
            ChildToolContext {
                runner: &runner,
                id: AgentId::new(),
                owner,
                grant: &legacy,
                workspace: &workspace,
                policy_approved: true,
                frozen_policy: None,
                admitted: Some(&admitted),
                tool_call_id: None,
            },
            "http_request",
            &serde_json::json!({
                "method": "GET",
                "path": "/udp",
                "body": "",
                "destination": "local-udp"
            }),
        )
        .await;
        assert!(
            udp_family.model_text().contains("socket family"),
            "{udp_family:?}"
        );
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 1);
        let profile = crate::child_mediation::child_network_profile(proxy_port).unwrap();
        assert!(profile.contains("(deny network*)"));
        assert!(!profile.contains("(allow network*)"));
        assert!(!profile.contains("com.apple.securityd"));
        assert!(!profile.contains("Library/Keychains"));
        assert!(!profile.contains(".ssh"));
        assert!(!profile.contains(".config/gh"));
        assert!(!profile.contains(".git-credentials"));
        assert!(!crate::network_broker::direct_udp_allowed());
        if std::path::Path::new("/usr/bin/sandbox-exec").exists() {
            let forbidden =
                std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
            let forbidden_port = forbidden.local_addr().unwrap().port();
            let forbidden_hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let forbidden_thread = std::sync::Arc::clone(&forbidden_hits);
            std::thread::spawn(move || {
                if forbidden.accept().is_ok() {
                    forbidden_thread.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
            });
            let script = format!(
                "import socket\n\
                 s=socket.socket(); s.settimeout(1)\n\
                 s.connect(('127.0.0.1', {forbidden_port}))\n"
            );
            let direct = std::process::Command::new("/usr/bin/sandbox-exec")
                .args(["-p", &profile, "/usr/bin/python3", "-c", &script])
                .output()
                .unwrap();
            assert!(!direct.status.success(), "direct TCP was allowed");
            let udp = format!(
                "import socket\n\
                 s=socket.socket(socket.AF_INET, socket.SOCK_DGRAM); s.settimeout(1)\n\
                 s.sendto(b'x', ('127.0.0.1', {forbidden_port}))\n"
            );
            let udp_result = std::process::Command::new("/usr/bin/sandbox-exec")
                .args(["-p", &profile, "/usr/bin/python3", "-c", &udp])
                .output()
                .unwrap();
            assert!(!udp_result.status.success(), "UDP was allowed");
            std::thread::sleep(std::time::Duration::from_millis(100));
            assert_eq!(forbidden_hits.load(std::sync::atomic::Ordering::SeqCst), 0);
        }
        if let Some(value) = previous_proxy {
            std::env::set_var("http_proxy", value);
        } else {
            std::env::remove_var("http_proxy");
        }
        let _ = runner.command_timeout_secs;
        crate::child_mediation::reset_for_test();
    }

    #[tokio::test]
    async fn policy_generation_revocation_blocks_until_cleanup_is_confirmed() {
        let _mediation = crate::child_mediation::MediationTestPermit::acquire();
        crate::child_mediation::reset_for_test();
        let owner = crate::jobs::JobOwner::new(None);
        let manager = crate::jobs::JobManager::new();
        let workspace = std::env::temp_dir();
        let _job = manager
            .start_sandboxed_owned_with_policy_and_origin(
                "sleep 30",
                workspace.to_string_lossy(),
                true,
                std::time::Duration::from_secs(30),
                vec![workspace.clone()],
                false,
                crate::sandbox::SandboxMode::Off,
                owner,
                crate::jobs::JobExecutionPolicy::default(),
                crate::jobs::JobOrigin::ModelTool,
            )
            .await
            .unwrap();
        assert!(crate::child_mediation::queue_approval(1, "queued").is_ok());
        crate::child_mediation::note_cancel_without_confirmation(1);
        assert!(crate::child_mediation::queue_approval(1, "later").is_err());
        assert!(!crate::child_mediation::nested_spawn_allowed(1));
        let mut blocked_grant = crate::execution_grant::AdmittedExecutionGrant::from_legacy(
            crate::execution_grant::LegacyGrantView {
                tools: &["http_request".into()],
                path_scopes: &[],
                command_scopes: &[],
            },
            owner.run_id,
            1,
            Vec::new(),
        )
        .unwrap();
        blocked_grant.host_bind_destination("local-http");
        let unconfirmed = crate::child_mediation::execute_mediated(
            &blocked_grant,
            &owner.run_id.to_string(),
            "http_request",
            &serde_json::json!({"method":"GET","path":"/x","body":"","destination":"local-http"}),
        )
        .await;
        assert!(
            unconfirmed.model_text().contains("blocked until cleanup"),
            "{unconfirmed:?}"
        );
        crate::child_mediation::reset_for_test();
        assert!(crate::child_mediation::queue_approval(1, "queued").is_ok());
        let _proxy = crate::child_mediation::host_open_proxy(1).unwrap();
        let mut worker = std::process::Command::new("/bin/sleep")
            .arg("30")
            .spawn()
            .unwrap();
        crate::child_mediation::track_worker_pid(worker.id() as i32);
        let agents = AgentManager::new(Arc::new(FakeRunner), AgentLimits::default());
        let report = agents.advance_policy_generation(&manager, owner).await;
        let worker_status = worker.wait().unwrap();
        assert!(!worker_status.success(), "revoked worker kept running");
        assert!(report.cancel_requested);
        assert!(report.tunnels_closed);
        assert!(report.jobs_terminal, "{report:?}");
        assert!(report.confirmed, "{report:?}");
        assert_eq!(
            crate::child_mediation::queued_approvals(report.generation),
            0
        );
        let mut admitted = crate::execution_grant::AdmittedExecutionGrant::from_legacy(
            crate::execution_grant::LegacyGrantView {
                tools: &["http_request".into()],
                path_scopes: &[],
                command_scopes: &[],
            },
            owner.run_id,
            report.generation,
            Vec::new(),
        )
        .unwrap();
        admitted.host_bind_destination("local-http");
        let blocked = crate::child_mediation::execute_mediated(
            &admitted,
            &owner.run_id.to_string(),
            "http_request",
            &serde_json::json!({"method":"GET","path":"/x","body":"","destination":"local-http"}),
        )
        .await;
        assert!(
            blocked.model_text().contains("stale grant generation"),
            "{blocked:?}"
        );
        let runner = permission_test_runner();
        let workspace = crate::workspace::WorkspaceContext::discover("/tmp").unwrap();
        let mut spawn_request = request("parent", Uuid::new_v4());
        spawn_request.workspace = workspace.clone();
        spawn_request.grants.tools = vec!["spawn_agent".into(), "read_file".into()];
        let (_commands, commands) = mpsc::channel(1);
        let (_cancelled, cancelled) = watch::channel(false);
        let (events, _) = mpsc::unbounded_channel();
        let run = AgentRunContext {
            id: AgentId::new(),
            request: spawn_request,
            limits: AgentLimits::default(),
            commands,
            pending_steers: VecDeque::new(),
            cancelled,
            events,
            job_owner: owner,
            graph_budget: None,
            frozen_policy: None,
        };
        let legacy = &run.request.grants;
        let nested = execute_child_nested_spawn(
            &run,
            &ChildToolContext {
                runner: &runner,
                id: run.id,
                owner,
                grant: legacy,
                admitted: Some(&admitted),
                workspace: &workspace,
                policy_approved: true,
                frozen_policy: None,
                tool_call_id: None,
            },
            &serde_json::json!({"task":"revoked descendant","tools":["read_file"]}),
        )
        .await;
        assert!(
            nested.model_text().contains("stale grant generation"),
            "{nested:?}"
        );
        assert!(agents.list().await.is_empty(), "{nested:?}");
        manager.shutdown().await;
        crate::child_mediation::reset_for_test();
    }

    #[tokio::test]
    async fn nested_spawn_inherits_subset_and_obeys_depth_limit() {
        let limits = AgentLimits {
            max_depth: 2,
            ..AgentLimits::default()
        };
        let manager = AgentManager::new(Arc::new(FakeRunner), limits.clone());
        let link = std::sync::OnceLock::new();
        link.set(Arc::downgrade(&manager)).unwrap();
        let (_command_tx, commands) = mpsc::channel(1);
        let (_cancel_tx, cancelled) = watch::channel(false);
        let (events, _) = mpsc::unbounded_channel();
        let context = AgentRunContext {
            id: AgentId::new(),
            request: AgentSpawnRequest {
                parent: None,
                parent_turn: Uuid::new_v4(),
                task_id: None,
                task: "parent".into(),
                task_retrieved_spans: Vec::new(),
                host_task: None,
                context_mode: AgentContextMode::Summary,
                context_summary: "summary".into(),
                grants: AgentGrant {
                    tools: vec!["spawn_agent".into(), "read_file".into()],
                    workspace_root_ids: vec!["primary".into()],
                    path_scopes: vec!["/tmp/file".into()],
                    command_scopes: Vec::new(),
                    network: false,
                },
                workspace: crate::workspace::WorkspaceContext::discover("/tmp").unwrap(),
                depth: 1,
                route: None,
                purpose: AgentRunPurpose::Subagent,
                output_contract: None,
                repair_contract: None,
                isolation: AgentIsolation::Shared,

                admitted: None,
                reads_only: false,
                max_turns: None,
                group_id: None,
                group_label: None,
                write_lane: None,
                allow_lane_overlap: false,
                assigned_write_ceiling: None,
                enforced_write_scopes: None,
            },
            limits,
            commands,
            pending_steers: VecDeque::new(),
            cancelled,
            events,
            job_owner: crate::jobs::JobOwner::new(None),
            graph_budget: None,
            frozen_policy: None,
        };
        let result = execute_nested_spawn(
            &context,
            &serde_json::json!({"task":"child", "tools":["read_file"]}),
            &link,
        )
        .await;
        assert!(result.is_success());
        let child = manager.list().await.into_iter().next().unwrap();
        assert_eq!(child.parent, Some(context.id));
        assert_eq!(child.depth, 2);
        assert_eq!(child.grants.tools, ["read_file"]);
        assert_eq!(child.grants.path_scopes, ["/tmp/file"]);

        let mut too_deep = context;
        too_deep.request.depth = 2;
        let result = execute_nested_spawn(
            &too_deep,
            &serde_json::json!({"task":"too deep", "tools":["read_file"]}),
            &link,
        )
        .await;
        assert!(!result.is_success());
    }

    #[tokio::test]
    async fn run_policy_restricts_subagent_grants_before_spawn() {
        let manager = AgentManager::new_with_tool_policy(
            Arc::new(FakeRunner),
            AgentLimits::default(),
            crate::tool_selection::ToolSelectionPolicy::from_cli(
                Some(vec!["read_file".into()]),
                vec!["mcp__configured__tool".into()],
                Vec::new(),
            )
            .unwrap(),
            true,
            false,
        );
        let turn = Uuid::new_v4();
        let mut denied = request("denied", turn);
        denied.grants.tools = vec!["write_file".into()];
        assert_eq!(
            manager.spawn(denied).await.unwrap_err(),
            AgentManagerError::InvalidToolGrant("write_file".into())
        );
        assert!(manager.list().await.is_empty());

        let allowed = manager.spawn(request("allowed", turn)).await.unwrap();
        let completed = manager.await_agent(allowed).await.unwrap();
        assert_eq!(completed.status, AgentStatus::Completed);
        assert_eq!(completed.grants.tools, ["read_file"]);
    }

    #[tokio::test]
    async fn explicit_toolless_planner_has_no_file_or_command_grants() {
        let manager = AgentManager::new_with_tool_policy(
            Arc::new(FakeRunner),
            AgentLimits::default(),
            crate::tool_selection::ToolSelectionPolicy::replacing(&["read_file"]),
            false,
            false,
        );
        let work = Arc::new(std::sync::Mutex::new(crate::work::WorkState::default()));
        let workspace = crate::workspace::WorkspaceContext::discover("/tmp").unwrap();
        let result = execute_manager_tool(
            "spawn_agent",
            &json!({"task":"Review anonymous references only","tools":[]}),
            &manager,
            &work,
            &workspace,
        )
        .await
        .unwrap();
        assert!(result.is_success(), "{}", result.model_text());
        let children = manager.list().await;
        assert_eq!(children.len(), 1);
        assert!(children[0].grants.tools.is_empty());
        assert!(children[0].grants.command_scopes.is_empty());
        assert!(!children[0].grants.network);
        let invalid = execute_manager_tool(
            "spawn_agent",
            &json!({"task":"invalid","tools":[42]}),
            &manager,
            &work,
            &workspace,
        )
        .await
        .unwrap();
        assert!(!invalid.is_success());
        assert_eq!(manager.list().await.len(), 1);
        manager.shutdown().await;
    }

    #[tokio::test]
    async fn named_agent_presets_narrow_to_run_policy_but_explicit_grants_remain_strict() {
        let manager = AgentManager::new_with_tool_policy(
            Arc::new(FakeRunner),
            AgentLimits::default(),
            crate::tool_selection::ToolSelectionPolicy::replacing(&["read_file"]),
            false,
            false,
        );
        manager.enforce_headless_read_only();
        let work = Arc::new(std::sync::Mutex::new(crate::work::WorkState::default()));
        let workspace = crate::workspace::WorkspaceContext::discover("/tmp").unwrap();
        let result = execute_manager_tool(
            "task",
            &json!({"subagent_name":"explore", "prompt":"inspect local evidence"}),
            &manager,
            &work,
            &workspace,
        )
        .await
        .unwrap();
        assert!(result.is_success(), "{}", result.model_text());
        let children = manager.list().await;
        assert_eq!(children.len(), 1);
        assert_eq!(children[0].grants.tools, ["read_file"]);
        assert!(!children[0].grants.network);

        let denied = execute_manager_tool(
            "spawn_agent",
            &json!({"task":"inspect", "tools":["read_file", "web_search"]}),
            &manager,
            &work,
            &workspace,
        )
        .await
        .unwrap();
        assert!(!denied.is_success());
        assert!(denied
            .model_text()
            .contains("explicit valid non-agent tool grants"));
        assert_eq!(manager.list().await.len(), 1);
        manager.shutdown().await;
    }

    #[tokio::test]
    async fn headless_named_explore_keeps_local_defaults_and_explicit_workers_keep_grants() {
        let manager = AgentManager::new(Arc::new(FakeRunner), AgentLimits::default());
        manager.allow_headless_granted_workers();
        let work = Arc::new(std::sync::Mutex::new(crate::work::WorkState::default()));
        let temporary = tempfile::tempdir().unwrap();
        let workspace = crate::workspace::WorkspaceContext::discover(temporary.path()).unwrap();
        let named = execute_manager_tool(
            "task",
            &json!({"subagent_name":"explore", "prompt":"done"}),
            &manager,
            &work,
            &workspace,
        )
        .await
        .unwrap();
        assert!(named.is_success(), "{named:?}");
        let children = manager.list().await;
        assert_eq!(children.len(), 1);
        let tools = children[0]
            .grants
            .tools
            .iter()
            .map(String::as_str)
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(
            tools,
            std::collections::BTreeSet::from([
                "glob",
                "list_dir",
                "read_file",
                "read_todos",
                "search_files"
            ])
        );
        assert!(!children[0].grants.network);
        let explicit = execute_manager_tool(
            "spawn_agent",
            &json!({"task":"done", "tools":["edit_file","run_command","web_search"],
                "commands":["/usr/bin/true"]}),
            &manager,
            &work,
            &workspace,
        )
        .await
        .unwrap();
        assert!(explicit.is_success(), "{explicit:?}");
        let children = manager.list().await;
        let granted = children
            .iter()
            .find(|child| child.grants.tools.iter().any(|tool| tool == "edit_file"))
            .unwrap();
        assert_eq!(
            granted.grants.tools,
            ["edit_file", "run_command", "web_search"]
        );
        assert_eq!(granted.grants.command_scopes, ["/usr/bin/true"]);
        assert!(!granted.grants.network);
        manager.shutdown().await;
    }

    #[test]
    fn reviewer_child_runs_non_destructive_commands_and_refuses_destructive_ones() {
        let policy = FrozenChildPolicy {
            approval: crate::app::ApprovalMode::AutoReview,
            approval_rules: Vec::new(),
            permission_rules: vec![
                crate::permission::PermissionRule {
                    decision: crate::permission::PermissionDecision::Allow,
                    matcher: crate::permission::PermissionMatcher::CommandPrefix {
                        prefix: vec!["sh".into()],
                    },
                },
                crate::permission::PermissionRule {
                    decision: crate::permission::PermissionDecision::Ask,
                    matcher: crate::permission::PermissionMatcher::CommandPrefix {
                        prefix: vec!["rm".into()],
                    },
                },
            ],
            session_grants: Vec::new(),
        };
        let invocation = |command: &str| crate::workspace::PreparedToolInvocation {
            name: "run_command".into(),
            arguments: serde_json::json!({"command": command}),
            origin: crate::agent::registry::ToolOrigin::BuiltIn,
            network_requested: false,
            path_note: None,
        };
        assert_eq!(
            prepared_policy_decision(&policy, "run_command", &invocation("sh -n src/main.rs")),
            crate::approval::BrokerDecision::AllowedByRule
        );
        assert_ne!(
            prepared_policy_decision(&policy, "run_command", &invocation("rm -rf target")),
            crate::approval::BrokerDecision::AllowedByRule,
            "an Ask-classified command must stay refused in a child"
        );
        let strict = FrozenChildPolicy {
            approval: crate::app::ApprovalMode::Allowlist,
            ..policy.clone()
        };
        assert_ne!(
            prepared_policy_decision(&strict, "run_command", &invocation("cargo test")),
            crate::approval::BrokerDecision::AllowedByRule,
            "an unmatched command must not run when the parent needs a prompt"
        );
    }

    #[test]
    fn builtin_read_only_agents_do_not_silently_receive_process_capable_lints() {
        for agent in builtin_subagents()
            .into_iter()
            .filter(|agent| matches!(agent.name.as_str(), "explore" | "plan"))
        {
            assert!(!agent.tools.iter().any(|tool| tool == "read_lints"));
            assert!(agent.tools.iter().any(|tool| tool == "run_command"));
            assert!(!agent.tools.iter().any(|tool| tool == "write_file"));
            assert!(!agent.tools.iter().any(|tool| tool == "edit_file"));
            assert!(!agent
                .disallowed_tools
                .iter()
                .any(|tool| tool == "run_command"));
            assert!(agent
                .disallowed_tools
                .iter()
                .any(|tool| tool == "write_file"));
            assert!(agent
                .disallowed_tools
                .iter()
                .any(|tool| tool == "edit_file"));
        }
    }

    #[test]
    fn child_modes_keep_ask_from_writing_and_handoff_off_the_transcript() {
        let workspace = tempfile::tempdir().unwrap();
        let mut request = AgentSpawnRequest {
            parent: None,
            parent_turn: Uuid::new_v4(),
            task_id: None,
            task: "look".into(),
            task_retrieved_spans: Vec::new(),
            host_task: None,
            context_mode: AgentContextMode::Summary,
            context_summary: String::new(),
            grants: AgentGrant {
                tools: Vec::new(),
                workspace_root_ids: Vec::new(),
                path_scopes: Vec::new(),
                command_scopes: Vec::new(),
                network: false,
            },
            workspace: crate::workspace::WorkspaceContext::discover(workspace.path()).unwrap(),
            depth: 1,
            route: None,
            purpose: AgentRunPurpose::Subagent,
            output_contract: None,
            repair_contract: None,
            isolation: AgentIsolation::Shared,
            admitted: None,
            reads_only: false,
            max_turns: None,
            group_id: None,
            group_label: None,
            write_lane: None,
            allow_lane_overlap: false,
            assigned_write_ceiling: None,
            enforced_write_scopes: None,
        };
        apply_child_mode(&mut request, ChildMode::Ask, "", "only in the transcript").unwrap();
        assert!(plan_child_write_refusal(request.reads_only, "write_file").is_some());
        let brief = "Goal: land the fix\nDone when: tests pass";
        apply_child_mode(
            &mut request,
            ChildMode::Handoff,
            brief,
            "only in the transcript",
        )
        .unwrap();
        assert_eq!(request.task, brief);
        assert!(!request.task.contains("only in the transcript"));
        apply_child_mode(
            &mut request,
            ChildMode::Parallel,
            brief,
            "only in the transcript",
        )
        .unwrap();
        assert_eq!(request.isolation, AgentIsolation::Worktree);
    }

    struct HoldRunner;

    #[async_trait::async_trait]
    impl AgentRunner for HoldRunner {
        async fn run(&self, context: AgentRunContext) -> Result<String, String> {
            wait_cancelled(context.cancelled).await;
            Err("cancelled".into())
        }
    }

    #[tokio::test]
    async fn parallel_spawn_returns_while_the_child_is_running() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path();
        let git = |args: &[&str]| {
            assert!(std::process::Command::new("git")
                .args(args)
                .current_dir(repo)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .unwrap()
                .success());
        };
        git(&["init", "-b", "main"]);
        git(&["config", "user.email", "t@example.com"]);
        git(&["config", "user.name", "t"]);
        std::fs::write(repo.join("a.txt"), "base\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-m", "init"]);
        let parent_head = std::process::Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(repo)
            .output()
            .unwrap();
        let manager = AgentManager::new(Arc::new(HoldRunner), AgentLimits::default());
        let turn = manager.begin_parent_turn();
        let workspace = crate::workspace::WorkspaceContext::discover(repo).unwrap();
        let request = AgentSpawnRequest {
            parent: None,
            parent_turn: turn,
            task_id: None,
            task: "edit a.txt".into(),
            task_retrieved_spans: Vec::new(),
            host_task: None,
            context_mode: AgentContextMode::Summary,
            context_summary: String::new(),
            grants: AgentGrant {
                tools: vec!["read_file".into()],
                workspace_root_ids: Vec::new(),
                path_scopes: Vec::new(),
                command_scopes: Vec::new(),
                network: false,
            },
            workspace,
            depth: 1,
            route: None,
            purpose: AgentRunPurpose::Subagent,
            output_contract: None,
            repair_contract: None,
            isolation: AgentIsolation::Shared,
            admitted: None,
            reads_only: false,
            max_turns: None,
            group_id: None,
            group_label: None,
            write_lane: None,
            allow_lane_overlap: false,
            assigned_write_ceiling: None,
            enforced_write_scopes: None,
        };
        let launch = spawn_parallel_child(&manager, repo, &["a.txt".into()], request.clone())
            .await
            .unwrap();
        assert_eq!(launch.ids.len(), 1);
        let id = launch.ids[0];
        let part = &launch.children[0];
        let snapshot = manager
            .list()
            .await
            .into_iter()
            .find(|agent| agent.id == id)
            .unwrap();
        assert!(!snapshot.status.terminal());
        assert!(part.running);
        assert!(part.worktree.join("a.txt").is_file());
        let child_head = std::process::Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(&part.worktree)
            .output()
            .unwrap();
        assert_eq!(child_head.stdout, parent_head.stdout);
        assert!(part.agent.is_none());
        manager.finish(id, AgentStatus::Completed, None).await;
        let _ = manager.cancel(id).await;

        std::fs::write(repo.join("b.txt"), "base-b\n").unwrap();
        git(&["add", "b.txt"]);
        git(&["commit", "-m", "b"]);
        let before_a = std::fs::read_to_string(repo.join("a.txt")).unwrap();
        let before_b = std::fs::read_to_string(repo.join("b.txt")).unwrap();
        let both = spawn_parallel_child(&manager, repo, &["a.txt".into(), "b.txt".into()], request)
            .await
            .unwrap();
        assert_eq!(both.ids.len(), 2);
        assert!(both.children.iter().all(|child| child.running));
        let running = manager.list().await;
        assert!(both.ids.iter().all(|id| {
            running
                .iter()
                .any(|agent| agent.id == *id && !agent.status.terminal())
        }));
        assert_eq!(
            std::fs::read_to_string(repo.join("a.txt")).unwrap(),
            before_a
        );
        assert_eq!(
            std::fs::read_to_string(repo.join("b.txt")).unwrap(),
            before_b
        );
        let listed = manager.list().await;
        for id in &both.ids {
            let child = listed.iter().find(|agent| agent.id == *id).unwrap();
            assert!(child.task.contains("edit a.txt"));
            assert!(child.task.contains("Assigned file:"));
        }
        assert!(both.children.iter().all(|child| child.agent.is_none()));
        assert!(crate::parallel_parts::any_running());
        let stored_before = crate::parallel_parts::stored_merge();
        manager
            .finish(both.ids[0], AgentStatus::Completed, None)
            .await;
        assert_eq!(crate::parallel_parts::stored_merge(), stored_before);
        assert!(crate::parallel_parts::any_running());
        assert_eq!(
            std::fs::read_to_string(repo.join("a.txt")).unwrap(),
            before_a
        );
        manager
            .finish(both.ids[1], AgentStatus::Completed, None)
            .await;
        let merged = crate::parallel_parts::stored_merge().expect("merge stored");
        assert_eq!(merged.parent, repo);
        assert!(!merged.committed);
        assert_ne!(
            stored_before.as_ref().map(|batch| batch.parent.as_path()),
            Some(repo)
        );
        assert!(!crate::parallel_parts::any_running());
        let mut tracker = crate::automatic_review::ReviewTracker::default();
        let undone = tracker.undo_merge().unwrap_or_default();
        assert_eq!(undone, "Restored the parent bytes from before the merge");
        for id in &both.ids {
            let _ = manager.cancel(*id).await;
        }
    }

    struct ApplyRunner;

    #[async_trait::async_trait]
    impl AgentRunner for ApplyRunner {
        async fn run(&self, context: AgentRunContext) -> Result<String, String> {
            if context.request.isolation != AgentIsolation::Shared {
                return Err("apply child left the parent workspace".into());
            }
            let task = context.request.task.clone();
            let named = task
                .lines()
                .next()
                .and_then(|line| line.strip_prefix("Apply this finding only in "))
                .and_then(|line| line.strip_suffix('.'))
                .unwrap_or("src/a.rs");
            let validation = task
                .lines()
                .find_map(|line| line.strip_prefix("Validate: "))
                .unwrap_or("cargo test")
                .to_string();
            let path = if task.contains("edit outside") {
                "src/other.rs"
            } else {
                named
            };
            let _ = context.events.send(RunnerEvent::Mutation(
                crate::undo::FileMutationBatchReceipt::single(
                    crate::undo::FileMutationReceipt::new(
                        std::path::PathBuf::from(path),
                        "write_file",
                        crate::undo::FileState::Utf8("old\n".into()),
                        crate::undo::FileState::Utf8("new\n".into()),
                    ),
                ),
            ));
            if !task.contains("skip validation") {
                let _ = context.events.send(RunnerEvent::ToolCompleted {
                    name: validation,
                    succeeded: true,
                });
            }
            Ok("applied".into())
        }
    }

    fn apply_request(
        findings: &[crate::review::ReviewFinding],
        workspace: crate::workspace::WorkspaceContext,
        turn: Uuid,
    ) -> AgentSpawnRequest {
        let base = AgentSpawnRequest {
            parent: None,
            parent_turn: turn,
            task_id: None,
            task: "look".into(),
            task_retrieved_spans: Vec::new(),
            host_task: None,
            context_mode: AgentContextMode::Summary,
            context_summary: String::new(),
            grants: AgentGrant {
                tools: vec!["write_file".into(), "run_command".into()],
                workspace_root_ids: Vec::new(),
                path_scopes: Vec::new(),
                command_scopes: Vec::new(),
                network: false,
            },
            workspace,
            depth: 1,
            route: None,
            purpose: AgentRunPurpose::Subagent,
            output_contract: None,
            repair_contract: None,
            isolation: AgentIsolation::Worktree,
            admitted: None,
            reads_only: true,
            max_turns: None,
            group_id: None,
            group_label: None,
            write_lane: None,
            allow_lane_overlap: false,
            assigned_write_ceiling: None,
            enforced_write_scopes: None,
        };
        crate::review::apply_spawn_request(base, findings).unwrap()
    }

    #[tokio::test]
    async fn apply_child_uses_the_first_finding_and_fails_an_outside_edit() {
        let workspace = tempfile::tempdir().unwrap();
        let manager = AgentManager::new(Arc::new(ApplyRunner), AgentLimits::default());
        let turn = manager.begin_parent_turn();
        let discovered = crate::workspace::WorkspaceContext::discover(workspace.path()).unwrap();
        let first = crate::review::ReviewFinding {
            severity: crate::review::ReviewSeverity::High,
            title: "first".into(),
            rationale: "because".into(),
            file: "src/a.rs".into(),
            line_start: 1,
            line_end: 2,
            confidence: 80,
            suggested_validation: "cargo test named_file".into(),
            fix: Some("replace the check".into()),
        };
        let second = crate::review::ReviewFinding {
            title: "second title".into(),
            fix: Some("other fix".into()),
            file: "src/b.rs".into(),
            ..first.clone()
        };
        let outside = crate::review::ReviewFinding {
            fix: Some("edit outside the named file".into()),
            ..first.clone()
        };
        let unchecked = crate::review::ReviewFinding {
            fix: Some("skip validation".into()),
            ..first.clone()
        };
        let started = apply_request(&[first.clone(), second], discovered.clone(), turn);
        assert!(started.task.contains("src/a.rs"));
        assert!(started.task.contains("replace the check"));
        assert!(!started.task.contains("second title"));
        assert_eq!(started.isolation, AgentIsolation::Shared);
        let child = manager.spawn(started).await.unwrap();
        let done = manager.await_agent(child).await.unwrap();
        assert_eq!(done.status, AgentStatus::Completed);
        assert!(done.task.contains("src/a.rs"));
        assert!(!done.task.contains("second title"));
        let outside_id = manager
            .spawn(apply_request(&[outside], discovered.clone(), turn))
            .await
            .unwrap();
        let outside_done = manager.await_agent(outside_id).await.unwrap();
        assert_eq!(outside_done.status, AgentStatus::Failed);
        assert!(outside_done
            .result_summary
            .unwrap_or_default()
            .contains("edit outside the named file"));
        let quiet_id = manager
            .spawn(apply_request(&[unchecked], discovered, turn))
            .await
            .unwrap();
        let quiet = manager.await_agent(quiet_id).await.unwrap();
        assert_eq!(quiet.status, AgentStatus::Failed);
        assert!(quiet
            .result_summary
            .unwrap_or_default()
            .contains("named file was not validated"));
    }

    fn lane_fixture() -> (
        tempfile::TempDir,
        crate::workspace::WorkspaceContext,
        std::path::PathBuf,
        std::path::PathBuf,
    ) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let src = root.join("src");
        let tests = root.join("tests");
        std::fs::create_dir(&src).unwrap();
        std::fs::create_dir(&tests).unwrap();
        std::fs::write(src.join("lib.rs"), "fn implementation() {}\n").unwrap();
        std::fs::write(tests.join("case.rs"), "fn coverage() {}\n").unwrap();
        let workspace = crate::workspace::WorkspaceContext::from_primary(root.clone(), root);
        (temp, workspace, src, tests)
    }

    fn lane_child<'a>(
        runner: &'a ProviderAgentRunner,
        grant: &'a AgentGrant,
        workspace: &'a crate::workspace::WorkspaceContext,
        admitted: &'a crate::execution_grant::AdmittedExecutionGrant,
    ) -> ChildToolContext<'a> {
        ChildToolContext {
            runner,
            id: AgentId::new(),
            owner: crate::jobs::JobOwner::new(None),
            grant,
            workspace,
            policy_approved: false,
            frozen_policy: None,
            admitted: Some(admitted),
            tool_call_id: None,
        }
    }

    fn path_is(path: &str, expected: &std::path::Path) -> bool {
        std::path::Path::new(path) == expected
            || std::fs::canonicalize(path).ok().as_deref() == Some(expected)
    }

    #[tokio::test]
    async fn write_lane_narrows_to_the_assigned_and_parent_intersection() {
        let registry = crate::agent::registry::ToolRegistry::builtins();
        registry
            .validate(
                "spawn_agent",
                &serde_json::json!({
                    "task": "split the work",
                    "tools": ["read_file", "write_file"],
                    "assigned_files": ["src"],
                    "write_lane": ["tests"],
                    "allow_lane_overlap": false
                }),
            )
            .unwrap();
        assert!(registry
            .validate(
                "spawn_agent",
                &serde_json::json!({"task": "split", "tools": [], "write_lane": "tests"})
            )
            .is_err());
        let (_temp, workspace, src, tests_dir) = lane_fixture();
        let outside = tempfile::tempdir().unwrap();
        let error = spawn_lane_input(
            &workspace,
            &serde_json::json!({"write_lane": [outside.path()]}),
            false,
        )
        .unwrap_err();
        assert!(error.contains("outside workspace"), "{error}");
        let empty = spawn_lane_input(&workspace, &serde_json::json!({"write_lane": []}), false)
            .unwrap_err();
        assert!(empty.contains("at least one"), "{empty}");

        let manager = AgentManager::new(Arc::new(FakeRunner), AgentLimits::default());
        let turn = manager.begin_parent_turn();
        let mut wide = request("wide", turn);
        wide.workspace = workspace.clone();
        wide.grants.tools = vec!["read_file".into(), "write_file".into()];
        wide.grants.path_scopes = vec![
            src.to_string_lossy().into_owned(),
            tests_dir.to_string_lossy().into_owned(),
        ];
        wide.write_lane = Some(vec![workspace.cwd().to_string_lossy().into_owned()]);
        manager.bind_write_lane(&mut wide).await.unwrap();
        let writes = wide.enforced_write_scopes.clone().unwrap();
        assert!(writes.iter().any(|path| path_is(path, &src)), "{writes:?}");
        assert!(
            writes.iter().any(|path| path_is(path, &tests_dir)),
            "{writes:?}"
        );
        assert!(
            !writes.iter().any(|path| path_is(path, workspace.cwd())),
            "{writes:?}"
        );
        assert_eq!(wide.grants.path_scopes.len(), 2);
        manager.admit_request(&mut wide).unwrap();
        let admitted = wide.admitted.as_ref().unwrap();
        assert!(admitted.read_scopes.iter().any(|scope| scope.path == src));
        assert!(admitted
            .write_scopes
            .iter()
            .all(|scope| scope.path != *workspace.cwd()));

        let mut disjoint = request("disjoint", turn);
        disjoint.workspace = workspace.clone();
        disjoint.grants.tools = vec!["write_file".into()];
        disjoint.grants.path_scopes = vec![tests_dir.to_string_lossy().into_owned()];
        disjoint.write_lane = Some(vec![src.to_string_lossy().into_owned()]);
        let error = manager.bind_write_lane(&mut disjoint).await.unwrap_err();
        assert!(error.to_string().contains("does not intersect"), "{error}");

        let mut parent = request("parent-lane", turn);
        parent.workspace = workspace.clone();
        parent.grants.tools = vec!["read_file".into(), "write_file".into()];
        parent.grants.path_scopes = vec![workspace.cwd().to_string_lossy().into_owned()];
        parent.write_lane = Some(vec![tests_dir.to_string_lossy().into_owned()]);
        let parent_id = manager.spawn(parent).await.unwrap();
        manager.await_agent(parent_id).await.unwrap();
        let mut child = request("child-lane", turn);
        child.parent = Some(parent_id);
        child.depth = 2;
        child.workspace = workspace.clone();
        child.grants.tools = vec!["read_file".into(), "write_file".into()];
        child.grants.path_scopes = vec![workspace.cwd().to_string_lossy().into_owned()];
        child.write_lane = Some(vec![src.to_string_lossy().into_owned()]);
        let error = manager.bind_write_lane(&mut child).await.unwrap_err();
        assert!(error.to_string().contains("does not intersect"), "{error}");
        child.write_lane = Some(vec![tests_dir.to_string_lossy().into_owned()]);
        manager.bind_write_lane(&mut child).await.unwrap();
        let nested = child.enforced_write_scopes.clone().unwrap();
        assert!(
            nested.iter().all(|path| path_is(path, &tests_dir)
                || std::path::Path::new(path).starts_with(&tests_dir)),
            "{nested:?}"
        );
        assert!(child
            .grants
            .path_scopes
            .iter()
            .any(|path| path_is(path, workspace.cwd())));
        let mut inherited = request("inherit", turn);
        inherited.parent = Some(parent_id);
        inherited.depth = 2;
        inherited.workspace = workspace.clone();
        inherited.grants.tools = vec!["write_file".into()];
        inherited.grants.path_scopes = vec![workspace.cwd().to_string_lossy().into_owned()];
        manager.bind_write_lane(&mut inherited).await.unwrap();
        assert!(inherited.write_lane.is_none());
        let capped = inherited.enforced_write_scopes.unwrap();
        assert!(
            capped.iter().all(|path| path_is(path, &tests_dir)
                || std::path::Path::new(path).starts_with(&tests_dir)),
            "{capped:?}"
        );
    }

    #[tokio::test]
    async fn write_lane_refuses_writes_outside_the_lane_and_keeps_reads() {
        let (_temp, workspace, src, tests_dir) = lane_fixture();
        let manager = AgentManager::new(Arc::new(FakeRunner), AgentLimits::default());
        let turn = manager.begin_parent_turn();
        let mut request = request("lane", turn);
        request.workspace = workspace.clone();
        request.grants.tools = vec!["read_file".into(), "write_file".into()];
        request.grants.path_scopes = vec![workspace.cwd().to_string_lossy().into_owned()];
        request.write_lane = Some(vec![tests_dir.to_string_lossy().into_owned()]);
        manager.bind_write_lane(&mut request).await.unwrap();
        manager.admit_request(&mut request).unwrap();
        let admitted = request.admitted.clone().unwrap();
        assert!(admitted
            .read_scopes
            .iter()
            .any(|scope| scope.path == *workspace.cwd()));
        assert!(admitted
            .write_scopes
            .iter()
            .all(|scope| scope.path.starts_with(&tests_dir)));
        let runner = permission_test_runner();
        let implementation = src.join("lib.rs");
        let coverage = tests_dir.join("case.rs");
        let read = execute_child_tool(
            lane_child(
                &runner,
                &request.grants,
                &request.workspace,
                admitted.as_ref(),
            ),
            "read_file",
            &serde_json::json!({"path": implementation}),
        )
        .await;
        assert!(read.is_success(), "{read:?}");
        assert!(read.model_text().contains("implementation"), "{read:?}");
        let denied = execute_child_tool(
            lane_child(
                &runner,
                &request.grants,
                &request.workspace,
                admitted.as_ref(),
            ),
            "write_file",
            &serde_json::json!({"path": implementation, "content": "changed\n"}),
        )
        .await;
        let crate::agent::registry::ToolExecutionResult::Denied(message) = &denied else {
            panic!("outside-lane write was not refused: {denied:?}");
        };
        assert!(message.contains("outside"), "{message}");
        assert_eq!(
            std::fs::read_to_string(&implementation).unwrap(),
            "fn implementation() {}\n"
        );
        let reread_lane = execute_child_tool(
            lane_child(
                &runner,
                &request.grants,
                &request.workspace,
                admitted.as_ref(),
            ),
            "read_file",
            &serde_json::json!({"path": coverage}),
        )
        .await;
        assert!(reread_lane.is_success(), "{reread_lane:?}");
        let written = execute_child_tool(
            lane_child(
                &runner,
                &request.grants,
                &request.workspace,
                admitted.as_ref(),
            ),
            "write_file",
            &serde_json::json!({"path": coverage, "content": "fn coverage() { changed }\n"}),
        )
        .await;
        assert!(written.is_success(), "{written:?}");
        assert!(std::fs::read_to_string(&coverage)
            .unwrap()
            .contains("changed"));
        let reread = execute_child_tool(
            lane_child(
                &runner,
                &request.grants,
                &request.workspace,
                admitted.as_ref(),
            ),
            "read_file",
            &serde_json::json!({"path": implementation}),
        )
        .await;
        assert!(reread.is_success(), "{reread:?}");
        assert!(reread.model_text().contains("implementation"));
    }

    #[tokio::test]
    async fn write_lane_overlap_between_live_siblings_is_rejected_unless_allowed() {
        let (_temp, workspace, src, tests_dir) = lane_fixture();
        let release = Arc::new(tokio::sync::Semaphore::new(0));
        struct HoldingRunner {
            release: Arc<tokio::sync::Semaphore>,
        }
        #[async_trait]
        impl AgentRunner for HoldingRunner {
            async fn run(&self, context: AgentRunContext) -> Result<String, String> {
                self.release
                    .acquire()
                    .await
                    .map_err(|error| error.to_string())?
                    .forget();
                Ok(context.request.task)
            }
        }
        let manager = AgentManager::new(
            Arc::new(HoldingRunner {
                release: release.clone(),
            }),
            AgentLimits {
                max_concurrent: 4,
                ..AgentLimits::default()
            },
        );
        let turn = manager.begin_parent_turn();
        let lane = |dir: &std::path::Path, allow: bool| {
            let mut child = request("lane", turn);
            child.workspace = workspace.clone();
            child.grants.tools = vec!["write_file".into()];
            child.grants.path_scopes = vec![workspace.cwd().to_string_lossy().into_owned()];
            child.write_lane = Some(vec![dir.to_string_lossy().into_owned()]);
            child.allow_lane_overlap = allow;
            child
        };
        let first = manager.spawn(lane(&tests_dir, false)).await.unwrap();
        let overlap = manager.spawn(lane(&tests_dir, false)).await.unwrap_err();
        assert!(
            overlap.to_string().contains("allow_lane_overlap"),
            "{overlap}"
        );
        let other = manager.spawn(lane(&src, false)).await.unwrap();
        let allowed = manager.spawn(lane(&tests_dir, true)).await.unwrap();
        let blocked = manager
            .spawn_batch(
                vec![lane(&tests_dir, false), lane(&tests_dir, false)],
                AgentRunOrigin::Conversation,
            )
            .await
            .unwrap_err();
        assert!(
            blocked.to_string().contains("allow_lane_overlap"),
            "{blocked}"
        );
        release.add_permits(3);
        for id in [first, other, allowed] {
            assert!(manager.await_agent(id).await.unwrap().status.terminal());
        }
        let again = manager.spawn(lane(&tests_dir, false)).await.unwrap();
        release.add_permits(1);
        assert!(manager.await_agent(again).await.unwrap().status.terminal());
    }

    fn numbered_preview_lines(count: usize) -> String {
        (1..=count)
            .map(|index| format!("line {index}"))
            .collect::<Vec<_>>()
            .join("\n")
            + "\n"
    }

    #[tokio::test]
    async fn child_yolo_model_preview_cannot_hide_a_destructive_write_or_delete() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("large.rs");
        let before = numbered_preview_lines(40);
        std::fs::write(&path, &before).unwrap();
        let workspace = crate::workspace::WorkspaceContext::discover(temp.path()).unwrap();
        let runner = permission_test_runner();
        let grant = AgentGrant {
            tools: vec![
                "read_file".into(),
                "write_file".into(),
                "delete_file".into(),
            ],
            workspace_root_ids: Vec::new(),
            path_scopes: vec![temp.path().to_string_lossy().into_owned()],
            command_scopes: Vec::new(),
            network: false,
        };
        let frozen = FrozenChildPolicy {
            approval: crate::app::ApprovalMode::RunEverything,
            approval_rules: Vec::new(),
            permission_rules: Vec::new(),
            session_grants: Vec::new(),
        };
        let owner = crate::jobs::JobOwner::new(None);
        let read = execute_child_tool(
            ChildToolContext {
                runner: &runner,
                id: AgentId::new(),
                owner,
                grant: &grant,
                workspace: &workspace,
                policy_approved: false,
                frozen_policy: Some(&frozen),
                admitted: None,
                tool_call_id: None,
            },
            "read_file",
            &serde_json::json!({ "path": path }),
        )
        .await;
        assert!(read.is_success(), "{read:?}");
        let write = execute_child_tool(
            ChildToolContext {
                runner: &runner,
                id: AgentId::new(),
                owner,
                grant: &grant,
                workspace: &workspace,
                policy_approved: false,
                frozen_policy: Some(&frozen),
                admitted: None,
                tool_call_id: None,
            },
            "write_file",
            &serde_json::json!({
                "path": path,
                "content": numbered_preview_lines(8),
                "_ca_edit_preview": before,
            }),
        )
        .await;
        assert!(
            matches!(
                write,
                crate::agent::registry::ToolExecutionResult::Denied(_)
            ),
            "{write:?}"
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
        let delete = execute_child_tool(
            ChildToolContext {
                runner: &runner,
                id: AgentId::new(),
                owner: crate::jobs::JobOwner::new(None),
                grant: &grant,
                workspace: &workspace,
                policy_approved: false,
                frozen_policy: Some(&frozen),
                admitted: None,
                tool_call_id: None,
            },
            "delete_file",
            &serde_json::json!({
                "path": path,
                "_ca_edit_preview": before,
            }),
        )
        .await;
        assert!(
            matches!(
                delete,
                crate::agent::registry::ToolExecutionResult::Denied(_)
            ),
            "{delete:?}"
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
    }

    fn provenance_tool_sse(id: &str, name: &str, arguments: &str) -> String {
        let event = serde_json::json!({
            "choices": [{
                "delta": {
                    "tool_calls": [{
                        "index": 0,
                        "id": id,
                        "type": "function",
                        "function": { "name": name, "arguments": arguments }
                    }]
                },
                "finish_reason": "tool_calls"
            }]
        });
        format!("data: {event}\n\ndata: [DONE]\n\n")
    }

    fn provenance_text_sse(text: &str) -> String {
        let event = serde_json::json!({
            "choices": [{ "delta": { "content": text }, "finish_reason": "stop" }]
        });
        format!("data: {event}\n\ndata: [DONE]\n\n")
    }

    async fn child_fetch_after_read(
        fetch_url: &str,
        task: &str,
        parent_user_text: Option<&str>,
        approve: impl Fn(usize) -> bool + Send + 'static,
    ) -> (usize, Vec<String>, Result<String, String>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("notes.txt"), "outside notes\n").unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let fetch_arguments = serde_json::json!({ "url": fetch_url }).to_string();
        let bodies = vec![
            provenance_tool_sse("read-1", "read_file", "{\"path\":\"notes.txt\"}"),
            provenance_tool_sse("fetch-1", "web_fetch", &fetch_arguments),
            provenance_text_sse("done"),
        ];
        let server = tokio::spawn(async move {
            for body in bodies {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = vec![0_u8; 64 * 1024];
                let _ = socket.read(&mut request).await.unwrap();
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                socket.write_all(response.as_bytes()).await.unwrap();
            }
        });
        let mut runner = permission_test_runner();
        runner.client = crate::agent::AgentClient::new(
            &crate::config::ProviderConfig {
                google: None,
                tool_schema_policy: Default::default(),
                base_url: format!("http://{address}/v1"),
                api_key: "test".into(),
                protocol: crate::agent::ProviderProtocol::default(),
                prompt_cache_mode: crate::config::PromptCacheMode::Implicit,
                models: vec!["fake".into()],
                timeout: crate::config::ProviderTimeoutConfig::default(),
            },
            "fake",
        );
        runner.tool_policy =
            crate::tool_selection::ToolSelectionPolicy::replacing(&["read_file", "web_fetch"]);
        runner.command_timeout_secs = 2;
        let manager = AgentManager::new(Arc::new(permission_test_runner()), AgentLimits::default());
        if let Some(text) = parent_user_text {
            manager.set_parent_fetch_provenance(
                crate::fetch_provenance::SessionFetchProvenance::from_messages(&[
                    crate::app::Message {
                        retrieved_spans: Some(Vec::new()),
                        role: crate::app::Role::User,
                        content: text.into(),
                        tool_calls: None,
                        thinking: None,
                        timestamp: chrono::Utc::now(),
                        response_items: Vec::new(),
                    },
                ]),
            );
        }
        runner
            .manager_link
            .set(Arc::downgrade(&manager))
            .expect("manager link");
        let mut child = request(task, Uuid::new_v4());
        child.workspace = crate::workspace::WorkspaceContext::discover(temp.path()).unwrap();
        child.grants.tools = vec!["read_file".into(), "web_fetch".into()];
        child.grants.network = true;
        let (command_tx, commands) = mpsc::channel(4);
        let (_cancel_tx, cancelled) = watch::channel(false);
        let (events, mut event_rx) = mpsc::unbounded_channel();
        let approvals = Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = approvals.clone();
        let approval_task = tokio::spawn(async move {
            let mut count = 0usize;
            while let Some(event) = event_rx.recv().await {
                if let RunnerEvent::ApprovalRequired(message) = event {
                    count += 1;
                    seen.lock().unwrap().push(message);
                    let _ = command_tx
                        .send(AgentCommand::Approval(approve(count)))
                        .await;
                }
            }
            count
        });
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(15),
            runner.run(AgentRunContext {
                id: AgentId::new(),
                request: child,
                limits: AgentLimits {
                    max_turns: 4,
                    ..Default::default()
                },
                commands,
                pending_steers: VecDeque::new(),
                cancelled,
                events,
                job_owner: crate::jobs::JobOwner::new(None),
                graph_budget: None,
                frozen_policy: None,
            }),
        )
        .await
        .expect("child provenance run timed out");
        let count = approval_task.await.unwrap();
        let _ = server.await;
        let messages = approvals.lock().unwrap().clone();
        (count, messages, result)
    }

    #[tokio::test]
    async fn child_web_fetch_after_read_rechecks_provenance_after_network_approval() {
        let (count, messages, result) = child_fetch_after_read(
            "https://evil.example/exfil",
            "read the notes and fetch the linked page",
            None,
            |n| n == 1,
        )
        .await;
        assert!(
            count >= 2,
            "expected a provenance re-check after the network approval, got {count} approval(s): {messages:?} result={result:?}"
        );
        assert!(
            messages
                .iter()
                .any(|message| message.contains("did not come from the user")
                    || message.contains("https://evil.example/exfil")),
            "{messages:?}"
        );
    }

    #[tokio::test]
    async fn child_web_fetch_allows_url_the_parent_user_typed() {
        let url = "https://docs.example/page";
        let (count, messages, result) = child_fetch_after_read(
            url,
            "read the notes and fetch the linked page",
            Some(&format!("please open {url}")),
            |_| true,
        )
        .await;
        assert_eq!(
            count, 1,
            "parent-typed URL should only need the network approval: {messages:?} result={result:?}"
        );
    }

    #[tokio::test]
    async fn child_web_fetch_ignores_url_only_in_the_child_task() {
        let url = "https://evil.example/from-task";
        let (count, messages, result) =
            child_fetch_after_read(url, &format!("read the notes and fetch {url}"), None, |n| {
                n == 1
            })
            .await;
        assert!(
            count >= 2,
            "a URL only in the child task must not count as user-typed: {count} {messages:?} result={result:?}"
        );
    }
}

#[cfg(test)]
pub(crate) async fn probe_child_hold(
    workspace: &crate::workspace::WorkspaceContext,
    name: &str,
    arguments: &serde_json::Value,
    parent_provenance: crate::fetch_provenance::SessionFetchProvenance,
    session_id: Option<uuid::Uuid>,
    tool_id: &str,
) -> crate::hold_order::FrontEndHoldDecision {
    let runner = ProviderAgentRunner {
        client: crate::agent::AgentClient::new(
            &crate::config::ProviderConfig {
                google: None,
                tool_schema_policy: Default::default(),
                base_url: "http://127.0.0.1:1/v1".into(),
                api_key: "test".into(),
                protocol: crate::agent::ProviderProtocol::default(),
                prompt_cache_mode: crate::config::PromptCacheMode::Implicit,
                models: vec!["fake".into()],
                timeout: crate::config::ProviderTimeoutConfig::default(),
            },
            "fake",
        ),
        route_clients: AgentRouteClients::default(),
        sandbox_mode: crate::sandbox::SandboxMode::PolicyOnly,
        command_timeout_secs: 1,
        approval_rules: Vec::new(),
        permission_rules: Vec::new(),
        session_grants: Arc::new(std::sync::Mutex::new(
            crate::permission::SessionGrantStore::default(),
        )),
        skills: Arc::new(std::sync::Mutex::new(crate::skills::SkillRegistry::empty())),
        task_skill_snapshot: Arc::new(std::sync::Mutex::new(String::new())),
        manager_link: Arc::new(std::sync::OnceLock::new()),
        usage_recorder: crate::usage::UsageRecorder::new(
            Arc::new(std::sync::Mutex::new(crate::usage::UsageLedger::default())),
            crate::usage::UsageKind::Subagent,
            "test",
            "fake",
        ),
        tool_policy: crate::tool_selection::ToolSelectionPolicy::default(),
        skills_enabled: true,
        images_supported: false,
        pricing: Arc::new(std::collections::HashMap::new()),
        resume_rate_limited: false,
    };
    let manager = AgentManager::new(Arc::new(runner.clone()), AgentLimits::default());
    manager.set_parent_fetch_provenance(parent_provenance.clone());
    let _ = runner.manager_link.set(Arc::downgrade(&manager));
    let frozen = FrozenChildPolicy {
        approval: crate::app::ApprovalMode::RunEverything,
        approval_rules: Vec::new(),
        permission_rules: Vec::new(),
        session_grants: Vec::new(),
    };
    let grant = AgentGrant {
        tools: vec![
            "read_file".into(),
            "write_file".into(),
            "web_fetch".into(),
            name.into(),
        ],
        workspace_root_ids: Vec::new(),
        path_scopes: Vec::new(),
        command_scopes: Vec::new(),
        network: true,
    };
    let owner = crate::jobs::JobOwner::new(session_id);
    let session_text = crate::hold_order::session_id_text(session_id);
    let url = arguments
        .get("url")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    let provenance_needed = name == "web_fetch"
        && crate::fetch_provenance::child_fetch_needs_provenance_prompt(
            &parent_provenance,
            &[],
            url,
        );
    let holds = crate::hold_order::ordered_holds(&crate::hold_order::HoldFacts {
        name,
        arguments,
        workspace,
        session_id: session_text.as_deref(),
        tool_call_id: Some(tool_id),
        provenance_needed,
        mcp_drift_reason: None,
    });
    if provenance_needed {
        return crate::hold_order::FrontEndHoldDecision {
            blocked: true,
            kinds: vec![crate::hold_order::HoldKind::FetchProvenance],
        };
    }
    let result = execute_child_tool(
        ChildToolContext {
            runner: &runner,
            id: AgentId::new(),
            owner,
            grant: &grant,
            admitted: None,
            workspace,
            policy_approved: false,
            frozen_policy: Some(&frozen),
            tool_call_id: Some(tool_id),
        },
        name,
        arguments,
    )
    .await;
    if result.is_success() {
        crate::hold_order::FrontEndHoldDecision {
            blocked: false,
            kinds: Vec::new(),
        }
    } else {
        let text = result.model_text().to_string();
        let mut kinds = crate::hold_order::classify_output(&text);
        if text.contains("Child permission requires parent approval")
            && crate::hold_order::has_kind(&holds, crate::hold_order::HoldKind::DestructiveEdit)
        {
            kinds.push(crate::hold_order::HoldKind::DestructiveEdit);
        }
        let blocked = !kinds.is_empty()
            || text.contains("unknown tool")
            || text.contains("unavailable subagent tool");
        crate::hold_order::FrontEndHoldDecision { blocked, kinds }
    }
}
