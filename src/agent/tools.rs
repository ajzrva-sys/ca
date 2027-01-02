use crate::agent::registry::{
    ToolContext, ToolExecutionResult, ToolHandler, ToolProfile, ToolRegistry,
};
use futures::StreamExt;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::sync::LazyLock;
use std::time::Duration;
use tokio::io::AsyncReadExt;

const READ_FILE_DEFAULT_LINES: usize = 200;
const READ_FILE_MAX_LINES: usize = 500;
const READ_FILE_AROUND_CONTEXT: usize = 20;

pub(crate) fn read_file_range_from_args(
    args: &Value,
) -> Result<(Option<usize>, Option<usize>), String> {
    let start_line = args["start_line"].as_u64().map(|value| value as usize);
    let end_line = args["end_line"].as_u64().map(|value| value as usize);
    let around_line = args["around_line"].as_u64().map(|value| value as usize);
    let context = args["context"].as_u64().map(|value| value as usize);
    if around_line.is_none() && context.is_some() {
        return Err("context requires around_line".into());
    }
    let Some(around_line) = around_line else {
        return Ok((start_line, end_line));
    };
    if start_line.is_some() || end_line.is_some() {
        return Err("around_line cannot be combined with start_line or end_line".into());
    }
    if around_line == 0 {
        return Err("around_line must be at least 1".into());
    }
    let context = context.unwrap_or(READ_FILE_AROUND_CONTEXT);
    let start = around_line.saturating_sub(context).max(1);
    let end = around_line.saturating_add(context);
    if end.saturating_sub(start).saturating_add(1) > READ_FILE_MAX_LINES {
        return Err(format!(
            "requested line span exceeds the {READ_FILE_MAX_LINES}-line maximum"
        ));
    }
    Ok((Some(start), Some(end)))
}

const READ_FILE_MAX_RESULT_BYTES: usize = 64 * 1024;
const READ_FILE_LINE_EDGE_BYTES: usize = 4 * 1024;
const PDF_MAX_FILE_BYTES: u64 = 32 * 1024 * 1024;
const PDF_MAX_PAGES: usize = 10_000;
const PDF_MAX_RANGE: usize = 20;
const PDF_TEXT_CAP_BYTES: usize = 56 * 1024;
const PDF_MAX_RESULT_BYTES: usize = 64 * 1024;
const WEB_FETCH_MAX_DECODED_BYTES: usize = 1024 * 1024;
const WEB_FETCH_MAX_RESULT_BYTES: usize = 4 * 1024;
pub const MAX_NATIVE_READ_CONCURRENCY: usize = 4;

/// Arguments must already have passed the caller's authority and workspace preparation.
#[derive(Clone)]
pub struct PreparedNativeRead {
    pub id: String,
    pub name: String,
    pub args: Value,
}

tokio::task_local! {
    static LOCK_CALL: crate::path_lock::WaiterId;
}

pub async fn with_lock_call<F>(waiter: crate::path_lock::WaiterId, operation: F) -> F::Output
where
    F: std::future::Future,
{
    LOCK_CALL.scope(waiter, operation).await
}

fn current_lock_call(name: &str) -> crate::path_lock::WaiterId {
    LOCK_CALL
        .try_with(Clone::clone)
        .unwrap_or_else(|_| crate::path_lock::WaiterId {
            call_id: None,
            label: Some(name.to_string()),
        })
}

/// Execute one admitted contiguous native run, preserving provider result order.
/// The caller retains routing, hook, and approval barriers; this function never dispatches
/// an ineligible call or runs more than four calls.
pub async fn execute_native_read_run(
    calls: &[PreparedNativeRead],
    context: &ToolContext,
) -> Vec<ToolExecutionResult> {
    let registry = ToolRegistry::builtins();
    if calls.len() > MAX_NATIVE_READ_CONCURRENCY
        || calls
            .iter()
            .any(|call| !registry.supports_native_read(&call.name, context.profile))
    {
        return calls
            .iter()
            .map(|_| {
                ToolExecutionResult::Failure(
                    "Error: native read run contains an ineligible call or exceeds four calls"
                        .into(),
                )
            })
            .collect();
    }
    let restored_calls;
    let calls =
        if crate::outbound_redaction::enabled() || crate::provider_filter::rewrites_outbound() {
            let mut next = Vec::with_capacity(calls.len());
            for call in calls {
                match crate::outbound_redaction::restore_tool_arguments(&call.name, &call.args) {
                    Ok(Some(args)) => next.push(PreparedNativeRead {
                        id: call.id.clone(),
                        name: call.name.clone(),
                        args,
                    }),
                    Ok(None) => next.push(call.clone()),
                    Err(error) => {
                        return calls
                            .iter()
                            .map(|_| ToolExecutionResult::Failure(error.clone()))
                            .collect();
                    }
                }
            }
            restored_calls = next;
            restored_calls.as_slice()
        } else {
            calls
        };
    let keyed = calls
        .iter()
        .map(|call| {
            call.args["path"].as_str().map(|path| {
                (
                    lock_key(std::path::Path::new(path)),
                    crate::path_lock::WaiterId {
                        call_id: (!call.id.is_empty()).then(|| call.id.clone()),
                        label: Some(call.name.clone()),
                    },
                )
            })
        })
        .collect::<Vec<_>>();
    let admitted = tokio::task::spawn_blocking(move || {
        let mut paths = Vec::new();
        let mut waits = Vec::new();
        for (path, waiter) in keyed.into_iter().flatten() {
            waits.extend(crate::path_lock::admit_batch_as(
                &[(path.as_str(), crate::path_lock::Access::Read)],
                waiter,
            ));
            paths.push(path);
        }
        (paths, waits)
    })
    .await;
    let (paths, waits) = match admitted {
        Ok(admitted) => admitted,
        Err(_) => {
            return calls
                .iter()
                .map(|_| {
                    ToolExecutionResult::Failure("Error: native read lock wait stopped".into())
                })
                .collect();
        }
    };
    let _holds = NativeReadHolds(&paths);
    let results = futures::future::join_all(calls.iter().map(|call| async {
        let budget = Duration::from_secs(context.timeout_secs.clamp(1, 30));
        let budget = if call.name == "search_files" || call.name == "glob" {
            budget + Duration::from_secs(1)
        } else {
            budget
        };
        match tokio::time::timeout(
            budget,
            execute_tool_with_context(&call.name, &call.args, context),
        )
        .await
        {
            Ok(result) => result,
            Err(_) if call.name == "search_files" || call.name == "glob" => {
                ToolExecutionResult::Success(partial_query_without_walk(
                    "timeout",
                    std::path::Path::new(call.args["path"].as_str().unwrap_or(".")),
                ))
            }
            Err(_) => ToolExecutionResult::Failure("Error: native read timed out".into()),
        }
    }))
    .await;
    let mut waits = waits.into_iter();
    results
        .into_iter()
        .zip(calls.iter())
        .map(|(result, call)| {
            if call.args["path"].as_str().is_some() {
                let wait = waits.next().into_iter().collect::<Vec<_>>();
                append_lock_wait_notes(result, &wait, &context.cwd)
            } else {
                result
            }
        })
        .collect()
}

fn append_lock_wait_notes(
    result: ToolExecutionResult,
    waits: &[crate::path_lock::PathWait],
    cwd: &std::path::Path,
) -> ToolExecutionResult {
    let cwd = cwd.to_string_lossy();
    let notes = waits
        .iter()
        .filter_map(|wait| crate::path_lock::wait_result_note(wait, &cwd))
        .collect::<Vec<_>>();
    if notes.is_empty() {
        return result;
    }
    let extra = format!("\n{}", notes.join("\n"));
    match result {
        ToolExecutionResult::Success(text) => {
            ToolExecutionResult::Success(format!("{text}{extra}"))
        }
        ToolExecutionResult::SourceSuccess { text, source } => ToolExecutionResult::SourceSuccess {
            text: format!("{text}{extra}"),
            source,
        },
        ToolExecutionResult::SuccessMutation { marker, mutation } => {
            ToolExecutionResult::SuccessMutation {
                marker: format!("{marker}{extra}"),
                mutation,
            }
        }
        ToolExecutionResult::Failure(text) => {
            ToolExecutionResult::Failure(format!("{text}{extra}"))
        }
        other => other,
    }
}

fn lock_key(path: &std::path::Path) -> String {
    let resolved = match crate::path_lookup::canonicalize_until(
        path,
        crate::path_lookup::CANONICALIZE_LIMIT,
        |path| std::fs::canonicalize(path),
    ) {
        crate::path_lookup::Canon::Found(found) => found,
        crate::path_lookup::Canon::Missing | crate::path_lookup::Canon::TimedOut => {
            path.to_path_buf()
        }
    };
    resolved.to_string_lossy().into_owned()
}

async fn locate_tool_path(path: &str, cwd: &str) -> crate::path_lookup::Located {
    let path = std::path::PathBuf::from(path);
    let cwd = std::path::PathBuf::from(cwd);
    let fallback = path.clone();
    match tokio::task::spawn_blocking(move || crate::path_lookup::locate(&path, &cwd)).await {
        Ok(located) => located,
        Err(_) => crate::path_lookup::Located {
            path: fallback,
            note: None,
            missing_hint: None,
        },
    }
}

fn append_lookup_note(text: &mut String, note: Option<String>) {
    let Some(note) = note else {
        return;
    };
    if !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(&note);
    text.push('\n');
}

struct WritePathLocks(Vec<String>);

impl Drop for WritePathLocks {
    fn drop(&mut self) {
        for path in &self.0 {
            crate::path_lock::release_held(path, crate::path_lock::Access::Write);
        }
    }
}

struct NativeReadHolds<'a>(&'a [String]);

impl Drop for NativeReadHolds<'_> {
    fn drop(&mut self) {
        for path in self.0 {
            crate::path_lock::release_held(path, crate::path_lock::Access::Read);
        }
    }
}

const READ_TODOS_MAX_MATCHES: usize = 50;
const READ_TODOS_MAX_FILES: usize = 400;
const READ_TODOS_MAX_FILE_BYTES: u64 = 256 * 1024;
const READ_TODOS_SKIP_DIRS: &[&str] = &[
    ".git",
    "target",
    "node_modules",
    "dist",
    "build",
    "__pycache__",
    ".venv",
    "venv",
    ".cache",
    ".next",
    ".nuxt",
];

static TODO_RE: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"(?i)(TODO|FIXME|HACK|NOTE|XXX|BUG|OPTIMIZE)").unwrap());

/// OpenAI-compatible schemas selected by the main tool profile.
pub fn default_tool_defs() -> Vec<crate::agent::client::ToolDef> {
    crate::tool_selection::resolve_tools(
        crate::agent::registry::ToolRegistry::builtins(),
        crate::agent::registry::ToolProfile::Main,
        &crate::tool_selection::ToolSelectionPolicy::default(),
        &crate::tool_selection::ToolSelectionConstraints::default(),
    )
    .expect("built-in default tool selection must remain valid")
    .into_definitions()
}

fn resolve_subagent_route(
    config: &crate::config::CaConfig,
    requested_model: Option<&str>,
) -> (String, crate::config::ProviderConfig, String) {
    if let Some(model) = requested_model {
        if let Some(provider) = config.providers.get(model) {
            return (
                model.to_string(),
                provider.clone(),
                provider
                    .models
                    .first()
                    .cloned()
                    .unwrap_or_else(|| model.to_string()),
            );
        }
        let (provider_id, provider) = config
            .providers
            .iter()
            .next()
            .map(|(id, provider)| (id.clone(), provider.clone()))
            .unwrap_or_else(|| {
                (
                    "ollama".into(),
                    crate::config::ProviderConfig {
                        google: None,
                        tool_schema_policy: Default::default(),
                        base_url: "http://127.0.0.1:11434/v1".into(),
                        api_key: "ollama".into(),
                        protocol: crate::agent::ProviderProtocol::default(),
                        prompt_cache_mode: crate::config::PromptCacheMode::Implicit,
                        models: vec![model.to_string()],
                        timeout: crate::config::ProviderTimeoutConfig::default(),
                    },
                )
            });
        return (provider_id, provider, model.to_string());
    }

    let provider_id = config.defaults.provider.clone();
    let provider = config
        .providers
        .get(&provider_id)
        .cloned()
        .unwrap_or_else(|| crate::config::ProviderConfig {
            google: None,
            tool_schema_policy: Default::default(),
            base_url: "http://127.0.0.1:11434/v1".into(),
            api_key: "ollama".into(),
            protocol: crate::agent::ProviderProtocol::default(),
            prompt_cache_mode: crate::config::PromptCacheMode::Implicit,
            models: vec!["auto".into()],
            timeout: crate::config::ProviderTimeoutConfig::default(),
        });
    let model = provider
        .models
        .first()
        .cloned()
        .unwrap_or_else(|| "auto".into());
    (provider_id, provider, model)
}

/// Validate and execute a tool call through the central registry.
pub async fn execute_tool(
    name: &str,
    args: &Value,
    cwd: &str,
    timeout_secs: u64,
) -> ToolExecutionResult {
    let workspace = match crate::workspace::WorkspaceContext::discover(cwd) {
        Ok(workspace) => workspace,
        Err(error) => return ToolExecutionResult::Failure(error.to_string()),
    };
    execute_tool_in_workspace(name, args, &workspace, timeout_secs).await
}

pub async fn execute_tool_in_workspace(
    name: &str,
    args: &Value,
    workspace: &crate::workspace::WorkspaceContext,
    timeout_secs: u64,
) -> ToolExecutionResult {
    execute_tool_in_workspace_policy(
        name,
        args,
        workspace,
        timeout_secs,
        crate::sandbox::SandboxMode::Required,
        false,
    )
    .await
}

pub async fn execute_tool_in_workspace_policy(
    name: &str,
    args: &Value,
    workspace: &crate::workspace::WorkspaceContext,
    timeout_secs: u64,
    sandbox_mode: crate::sandbox::SandboxMode,
    network_allowed: bool,
) -> ToolExecutionResult {
    execute_tool_in_workspace_policy_owned(
        name,
        args,
        workspace,
        timeout_secs,
        sandbox_mode,
        network_allowed,
        crate::jobs::JobOwner::process(),
    )
    .await
}

#[allow(dead_code)] // ownerless compatibility entry point
pub async fn execute_prepared_tool_in_workspace_policy_with_skills(
    name: &str,
    prepared_args: &Value,
    workspace: &crate::workspace::WorkspaceContext,
    timeout_secs: u64,
    sandbox_mode: crate::sandbox::SandboxMode,
    network_allowed: bool,
    skills: &std::sync::Arc<std::sync::Mutex<crate::skills::SkillRegistry>>,
) -> ToolExecutionResult {
    execute_prepared_tool_in_workspace_policy_owned_with_skills(
        name,
        prepared_args,
        workspace,
        timeout_secs,
        sandbox_mode,
        network_allowed,
        crate::jobs::JobOwner::process(),
        skills,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn execute_tool_in_workspace_policy_owned(
    name: &str,
    args: &Value,
    workspace: &crate::workspace::WorkspaceContext,
    timeout_secs: u64,
    sandbox_mode: crate::sandbox::SandboxMode,
    network_allowed: bool,
    job_owner: crate::jobs::JobOwner,
) -> ToolExecutionResult {
    let prepared = match crate::workspace::prepare_tool_invocation(
        workspace,
        name,
        args,
        crate::agent::registry::ToolOrigin::BuiltIn,
    ) {
        Ok(prepared) => prepared,
        Err(error) => return ToolExecutionResult::Failure(error.to_string()),
    };
    let path_note = prepared.path_note.clone();
    let result = execute_prepared_tool_in_workspace_policy_owned(
        name,
        &prepared.arguments,
        workspace,
        timeout_secs,
        sandbox_mode,
        network_allowed,
        job_owner,
    )
    .await;
    result.append_path_note(path_note)
}

#[allow(clippy::too_many_arguments)]
pub async fn execute_prepared_tool_in_workspace_policy_owned(
    name: &str,
    prepared_args: &Value,
    workspace: &crate::workspace::WorkspaceContext,
    timeout_secs: u64,
    sandbox_mode: crate::sandbox::SandboxMode,
    network_allowed: bool,
    job_owner: crate::jobs::JobOwner,
) -> ToolExecutionResult {
    execute_prepared_tool_in_workspace_policy_owned_with_job_policy(
        name,
        prepared_args,
        workspace,
        timeout_secs,
        sandbox_mode,
        network_allowed,
        job_owner,
        crate::jobs::JobExecutionPolicy::default(),
    )
    .await
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn execute_prepared_tool_in_workspace_policy_owned_for_test(
    name: &str,
    prepared_args: &Value,
    workspace: &crate::workspace::WorkspaceContext,
    timeout_secs: u64,
    sandbox_mode: crate::sandbox::SandboxMode,
    network_allowed: bool,
    job_owner: crate::jobs::JobOwner,
) -> ToolExecutionResult {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("test runtime")
        .block_on(execute_prepared_tool_in_workspace_policy_owned(
            name,
            prepared_args,
            workspace,
            timeout_secs,
            sandbox_mode,
            network_allowed,
            job_owner,
        ))
}

#[allow(clippy::too_many_arguments)]
pub async fn execute_prepared_tool_in_workspace_policy_owned_with_job_policy(
    name: &str,
    prepared_args: &Value,
    workspace: &crate::workspace::WorkspaceContext,
    timeout_secs: u64,
    sandbox_mode: crate::sandbox::SandboxMode,
    network_allowed: bool,
    job_owner: crate::jobs::JobOwner,
    job_execution_policy: crate::jobs::JobExecutionPolicy,
) -> ToolExecutionResult {
    let context = ToolContext {
        recovery: crate::owned_tools::current_recovery(),
        cwd: workspace.cwd().to_path_buf(),
        timeout_secs,
        profile: ToolProfile::Main,
        workspace_roots: workspace.execution_roots(),
        sandbox_mode,
        network_allowed,
        job_owner,
        job_execution_policy,
    };
    let waiter = current_lock_call(name);
    with_lock_call(
        waiter,
        pin_execute_tool_with_context(name, prepared_args, &context),
    )
    .await
}

#[inline(never)]
fn pin_execute_tool_with_context<'a>(
    name: &'a str,
    args: &'a Value,
    context: &'a ToolContext,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = ToolExecutionResult> + Send + 'a>> {
    Box::pin(execute_tool_with_context(name, args, context))
}

#[allow(clippy::too_many_arguments)]
pub async fn execute_prepared_tool_in_workspace_policy_owned_with_skills(
    name: &str,
    prepared_args: &Value,
    workspace: &crate::workspace::WorkspaceContext,
    timeout_secs: u64,
    sandbox_mode: crate::sandbox::SandboxMode,
    network_allowed: bool,
    job_owner: crate::jobs::JobOwner,
    skills: &std::sync::Arc<std::sync::Mutex<crate::skills::SkillRegistry>>,
) -> ToolExecutionResult {
    execute_prepared_tool_in_workspace_policy_owned_with_skills_and_policy(
        name,
        prepared_args,
        workspace,
        timeout_secs,
        sandbox_mode,
        network_allowed,
        job_owner,
        skills,
        crate::jobs::JobExecutionPolicy::default(),
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn execute_prepared_tool_in_workspace_policy_owned_with_skills_and_policy(
    name: &str,
    prepared_args: &Value,
    workspace: &crate::workspace::WorkspaceContext,
    timeout_secs: u64,
    sandbox_mode: crate::sandbox::SandboxMode,
    network_allowed: bool,
    job_owner: crate::jobs::JobOwner,
    skills: &std::sync::Arc<std::sync::Mutex<crate::skills::SkillRegistry>>,
    job_execution_policy: crate::jobs::JobExecutionPolicy,
) -> ToolExecutionResult {
    if name == "execute_code" {
        let script = prepared_args["script"].as_str().unwrap_or("");
        return crate::execute_code::run(
            script,
            workspace,
            timeout_secs,
            sandbox_mode,
            network_allowed,
            job_owner,
            skills,
        )
        .await;
    }
    execute_prepared_inner(
        name,
        prepared_args,
        workspace,
        timeout_secs,
        sandbox_mode,
        network_allowed,
        job_owner,
        skills,
        job_execution_policy,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn execute_from_script(
    name: &str,
    prepared_args: &Value,
    workspace: &crate::workspace::WorkspaceContext,
    timeout_secs: u64,
    sandbox_mode: crate::sandbox::SandboxMode,
    network_allowed: bool,
    job_owner: crate::jobs::JobOwner,
    skills: &std::sync::Arc<std::sync::Mutex<crate::skills::SkillRegistry>>,
) -> ToolExecutionResult {
    if name == "execute_code" {
        return ToolExecutionResult::Failure("execute_code cannot call execute_code".into());
    }
    execute_prepared_inner(
        name,
        prepared_args,
        workspace,
        timeout_secs,
        sandbox_mode,
        network_allowed,
        job_owner,
        skills,
        crate::jobs::JobExecutionPolicy::default(),
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn execute_prepared_inner(
    name: &str,
    prepared_args: &Value,
    workspace: &crate::workspace::WorkspaceContext,
    timeout_secs: u64,
    sandbox_mode: crate::sandbox::SandboxMode,
    network_allowed: bool,
    job_owner: crate::jobs::JobOwner,
    skills: &std::sync::Arc<std::sync::Mutex<crate::skills::SkillRegistry>>,
    job_execution_policy: crate::jobs::JobExecutionPolicy,
) -> ToolExecutionResult {
    if let Some(privacy) = crate::privacy::for_owner(job_owner) {
        if let Err(error) = privacy.check_filename_tool(name) {
            return ToolExecutionResult::Failure(error);
        }
    }
    if name == "skill_search" {
        let registry = ToolRegistry::builtins();
        if let Err(error) = registry.validate(name, prepared_args) {
            return ToolExecutionResult::Failure(error.to_string());
        }
        let request = match serde_json::from_value::<crate::skills::SkillSearchRequest>(
            prepared_args.clone(),
        ) {
            Ok(request) => request,
            Err(error) => return ToolExecutionResult::Failure(error.to_string()),
        };
        let skills = std::sync::Arc::clone(skills);
        return match tokio::task::spawn_blocking(move || {
            let mut skills = skills.lock().unwrap_or_else(|poison| poison.into_inner());
            skills.refresh_for_search();
            skills.search_for_model(request)
        })
        .await
        {
            Ok(Ok(output)) => ToolExecutionResult::Success(output),
            Ok(Err(error)) => ToolExecutionResult::Failure(error.to_string()),
            Err(error) => ToolExecutionResult::Failure(format!("Skill search failed: {error}")),
        };
    }
    if name == "memory_search" {
        let registry = ToolRegistry::builtins();
        if let Err(error) = registry.validate(name, prepared_args) {
            return ToolExecutionResult::Failure(error.to_string());
        }
        let request = match serde_json::from_value::<crate::memory::MemorySearchRequest>(
            prepared_args.clone(),
        ) {
            Ok(request) => request,
            Err(error) => return ToolExecutionResult::Failure(error.to_string()),
        };
        let project = workspace
            .primary()
            .map(|root| root.path.as_path())
            .unwrap_or_else(|| workspace.cwd());
        return match crate::memory::execute_search_process(request, project).await {
            Ok(output) => ToolExecutionResult::Success(output),
            Err(error) => ToolExecutionResult::Failure(error),
        };
    }
    if name == "session_search" {
        let registry = ToolRegistry::builtins();
        if let Err(error) = registry.validate(name, prepared_args) {
            return ToolExecutionResult::Failure(error.to_string());
        }
        return match crate::session_recall::execute_process_json(
            prepared_args.clone(),
            workspace.cwd(),
        )
        .await
        {
            Ok(output) => ToolExecutionResult::Success(output),
            Err(error) => ToolExecutionResult::Failure(error),
        };
    }
    if name == "skill_manage" {
        let registry = ToolRegistry::builtins();
        if let Err(error) = registry.validate(name, prepared_args) {
            return ToolExecutionResult::Failure(error.to_string());
        }
        let request = match serde_json::from_value::<crate::skills::SkillManageRequest>(
            prepared_args.clone(),
        ) {
            Ok(request) => request,
            Err(error) => {
                return ToolExecutionResult::Failure(format!(
                    "Invalid skill_manage arguments: {error}"
                ))
            }
        };
        let mut skills = skills.lock().unwrap_or_else(|poison| poison.into_inner());
        return match skills.skill_manage(request) {
            Ok(receipt) => match serde_json::to_string_pretty(&receipt) {
                Ok(receipt) => ToolExecutionResult::Success(receipt),
                Err(error) => ToolExecutionResult::Failure(error.to_string()),
            },
            Err(error) => ToolExecutionResult::Failure(error.to_string()),
        };
    }
    if name == "skill_view" {
        let registry = ToolRegistry::builtins();
        if let Err(error) = registry.validate(name, prepared_args) {
            return ToolExecutionResult::Failure(error.to_string());
        }
        let Some(instance_id) = prepared_args.get("instance_id").and_then(Value::as_str) else {
            return ToolExecutionResult::Failure("Invalid skill_view arguments".into());
        };
        let Some(relative_path) = prepared_args.get("relative_path").and_then(Value::as_str) else {
            return ToolExecutionResult::Failure("Invalid skill_view arguments".into());
        };
        let mut skills = skills.lock().unwrap_or_else(|poison| poison.into_inner());
        skills.ensure_discovered();
        return match skills.skill_view(instance_id, relative_path) {
            Ok(content) => ToolExecutionResult::Success(content),
            Err(error) => ToolExecutionResult::Failure(error.to_string()),
        };
    }
    if name == "activate_skill" {
        let registry = ToolRegistry::builtins();
        if let Err(error) = registry.validate(name, prepared_args) {
            return ToolExecutionResult::Failure(error.to_string());
        }
        let Some(id) = prepared_args.get("id").and_then(Value::as_str) else {
            return ToolExecutionResult::Failure("Invalid activate_skill arguments".into());
        };
        let id = crate::privacy::for_owner(job_owner).map_or_else(
            || crate::skills::canonical_skill_selector(id),
            |privacy| privacy.skill_selector(id),
        );
        let mut skills = skills.lock().unwrap_or_else(|poison| poison.into_inner());
        return match skills.activate_exact(&id) {
            Ok(()) => ToolExecutionResult::Success(format!("Activated skill: {id}")),
            Err(error) => ToolExecutionResult::Failure(error.to_string()),
        };
    }
    execute_prepared_tool_in_workspace_policy_owned_with_job_policy(
        name,
        prepared_args,
        workspace,
        timeout_secs,
        sandbox_mode,
        network_allowed,
        job_owner,
        job_execution_policy,
    )
    .await
}

#[inline(never)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn pin_execute_prepared_tool_in_workspace_policy_owned_with_skills<'a>(
    name: &'a str,
    prepared_args: &'a Value,
    workspace: &'a crate::workspace::WorkspaceContext,
    timeout_secs: u64,
    sandbox_mode: crate::sandbox::SandboxMode,
    network_allowed: bool,
    job_owner: crate::jobs::JobOwner,
    skills: &'a std::sync::Arc<std::sync::Mutex<crate::skills::SkillRegistry>>,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = ToolExecutionResult> + Send + 'a>> {
    Box::pin(execute_prepared_tool_in_workspace_policy_owned_with_skills(
        name,
        prepared_args,
        workspace,
        timeout_secs,
        sandbox_mode,
        network_allowed,
        job_owner,
        skills,
    ))
}

#[inline(never)]
fn pin_execute_tool_with_context_inner<'a>(
    name: &'a str,
    args: &'a Value,
    context: &'a ToolContext,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = ToolExecutionResult> + Send + 'a>> {
    Box::pin(execute_tool_with_context_inner(name, args, context))
}

pub async fn execute_tool_with_context(
    name: &str,
    args: &Value,
    context: &ToolContext,
) -> ToolExecutionResult {
    let restored_args;
    let args = match crate::outbound_redaction::restore_tool_arguments(name, args) {
        Ok(Some(value)) => {
            restored_args = value;
            &restored_args
        }
        Ok(None) => args,
        Err(error) => return ToolExecutionResult::Failure(error),
    };
    let result = pin_execute_tool_with_context_inner(name, args, context).await;
    if let Ok(workspace) =
        crate::workspace::WorkspaceContext::from_roots(&context.cwd, &context.workspace_roots)
    {
        let mut native_args = args.clone();
        if let Some(privacy) = crate::privacy::for_owner(context.job_owner) {
            if let Some(path) = native_args["path"].as_str().filter(|_path| false) {
                if let Ok(path) = privacy.resolve_filename_path(path, false) {
                    native_args["path"] = Value::String(path.to_string_lossy().into_owned());
                }
            }
        }
        let privacy = crate::privacy::for_owner(context.job_owner);
        let _ = crate::context_observation::capture_native_execution_scoped(
            name,
            &native_args,
            result.model_text(),
            result.is_success(),
            &workspace,
            result
                .command_observation()
                .filter(|observation| observation.protected_sources)
                .map(|observation| observation.cwd.as_str()),
            privacy.as_deref(),
        );
    }
    attach_live_notices(name, args, &context.cwd, context.job_owner, result)
}

fn reencode_view_image(bytes: Vec<u8>) -> Vec<u8> {
    if bytes.len() <= 32 * 1024 {
        return bytes;
    }
    let Ok(image) = image::load_from_memory(&bytes) else {
        return bytes;
    };
    let rgba = image.to_rgba8();
    crate::image_reencode::reencode_rgba(
        rgba.as_raw(),
        rgba.width(),
        rgba.height(),
        64 * 1024,
        2_048,
    )
    .map(|encoded| encoded.bytes)
    .unwrap_or(bytes)
}

fn job_handle_receipt(text: &str) -> bool {
    let first = text.lines().next().unwrap_or(text);
    first
        .strip_prefix("Started background job ")
        .or_else(|| first.strip_prefix("Moved running command to job "))
        .is_some_and(|id| id.parse::<crate::jobs::JobId>().is_ok())
}

fn attach_live_notices(
    name: &str,
    args: &Value,
    cwd: &std::path::Path,
    owner: crate::jobs::JobOwner,
    result: ToolExecutionResult,
) -> ToolExecutionResult {
    if !result.is_success() {
        return result;
    }
    // The background-job receipt is the job id. A finished-job reminder stays
    // pending for the next result so the id remains parseable.
    if job_handle_receipt(result.model_text()) {
        return result;
    }
    let mut extra = String::new();
    if let Some(path) = args
        .get("path")
        .or_else(|| args.get("file_path"))
        .and_then(Value::as_str)
    {
        let candidate = std::path::Path::new(path);
        let resolved = if candidate.is_absolute() {
            candidate.to_path_buf()
        } else {
            cwd.join(candidate)
        };
        if let Some(note) = crate::skill_proximity::remind_for_tool(cwd, name, &resolved) {
            extra.push('\n');
            extra.push_str(&note);
        }
        if let Some(note) = crate::instruction_proximity::remind_for_tool(name, &resolved) {
            extra.push('\n');
            extra.push_str(&note);
        }
        if matches!(name, "read_file" | "read" | "list_dir") {
            if let Some(note) = crate::rules::glob_reminder_for_read(cwd, &resolved) {
                extra.push('\n');
                extra.push_str(&note);
            }
        }
    }
    if let Some(note) = crate::background_reminder::take_reminder_for(owner) {
        extra.push('\n');
        extra.push_str(&note);
    }
    if extra.is_empty() {
        return result;
    }
    match result {
        ToolExecutionResult::Success(text) => {
            ToolExecutionResult::Success(format!("{text}{extra}"))
        }
        ToolExecutionResult::SourceSuccess { text, source } => ToolExecutionResult::SourceSuccess {
            text: format!("{text}{extra}"),
            source,
        },
        ToolExecutionResult::SuccessMutation { marker, mutation } => {
            ToolExecutionResult::SuccessMutation {
                marker: format!("{marker}{extra}"),
                mutation,
            }
        }
        other => other,
    }
}

async fn execute_tool_with_context_inner(
    name: &str,
    args: &Value,
    context: &ToolContext,
) -> ToolExecutionResult {
    let mut private_context;
    let context = if let Some(privacy) =
        crate::privacy::for_owner(context.job_owner).filter(|privacy| privacy.filenames_enabled())
    {
        private_context = context.clone();
        private_context
            .workspace_roots
            .extend(privacy.command_artifact_roots());
        &private_context
    } else {
        context
    };
    if let Some(privacy) = crate::privacy::for_owner(context.job_owner) {
        if let Err(error) = privacy.check_filename_tool(name) {
            return ToolExecutionResult::Failure(error);
        }
    }
    let private_args;
    let args = if let Some(privacy) =
        crate::privacy::for_owner(context.job_owner).filter(|privacy| {
            privacy.filenames_enabled()
                && crate::privacy::tool_contract::needs_preparation(name, args)
        }) {
        let name_owned = name.to_owned();
        let args_owned = args.clone();
        let context = context.clone();
        let prepared = tokio::task::spawn_blocking(move || {
            let workspace = crate::workspace::WorkspaceContext::from_roots(
                &context.cwd,
                &context.workspace_roots,
            )
            .map_err(|error| error.to_string())?;
            privacy.authorize_tool_roots(&workspace)?;
            let args = privacy.prepare_edit_ticket(&name_owned, &args_owned)?;
            crate::workspace::prepare_tool_invocation(
                &workspace,
                &name_owned,
                &args,
                crate::agent::registry::ToolOrigin::BuiltIn,
            )
            .map(|prepared| prepared.arguments)
            .map_err(|error| error.to_string())
        })
        .await;
        private_args = match prepared {
            Ok(Ok(args)) => args,
            Ok(Err(error)) => return ToolExecutionResult::Failure(error),
            Err(_) => {
                return ToolExecutionResult::Failure(
                    "Native privacy preparation worker stopped".into(),
                )
            }
        };
        &private_args
    } else {
        args
    };
    let registry = ToolRegistry::builtins();
    let Some(spec) = registry.get(name) else {
        return ToolExecutionResult::Failure(format!("Unknown tool: {name}"));
    };
    if !spec.profiles.contains(&context.profile) {
        return ToolExecutionResult::Failure(format!(
            "Tool {name} is unavailable in the {:?} profile",
            context.profile
        ));
    }
    if let Err(error) = registry.validate(name, &crate::formatting::plain_arguments(args)) {
        return ToolExecutionResult::Failure(error.to_string());
    }
    if spec.handler == ToolHandler::Infer {
        return Box::pin(crate::inference::execute_owned_tool(
            context.job_owner,
            args,
        ))
        .await;
    }
    if spec.handler == ToolHandler::ReadFile {
        if let Some(binding) = crate::privacy::tasks::remote_binding() {
            let args = args.clone();
            return match tokio::task::spawn_blocking(move || {
                crate::privacy::tasks::rpc(&binding, "read_file", args)
            })
            .await
            {
                Ok(Ok(v)) => ToolExecutionResult::SourceSuccess {
                    text: v["text"].as_str().unwrap_or_default().into(),
                    source: v["source"].as_str().unwrap_or_default().into(),
                },
                _ => {
                    ToolExecutionResult::Failure("Error: shared private source read failed".into())
                }
            };
        }
        if let Some(privacy) =
            crate::privacy::for_owner(context.job_owner).filter(|privacy| !privacy.filename_only())
        {
            let path = args["path"].as_str().unwrap_or("");
            let resolved = resolve_path(path, &context.cwd.to_string_lossy());
            let (start_line, end_line) = match read_file_range_from_args(args) {
                Ok(range) => range,
                Err(error) => return ToolExecutionResult::Failure(error),
            };
            return match read_private_file_range(
                privacy,
                &resolved,
                path,
                start_line,
                end_line,
                args["include_line_hashes"].as_bool().unwrap_or(false),
            )
            .await
            {
                Ok((text, source)) => ToolExecutionResult::SourceSuccess { text, source },
                Err(error) => ToolExecutionResult::Failure(error),
            };
        }
    }
    if matches!(
        spec.handler,
        ToolHandler::RunCommand | ToolHandler::AwaitJob
    ) {
        return execute_job_tool(spec.handler, args, context).await;
    }
    if matches!(spec.handler, ToolHandler::ReadLints) {
        let lint_cwd = args["path"].as_str().map_or_else(
            || context.cwd.to_string_lossy().into_owned(),
            |path| resolve_path(path, &context.cwd.to_string_lossy()),
        );
        let lint_args = serde_json::json!({
            "command": "cargo check --message-format=short",
            "cwd": lint_cwd,
            "background": false,
            "network": false,
        });
        return execute_job_tool(ToolHandler::RunCommand, &lint_args, context).await;
    }
    if spec.handler == ToolHandler::UpdateTodos {
        if let Some(privacy) =
            crate::privacy::for_owner(context.job_owner).filter(|privacy| privacy.enabled())
        {
            let args = args.clone();
            let prepared = tokio::task::spawn_blocking(move || {
                let path = args["path"].as_str().ok_or("TODO edit has no path")?;
                let source =
                    std::fs::read_to_string(path).map_err(|_| "TODO source cannot be read")?;
                let mut lines = source.lines().map(str::to_owned).collect::<Vec<_>>();
                let line = args["line_number"].as_u64().unwrap_or(0) as usize;
                match args["action"].as_str().unwrap_or_default() {
                    "complete"
                        if line > 0
                            && line <= lines.len()
                            && TODO_RE.is_match(&lines[line - 1]) =>
                    {
                        lines[line - 1] = TODO_RE.replace(&lines[line - 1], "DONE").into_owned();
                    }
                    "add" => {
                        let text =
                            format!("// TODO: {}", args["text"].as_str().unwrap_or_default());
                        if line > 0 && line <= lines.len() {
                            lines.insert(line - 1, text);
                        } else {
                            lines.push(text);
                        }
                    }
                    _ => return Err("Invalid TODO action or line".to_string()),
                }
                let reference = privacy.project_filename_path(std::path::Path::new(path))?;
                privacy.prepare_edit_ticket(
                    "write_file",
                    &serde_json::json!({"path":reference,"content":lines.join("\n")}),
                )
            })
            .await;
            return match prepared {
                Ok(Ok(args)) => execute_file_mutation(ToolHandler::WriteFile, &args, context).await,
                Ok(Err(error)) => ToolExecutionResult::Failure(error),
                Err(_) => {
                    ToolExecutionResult::Failure("TODO privacy preparation worker stopped".into())
                }
            };
        }
    }
    if matches!(spec.handler, ToolHandler::ViewImage) {
        return execute_view_image(args, context).await;
    }
    if matches!(spec.handler, ToolHandler::Browser) {
        return crate::browser::BrowserManager::process()
            .execute(args, context)
            .await;
    }
    if matches!(spec.handler, ToolHandler::BrowserExec) {
        let Some(code) = args.get("code").and_then(serde_json::Value::as_str) else {
            return ToolExecutionResult::Failure("browser_exec requires code".into());
        };
        return crate::browser_exec::run_script(
            crate::browser::BrowserManager::process(),
            code,
            args.get("session").and_then(serde_json::Value::as_str),
            context,
        )
        .await;
    }
    if matches!(spec.handler, ToolHandler::BrowserVault) {
        return crate::browser_vault::execute(args, context).await;
    }
    if matches!(spec.handler, ToolHandler::ProposeMemory) {
        let scope = match args["scope"].as_str().unwrap_or_default() {
            "user" => crate::memory::MemoryScope::User,
            "workspace" => crate::memory::MemoryScope::Workspace,
            _ => {
                return ToolExecutionResult::Failure(
                    "Invalid memory proposal scope; use user or workspace".into(),
                )
            }
        };
        let kind = match (scope, args["kind"].as_str().unwrap_or_default()) {
            (crate::memory::MemoryScope::User, "preference") => {
                crate::memory::MemoryKind::UserPreference
            }
            (crate::memory::MemoryScope::User, "workflow") => {
                crate::memory::MemoryKind::UserWorkflow
            }
            (crate::memory::MemoryScope::Workspace, "convention") => {
                crate::memory::MemoryKind::WorkspaceConvention
            }
            (crate::memory::MemoryScope::Workspace, "decision") => {
                crate::memory::MemoryKind::WorkspaceDecision
            }
            (_, "external_fact") => crate::memory::MemoryKind::ExternalFact,
            _ => {
                return ToolExecutionResult::Failure(
                    "Invalid memory proposal kind for the selected scope".into(),
                )
            }
        };
        return match crate::memory::MemoryProposal::new(
            scope,
            kind,
            args["text"].as_str().unwrap_or_default(),
        ) {
            Ok(proposal) => ToolExecutionResult::MemoryProposal {
                marker: "Memory proposal queued for explicit review in /memory".into(),
                proposal,
            },
            Err(error) => ToolExecutionResult::Failure(error.to_string()),
        };
    }
    if matches!(spec.handler, ToolHandler::InstallBinary) {
        return execute_install_binary(args, context).await;
    }
    if matches!(
        spec.handler,
        ToolHandler::SelectFiles | ToolHandler::MoveFiles
    ) {
        let operation = if spec.handler == ToolHandler::SelectFiles {
            "select"
        } else {
            "move"
        };
        let mut arguments = args.clone();
        if spec.handler == ToolHandler::MoveFiles && args.get("_ca_private_batch").is_none() {
            return ToolExecutionResult::Failure(
                "Error: private batch lacks workspace preparation and approval".into(),
            );
        }
        if let Some(object) = arguments.as_object_mut() {
            object.remove("_ca_private_batch");
        }
        let mut move_guard =
            (spec.handler == ToolHandler::MoveFiles).then(crate::privacy::tasks::MoveGuard::new);
        if let Some(guard) = &move_guard {
            arguments = serde_json::json!({"args":arguments,"cancel_token":guard.token});
        }
        let privacy = crate::privacy::current().filter(|c| c.enabled());
        let result = tokio::task::spawn_blocking(move || {
            if let Some(context) = privacy {
                crate::privacy::tasks::call_for(&context, operation, arguments)
            } else {
                crate::privacy::tasks::call(operation, arguments)
            }
        })
        .await;
        if let Some(guard) = &mut move_guard {
            guard.disarm();
        }
        return match result {
            Ok(Ok(value)) => ToolExecutionResult::Success(value.to_string()),
            Ok(Err(error)) => ToolExecutionResult::Failure(format!("Error: {error}")),
            Err(_) => ToolExecutionResult::Failure(
                "Error: private task worker stopped; its journal is recoverable".into(),
            ),
        };
    }
    if matches!(
        spec.handler,
        ToolHandler::WriteFile
            | ToolHandler::EditFile
            | ToolHandler::SearchReplace
            | ToolHandler::HashlineEdit
            | ToolHandler::ApplyPatch
            | ToolHandler::DeleteFile
    ) {
        return execute_file_mutation(spec.handler, args, context).await;
    }
    let cwd = context.cwd.to_string_lossy();
    let output = execute_builtin(spec.handler, args, &cwd, context).await;
    let output = classify_output(output);
    if let Some(limit) = context.job_execution_policy.retained_output_limit() {
        crate::automation_dispatch::bound_tool_result(output, limit)
    } else {
        output
    }
}

fn classify_output(output: String) -> ToolExecutionResult {
    const FAILURE_PREFIXES: &[&str] = &[
        "Error",
        "Invalid",
        "Unknown",
        "Patch failed",
        "Glob error",
        "git blame failed",
        "Subagent error",
        "No image data",
    ];
    if FAILURE_PREFIXES
        .iter()
        .any(|prefix| output.starts_with(prefix))
    {
        ToolExecutionResult::Failure(output)
    } else {
        ToolExecutionResult::Success(output)
    }
}

async fn read_undo_state(path: &std::path::Path) -> Result<crate::undo::FileState, String> {
    let path = path.to_path_buf();
    tokio::task::spawn_blocking(move || crate::undo::read_file_state(&path))
        .await
        .map_err(|_| "could not inspect the file for undo".to_string())?
}

#[derive(Debug)]
pub(crate) struct HashlineEditOutput {
    pub content: String,
    start_line: usize,
    end_line: usize,
}

#[derive(Clone, Copy)]
struct LineSpan {
    start: usize,
    content_end: usize,
}

fn line_spans(content: &str) -> Vec<LineSpan> {
    let bytes = content.as_bytes();
    let mut spans = Vec::new();
    let mut start = 0_usize;
    for (index, byte) in bytes.iter().enumerate() {
        if *byte != b'\n' {
            continue;
        }
        let content_end = if index > start && bytes[index - 1] == b'\r' {
            index - 1
        } else {
            index
        };
        spans.push(LineSpan { start, content_end });
        start = index + 1;
    }
    if start < bytes.len() {
        spans.push(LineSpan {
            start,
            content_end: bytes.len(),
        });
    }
    spans
}

pub(crate) fn line_anchor(line: &str) -> String {
    let digest = Sha256::digest(line.as_bytes());
    format!(
        "{:02x}{:02x}{:02x}{:02x}",
        digest[0], digest[1], digest[2], digest[3]
    )
}

pub(crate) fn apply_hashline_edit(
    content: &str,
    start_anchor: &str,
    end_anchor: &str,
    replacement: &str,
) -> Result<HashlineEditOutput, String> {
    let valid_anchor =
        |anchor: &str| anchor.len() == 8 && anchor.bytes().all(|byte| byte.is_ascii_hexdigit());
    if !valid_anchor(start_anchor) || !valid_anchor(end_anchor) {
        return Err("anchors must be exactly eight hexadecimal characters".into());
    }
    if replacement.len() > crate::undo::MAX_UNDO_FILE_BYTES {
        return Err("replacement exceeds the reversible file-size bound".into());
    }
    let start_anchor = start_anchor.to_ascii_lowercase();
    let end_anchor = end_anchor.to_ascii_lowercase();
    let spans = line_spans(content);
    let anchors = spans
        .iter()
        .map(|span| line_anchor(&content[span.start..span.content_end]))
        .collect::<Vec<_>>();
    let matching = |needle: &str| {
        anchors
            .iter()
            .enumerate()
            .filter_map(|(index, anchor)| (anchor == needle).then_some(index))
            .collect::<Vec<_>>()
    };
    let starts = matching(&start_anchor);
    let ends = matching(&end_anchor);
    if starts.len() != 1 || ends.len() != 1 {
        return Err(if starts.is_empty() || ends.is_empty() {
            "one or both anchors are stale or missing".into()
        } else {
            "one or both anchors are ambiguous because the content hash is duplicated".into()
        });
    }
    let start_index = starts[0];
    let end_index = ends[0];
    if start_index > end_index {
        return Err("anchor range is reversed or noncontiguous".into());
    }
    let start_byte = spans[start_index].start;
    let end_byte = spans[end_index].content_end;
    let new_size = content
        .len()
        .saturating_sub(end_byte.saturating_sub(start_byte))
        .saturating_add(replacement.len());
    if new_size > crate::undo::MAX_UNDO_FILE_BYTES {
        return Err("anchored edit would exceed the reversible file-size bound".into());
    }
    let mut edited = String::with_capacity(new_size);
    edited.push_str(&content[..start_byte]);
    edited.push_str(replacement);
    edited.push_str(&content[end_byte..]);
    Ok(HashlineEditOutput {
        content: edited,
        start_line: start_index + 1,
        end_line: end_index + 1,
    })
}

fn bounded_replacement_preview(replacement: &str) -> String {
    let lines = replacement.lines().collect::<Vec<_>>();
    let preview = lines
        .iter()
        .take(10)
        .map(|line| format!("+{}", line.chars().take(120).collect::<String>()))
        .collect::<Vec<_>>()
        .join("\n");
    if lines.len() > 10 {
        format!("{preview}\n… ({} more lines)", lines.len() - 10)
    } else {
        preview
    }
}

async fn execute_file_mutation(
    handler: ToolHandler,
    args: &Value,
    context: &ToolContext,
) -> ToolExecutionResult {
    if let Err(error) = crate::local_finish::admit_edit() {
        return ToolExecutionResult::Failure(error);
    }
    if let Some(binding) = crate::privacy::tasks::remote_binding() {
        let name = match handler {
            ToolHandler::WriteFile => "write_file",
            ToolHandler::EditFile | ToolHandler::SearchReplace => "edit_file",
            ToolHandler::ApplyPatch => "apply_patch",
            ToolHandler::HashlineEdit => "hashline_edit",
            ToolHandler::DeleteFile => "delete_file",
            _ => "",
        };
        let args = crate::formatting::plain_arguments(args);
        if !matches!(
            tokio::task::spawn_blocking(move || crate::privacy::tasks::rpc(
                &binding,
                "consume_edit",
                serde_json::json!({"name":name,"args":args})
            ))
            .await,
            Ok(Ok(_))
        ) {
            return ToolExecutionResult::Failure(
                "Error: shared private edit preparation expired".into(),
            );
        }
    }
    if let Some(privacy) = crate::privacy::for_edit_owner(context.job_owner) {
        let name = match handler {
            ToolHandler::WriteFile => "write_file",
            ToolHandler::EditFile | ToolHandler::SearchReplace => "edit_file",
            ToolHandler::ApplyPatch => "apply_patch",
            ToolHandler::HashlineEdit => "hashline_edit",
            ToolHandler::DeleteFile => "delete_file",
            _ => "",
        }
        .to_string();
        let original = crate::formatting::plain_arguments(args);
        let checked = tokio::task::spawn_blocking(move || {
            privacy.consume_edit_ticket_if_required(&name, &original)
        })
        .await;
        if let Err(error) = checked
            .map_err(|_| "Protected edit validation worker stopped".to_string())
            .and_then(|result| result)
        {
            return ToolExecutionResult::Failure(error);
        }
    }
    let mut written_baseline: Option<(std::path::PathBuf, String)> = None;
    let (prepared, mut marker) = if crate::formatting::has_ticket(args) {
        match crate::formatting::consume(
            match handler {
                ToolHandler::WriteFile => "write_file",
                ToolHandler::EditFile | ToolHandler::SearchReplace => "edit_file",
                ToolHandler::ApplyPatch => "apply_patch",
                ToolHandler::HashlineEdit => "hashline_edit",
                _ => "",
            },
            args,
        ) {
            Ok(edit) => edit,
            Err(error) => return ToolExecutionResult::Failure(error),
        }
    } else {
        let search_replace = handler == ToolHandler::SearchReplace;
        if search_replace && args.get("old_string").is_none() {
            return ToolExecutionResult::Failure("old_string is required".into());
        }
        let path = if search_replace {
            args["file_path"].as_str().unwrap_or("")
        } else {
            args["path"].as_str().unwrap_or("")
        };
        let resolved_text = resolve_path(path, &context.cwd.to_string_lossy());
        let located = locate_tool_path(&resolved_text, &context.cwd.to_string_lossy()).await;
        if let Some(hint) = located.missing_hint.as_ref() {
            if handler != ToolHandler::WriteFile {
                let message = if handler == ToolHandler::DeleteFile {
                    format!("Error deleting {resolved_text}: file does not exist{hint}")
                } else {
                    format!("Error reading {resolved_text}: file does not exist{hint}")
                };
                return ToolExecutionResult::Failure(message);
            }
        }
        let lookup_note = located.note.clone();
        let resolved = located.path;
        if let Some(refusal) = crate::credential_paths::refusal(&resolved) {
            return ToolExecutionResult::Failure(refusal.to_string());
        }
        let before = match read_undo_state(&resolved).await {
            Ok(state) => state,
            Err(error) => {
                return ToolExecutionResult::Failure(format!(
                    "Error preparing {} for a reversible mutation: {error}",
                    resolved.display()
                ))
            }
        };
        if search_replace {
            let old_string = args["old_string"].as_str().unwrap_or("");
            if old_string.is_empty() {
                if let crate::undo::FileState::Utf8(content) = &before {
                    if !content.is_empty() {
                        return ToolExecutionResult::Failure(
                            "empty old_string does not overwrite a non-empty file".into(),
                        );
                    }
                }
            }
        }
        let handler = if search_replace {
            ToolHandler::EditFile
        } else {
            handler
        };
        let (action, after, marker) = match handler {
            ToolHandler::WriteFile => {
                let content = args["content"].as_str().unwrap_or("").to_string();
                if let crate::undo::FileState::Utf8(current) = &before {
                    if let Some(refusal) =
                        crate::write_baseline::overwrite_refusal(&resolved, current.as_bytes())
                    {
                        return ToolExecutionResult::Failure(refusal);
                    }
                }
                written_baseline = Some((resolved.clone(), content.clone()));
                let after = match crate::undo::FileState::utf8(content.clone()) {
                    Ok(state) => state,
                    Err(error) => return ToolExecutionResult::Failure(format!("Error: {error}")),
                };
                let verb = if matches!(before, crate::undo::FileState::Missing) {
                    "Created"
                } else {
                    "Modified"
                };
                let line_count = content.lines().count();
                let preview = content
                    .lines()
                    .take(10)
                    .map(|line| format!("+{line}"))
                    .collect::<Vec<_>>()
                    .join("\n");
                let more = if line_count > 10 {
                    format!("\n… ({} more lines)", line_count - 10)
                } else {
                    String::new()
                };
                (
                    "write_file",
                    after,
                    format!(
                        "@@ {} ({verb}, {} bytes) @@\n{preview}{more}",
                        resolved.display(),
                        content.len()
                    ),
                )
            }
            ToolHandler::EditFile => {
                let crate::undo::FileState::Utf8(content) = &before else {
                    return ToolExecutionResult::Failure(format!(
                        "Error reading {}: file does not exist",
                        resolved.display()
                    ));
                };
                let old_string = args["old_string"].as_str().unwrap_or("");
                let new_string = args["new_string"].as_str().unwrap_or("");
                let replace_all = args["replace_all"].as_bool().unwrap_or(false);
                let copied = crate::local_copy_span::decide(
                    crate::local_copy_span::route_enabled(),
                    crate::write_baseline::read_in_full(&resolved, content.as_bytes()),
                    content,
                    old_string,
                    new_string,
                );
                let (applied, copied_bytes) = match copied {
                    crate::local_copy_span::CopyDecision::Copied {
                        content: copied_content,
                        copied_bytes,
                    } => (
                        crate::precise_edit::AppliedEdit {
                            content: copied_content,
                            strategy: "local_copy",
                            already_applied: false,
                        },
                        Some(copied_bytes),
                    ),
                    crate::local_copy_span::CopyDecision::Generate => {
                        match crate::precise_edit::apply(
                            content,
                            old_string,
                            new_string,
                            replace_all,
                        ) {
                            Ok(applied) => (applied, None),
                            Err(error) => {
                                let hint = if error.contains("not found") {
                                    crate::edit_followup::confusable_edit_hint(content, old_string)
                                        .map(|hint| format!(" {hint}"))
                                        .unwrap_or_default()
                                } else {
                                    String::new()
                                };
                                return ToolExecutionResult::Failure(format!(
                                    "Error: {error} in {}.{hint}",
                                    resolved.display()
                                ));
                            }
                        }
                    }
                };
                if applied.already_applied {
                    return ToolExecutionResult::Success(format!(
                        "No change in {}: the replacement is already present (strategy: {}).",
                        resolved.display(),
                        applied.strategy
                    ));
                }
                let strategy = applied.strategy;
                let new_content = applied.content;
                let after = match crate::undo::FileState::utf8(new_content.clone()) {
                    Ok(state) => state,
                    Err(error) => return ToolExecutionResult::Failure(format!("Error: {error}")),
                };
                let old_display: String = old_string.chars().take(120).collect();
                let new_display: String = new_string.chars().take(120).collect();
                let copied_note = copied_bytes
                    .map(|bytes| format!("\ncopied {bytes} bytes"))
                    .unwrap_or_default();
                (
                    "edit_file",
                    after,
                    format!(
                        "@@ {} @@\n-{old_display}\n+{new_display}\nstrategy: {strategy}{copied_note}",
                        resolved.display()
                    ),
                )
            }
            ToolHandler::HashlineEdit => {
                let crate::undo::FileState::Utf8(content) = &before else {
                    return ToolExecutionResult::Failure(format!(
                        "Error reading {}: file does not exist",
                        resolved.display()
                    ));
                };
                let start_anchor = args["start_anchor"].as_str().unwrap_or_default();
                let end_anchor = args["end_anchor"].as_str().unwrap_or_default();
                let replacement = args["replacement"].as_str().unwrap_or_default();
                let anchored =
                    match apply_hashline_edit(content, start_anchor, end_anchor, replacement) {
                        Ok(anchored) => anchored,
                        Err(error) => {
                            return ToolExecutionResult::Failure(format!("Error: {error}"))
                        }
                    };
                let after = match crate::undo::FileState::utf8(anchored.content.clone()) {
                    Ok(state) => state,
                    Err(error) => return ToolExecutionResult::Failure(format!("Error: {error}")),
                };
                (
                    "hashline_edit",
                    after,
                    format!(
                        "@@ {} (anchored lines {}-{}) @@\n{}",
                        resolved.display(),
                        anchored.start_line,
                        anchored.end_line,
                        bounded_replacement_preview(replacement)
                    ),
                )
            }
            ToolHandler::ApplyPatch => {
                let crate::undo::FileState::Utf8(original) = &before else {
                    return ToolExecutionResult::Failure(format!(
                        "Error reading {}: file does not exist",
                        resolved.display()
                    ));
                };
                let patch = args["patch"].as_str().unwrap_or("");
                let patched = match apply_unified_patch(original, patch) {
                    Ok(patched) => patched,
                    Err(error) => {
                        return ToolExecutionResult::Failure(format!(
                            "Patch failed for {}: {error}",
                            resolved.display()
                        ))
                    }
                };
                let after = match crate::undo::FileState::utf8(patched.clone()) {
                    Ok(state) => state,
                    Err(error) => return ToolExecutionResult::Failure(format!("Error: {error}")),
                };
                (
                    "apply_patch",
                    after,
                    format!(
                        "@@ {} (patched, {} -> {} chars) @@\n{patch}",
                        resolved.display(),
                        original.len(),
                        patched.len()
                    ),
                )
            }
            ToolHandler::DeleteFile => {
                if matches!(before, crate::undo::FileState::Missing) {
                    return ToolExecutionResult::Failure(format!(
                        "Error deleting {}: file does not exist",
                        resolved.display()
                    ));
                }
                (
                    "delete_file",
                    crate::undo::FileState::Missing,
                    format!(
                        "@@ {} (deleted) @@\n-{}",
                        resolved.display(),
                        resolved.display()
                    ),
                )
            }
            _ => unreachable!("non-file handler routed to file mutation executor"),
        };
        let prepared =
            match crate::undo::PreparedFileMutation::single(resolved, action, before, after) {
                Ok(prepared) => prepared,
                Err(error) => return ToolExecutionResult::Failure(error),
            };
        let marker = match lookup_note {
            Some(note) => format!("{marker}\n{note}"),
            None => marker,
        };
        (prepared, marker)
    };
    if let Some(privacy) =
        crate::privacy::for_owner(context.job_owner).filter(|privacy| !privacy.filename_only())
    {
        let receipts = prepared.receipt().receipts().to_vec();
        let validated = tokio::task::spawn_blocking(move || {
            for receipt in receipts {
                if let crate::undo::FileState::Utf8(after) = &receipt.after {
                    let before = match &receipt.before {
                        crate::undo::FileState::Utf8(before) => Some(before.as_str()),
                        _ => None,
                    };
                    crate::privacy::projection::validate_restored(
                        &receipt.path.to_string_lossy(),
                        before,
                        after,
                    )?;
                    privacy.classify_restored_edit(&receipt.path, after)?;
                }
            }
            Ok::<_, String>(())
        })
        .await;
        if let Err(error) = validated
            .map_err(|_| "Restored source validation worker stopped".to_string())
            .and_then(|result| result)
        {
            return ToolExecutionResult::Failure(error);
        }
    }
    // Register before spawning: dropping the async waiter cannot hide a queued
    // blocking mutation from turn retirement and sealing.
    let recovery_admission = if let Some(recovery) = context.recovery.clone() {
        match recovery.admit_mutation() {
            Ok(admission) => Some((recovery, admission)),
            Err(error) => return ToolExecutionResult::Failure(error.to_string()),
        }
    } else {
        None
    };
    let roots = if context.workspace_roots.is_empty() {
        vec![context.cwd.clone()]
    } else {
        context.workspace_roots.clone()
    };
    let target_parents = prepared
        .receipt()
        .receipts()
        .iter()
        .filter_map(|receipt| receipt.path.parent().map(std::path::Path::to_path_buf))
        .collect::<Vec<_>>();
    // Workspace locks use a shared owner-bound namespace independent of the
    // recovery/profile scope. Bare runners acquire the same exclusion without
    // creating a recovery journal.
    let activity_store = crate::recovery::RecoveryStore::new(context.cwd.clone());
    let activity = match tokio::task::spawn_blocking(move || {
        let mut roots = roots
            .iter()
            .map(std::fs::canonicalize)
            .collect::<std::io::Result<Vec<_>>>()?;
        for parent in target_parents {
            let parent = std::fs::canonicalize(parent)?;
            if !roots.iter().any(|root| parent.starts_with(root)) {
                roots.push(parent);
            }
        }
        activity_store.try_workspace_activity(&roots)
    })
    .await
    {
        Ok(Ok(activity)) => activity,
        Ok(Err(error)) => {
            return ToolExecutionResult::Failure(format!(
                "File mutation was not started: workspace activity admission failed: {error}"
            ))
        }
        Err(_) => {
            return ToolExecutionResult::Failure(
                "File mutation was not started: workspace activity worker stopped".into(),
            )
        }
    };
    let write_paths = prepared
        .receipt()
        .receipts()
        .iter()
        .map(|receipt| lock_key(&receipt.path))
        .collect::<Vec<_>>();
    let waiter = current_lock_call(match handler {
        ToolHandler::WriteFile => "write_file",
        ToolHandler::EditFile | ToolHandler::SearchReplace => "edit_file",
        ToolHandler::ApplyPatch => "apply_patch",
        ToolHandler::HashlineEdit => "hashline_edit",
        ToolHandler::DeleteFile => "delete_file",
        ToolHandler::CreateDirectory => "create_directory",
        _ => "file_mutation",
    });
    let admitted = tokio::task::spawn_blocking(move || {
        let refs = write_paths
            .iter()
            .map(|path| (path.as_str(), crate::path_lock::Access::Write))
            .collect::<Vec<_>>();
        let waits = crate::path_lock::admit_batch_as(&refs, waiter);
        (write_paths, waits)
    })
    .await;
    let (write_paths, waits) = match admitted {
        Ok(admitted) => admitted,
        Err(_) => {
            return ToolExecutionResult::Failure("Error: file write lock wait stopped".into())
        }
    };
    let _write_locks = WritePathLocks(write_paths);
    let outcome = tokio::task::spawn_blocking(move || {
        // spawn_blocking continues after its waiter is aborted. Keep exclusion
        // in this closure until the write and durable receipt finish.
        let _activity = activity;
        if let Some((recovery, admission)) = recovery_admission {
            recovery.apply_admitted(prepared, admission)
        } else {
            crate::recovery::RecordedMutationOutcome {
                result: prepared.apply(),
                warning: None,
            }
        }
    })
    .await;
    match outcome {
        Ok(outcome) => match outcome.result {
            Ok(mutation) => {
                if let Some((path, content)) = written_baseline {
                    crate::write_baseline::remember_written(&path, content.as_bytes());
                }
                if let Some(tail) = crate::local_finish::check_tail(&context.cwd) {
                    marker.push('\n');
                    marker.push_str(&tail);
                }
                append_lock_wait_notes(
                    ToolExecutionResult::SuccessMutation {
                        marker: outcome.warning.map_or(marker.clone(), |warning| {
                            format!("{marker}\n[Recovery warning: {warning}]")
                        }),
                        mutation,
                    },
                    &waits,
                    &context.cwd,
                )
            }
            Err(error) => {
                append_lock_wait_notes(ToolExecutionResult::Failure(error), &waits, &context.cwd)
            }
        },
        Err(_) => append_lock_wait_notes(
            ToolExecutionResult::Failure(
                "File mutation worker failed; inspect the recovery journal before retrying.".into(),
            ),
            &waits,
            &context.cwd,
        ),
    }
}

async fn execute_view_image(args: &Value, context: &ToolContext) -> ToolExecutionResult {
    let path = args["path"].as_str().unwrap_or("");
    let resolved = resolve_path(path, &context.cwd.to_string_lossy());
    let extension = std::path::Path::new(&resolved)
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase);
    let supported_extension = extension.as_deref().is_some_and(|extension| {
        matches!(
            extension,
            "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "tif" | "tiff"
        )
    });
    if !supported_extension {
        return ToolExecutionResult::Failure("Unsupported image type".into());
    }
    let metadata = match tokio::fs::metadata(&resolved).await {
        Ok(metadata) if metadata.is_file() => metadata,
        Ok(_) => return ToolExecutionResult::Failure("Image path is not a regular file".into()),
        Err(_) => return ToolExecutionResult::Failure("Could not read image file".into()),
    };
    if metadata.len() > crate::image_content::MAX_COMPRESSED_IMAGE_BYTES as u64 {
        return ToolExecutionResult::Failure("Image exceeds the compressed-size limit".into());
    }
    let bytes = match tokio::fs::read(&resolved).await {
        Ok(bytes) => bytes,
        Err(_) => return ToolExecutionResult::Failure("Could not read image file".into()),
    };
    if let Err(error) = crate::provider_filter::scan_outbound(&bytes) {
        return ToolExecutionResult::Failure(crate::provider_filter::withheld_message(&error));
    }
    let guessed = match image::guess_format(&bytes) {
        Ok(format) => format,
        Err(_) => return ToolExecutionResult::Failure("Image is malformed or unsupported".into()),
    };
    let extension_matches = match extension.as_deref() {
        Some("png") => guessed == image::ImageFormat::Png,
        Some("jpg" | "jpeg") => guessed == image::ImageFormat::Jpeg,
        Some("webp") => guessed == image::ImageFormat::WebP,
        Some("gif") => guessed == image::ImageFormat::Gif,
        Some("bmp") => guessed == image::ImageFormat::Bmp,
        Some("tif" | "tiff") => guessed == image::ImageFormat::Tiff,
        _ => false,
    };
    if !extension_matches {
        return ToolExecutionResult::Failure(
            "Image contents do not match the filename extension".into(),
        );
    }
    let normalized = tokio::task::spawn_blocking(move || {
        std::panic::catch_unwind(|| {
            let bytes = reencode_view_image(bytes);
            crate::image_content::normalize_encoded_image(bytes)
        })
        .map_err(|_| "Image decoding failed".to_string())?
    })
    .await;
    match normalized {
        Ok(Ok(image)) => ToolExecutionResult::SuccessImage {
            marker: image.safe_marker(),
            image,
        },
        Ok(Err(error)) => ToolExecutionResult::Failure(error),
        Err(_) => ToolExecutionResult::Failure("Image decoding failed".into()),
    }
}

async fn execute_install_binary(args: &Value, context: &ToolContext) -> ToolExecutionResult {
    let source = match args["source"].as_str() {
        Some(source) if !source.trim().is_empty() => context.cwd.join(source),
        _ => {
            return ToolExecutionResult::Failure(
                "install_binary requires a non-empty 'source' path".into(),
            )
        }
    };
    let destination = args["destination"]
        .as_str()
        .filter(|path| !path.is_empty())
        .map(std::path::PathBuf::from);
    let backup = args["backup"].as_bool().unwrap_or(true);
    let verify = args["verify"].as_bool().unwrap_or(true);
    let installed = tokio::task::spawn_blocking(move || {
        let current_exe = std::env::current_exe()
            .map_err(|error| format!("Cannot determine current executable: {error}"))?;
        let destination = destination.unwrap_or_else(|| current_exe.clone());
        let self_update = destination == current_exe
            || std::fs::canonicalize(&destination)
                .ok()
                .zip(std::fs::canonicalize(&current_exe).ok())
                .is_some_and(|(destination, executable)| destination == executable);
        crate::binary_install::install(crate::binary_install::InstallRequest {
            source,
            destination,
            backup,
            verify,
            self_update,
        })
    })
    .await;
    match installed {
        Ok(Ok(receipt)) => ToolExecutionResult::Success(receipt),
        Ok(Err(error)) => ToolExecutionResult::Failure(error),
        Err(error) => {
            ToolExecutionResult::Failure(format!("Binary installation task failed: {error}"))
        }
    }
}

async fn run_media_tool(
    handler: ToolHandler,
    context: &ToolContext,
    args: &Value,
) -> Result<String, crate::xai_media::MediaError> {
    let request =
        crate::xai_media::MediaRequest::from_env(crate::xai_media::media_directory(&context.cwd));
    match handler {
        ToolHandler::ImageGen => crate::xai_media::image_gen(&request, args).await,
        ToolHandler::ImageEdit => crate::xai_media::image_edit(&request, args).await,
        ToolHandler::ImageToVideo => crate::xai_media::image_to_video(&request, args).await,
        ToolHandler::ReferenceToVideo => crate::xai_media::reference_to_video(&request, args).await,
        _ => Err(crate::xai_media::MediaError::Failed(
            "not a media tool".into(),
        )),
    }
}

async fn execute_builtin(
    handler: ToolHandler,
    args: &Value,
    cwd: &str,
    context: &ToolContext,
) -> String {
    if matches!(handler, ToolHandler::Task) {
        return "Error: agent manager context is unavailable".into();
    }
    let result = match handler {
        ToolHandler::Infer => "Error: infer requires typed execution".into(),
        ToolHandler::ReadFile => {
            let path = args["path"].as_str().unwrap_or("");
            let resolved = resolve_path(path, cwd);
            let located = locate_tool_path(&resolved, cwd).await;
            if let Some(hint) = located.missing_hint {
                let error = std::io::Error::from(std::io::ErrorKind::NotFound);
                format!("Error reading {resolved}: {error}{hint}")
            } else {
                let opened = located.path.to_string_lossy().into_owned();
                let (start_line, end_line) = match read_file_range_from_args(args) {
                    Ok(range) => range,
                    Err(error) => {
                        return format!("Error reading {opened}: {error}");
                    }
                };
                let mut text = read_file_range(
                    &opened,
                    path,
                    start_line,
                    end_line,
                    args["include_line_hashes"].as_bool().unwrap_or(false),
                )
                .await
                .unwrap_or_else(|error| format!("Error reading {opened}: {error}"));
                if !text.starts_with("Error") {
                    append_lookup_note(&mut text, located.note);
                }
                text
            }
        }
        ToolHandler::ReadPdf => {
            let path = args["path"].as_str().unwrap_or("");
            let resolved = resolve_path(path, cwd);
            let start_page = args["start_page"].as_u64().map(|value| value as usize);
            let end_page = args["end_page"].as_u64().map(|value| value as usize);
            read_pdf_pages(&resolved, path, start_page, end_page)
                .await
                .unwrap_or_else(|error| format!("Error reading PDF: {error}"))
        }
        ToolHandler::ViewImage => "Error: image tool bypassed typed execution".into(),
        ToolHandler::Browser | ToolHandler::BrowserExec | ToolHandler::BrowserVault => {
            "Error: browser tool bypassed typed execution".into()
        }
        ToolHandler::WriteFile => "Error: file mutation bypassed typed execution".into(),
        ToolHandler::ListDir => {
            let path = args["path"].as_str().unwrap_or(".");
            let resolved = resolve_path(path, cwd);
            let located = locate_tool_path(&resolved, cwd).await;
            if let Some(hint) = located.missing_hint {
                let error = std::io::Error::from(std::io::ErrorKind::NotFound);
                return format!("Error listing {resolved}: {error}{hint}");
            }
            let opened = located.path.to_string_lossy().into_owned();
            match tokio::fs::read_dir(&opened).await {
                Ok(mut entries) => {
                    let mut items = Vec::new();
                    let deadline = std::time::Instant::now()
                        + Duration::from_secs(context.timeout_secs.clamp(1, 30));
                    let mut limited = false;
                    let mut bytes = 0;
                    let mut cloud_skipped = 0;
                    while let Ok(Some(entry)) = entries.next_entry().await {
                        let name = entry.file_name().to_string_lossy().to_string();
                        bytes += name.len() + 2;
                        if items.len() >= 5000
                            || bytes > QUERY_MAX_OUTPUT_BYTES.saturating_sub(256)
                            || std::time::Instant::now() >= deadline
                        {
                            limited = true;
                            break;
                        }
                        let is_dir = entry.file_type().await.map(|t| t.is_dir()).unwrap_or(false);
                        if !is_dir && crate::cloud_files::is_cloud_only(&entry.path()) {
                            cloud_skipped += 1;
                            continue;
                        }
                        items.push(if is_dir { format!("{}/", name) } else { name });
                    }
                    items.sort();
                    if limited {
                        items.push(
                            "[Directory listing limited by entry, output or deadline budget]"
                                .into(),
                        );
                    }
                    let mut text = items.join("\n");
                    crate::cloud_files::append_skip_note(&mut text, cloud_skipped);
                    append_lookup_note(&mut text, located.note);
                    text
                }
                Err(e) => format!("Error listing {opened}: {e}"),
            }
        }
        ToolHandler::SelectFiles | ToolHandler::MoveFiles => "Error: private file tool bypassed typed execution".into(),
        ToolHandler::RunCommand | ToolHandler::AwaitJob => {
            "Error: job tool bypassed typed execution".into()
        }
        ToolHandler::RunPrivileged => {
            "Error: run_privileged is available only through the host-owned interactive TUI handoff"
                .into()
        }
        ToolHandler::WriteShellStdin => {
            let Some(id) = parse_job_id(args) else {
                return "Invalid or missing job_id".into();
            };
            match crate::jobs::JobManager::process()
                .write_stdin_owned(id, args["input"].as_str().unwrap_or(""), context.job_owner)
                .await
            {
                Ok(()) => format!("Wrote stdin to job {id}"),
                Err(error) => error,
            }
        }
        ToolHandler::KillJob => {
            let Some(id) = parse_job_id(args) else {
                return "Invalid or missing job_id".into();
            };
            match crate::jobs::JobManager::process()
                .kill_owned(id, context.job_owner)
                .await
            {
                Ok(()) => format!("Cancellation requested for job {id}"),
                Err(error) => error,
            }
        }
        ToolHandler::WatchProcess => {
            let request: ca_watch::WatchRequestV1 = match serde_json::from_value(args.clone()) {
                Ok(request) => request,
                Err(error) => return format!("Invalid watch_process arguments: {error}"),
            };
            if request.host.is_remote() && !context.network_allowed {
                return "Error: remote process watching requires approved network access".into();
            }
            match crate::process_watch::ProcessWatchManager::process()
                .start_owned(request, context.job_owner)
                .await
            {
                Ok(id) => format!("Started process watcher {id}"),
                Err(error) => format!("Error: {error}"),
            }
        }
        ToolHandler::StopWatcher => {
            let Some(id) = args["watch_id"]
                .as_str()
                .and_then(|value| value.parse::<ca_watch::WatchId>().ok())
            else {
                return "Invalid or missing watch_id".into();
            };
            match crate::process_watch::ProcessWatchManager::process()
                .stop_owned(id, context.job_owner)
                .await
            {
                Ok(()) => format!("Stopped watcher {id}; target process unaffected"),
                Err(error) => format!("Error: {error}"),
            }
        }
        ToolHandler::SearchFiles => execute_bounded_file_query(args, context, false).await,
        ToolHandler::EditFile
        | ToolHandler::HashlineEdit
        | ToolHandler::ApplyPatch
        | ToolHandler::DeleteFile => "Error: file mutation bypassed typed execution".into(),
        ToolHandler::Glob => execute_bounded_file_query(args, context, true).await,
        ToolHandler::AskChatGpt => {
            let question = args["question"].as_str().unwrap_or("");
            let model = args["model"].as_str();
            match crate::chatgpt_shim_query::ask_for_agent(question, model).await {
                Ok(answer) => answer,
                Err(error) => format!("Error: {error}"),
            }
        }
        ToolHandler::WebSearch => {
            let query = args["query"].as_str().unwrap_or("");
            let url = format!("https://html.duckduckgo.com/html/?q={}", urlencoding(query));
            match reqwest::get(&url).await {
                Ok(resp) => match resp.text().await {
                    Ok(html) => {
                        if let Err(error) = crate::provider_filter::scan_outbound(html.as_bytes()) {
                            return crate::provider_filter::withheld_message(&error);
                        }
                        let mut snippets = Vec::new();
                        for chunk in html.split("result__snippet") {
                            if let Some(start) = chunk.find('>') {
                                let rest = &chunk[start + 1..];
                                if let Some(end) = rest.find('<') {
                                    let text = rest[..end].trim().to_string();
                                    if text.len() > 5 {
                                        snippets.push(text);
                                    }
                                }
                            }
                        }
                        let mut urls = Vec::new();
                        for chunk in html.split("result__url") {
                            if let Some(start) = chunk.find('>') {
                                let rest = &chunk[start + 1..];
                                if let Some(end) = rest.find('<') {
                                    let text = rest[..end].trim().to_string();
                                    if !text.is_empty() {
                                        urls.push(text);
                                    }
                                }
                            }
                        }
                        let mut out = String::new();
                        for (i, u) in urls.iter().take(5).enumerate() {
                            let s = snippets.get(i).map(|s| s.as_str()).unwrap_or("");
                            out.push_str(&format!("{}. {}\n   {}\n\n", i + 1, u, s));
                        }
                        if out.is_empty() {
                            "No results found".into()
                        } else {
                            out
                        }
                    }
                    Err(e) => format!("Error reading response: {}", e),
                },
                Err(e) => format!("Error searching: {}", e),
            }
        }
        ToolHandler::WebFetch => {
            let url = args["url"].as_str().unwrap_or("");
            let artifact = Some((context.cwd.join("session-fetches"), 8_000usize));
            let fetched = web_fetch_bounded(
                url,
                Duration::from_secs(context.timeout_secs),
                artifact,
            )
            .await;
            fetched.unwrap_or_else(|error| format!("Error fetching: {error}"))
        }
        ToolHandler::ReadLints => unreachable!("read_lints is routed through the managed job path"),
        ToolHandler::ReadTodos => {
            let path = args["path"].as_str().unwrap_or(".").to_string();
            let cwd = cwd.to_string();
            match tokio::task::spawn_blocking(move || {
                let resolved = resolve_path(&path, &cwd);
                scan_todos(std::path::Path::new(&resolved))
            })
            .await
            {
                Ok(text) => text,
                Err(_) => "Error scanning TODO comments".into(),
            }
        }
        ToolHandler::ReadScratch => {
            let category = match args["category"].as_str() {
                None => None,
                Some("notes" | "note") => Some(crate::scratch::ScratchCategory::Note),
                Some("todos" | "todo") => Some(crate::scratch::ScratchCategory::Todo),
                Some("plans" | "plan") => Some(crate::scratch::ScratchCategory::Plan),
                Some(_) => return "Error: scratch category must be notes, todos, or plans".into(),
            };
            crate::scratch::read_active(category).unwrap_or_else(|error| format!("Error: {error}"))
        }
        ToolHandler::CreatePlan => {
            let title = args["title"].as_str().unwrap_or("Plan");
            let steps = args["steps"]
                .as_array()
                .map(|a| a.iter().filter_map(|v| v.as_str()).collect::<Vec<_>>())
                .unwrap_or_default();
            let mut out = format!("## {}\n\n", title);
            for (i, step) in steps.iter().enumerate() {
                out.push_str(&format!("- [ ] {}. {}\n", i + 1, step));
            }
            out
        }
        ToolHandler::ProposePlan
        | ToolHandler::PlanWorkflow
        | ToolHandler::ProposeAutomation
        | ToolHandler::ListLocalAutomations
        | ToolHandler::ConfigureAgentGraph
        | ToolHandler::EditPlan
        | ToolHandler::UpdatePlanTask
        | ToolHandler::RecordPlanEvidence => "Error: work-state tools require orchestration".into(),
        ToolHandler::ProposeMemory => "Error: memory proposal bypassed typed execution".into(),
        ToolHandler::RequestUserInput | ToolHandler::AskQuestion => {
            "Error: interaction tools require orchestration".into()
        }
        ToolHandler::RequestGraphClarification => {
            "Error: request_graph_clarification requires the agent graph lane runner".into()
        }
        ToolHandler::UpdateTodos => {
            let path = args["path"].as_str().unwrap_or("");
            let action = args["action"].as_str().unwrap_or("");
            let resolved = resolve_path(path, cwd);
            match tokio::fs::read_to_string(&resolved).await {
                Ok(content) => {
                    if let Err(error) = crate::provider_filter::scan_outbound(content.as_bytes()) {
                        return crate::provider_filter::withheld_message(&error);
                    }
                    let mut lines: Vec<String> = content.lines().map(String::from).collect();
                    match action {
                        "complete" => {
                            let line_num = args["line_number"].as_u64().unwrap_or(0) as usize;
                            if line_num == 0 || line_num > lines.len() {
                                format!("Error: invalid line number {}", line_num)
                            } else {
                                let original = lines[line_num - 1].clone();
                                if TODO_RE.is_match(&original) {
                                    let replaced = TODO_RE.replace(&original, "DONE");
                                    lines[line_num - 1] = replaced.to_string();
                                    match tokio::fs::write(&resolved, lines.join("\n")).await {
                                        Ok(_) => format!(
                                            "Line {}: DONE (was: {})",
                                            line_num,
                                            original.trim()
                                        ),
                                        Err(e) => format!("Error writing {}: {}", resolved, e),
                                    }
                                } else {
                                    format!("Error: line {} has no TODO/FIXME marker", line_num)
                                }
                            }
                        }
                        "add" => {
                            let text = args["text"].as_str().unwrap_or("");
                            let line_num = args["line_number"].as_u64().unwrap_or(0) as usize;
                            let new_line = format!("// TODO: {}", text);
                            if line_num > 0 && line_num <= lines.len() {
                                lines.insert(line_num - 1, new_line.clone());
                            } else {
                                lines.push(new_line.clone());
                            }
                            match tokio::fs::write(&resolved, lines.join("\n")).await {
                                Ok(_) => format!("Added: {}", new_line),
                                Err(e) => format!("Error writing {}: {}", resolved, e),
                            }
                        }
                        _ => format!(
                            "Error: unknown action '{}'. Use 'complete' or 'add'",
                            action
                        ),
                    }
                }
                Err(e) => format!("Error reading {}: {}", resolved, e),
            }
        }
        ToolHandler::CreateDirectory => {
            let path = args["path"].as_str().unwrap_or("");
            let resolved = resolve_path(path, cwd);
            match tokio::fs::create_dir_all(&resolved).await {
                Ok(_) => format!("Created directory {}", resolved),
                Err(e) => format!("Error creating {}: {}", resolved, e),
            }
        }
        ToolHandler::SwitchMode => {
            let mode = args["mode"].as_str().unwrap_or("agent");
            format!("[SWITCH_MODE:{}]", mode)
        }
        ToolHandler::SendMessage => {
            let message = args["message"].as_str().unwrap_or("");
            format!("[SEND_MESSAGE] {}", message)
        }
        ToolHandler::Fetch => {
            let url = args["url"].as_str().unwrap_or("");
            let dest = args["dest"].as_str().unwrap_or("");
            let resolved = resolve_path(dest, cwd);
            match reqwest::get(url).await {
                Ok(resp) => match resp.bytes().await {
                    Ok(bytes) => match tokio::fs::write(&resolved, &bytes).await {
                        Ok(_) => format!("Downloaded {} bytes to {}", bytes.len(), resolved),
                        Err(e) => format!("Error writing {}: {}", resolved, e),
                    },
                    Err(e) => format!("Error reading response: {}", e),
                },
                Err(e) => format!("Error fetching {}: {}", url, e),
            }
        }
        ToolHandler::Blame => {
            let path = args["path"].as_str().unwrap_or("");
            let resolved = resolve_path(path, cwd);
            let mut cmd = tokio::process::Command::new("git");
            cmd.arg("blame");
            if let (Some(start), Some(end)) =
                (args["start_line"].as_u64(), args["end_line"].as_u64())
            {
                cmd.arg("-L").arg(format!("{},{}", start, end));
            }
            cmd.arg(&resolved);
            crate::run_environment::apply_tokio(&mut cmd);
            match cmd.output().await {
                Ok(out) => {
                    let stdout = String::from_utf8_lossy(&out.stdout);
                    if stdout.is_empty() {
                        let stderr = String::from_utf8_lossy(&out.stderr);
                        format!("git blame failed: {}", stderr.trim())
                    } else {
                        truncate_output(&stdout, 4096)
                    }
                }
                Err(e) => format!("Error running git blame: {}", e),
            }
        }
        ToolHandler::SwitchBranch => {
            let branch = args["branch"].as_str().unwrap_or("");
            let mut command = tokio::process::Command::new("git");
            command.args(["checkout", branch]).current_dir(cwd);
            crate::run_environment::apply_tokio(&mut command);
            match command.output().await {
                Ok(out) => {
                    let stdout = String::from_utf8_lossy(&out.stdout);
                    let stderr = String::from_utf8_lossy(&out.stderr);
                    let combined = format!("{}{}", stdout, stderr).trim().to_string();
                    if combined.is_empty() {
                        format!("Switched to branch {}", branch)
                    } else {
                        combined
                    }
                }
                Err(e) => format!("Error: {}", e),
            }
        }
        ToolHandler::GenerateImage => {
            let prompt = args["prompt"].as_str().unwrap_or("");
            let size = args["size"].as_str().unwrap_or("1024x1024");
            let filename = args["filename"].as_str();
            let image_url_arg = args["image_url"].as_str().filter(|value| !value.is_empty());
            let gen_url = crate::run_environment::var("IMAGE_GEN_URL")
                .unwrap_or_else(|| "http://127.0.0.1:11434/v1/images/generations".into());
            let gen_model =
                crate::run_environment::var("IMAGE_GEN_MODEL").unwrap_or_else(|| "dall-e-3".into());
            let gen_key = crate::run_environment::var("IMAGE_GEN_API_KEY").unwrap_or_default();
            let out_name = match filename {
                Some(f) if !f.is_empty() => f.to_string(),
                _ => format!("image-{}.png", chrono::Utc::now().timestamp()),
            };
            let requested = if std::path::Path::new(&out_name).is_absolute() { std::path::PathBuf::from(&out_name) }
                else { context.cwd.join(".ca-images").join(&out_name) };
            let authority = match crate::workspace::WorkspaceContext::from_roots(&context.cwd, &context.workspace_roots) { Ok(authority) => authority, Err(error) => return format!("Error: {error}") };
            let out_path = match authority.resolve(&requested.to_string_lossy(), crate::workspace::PathOperation::Create) { Ok(path) => path, Err(error) => return format!("Error: {error}") };
            if let Some(parent) = out_path.parent() {
                if tokio::fs::create_dir_all(parent).await.is_err() { return "Image output directory cannot be created".into(); }
            }
            let out_path = out_path.to_string_lossy().into_owned();

            let client = reqwest::Client::new();

            // If image_url provided, read and base64-encode it
            let image_b64 = if let Some(url) = image_url_arg {
                if !url.is_empty() {
                    let img_data = if url.starts_with("http://") || url.starts_with("https://") {
                        match image_download_bytes(&client, url, false).await {
                            Ok(bytes) => bytes,
                            Err(error) => return error,
                        }
                    } else {
                        let resolved = resolve_path(url, cwd);
                        match tokio::fs::read(&resolved).await {
                            Ok(data) => data,
                            Err(e) => {
                                return format!("Error reading reference image {}: {}", resolved, e)
                            }
                        }
                    };
                    if let Err(error) = crate::provider_filter::scan_outbound(&img_data) {
                        return crate::provider_filter::withheld_message(&error);
                    }
                    use base64::Engine;
                    Some(base64::engine::general_purpose::STANDARD.encode(&img_data))
                } else {
                    None
                }
            } else {
                None
            };

            let mut body = serde_json::json!({
                "model": gen_model, "prompt": prompt, "size": size, "n": 1,
            });
            if let Some(b64) = &image_b64 {
                body["image"] = serde_json::Value::String(format!("data:image/png;base64,{}", b64));
            }
            match image_provider_response(&client, &gen_url, &body, &gen_key, None).await {
                Ok(json) => {
                    let img = &json["data"][0];
                    let bytes: Vec<u8> = if let Some(url) = img["url"].as_str() {
                        match image_download_bytes(&client, url, true).await {
                            Ok(bytes) => bytes,
                            Err(error) => return error,
                        }
                    } else if let Some(b64) = img["b64_json"].as_str() {
                        use base64::Engine;
                        base64::engine::general_purpose::STANDARD
                            .decode(b64)
                            .unwrap_or_default()
                    } else {
                        return "No image data in response".into();
                    };
                    match tokio::fs::write(&out_path, &bytes).await {
                        Ok(_) => format!("Image saved to {}", out_path),
                        Err(e) => format!("Error saving image: {}", e),
                    }
                }
                Err(error) => error,
            }
        }
        ToolHandler::RequestWriteAccess => "Error: request_write_access is available only through the host-owned interactive folder approval".into(),
        ToolHandler::InstallBinary => "Error: install_binary bypassed typed execution".into(),
        ToolHandler::Task => {
            let name = args["subagent_name"].as_str().unwrap_or("");
            let prompt = args["prompt"].as_str().unwrap_or("");
            let agents = crate::agent::subagent::load_subagents(cwd);
            if let Some(def) = agents.iter().find(|a| a.name == name) {
                let all_tools = default_tool_defs();
                let filtered: Vec<_> = if def.tools.is_empty() {
                    all_tools
                } else {
                    all_tools
                        .into_iter()
                        .filter(|t| def.tools.contains(&t.function.name))
                        .collect()
                };
                // Resolve provider for subagent (inherits default)
                let config = crate::config::CaConfig::load().unwrap_or_default();
                let (provider_id, provider_cfg, model_id) =
                    resolve_subagent_route(&config, def.model.as_deref());
                let client = crate::agent::AgentClient::with_request_store(
                    provider_id,
                    &provider_cfg,
                    &model_id,
                    crate::request::RequestStore::default(),
                );
                let result = Box::pin(crate::agent::subagent::run_subagent(
                    &client,
                    &filtered,
                    &def.system_prompt,
                    prompt,
                    cwd,
                ))
                .await;
                format!("[SUBAGENT_RESULT:{}]\n{}", name, result)
            } else {
                let available: Vec<String> = agents
                    .iter()
                    .map(|a| format!("{}: {}", a.name, a.description))
                    .collect();
                format!(
                    "Error: unknown subagent '{}'. Available:\n{}",
                    name,
                    available.join("\n")
                )
            }
        }
        ToolHandler::SpawnAgent
        | ToolHandler::SpawnAgentBatch
        | ToolHandler::AwaitAgent
        | ToolHandler::AwaitAgentBatch
        | ToolHandler::SendAgentMessage
        | ToolHandler::PostGroupEntry
        | ToolHandler::SendPeerMessage
        | ToolHandler::ReadGroupLog
        | ToolHandler::CancelAgent
        | ToolHandler::SetAgentSpawning
        | ToolHandler::CancelAgentJob
        | ToolHandler::ListAgentRoutes
        | ToolHandler::ListAgents => "Error: agent manager context is unavailable".into(),
        ToolHandler::ActivateSkill
        | ToolHandler::SkillSearch
        | ToolHandler::SkillView
        | ToolHandler::SkillManage => {
            "Error: skill context is unavailable".into()
        }
        ToolHandler::SessionSearch => {
            match crate::session_recall::execute_process_json(args.clone(), &context.cwd).await {
                Ok(output) => output,
                Err(error) => format!("Error: {error}"),
            }
        }
        ToolHandler::MemorySearch => {
            match serde_json::from_value::<crate::memory::MemorySearchRequest>(args.clone()) {
                Ok(request) => {
                    let project = context
                        .workspace_roots
                        .iter()
                        .find(|root| context.cwd.starts_with(root))
                        .map_or(context.cwd.as_path(), |root| root.as_path());
                    match crate::memory::execute_search_process(request, project).await {
                        Ok(output) => output,
                        Err(error) => format!("Error: {error}"),
                    }
                }
                Err(error) => format!("Error: {error}"),
            }
        }
        ToolHandler::DelegateMechanistic => {
            "Error: mechanistic delegation context is unavailable".into()
        }
        ToolHandler::SearchMcpTools => "Error: MCP discovery context is unavailable".into(),
        ToolHandler::UseTool => "Error: use_tool requires a connected MCP manager".into(),
        ToolHandler::SearchTools => {
            "Error: built-in tool discovery requires an owned runner".into()
        }
        ToolHandler::LspSymbols
        | ToolHandler::LspDefinition
        | ToolHandler::LspReferences
        | ToolHandler::LspHover
        | ToolHandler::LspImplementation
        | ToolHandler::LspCallHierarchy => "Error: LSP navigation context is unavailable".into(),
        ToolHandler::ReportReviewFindings => {
            "Error: review reporting requires orchestration".into()
        }
        ToolHandler::EmailAccounts
        | ToolHandler::EmailList
        | ToolHandler::EmailRead
        | ToolHandler::EmailDraft
        | ToolHandler::EmailSend
        | ToolHandler::EmailReply => "Error: email manager context is unavailable".into(),
        ToolHandler::Mcp => "Error: MCP execution context is unavailable".into(),
        ToolHandler::TransparentMechanistic => {
            "Error: transparent mechanistic execution context is unavailable".into()
        }
        ToolHandler::RemoteMechanistic => {
            "Error: remote mechanistic execution context is unavailable".into()
        }
        ToolHandler::TodoWrite => {
            let Some(work) = crate::session_tools::WORK.try_with(Clone::clone).ok() else {
                return "Error: session todos are unavailable".into();
            };
            let mut guard = crate::session_tools::lock_work(&work);
            match crate::session_tools::todo_write(&mut guard.session_todos, args) {
                Ok(text) => {
                    let open = guard.session_todos.iter().any(|todo| {
                        matches!(todo.status.as_str(), "pending" | "in_progress")
                    });
                    crate::local_finish::note_todos(open);
                    text
                }
                Err(error) => format!("Error: {error}"),
            }
        }
        ToolHandler::UpdateGoal => {
            let Some(work) = crate::session_tools::WORK.try_with(Clone::clone).ok() else {
                return "Error: goal state is unavailable".into();
            };
            let mut guard = crate::session_tools::lock_work(&work);
            let Some(goal) = guard.session_goal.as_mut() else {
                return "Error: no active goal".into();
            };
            match crate::session_tools::update_goal(goal, args) {
                Ok(text) => text,
                Err(error) => format!("Error: {error}"),
            }
        }
        ToolHandler::EnterPlanMode => {
            let Some(work) = crate::session_tools::WORK.try_with(Clone::clone).ok() else {
                return "Error: plan mode is unavailable".into();
            };
            let mut guard = crate::session_tools::lock_work(&work);
            crate::session_tools::enter_plan_mode(&mut guard)
        }
        ToolHandler::ExitPlanMode => {
            let Some(work) = crate::session_tools::WORK.try_with(Clone::clone).ok() else {
                return "Error: plan mode is unavailable".into();
            };
            let mut guard = crate::session_tools::lock_work(&work);
            crate::session_tools::exit_plan_mode(&mut guard)
        }
        ToolHandler::SchedulerCreate => {
            let store = crate::schedule_v2::ScheduleStoreV2::new(crate::session_tools::schedule_store_dir());
            match crate::session_tools::scheduler_create(&store, &context.cwd, args) {
                Ok(id) => format!("Scheduled {id}"),
                Err(error) => format!("Error: {error}"),
            }
        }
        ToolHandler::SchedulerList => {
            let store = crate::schedule_v2::ScheduleStoreV2::new(crate::session_tools::schedule_store_dir());
            match crate::session_tools::scheduler_list(&store) {
                Ok(text) => text,
                Err(error) => format!("Error: {error}"),
            }
        }
        ToolHandler::SchedulerDelete => {
            let store = crate::schedule_v2::ScheduleStoreV2::new(crate::session_tools::schedule_store_dir());
            match crate::session_tools::scheduler_delete(&store, args) {
                Ok(text) => text,
                Err(error) => format!("Error: {error}"),
            }
        }
        ToolHandler::Monitor => {
            let command = args["command"].as_str().unwrap_or("");
            if command.is_empty() {
                return "Error: command is required".into();
            }
            let timeout_ms = match crate::session_tools::monitor_timeout_ms(args) {
                Ok(timeout) => timeout,
                Err(error) => return format!("Error: {error}"),
            };
            match crate::session_tools::monitor_command(
                command,
                &context.cwd,
                timeout_ms,
                context.job_owner,
            )
            .await
            {
                Ok(id) => format!("task_id: {id}"),
                Err(error) => format!("Error: {error}"),
            }
        }
        ToolHandler::Lsp | ToolHandler::SearchReplace => {
            "Error: tool bypassed its typed execution".into()
        }
        ToolHandler::ImageGen
        | ToolHandler::ImageEdit
        | ToolHandler::ImageToVideo
        | ToolHandler::ReferenceToVideo => match run_media_tool(handler, context, args).await {
            Ok(path) => path,
            Err(error) if error.is_denied() => error.text(),
            Err(error) => format!("Error: {}", error.text()),
        },
        ToolHandler::HttpRequest => match crate::mediated_ops::execute_named("http_request", args) {
            Some(Ok(value)) => value.to_string(),
            Some(Err(error)) => format!("Error: {error}"),
            None => "Error: mediated operation is unavailable".into(),
        },
        ToolHandler::GitOperation => match crate::mediated_ops::execute_named("git_operation", args)
        {
            Some(Ok(value)) => value.to_string(),
            Some(Err(error)) => format!("Error: {error}"),
            None => "Error: mediated operation is unavailable".into(),
        },
        ToolHandler::ExecuteCode => "Error: execute_code bypassed typed execution".into(),
        ToolHandler::SshOperation => {
            let args = args.clone();
            match tokio::task::spawn_blocking(move || {
                crate::mediated_ops::execute_named("ssh_operation", &args)
            })
            .await
            {
                Ok(Some(Ok(value))) => value.to_string(),
                Ok(Some(Err(error))) => format!("Error: {error}"),
                Ok(None) => "Error: mediated operation is unavailable".into(),
                Err(_) => "Error: ssh worker stopped".into(),
            }
        }
    };
    let limit = match handler {
        ToolHandler::ReadFile => READ_FILE_MAX_RESULT_BYTES,
        ToolHandler::ReadPdf => PDF_MAX_RESULT_BYTES,
        ToolHandler::WebFetch => WEB_FETCH_MAX_RESULT_BYTES,
        ToolHandler::AskChatGpt => 24 * 1024,
        ToolHandler::SessionSearch => crate::session_recall::MAX_RESULT_BYTES,
        ToolHandler::MemorySearch => 8 * 1024,
        _ => 4096,
    };
    truncate_output(&result, limit)
}

fn reject_unapproved_shell_writes(
    context: &ToolContext,
    command: &str,
    dir: &str,
) -> Result<(), String> {
    let targets = crate::parity_backend::shell_write_targets(command, std::path::Path::new(dir));
    if targets.is_empty() {
        return Ok(());
    }
    let workspace =
        crate::workspace::WorkspaceContext::from_roots(&context.cwd, &context.workspace_roots)
            .map_err(|error| error.to_string())?;
    for target in targets {
        match target {
            crate::parity_backend::ShellWriteTarget::Unverified => {
                return Err("The shell write target is not a literal path.".into());
            }
            crate::parity_backend::ShellWriteTarget::Literal(path) => {
                workspace
                    .resolve(
                        &path.to_string_lossy(),
                        crate::workspace::PathOperation::Create,
                    )
                    .map_err(|error| error.to_string())?;
            }
        }
    }
    Ok(())
}

async fn execute_job_tool(
    handler: ToolHandler,
    args: &Value,
    context: &ToolContext,
) -> ToolExecutionResult {
    execute_job_tool_with_policy(handler, args, context).await
}

async fn execute_job_tool_with_policy(
    handler: ToolHandler,
    args: &Value,
    context: &ToolContext,
) -> ToolExecutionResult {
    let manager = crate::jobs::JobManager::process();
    match handler {
        ToolHandler::RunCommand => {
            let raw_command = args["command"].as_str().unwrap_or("");
            let background = args["background"].as_bool().unwrap_or(false);
            if let Err(error) = crate::local_finish::admit_command(raw_command, background) {
                return ToolExecutionResult::Failure(error);
            }
            if context.profile == ToolProfile::Plan
                && crate::parity_backend::command_writes(raw_command)
            {
                return ToolExecutionResult::Failure(
                    "Plan mode can prepare the plan and cannot change files.".into(),
                );
            }
            let dir = args["cwd"].as_str().map_or_else(
                || context.cwd.to_string_lossy().into_owned(),
                |path| resolve_path(path, &context.cwd.to_string_lossy()),
            );
            if let Err(error) = reject_unapproved_shell_writes(context, raw_command, &dir) {
                return ToolExecutionResult::Failure(error);
            }
            if let Err(error) =
                crate::command_mutations::begin(context.job_owner, &context.workspace_roots).await
            {
                return ToolExecutionResult::Failure(error);
            }
            let command = crate::shell_snapshot::prepared_shell_command(raw_command);
            let effective_network_allowed = context.network_allowed;
            let execution_policy = context
                .job_execution_policy
                .for_authorized_command(&command, effective_network_allowed);
            match manager
                .start_sandboxed_owned_with_policy_and_origin(
                    command,
                    dir.clone(),
                    background,
                    Duration::from_secs(context.timeout_secs),
                    context.workspace_roots.clone(),
                    effective_network_allowed,
                    context.sandbox_mode,
                    context.job_owner,
                    execution_policy,
                    crate::jobs::JobOrigin::ModelTool,
                )
                .await
            {
                Ok(id) if background => {
                    ToolExecutionResult::Success(format!("Started background job {id}"))
                }
                Ok(id) => {
                    let _ = manager.mark_run_command_owned(id, context.job_owner).await;
                    match manager
                        .await_foreground_job_owned(id, context.job_owner)
                        .await
                    {
                        Ok(crate::jobs::ForegroundJobOutcome::Finished(job)) => {
                            if matches!(
                                job.status,
                                crate::jobs::JobStatus::Completed { exit_code: 0 }
                            ) {
                                crate::publish_receipt::note_command(
                                    context.job_owner,
                                    raw_command,
                                    &dir,
                                );
                            }
                            classify_job_result_owned(
                                job,
                                effective_network_allowed,
                                context.job_owner,
                            )
                            .await
                        }
                        Ok(crate::jobs::ForegroundJobOutcome::Promoted(job)) => {
                            if manager
                                .steer_detached_owned(job.id, context.job_owner)
                                .await
                            {
                                ToolExecutionResult::Success(crate::steer::moved_to_job_result(
                                    job.id,
                                ))
                            } else {
                                ToolExecutionResult::Success(format!(
                                    "Started background job {}",
                                    job.id
                                ))
                            }
                        }
                        Err(error) => ToolExecutionResult::Failure(error),
                    }
                }
                Err(error) => ToolExecutionResult::Failure(error),
            }
        }
        ToolHandler::AwaitJob => {
            let Some(id) = parse_job_id(args) else {
                return ToolExecutionResult::Failure("Invalid or missing job_id".into());
            };
            let stop = args["stop"].as_bool().unwrap_or(false);
            let timeout_secs = args["timeout_secs"].as_u64();
            let grace_secs = args["grace_secs"].as_u64();
            if stop && timeout_secs.is_some() {
                return ToolExecutionResult::Failure(
                    "await_job stop conflicts with timeout_secs".into(),
                );
            }
            if !stop && grace_secs.is_some() {
                return ToolExecutionResult::Failure(
                    "await_job grace_secs requires stop=true".into(),
                );
            }
            if grace_secs.is_some_and(|seconds| seconds > 300) {
                return ToolExecutionResult::Failure(
                    "await_job grace_secs must be between 0 and 300".into(),
                );
            }
            if let Err(error) = manager
                .reserve_completion_await_owned(id, context.job_owner)
                .await
            {
                return ToolExecutionResult::Failure(error);
            }
            let result = if stop {
                match manager
                    .stop_and_await_owned(
                        id,
                        context.job_owner,
                        Duration::from_secs(grace_secs.unwrap_or(5)),
                    )
                    .await
                {
                    Ok(_) => {
                        manager
                            .finish_completion_await_owned(id, context.job_owner, false)
                            .await
                    }
                    Err(error) => {
                        let _ = manager
                            .finish_completion_await_owned(id, context.job_owner, true)
                            .await;
                        Err(error)
                    }
                }
            } else {
                // Bound every wait so a multi-hour job cannot freeze the turn.
                // Omitted timeout uses a short default; explicit timeouts are capped.
                // On timeout the job snapshot (often still Running) is returned so
                // the model can report progress instead of blocking forever.
                let wait_secs = timeout_secs
                    .unwrap_or(DEFAULT_AWAIT_JOB_SECS)
                    .clamp(1, MAX_AWAIT_JOB_SECS);
                let wait = manager.await_job_owned(id, context.job_owner);
                match tokio::time::timeout(Duration::from_secs(wait_secs), wait).await {
                    Ok(result) => match result {
                        Ok(_) => {
                            manager
                                .finish_completion_await_owned(id, context.job_owner, false)
                                .await
                        }
                        Err(error) => Err(error),
                    },
                    Err(_) => {
                        manager
                            .finish_completion_await_owned(id, context.job_owner, true)
                            .await
                    }
                }
            };
            match result {
                Ok(job) => classify_job_result_owned(job, false, context.job_owner).await,
                Err(error) => ToolExecutionResult::Failure(error),
            }
        }
        _ => ToolExecutionResult::Failure("Invalid job tool handler".into()),
    }
}

async fn classify_job_result_owned(
    job: crate::jobs::JobInfo,
    network_requested: bool,
    owner: crate::jobs::JobOwner,
) -> ToolExecutionResult {
    let diagnosis = Box::pin(crate::inference::maybe_analyze_job(owner, &job)).await;
    let terminal = matches!(
        job.status,
        crate::jobs::JobStatus::Completed { .. }
            | crate::jobs::JobStatus::Failed { .. }
            | crate::jobs::JobStatus::TimedOut
            | crate::jobs::JobStatus::Cancelled
    );
    if matches!(
        job.status,
        crate::jobs::JobStatus::Completed { .. } | crate::jobs::JobStatus::Cancelled
    ) {
        crate::background_reminder::record_finished_for(
            owner,
            crate::background_reminder::FinishedJob::new(
                job.id.to_string(),
                job.command.clone(),
                crate::background_reminder::BackgroundKind::Command,
                matches!(job.status, crate::jobs::JobStatus::Cancelled),
            ),
        );
    }
    let mut result = classify_job_result(job, network_requested);
    if terminal {
        if let Ok(Some(batch)) = crate::command_mutations::settle_command(owner).await {
            if let ToolExecutionResult::Command { mutation, .. } = &mut result {
                *mutation = Some(Box::new(batch));
            }
        }
    }
    if let (
        Some(diagnosis),
        ToolExecutionResult::Command {
            model_text,
            observation,
            ..
        },
    ) = (diagnosis, &mut result)
    {
        model_text.push_str(&format!("\nBuild-log diagnosis (inferred): {diagnosis}"));
        observation.build_diagnosis = Some(Box::new(diagnosis));
    }
    result
}

fn classify_job_result(job: crate::jobs::JobInfo, network_requested: bool) -> ToolExecutionResult {
    let mut output = job.formatted_output();
    if let Some(artifact) = &job.log_artifact {
        output.push_str(&format!(
            "\nStored log: {}",
            serde_json::to_string(artifact).unwrap_or_default()
        ));
    }
    let success = matches!(
        job.status,
        crate::jobs::JobStatus::Completed { exit_code: 0 }
            | crate::jobs::JobStatus::Running
            | crate::jobs::JobStatus::Cancelling
    );
    match job.status {
        crate::jobs::JobStatus::Completed { .. }
        | crate::jobs::JobStatus::Failed { .. }
        | crate::jobs::JobStatus::TimedOut
        | crate::jobs::JobStatus::Cancelled
        | crate::jobs::JobStatus::Running
        | crate::jobs::JobStatus::Cancelling => ToolExecutionResult::Command {
            model_text: output,
            observation: crate::command_output::CommandObservation::from_job(
                &job,
                network_requested,
            ),
            success,
            mutation: None,
        },
    }
}

#[derive(Default)]
struct BoundedLineBytes {
    head: Vec<u8>,
    tail: Vec<u8>,
    total: usize,
    anchor_hasher: Sha256,
    anchor_pending: Option<u8>,
}

impl BoundedLineBytes {
    fn push(&mut self, bytes: &[u8]) {
        for byte in bytes {
            if let Some(previous) = self.anchor_pending.replace(*byte) {
                self.anchor_hasher.update([previous]);
            }
        }
        self.total = self.total.saturating_add(bytes.len());
        let head_remaining = READ_FILE_LINE_EDGE_BYTES.saturating_sub(self.head.len());
        self.head
            .extend_from_slice(&bytes[..bytes.len().min(head_remaining)]);
        self.tail.extend_from_slice(bytes);
        if self.tail.len() > READ_FILE_LINE_EDGE_BYTES {
            let remove = self.tail.len() - READ_FILE_LINE_EDGE_BYTES;
            self.tail.drain(..remove);
        }
    }

    fn anchor(&self) -> String {
        let mut hasher = self.anchor_hasher.clone();
        if let Some(last) = self.anchor_pending.filter(|byte| *byte != b'\r') {
            hasher.update([last]);
        }
        let digest = hasher.finalize();
        format!(
            "{:02x}{:02x}{:02x}{:02x}",
            digest[0], digest[1], digest[2], digest[3]
        )
    }

    fn render(&self, line_number: usize) -> String {
        if self.total <= READ_FILE_LINE_EDGE_BYTES {
            return String::from_utf8(self.head.clone())
                .expect("the stream was validated as UTF-8")
                .trim_end_matches('\r')
                .to_string();
        }
        if self.total <= READ_FILE_LINE_EDGE_BYTES * 2 {
            let suffix_len = self.total - self.head.len();
            let mut full = self.head.clone();
            full.extend_from_slice(&self.tail[self.tail.len() - suffix_len..]);
            return String::from_utf8(full)
                .expect("the stream was validated as UTF-8")
                .trim_end_matches('\r')
                .to_string();
        }

        let head_end = floor_utf8_boundary(&self.head, self.head.len());
        let tail_start = utf8_suffix_start(&self.tail);
        let head = std::str::from_utf8(&self.head[..head_end]).expect("validated UTF-8 head");
        let tail = std::str::from_utf8(&self.tail[tail_start..]).expect("validated UTF-8 tail");
        let omitted = self
            .total
            .saturating_sub(head_end)
            .saturating_sub(self.tail.len() - tail_start);
        format!(
            "{head}\n[… {omitted} bytes omitted from line {line_number} …]\n{}",
            tail.trim_end_matches('\r')
        )
    }
}

async fn read_private_file_range(
    privacy: std::sync::Arc<crate::privacy::Context>,
    resolved: &str,
    requested_path: &str,
    start_line: Option<usize>,
    end_line: Option<usize>,
    include_line_hashes: bool,
) -> Result<(String, String), String> {
    let path = resolved.to_string();
    let requested = requested_path.to_string();
    tokio::task::spawn_blocking(move || {
        read_private_file_range_blocking(
            privacy,
            &path,
            &requested,
            start_line,
            end_line,
            include_line_hashes,
        )
    })
    .await
    .map_err(|_| "Privacy source worker stopped")?
}

pub(crate) fn read_private_file_range_blocking(
    privacy: std::sync::Arc<crate::privacy::Context>,
    resolved: &str,
    requested_path: &str,
    start_line: Option<usize>,
    end_line: Option<usize>,
    include_line_hashes: bool,
) -> Result<(String, String), String> {
    let path = resolved.to_string();
    let requested_path = requested_path.to_string();
    let cloud_only = crate::cloud_files::is_cloud_only(std::path::Path::new(&path));
    let start = start_line.unwrap_or(1);
    if start == 0 {
        return Err("start_line must be at least 1".into());
    }
    let end = end_line.unwrap_or_else(|| start.saturating_add(READ_FILE_DEFAULT_LINES - 1));
    if end < start {
        return Err("end_line must be greater than or equal to start_line".into());
    }
    if end.saturating_sub(start).saturating_add(1) > READ_FILE_MAX_LINES {
        return Err(format!(
            "requested line span exceeds the {READ_FILE_MAX_LINES}-line maximum"
        ));
    }
    use std::io::Read;
    let file = std::fs::File::open(&path).map_err(|_| "Protected source cannot be opened")?;
    let mut source = String::new();
    file.take(8 * 1024 * 1024 + 1)
        .read_to_string(&mut source)
        .map_err(|_| "Protected source must be readable UTF-8")?;
    if source.len() > 8 * 1024 * 1024 {
        return Err("Protected source exceeds the 8 MiB parsing bound".into());
    }
    crate::provider_filter::scan_outbound(source.as_bytes())
        .map_err(|error| crate::provider_filter::withheld_message(&error))?;
    let total_lines = source.lines().count();
    let selected = crate::privacy::render_read(&source, start, end, include_line_hashes);
    let shown_end = end.min(total_lines);
    let mut footer = format!("\nShowing lines {}-{} of {total_lines} · {} bytes total\nOmitted lines: {} before, {} after", start.min(total_lines + 1), shown_end, source.len(), start.saturating_sub(1).min(total_lines), total_lines.saturating_sub(shown_end));
    if shown_end < total_lines {
        let mut next = serde_json::json!({"path":requested_path,"start_line":shown_end + 1,"end_line":(shown_end + READ_FILE_DEFAULT_LINES).min(total_lines)});
        if include_line_hashes {
            next["include_line_hashes"] = Value::Bool(true);
        }
        footer.push_str(&format!("\nNext range: {next}"));
    }
    let output = format!(
        "{}{}",
        truncate_output(
            &selected,
            READ_FILE_MAX_RESULT_BYTES.saturating_sub(footer.len())
        ),
        footer
    );
    let origin = privacy.record_read_capped(
        &path,
        &source,
        &output,
        (start, end),
        include_line_hashes,
        crate::privacy::read_projection::Footer {
            text: footer,
            path: requested_path,
            max_bytes: READ_FILE_MAX_RESULT_BYTES,
        },
    )?;
    crate::context_observation::remember_read_source(
        resolved,
        &output,
        &format!("{:x}", Sha256::digest(source.as_bytes())),
    );
    crate::write_baseline::note_read(
        std::path::Path::new(resolved),
        start,
        end,
        total_lines,
        source.as_bytes(),
    );
    let mut output = output;
    if cloud_only {
        output.push('\n');
        output.push_str(crate::cloud_files::read_note());
    }
    Ok((output, origin))
}

pub(crate) async fn read_file_range(
    resolved: &str,
    requested_path: &str,
    start_line: Option<usize>,
    end_line: Option<usize>,
    include_line_hashes: bool,
) -> Result<String, String> {
    if let Some(refusal) = crate::credential_paths::refusal(std::path::Path::new(resolved)) {
        return Err(refusal.to_string());
    }
    if let Some(refusal) = crate::device_paths::refusal(std::path::Path::new(resolved)) {
        return Err(refusal.to_string());
    }
    let cloud_only = crate::cloud_files::is_cloud_only(std::path::Path::new(resolved));
    let start = start_line.unwrap_or(1);
    if start == 0 {
        return Err("start_line must be at least 1".into());
    }
    let end = end_line.unwrap_or_else(|| start.saturating_add(READ_FILE_DEFAULT_LINES - 1));
    if end < start {
        return Err("end_line must be greater than or equal to start_line".into());
    }
    if end.saturating_sub(start).saturating_add(1) > READ_FILE_MAX_LINES {
        return Err(format!(
            "requested line span exceeds the {READ_FILE_MAX_LINES}-line maximum"
        ));
    }
    if let Some(privacy) = crate::privacy::current().filter(|context| context.enabled()) {
        return read_private_file_range(
            privacy,
            resolved,
            requested_path,
            start_line,
            end_line,
            include_line_hashes,
        )
        .await
        .map(|(text, _)| text);
    }

    let mut file = tokio::fs::File::open(resolved)
        .await
        .map_err(|error| error.to_string())?;
    let mut source_hasher = Sha256::new();
    let mut outbound = Vec::new();
    let mut buffer = [0_u8; 8192];
    let mut pending_utf8 = Vec::new();
    let mut current_line = 1_usize;
    let mut current = BoundedLineBytes::default();
    let mut selected = String::new();
    let mut total_bytes = 0_usize;
    let mut total_lines = 0_usize;
    let mut bytes_since_newline = 0_usize;

    loop {
        let count = file
            .read(&mut buffer)
            .await
            .map_err(|error| error.to_string())?;
        if count == 0 {
            break;
        }
        let chunk = &buffer[..count];
        source_hasher.update(chunk);
        if let Err(error) = crate::provider_filter::scan_outbound_chunk(&mut outbound, chunk) {
            return Err(crate::provider_filter::withheld_message(&error));
        }
        validate_utf8_chunk(&mut pending_utf8, chunk)?;
        total_bytes = total_bytes.saturating_add(count);

        let mut segment_start = 0;
        for (index, byte) in chunk.iter().enumerate() {
            if *byte != b'\n' {
                continue;
            }
            let segment = &chunk[segment_start..index];
            if (start..=end).contains(&current_line) {
                current.push(segment);
                if include_line_hashes {
                    selected.push_str(&format!("{} ", current.anchor()));
                }
                selected.push_str(&current.render(current_line));
                selected.push('\n');
            }
            total_lines = current_line;
            current_line = current_line.saturating_add(1);
            current = BoundedLineBytes::default();
            bytes_since_newline = 0;
            segment_start = index + 1;
        }
        let remaining = &chunk[segment_start..];
        bytes_since_newline = bytes_since_newline.saturating_add(remaining.len());
        if (start..=end).contains(&current_line) {
            current.push(remaining);
        }
    }
    if let Err(error) = crate::provider_filter::scan_outbound_chunk(&mut outbound, &[]) {
        return Err(crate::provider_filter::withheld_message(&error));
    }
    if !pending_utf8.is_empty() {
        return Err("file ends with incomplete UTF-8".into());
    }
    if bytes_since_newline > 0 {
        if (start..=end).contains(&current_line) {
            if include_line_hashes {
                selected.push_str(&format!("{} ", current.anchor()));
            }
            selected.push_str(&current.render(current_line));
            selected.push('\n');
        }
        total_lines = current_line;
    }

    let shown_start = start.min(total_lines.saturating_add(1));
    let shown_end = end.min(total_lines);
    let showing = if shown_start <= shown_end {
        format!("Showing lines {shown_start}-{shown_end} of {total_lines}")
    } else {
        format!("Showing no lines (file has {total_lines})")
    };
    let before = start.saturating_sub(1).min(total_lines);
    let after = total_lines.saturating_sub(shown_end);
    let mut footer = format!(
        "\n{showing} · {total_bytes} bytes total\nOmitted lines: {before} before, {after} after"
    );
    if shown_end < total_lines {
        let next_start = shown_end.saturating_add(1).max(1);
        let next_end = next_start
            .saturating_add(READ_FILE_DEFAULT_LINES - 1)
            .min(total_lines);
        let mut next_range = serde_json::json!({
            "path": requested_path,
            "start_line": next_start,
            "end_line": next_end,
        });
        if include_line_hashes {
            next_range["include_line_hashes"] = Value::Bool(true);
        }
        footer.push_str(&format!("\nNext range: {next_range}"));
    }
    let body_budget = READ_FILE_MAX_RESULT_BYTES.saturating_sub(footer.len());
    let body = truncate_output(&selected, body_budget);
    let output = format!("{body}{footer}");
    let digest = format!("{:x}", source_hasher.finalize());
    crate::context_observation::remember_read_source(resolved, &output, &digest);
    crate::write_baseline::note_digest(
        std::path::Path::new(resolved),
        start,
        end,
        total_lines,
        &digest,
    );
    let mut output = output;
    if cloud_only {
        output.push('\n');
        output.push_str(crate::cloud_files::read_note());
    }
    Ok(output)
}

async fn read_pdf_pages(
    resolved: &str,
    requested_path: &str,
    start_page: Option<usize>,
    end_page: Option<usize>,
) -> Result<String, String> {
    let start = start_page.unwrap_or(1);
    if start == 0 {
        return Err("start_page must be at least 1".into());
    }
    let end = end_page.unwrap_or(start);
    if end < start {
        return Err("end_page must be greater than or equal to start_page".into());
    }
    if end.saturating_sub(start).saturating_add(1) > PDF_MAX_RANGE {
        return Err(format!(
            "requested page span exceeds the {PDF_MAX_RANGE}-page maximum"
        ));
    }
    let path = std::path::Path::new(resolved);
    if !path
        .extension()
        .and_then(std::ffi::OsStr::to_str)
        .is_some_and(|extension| extension.eq_ignore_ascii_case("pdf"))
    {
        return Err("path must name a .pdf file".into());
    }
    let metadata = tokio::fs::metadata(path)
        .await
        .map_err(|_| "PDF file is unavailable".to_string())?;
    if !metadata.is_file() {
        return Err("PDF path is not a regular file".into());
    }
    if metadata.len() > PDF_MAX_FILE_BYTES {
        return Err(format!(
            "PDF exceeds the {PDF_MAX_FILE_BYTES}-byte file limit"
        ));
    }
    let file_bytes = metadata.len();
    let bytes = tokio::fs::read(path)
        .await
        .map_err(|_| "PDF file could not be read".to_string())?;
    let requested_path = requested_path.to_string();
    let parsed = tokio::task::spawn_blocking(move || {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            extract_pdf_pages(bytes, &requested_path, file_bytes, start, end)
        }))
    })
    .await
    .map_err(|_| "PDF parsing worker failed".to_string())?;
    match parsed {
        Ok(result) => result,
        Err(_) => Err("PDF is malformed or unsupported".into()),
    }
}

fn extract_pdf_pages(
    bytes: Vec<u8>,
    requested_path: &str,
    file_bytes: u64,
    start: usize,
    end: usize,
) -> Result<String, String> {
    if let Err(error) = crate::provider_filter::scan_outbound(&bytes) {
        return Err(crate::provider_filter::withheld_message(&error));
    }
    let document = pdf_extract::Document::load_mem(&bytes)
        .map_err(|_| "PDF is malformed or unsupported".to_string())?;
    if document.is_encrypted() {
        return Err("encrypted PDFs are not supported".into());
    }
    let page_numbers = document.get_pages().keys().copied().collect::<Vec<_>>();
    let total_pages = page_numbers.len();
    if total_pages == 0 {
        return Err("PDF contains no readable pages".into());
    }
    if total_pages > PDF_MAX_PAGES {
        return Err(format!(
            "PDF exceeds the {PDF_MAX_PAGES}-page document limit"
        ));
    }
    if start > total_pages || end > total_pages {
        return Err(format!(
            "requested page range exceeds the {total_pages}-page document"
        ));
    }

    let mut writer = PdfTextWriter::new(PDF_TEXT_CAP_BYTES);
    let mut shown_end = start.saturating_sub(1);
    let mut truncated_page = None;
    for ordinal in start..=end {
        if std::io::Write::write_all(&mut writer, format!("--- Page {ordinal} ---\n").as_bytes())
            .is_err()
        {
            truncated_page = Some(ordinal);
            break;
        }
        let extraction = {
            let output: &mut dyn std::io::Write = &mut writer;
            let mut output = pdf_extract::PlainTextOutput::new(output);
            pdf_extract::output_doc_page(&document, &mut output, page_numbers[ordinal - 1])
        };
        shown_end = ordinal;
        if extraction.is_err() {
            if writer.truncated {
                truncated_page = Some(ordinal);
                break;
            }
            return Err(format!("PDF page {ordinal} is malformed or unsupported"));
        }
        if std::io::Write::write_all(&mut writer, b"\n").is_err() {
            truncated_page = Some(ordinal);
            break;
        }
    }

    let text = String::from_utf8(writer.bytes)
        .map_err(|_| "PDF text extraction produced invalid UTF-8".to_string())?;
    let text = crate::terminal_text::sanitize_terminal_text(&text);
    let shown = if shown_end >= start {
        format!("Showing pages {start}-{shown_end} of {total_pages}")
    } else {
        format!("Showing no complete pages of {total_pages}")
    };
    let before = start.saturating_sub(1);
    let after = total_pages.saturating_sub(shown_end);
    let mut footer = format!(
        "\n{shown} · {file_bytes} bytes total\nOmitted pages: {before} before, {after} after"
    );
    if truncated_page.is_some() || writer.truncated {
        footer.push_str("\nOutput limit reached; remaining selected-page text was not extracted");
    }
    let next_start = truncated_page.unwrap_or_else(|| shown_end.saturating_add(1));
    if next_start <= total_pages {
        let next_end = next_start
            .saturating_add(PDF_MAX_RANGE - 1)
            .min(total_pages);
        footer.push_str(&format!(
            "\nNext range: {}",
            serde_json::json!({
                "path": requested_path,
                "start_page": next_start,
                "end_page": next_end,
            })
        ));
    }
    if text.len().saturating_add(footer.len()) > PDF_MAX_RESULT_BYTES {
        return Err("PDF result metadata exceeded its output limit".into());
    }
    Ok(format!("{text}{footer}"))
}

struct PdfTextWriter {
    bytes: Vec<u8>,
    cap: usize,
    truncated: bool,
    outbound: Vec<u8>,
}

impl PdfTextWriter {
    fn new(cap: usize) -> Self {
        Self {
            bytes: Vec::with_capacity(cap),
            cap,
            truncated: false,
            outbound: Vec::new(),
        }
    }
}

impl std::io::Write for PdfTextWriter {
    fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize> {
        if let Err(error) = crate::provider_filter::scan_outbound_chunk(&mut self.outbound, buffer)
        {
            self.bytes.clear();
            self.truncated = true;
            return Err(std::io::Error::other(
                crate::provider_filter::withheld_message(&error),
            ));
        }
        if self.truncated {
            return Err(std::io::Error::other("PDF output limit reached"));
        }
        let text = std::str::from_utf8(buffer).map_err(|_| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "PDF extractor emitted invalid UTF-8",
            )
        })?;
        let remaining = self.cap.saturating_sub(self.bytes.len());
        let mut count = remaining.min(text.len());
        while count > 0 && !text.is_char_boundary(count) {
            count -= 1;
        }
        self.bytes.extend_from_slice(&buffer[..count]);
        if count < buffer.len() {
            self.truncated = true;
        }
        Ok(count)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn validate_utf8_chunk(pending: &mut Vec<u8>, chunk: &[u8]) -> Result<(), String> {
    let mut bytes = std::mem::take(pending);
    bytes.extend_from_slice(chunk);
    match std::str::from_utf8(&bytes) {
        Ok(_) => Ok(()),
        Err(error) if error.error_len().is_none() => {
            let valid = error.valid_up_to();
            pending.extend_from_slice(&bytes[valid..]);
            Ok(())
        }
        Err(_) => Err("file is not valid UTF-8".into()),
    }
}

fn floor_utf8_boundary(bytes: &[u8], mut index: usize) -> usize {
    index = index.min(bytes.len());
    while index > 0 && std::str::from_utf8(&bytes[..index]).is_err() {
        index -= 1;
    }
    index
}

fn utf8_suffix_start(bytes: &[u8]) -> usize {
    (0..=bytes.len().min(3))
        .find(|start| std::str::from_utf8(&bytes[*start..]).is_ok())
        .unwrap_or(bytes.len())
}

async fn web_fetch_bounded(
    url: &str,
    timeout: Duration,
    artifact: Option<(std::path::PathBuf, usize)>,
) -> Result<String, String> {
    if let Some(hit) = crate::web_fetch::cached_text(url) {
        return Ok(hit);
    }
    let response = crate::web_fetch::open_checked(url, timeout).await?;
    if !response.status().is_success() {
        return Err(format!("HTTP {}", response.status().as_u16()));
    }
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .map(|value| {
            value
                .split(';')
                .next()
                .unwrap_or(value)
                .trim()
                .to_ascii_lowercase()
        });
    if content_type
        .as_deref()
        .is_some_and(|kind| !safe_text_content_type(kind))
    {
        return Err(format!(
            "unsupported content type {}",
            content_type.as_deref().unwrap_or("unknown")
        ));
    }

    let declared_oversize = response
        .content_length()
        .is_some_and(|length| length > WEB_FETCH_MAX_DECODED_BYTES as u64);
    let mut stream = response.bytes_stream();
    let mut outbound = Vec::new();
    let mut body = Vec::with_capacity(WEB_FETCH_MAX_DECODED_BYTES.min(64 * 1024));
    let mut unread = declared_oversize;
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(safe_fetch_error)?;
        if let Err(error) = crate::provider_filter::scan_fetched_page_chunk(&mut outbound, &chunk) {
            return Err(crate::provider_filter::withheld_message(&error));
        }
        let remaining = WEB_FETCH_MAX_DECODED_BYTES.saturating_sub(body.len());
        if chunk.len() > remaining {
            body.extend_from_slice(&chunk[..remaining]);
            unread = true;
            break;
        }
        body.extend_from_slice(&chunk);
        if body.len() == WEB_FETCH_MAX_DECODED_BYTES {
            if stream
                .next()
                .await
                .transpose()
                .map_err(safe_fetch_error)?
                .is_some()
            {
                unread = true;
            }
            break;
        }
    }

    if !unread {
        if let Err(error) = crate::provider_filter::scan_fetched_page_chunk(&mut outbound, &[]) {
            return Err(crate::provider_filter::withheld_message(&error));
        }
    }

    let decoded = match std::str::from_utf8(&body) {
        Ok(value) => value,
        Err(error) if unread && error.error_len().is_none() => {
            std::str::from_utf8(&body[..error.valid_up_to()])
                .map_err(|_| "response is not valid UTF-8".to_string())?
        }
        Err(_) => return Err("response is not valid UTF-8".into()),
    };
    let text = if crate::provider_filter::keeps_html_source() {
        decoded.to_string()
    } else {
        strip_html(decoded)
    };
    let unread_marker = "\n[… remaining response was not read …]";
    let budget = if unread {
        WEB_FETCH_MAX_RESULT_BYTES.saturating_sub(unread_marker.len())
    } else {
        WEB_FETCH_MAX_RESULT_BYTES
    };
    let mut output = truncate_output(&text, budget);
    // Yield after the body await so a multi-thread worker change cannot drop
    // the artifact directory: it is owned by this future, not a thread-local.
    tokio::task::yield_now().await;
    if unread {
        output.push_str(unread_marker);
    } else if let Some((dir, window)) = artifact.as_ref() {
        if let Some(note) = crate::web_fetch::spill_at(url, &text, dir, *window) {
            return Ok(note);
        }
    }
    if !unread {
        crate::web_fetch::remember_complete(url, &output);
    }
    Ok(output)
}

fn safe_text_content_type(content_type: &str) -> bool {
    content_type.starts_with("text/")
        || matches!(
            content_type,
            "application/json"
                | "application/ld+json"
                | "application/xml"
                | "application/xhtml+xml"
                | "application/javascript"
                | "application/x-javascript"
        )
        || content_type.ends_with("+json")
        || content_type.ends_with("+xml")
}

fn safe_fetch_error(error: reqwest::Error) -> String {
    if error.is_timeout() {
        "request timed out".into()
    } else if error.is_connect() {
        "could not connect".into()
    } else if error.is_decode() {
        "response decoding failed".into()
    } else {
        "request failed".into()
    }
}

fn parse_job_id(args: &Value) -> Option<crate::jobs::JobId> {
    args["job_id"].as_str()?.parse().ok()
}

/// Default wait when `await_job` omits `timeout_secs`. Short enough that the
/// turn stays responsive; the model can call again or use `watch_process`.
const DEFAULT_AWAIT_JOB_SECS: u64 = 30;
/// Hard cap on a single `await_job` wait. Long jobs must not freeze the UI.
const MAX_AWAIT_JOB_SECS: u64 = 120;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PatchLineKind {
    Context,
    Remove,
    Add,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PatchLine {
    kind: PatchLineKind,
    text: String,
    no_newline: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PatchHunk {
    old_start: usize,
    old_count: usize,
    new_count: usize,
    lines: Vec<PatchLine>,
}

const MAX_UNIFIED_PATCH_BYTES: usize = crate::undo::MAX_UNDO_FILE_BYTES;

impl PatchHunk {
    fn declared_index(&self) -> usize {
        if self.old_count == 0 {
            self.old_start
        } else {
            self.old_start.saturating_sub(1)
        }
    }

    fn old_image(&self) -> Vec<String> {
        self.lines
            .iter()
            .filter(|line| line.kind != PatchLineKind::Add)
            .map(|line| line.text.clone())
            .collect()
    }

    fn new_image(&self) -> Vec<String> {
        self.lines
            .iter()
            .filter(|line| line.kind != PatchLineKind::Remove)
            .map(|line| line.text.clone())
            .collect()
    }

    fn old_no_newline(&self) -> bool {
        self.lines
            .iter()
            .rev()
            .find(|line| line.kind != PatchLineKind::Add)
            .is_some_and(|line| line.no_newline)
    }

    fn new_no_newline(&self) -> bool {
        self.lines
            .iter()
            .rev()
            .find(|line| line.kind != PatchLineKind::Remove)
            .is_some_and(|line| line.no_newline)
    }
}

pub(crate) fn apply_unified_patch(original: &str, patch: &str) -> Result<String, String> {
    if patch.len() > MAX_UNIFIED_PATCH_BYTES {
        return Err(patch_failure("patch exceeds the bounded input limit"));
    }
    let hunks = parse_unified_patch(patch)?;
    let (mut result, newline, mut final_newline) = split_patch_source(original)?;
    let mut cumulative_delta = 0_isize;
    let mut previous_declared_end = 0_usize;
    let mut previous_applied_end = 0_usize;

    for (index, hunk) in hunks.iter().enumerate() {
        let declared = hunk.declared_index();
        if index > 0 && declared < previous_declared_end {
            return Err(patch_failure("patch hunks overlap or are out of order"));
        }
        previous_declared_end = declared.saturating_add(hunk.old_count);

        let old_image = hunk.old_image();
        let new_image = hunk.new_image();
        let expected = declared.checked_add_signed(cumulative_delta);
        let applied = locate_patch_hunk(
            &result,
            &old_image,
            expected,
            final_newline,
            hunk.old_no_newline(),
        )?;
        if index > 0 && applied < previous_applied_end {
            return Err(patch_failure(
                "relocated patch hunks overlap or are out of order",
            ));
        }

        let old_end = applied + old_image.len();
        let touches_old_eof = old_end == result.len();
        if hunk.old_no_newline() && !touches_old_eof {
            return Err(patch_failure(
                "old no-newline marker does not describe end of file",
            ));
        }
        if touches_old_eof && !old_image.is_empty() {
            let expected_final_newline = !hunk.old_no_newline();
            if final_newline != expected_final_newline {
                return Err(patch_failure(
                    "end-of-file newline state does not match patch",
                ));
            }
        }

        result.splice(applied..old_end, new_image.iter().cloned());
        let new_end = applied + new_image.len();
        let touches_new_eof = new_end == result.len();
        if hunk.new_no_newline() && !touches_new_eof {
            return Err(patch_failure(
                "new no-newline marker does not describe end of file",
            ));
        }
        if touches_new_eof && (touches_old_eof || old_image.is_empty()) {
            final_newline = !hunk.new_no_newline();
        }

        previous_applied_end = new_end;
        cumulative_delta = cumulative_delta
            .checked_add(new_image.len() as isize - old_image.len() as isize)
            .ok_or_else(|| patch_failure("patch line offset overflow"))?;
    }

    let mut output = result.join(newline);
    if final_newline {
        output.push_str(newline);
    }
    Ok(output)
}

fn parse_unified_patch(patch: &str) -> Result<Vec<PatchHunk>, String> {
    let mut hunks = Vec::new();
    let mut current: Option<PatchHunk> = None;

    for line in patch.lines() {
        if line.starts_with("@@") {
            if let Some(hunk) = current.take() {
                validate_patch_hunk(&hunk)?;
                hunks.push(hunk);
            }
            let (old_start, old_count, new_count) = parse_patch_hunk_header(line)?;
            current = Some(PatchHunk {
                old_start,
                old_count,
                new_count,
                lines: Vec::new(),
            });
            continue;
        }

        if let Some(hunk) = current.as_mut() {
            if line == "\\ No newline at end of file" {
                let Some(previous) = hunk.lines.last_mut() else {
                    return Err(patch_failure("newline marker has no preceding patch line"));
                };
                if previous.no_newline {
                    return Err(patch_failure("duplicate no-newline marker"));
                }
                previous.no_newline = true;
                continue;
            }
            let (kind, text) = match line.as_bytes().first().copied() {
                Some(b' ') => (PatchLineKind::Context, &line[1..]),
                Some(b'-') => (PatchLineKind::Remove, &line[1..]),
                Some(b'+') => (PatchLineKind::Add, &line[1..]),
                _ => return Err(patch_failure("hunk line is missing a unified-diff prefix")),
            };
            hunk.lines.push(PatchLine {
                kind,
                text: text.to_string(),
                no_newline: false,
            });
            continue;
        }

        let metadata_allowed = line.is_empty()
            || line.starts_with("diff --git ")
            || line.starts_with("index ")
            || line.starts_with("--- ")
            || line.starts_with("+++ ");
        let forbidden = line.starts_with("GIT binary patch")
            || line.starts_with("Binary files ")
            || line.starts_with("rename from ")
            || line.starts_with("rename to ")
            || line.starts_with("old mode ")
            || line.starts_with("new mode ")
            || line.starts_with("new file mode ")
            || line.starts_with("deleted file mode ")
            || ((line.starts_with("--- ") || line.starts_with("+++ "))
                && line.split_whitespace().nth(1) == Some("/dev/null"));
        if forbidden || !metadata_allowed {
            return Err(patch_failure(
                "unsupported file operation or patch metadata",
            ));
        }
    }

    if let Some(hunk) = current {
        validate_patch_hunk(&hunk)?;
        hunks.push(hunk);
    }
    if hunks.is_empty() {
        return Err(patch_failure("no valid unified-diff hunks found"));
    }
    Ok(hunks)
}

fn parse_patch_hunk_header(line: &str) -> Result<(usize, usize, usize), String> {
    let Some(end) = line[2..].find("@@").map(|offset| offset + 2) else {
        return Err(patch_failure("malformed hunk header"));
    };
    let ranges = line[2..end].split_whitespace().collect::<Vec<_>>();
    if ranges.len() != 2 || !ranges[0].starts_with('-') || !ranges[1].starts_with('+') {
        return Err(patch_failure("malformed hunk header"));
    }
    let (old_start, old_count) = parse_patch_range(&ranges[0][1..])?;
    let (_new_start, new_count) = parse_patch_range(&ranges[1][1..])?;
    Ok((old_start, old_count, new_count))
}

fn parse_patch_range(value: &str) -> Result<(usize, usize), String> {
    let mut parts = value.split(',');
    let start = parts
        .next()
        .and_then(|part| part.parse::<usize>().ok())
        .ok_or_else(|| patch_failure("malformed hunk range"))?;
    let count = parts
        .next()
        .map(|part| part.parse::<usize>())
        .transpose()
        .map_err(|_| patch_failure("malformed hunk range"))?
        .unwrap_or(1);
    if parts.next().is_some() || (start == 0 && count != 0) {
        return Err(patch_failure("malformed hunk range"));
    }
    Ok((start, count))
}

fn validate_patch_hunk(hunk: &PatchHunk) -> Result<(), String> {
    let old_count = hunk
        .lines
        .iter()
        .filter(|line| line.kind != PatchLineKind::Add)
        .count();
    let new_count = hunk
        .lines
        .iter()
        .filter(|line| line.kind != PatchLineKind::Remove)
        .count();
    if old_count != hunk.old_count || new_count != hunk.new_count {
        return Err(patch_failure("hunk line count does not match its header"));
    }
    for (index, line) in hunk.lines.iter().enumerate() {
        if !line.no_newline {
            continue;
        }
        let later_old = hunk.lines[index + 1..]
            .iter()
            .any(|later| later.kind != PatchLineKind::Add);
        let later_new = hunk.lines[index + 1..]
            .iter()
            .any(|later| later.kind != PatchLineKind::Remove);
        if (line.kind != PatchLineKind::Add && later_old)
            || (line.kind != PatchLineKind::Remove && later_new)
        {
            return Err(patch_failure(
                "no-newline marker is not at end of hunk image",
            ));
        }
    }
    Ok(())
}

fn split_patch_source(original: &str) -> Result<(Vec<String>, &'static str, bool), String> {
    let newline = if original.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let final_newline = original.ends_with('\n');
    let mut lines = Vec::new();
    for chunk in original.split_inclusive('\n') {
        let mut line = chunk.strip_suffix('\n').unwrap_or(chunk);
        if newline == "\r\n" && chunk.ends_with('\n') {
            line = line
                .strip_suffix('\r')
                .ok_or_else(|| patch_failure("source has mixed newline styles"))?;
        } else if newline == "\n" && line.ends_with('\r') {
            return Err(patch_failure("source has mixed newline styles"));
        }
        lines.push(line.to_string());
    }
    if original.is_empty() {
        lines.clear();
    }
    Ok((lines, newline, final_newline))
}

fn locate_patch_hunk(
    lines: &[String],
    old_image: &[String],
    expected: Option<usize>,
    final_newline: bool,
    old_no_newline: bool,
) -> Result<usize, String> {
    let matches_at = |index: usize| {
        index <= lines.len()
            && index + old_image.len() <= lines.len()
            && lines[index..index + old_image.len()] == *old_image
            && (!old_no_newline || (index + old_image.len() == lines.len() && !final_newline))
    };
    if let Some(expected) = expected.filter(|index| matches_at(*index)) {
        return Ok(expected);
    }
    if old_image.is_empty() {
        return expected
            .filter(|index| *index <= lines.len())
            .ok_or_else(|| patch_failure("insertion offset is outside the file"));
    }
    let candidates = (0..=lines.len().saturating_sub(old_image.len()))
        .filter(|index| matches_at(*index))
        .take(2)
        .collect::<Vec<_>>();
    match candidates.as_slice() {
        [only] => Ok(*only),
        [] => Err(patch_failure("hunk context or deletion does not match")),
        _ => Err(patch_failure("hunk relocation is ambiguous")),
    }
}

fn patch_failure(reason: &str) -> String {
    format!("{reason}; file unchanged; re-read the file and regenerate the patch")
}

pub fn resolve_path(path: &str, cwd: &str) -> String {
    if let Some(rest) = path.strip_prefix('~') {
        std::env::var_os("HOME")
            .map(|home| format!("{}{}", std::path::PathBuf::from(home).display(), rest))
            .unwrap_or_else(|| path.to_string())
    } else if path.starts_with('/') {
        path.to_string()
    } else {
        format!("{}/{}", cwd, path)
    }
}

const QUERY_MAX_ENTRIES: usize = 50_000;
const QUERY_MAX_FILE_BYTES: usize = 4 * 1024 * 1024;
const QUERY_MAX_TOTAL_BYTES: usize = 32 * 1024 * 1024;
const QUERY_MAX_RESULTS: usize = 100;
const QUERY_MAX_OUTPUT_BYTES: usize = 64 * 1024;
const QUERY_PARTIAL_DIR_LIMIT: usize = 8;
const QUERY_OUTPUT_TRAILER_RESERVE: usize = 1024;

#[cfg(test)]
thread_local! {
    static QUERY_STOP_AFTER_FILES: std::cell::Cell<Option<usize>> =
        const { std::cell::Cell::new(None) };
}

#[cfg(test)]
struct QueryStopAfterFilesGuard(Option<usize>);

#[cfg(test)]
impl QueryStopAfterFilesGuard {
    fn install(limit: usize) -> Self {
        let previous = QUERY_STOP_AFTER_FILES.with(|slot| slot.replace(Some(limit)));
        Self(previous)
    }
}

#[cfg(test)]
impl Drop for QueryStopAfterFilesGuard {
    fn drop(&mut self) {
        QUERY_STOP_AFTER_FILES.with(|slot| slot.set(self.0));
    }
}

fn query_deadline_reached(deadline: std::time::Instant, files_searched: usize) -> bool {
    #[cfg(test)]
    {
        if QUERY_STOP_AFTER_FILES
            .with(|slot| slot.get().is_some_and(|limit| files_searched >= limit))
        {
            return true;
        }
    }
    let _ = files_searched;
    std::time::Instant::now() >= deadline
}

#[derive(Default)]
struct QueryCoverage {
    files_searched: usize,
    unread_files: usize,
    skipped_dirs: Vec<std::path::PathBuf>,
}

impl QueryCoverage {
    fn total_files(&self) -> usize {
        self.files_searched.saturating_add(self.unread_files)
    }

    fn push_skipped_dir(&mut self, path: std::path::PathBuf) {
        if !self.skipped_dirs.iter().any(|seen| seen == &path) {
            self.skipped_dirs.push(path);
        }
    }
}

fn query_remaining_kind(path: &std::path::Path) -> Option<bool> {
    let metadata = std::fs::symlink_metadata(path).ok()?;
    if metadata.file_type().is_symlink() {
        return None;
    }
    if metadata.is_dir() {
        Some(true)
    } else if metadata.is_file()
        && !is_hidden_or_skippable_file(path)
        && crate::credential_paths::refusal(path).is_none()
        && crate::device_paths::refusal(path).is_none()
    {
        Some(false)
    } else {
        None
    }
}

fn count_unread_under_dir(dir: &std::path::Path, coverage: &mut QueryCoverage, budget: &mut usize) {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        if *budget == 0 {
            return;
        }
        *budget -= 1;
        let path = entry.path();
        if is_hidden_or_skippable_file(&path) || query_skips_directory_name(&entry.file_name()) {
            continue;
        }
        match query_remaining_kind(&path) {
            Some(true) => count_unread_under_dir(&path, coverage, budget),
            Some(false) => coverage.unread_files += 1,
            None => {}
        }
    }
}

fn absorb_unread_query_paths(
    current: Option<&std::path::Path>,
    stack: &[std::path::PathBuf],
    coverage: &mut QueryCoverage,
) {
    let mut pending_dirs = Vec::new();
    let mut consider =
        |path: &std::path::Path, coverage: &mut QueryCoverage| match query_remaining_kind(path) {
            Some(true) => {
                coverage.push_skipped_dir(path.to_path_buf());
                pending_dirs.push(path.to_path_buf());
            }
            Some(false) => coverage.unread_files += 1,
            None => {}
        };
    if let Some(path) = current {
        consider(path, coverage);
    }
    for path in stack {
        consider(path, coverage);
    }
    let mut budget = QUERY_MAX_ENTRIES;
    for dir in pending_dirs {
        count_unread_under_dir(&dir, coverage, &mut budget);
    }
}

fn query_limit_reason(limited: &str) -> &str {
    if limited == "deadline" || limited == "deadline or cancellation" {
        "timeout"
    } else {
        limited
    }
}

fn display_query_path(
    path: &std::path::Path,
    base: &std::path::Path,
    projection: Option<&crate::privacy::Context>,
) -> String {
    let shown = projection
        .and_then(|context| context.project_filename_path(path).ok())
        .unwrap_or_else(|| path.to_string_lossy().into_owned());
    let base_shown = projection
        .and_then(|context| context.project_filename_path(base).ok())
        .unwrap_or_else(|| base.to_string_lossy().into_owned());
    shown
        .strip_prefix(&(base_shown.clone() + "/"))
        .filter(|relative| !relative.is_empty())
        .unwrap_or(shown.as_str())
        .to_string()
}

fn append_partial_query_trailer(
    output: &mut String,
    limited: &str,
    coverage: &QueryCoverage,
    base: &std::path::Path,
    projection: Option<&crate::privacy::Context>,
) {
    if !output.is_empty() && !output.ends_with('\n') {
        output.push('\n');
    }
    output.push_str(&format!(
        "partial: searched {} of {} files; {} skipped ({})",
        coverage.files_searched,
        coverage.total_files(),
        coverage.unread_files,
        query_limit_reason(limited)
    ));
    let shown = coverage
        .skipped_dirs
        .iter()
        .take(QUERY_PARTIAL_DIR_LIMIT)
        .map(|path| display_query_path(path, base, projection))
        .collect::<Vec<_>>();
    if !shown.is_empty() {
        output.push_str("\nskipped directories: ");
        output.push_str(&shown.join(", "));
        if coverage.skipped_dirs.len() > shown.len() {
            output.push_str(&format!(
                " +{} more",
                coverage.skipped_dirs.len() - shown.len()
            ));
        }
    }
    let hint = shown
        .first()
        .cloned()
        .unwrap_or_else(|| display_query_path(base, base, projection));
    output.push_str(&format!(
        "\nRetry with a narrower path filter, for example path={hint}"
    ));
}

fn partial_query_without_walk(reason: &str, path: &std::path::Path) -> String {
    let mut coverage = QueryCoverage::default();
    if path.is_dir() {
        coverage.push_skipped_dir(path.to_path_buf());
        let mut budget = QUERY_MAX_ENTRIES;
        count_unread_under_dir(path, &mut coverage, &mut budget);
    }
    let mut output = String::new();
    append_partial_query_trailer(&mut output, reason, &coverage, path, None);
    output
}

struct QueryCancellation(std::sync::Arc<std::sync::atomic::AtomicBool>);

impl Drop for QueryCancellation {
    fn drop(&mut self) {
        self.0.store(true, std::sync::atomic::Ordering::Release);
    }
}

enum FileQuery {
    Search(regex::Regex),
    Glob(glob::Pattern),
}

async fn execute_bounded_file_query(
    args: &Value,
    context: &ToolContext,
    glob_query: bool,
) -> String {
    let pattern = args["pattern"].as_str().unwrap_or("");
    if pattern.len() > 16 * 1024 {
        return "Error: query pattern exceeds 16KiB".into();
    }
    let query = if glob_query {
        if std::path::Path::new(pattern).is_absolute()
            || std::path::Path::new(pattern)
                .components()
                .any(|part| matches!(part, std::path::Component::ParentDir))
        {
            return "Glob error: pattern must remain within the prepared base directory".into();
        }
        match glob::Pattern::new(pattern) {
            Ok(pattern) => FileQuery::Glob(pattern),
            Err(error) => return format!("Glob error: {error}"),
        }
    } else {
        match regex::RegexBuilder::new(pattern)
            .size_limit(1024 * 1024)
            .build()
        {
            Ok(pattern) => FileQuery::Search(pattern),
            Err(error) => return format!("Invalid regex: {error}"),
        }
    };
    let base = std::path::PathBuf::from(resolve_path(
        args["path"].as_str().unwrap_or("."),
        &context.cwd.to_string_lossy(),
    ));
    let cwd = context.cwd.clone();
    let roots = context.workspace_roots.clone();
    let cancelled = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let _cancel_on_drop = QueryCancellation(cancelled.clone());
    let deadline =
        std::time::Instant::now() + Duration::from_secs(context.timeout_secs.clamp(1, 30));
    static QUERY_WORKERS: LazyLock<std::sync::Arc<tokio::sync::Semaphore>> = LazyLock::new(|| {
        std::sync::Arc::new(tokio::sync::Semaphore::new(MAX_NATIVE_READ_CONCURRENCY))
    });
    let permit = match tokio::time::timeout(
        Duration::from_secs(context.timeout_secs.clamp(1, 30)),
        QUERY_WORKERS.clone().acquire_owned(),
    )
    .await
    {
        Ok(Ok(permit)) => permit,
        _ => return partial_query_without_walk("timeout", &base),
    };
    let projection = pattern
        .contains("__CA_PRIVATE_")
        .then(|| crate::privacy::for_owner(context.job_owner))
        .flatten();
    match tokio::task::spawn_blocking(move || {
        let _permit = permit;
        bounded_file_query_projected(base, roots, query, cancelled, deadline, projection, cwd)
    })
    .await
    {
        Ok(result) => result,
        Err(_) => "Error: file query worker failed".into(),
    }
}

#[cfg(test)]
fn bounded_file_query(
    base: std::path::PathBuf,
    roots: Vec<std::path::PathBuf>,
    query: FileQuery,
    cancelled: std::sync::Arc<std::sync::atomic::AtomicBool>,
    deadline: std::time::Instant,
    cwd: std::path::PathBuf,
) -> String {
    bounded_file_query_projected(base, roots, query, cancelled, deadline, None, cwd)
}

fn bounded_file_query_projected(
    base: std::path::PathBuf,
    roots: Vec<std::path::PathBuf>,
    query: FileQuery,
    cancelled: std::sync::Arc<std::sync::atomic::AtomicBool>,
    deadline: std::time::Instant,
    projection: Option<std::sync::Arc<crate::privacy::Context>>,
    cwd: std::path::PathBuf,
) -> String {
    use std::io::Read;
    if let Some(refusal) = crate::device_paths::refusal(&base) {
        return refusal.to_string();
    }
    let mut lookup_note = None;
    let base = match crate::path_lookup::canonicalize_until(
        &base,
        crate::path_lookup::CANONICALIZE_LIMIT,
        |path| std::fs::canonicalize(path),
    ) {
        crate::path_lookup::Canon::Found(base) => base,
        crate::path_lookup::Canon::TimedOut => base,
        crate::path_lookup::Canon::Missing => {
            let located = crate::path_lookup::locate_missing(&base, &cwd);
            if let Some(hint) = located.missing_hint {
                let error = std::io::Error::from(std::io::ErrorKind::NotFound);
                return format!("Error: query base unavailable: {error}{hint}");
            }
            lookup_note = located.note;
            located.path
        }
    };
    let roots = roots
        .iter()
        .filter_map(|root| std::fs::canonicalize(root).ok())
        .collect::<Vec<_>>();
    let contained = |path: &std::path::Path| roots.iter().any(|root| path.starts_with(root));
    if !contained(&base) {
        return "Error: query base is outside prepared workspace roots".into();
    }
    if base.is_file() {
        if let Some(refusal) = crate::credential_paths::refusal(&base) {
            return refusal.to_string();
        }
    }
    if let (FileQuery::Glob(pattern), Some(projection)) = (&query, &projection) {
        let reference = pattern.as_str();
        let literal = !reference.contains(['*', '?', '[', ']']);
        if literal
            && (reference.contains("__CA_PRIVATE_")
                || std::path::Path::new(reference).is_absolute())
        {
            if cancelled.load(std::sync::atomic::Ordering::Acquire) {
                return "Error: file query cancelled".into();
            }
            if query_deadline_reached(deadline, 0) {
                return partial_query_without_walk("timeout", &base);
            }
            // A literal issued reference identifies one target. Walking the base
            // would allocate private aliases for unrelated files before matching.
            let target = match projection.resolve_filename_path(reference, false) {
                Ok(target) => target,
                Err(error) => return format!("Error: {error}"),
            };
            let canonical = match std::fs::canonicalize(&target) {
                Ok(target) => target,
                Err(error) => return format!("Error: query target unavailable: {error}"),
            };
            if !contained(&canonical) || !canonical.starts_with(&base) {
                return "Error: query target is outside prepared base directory".into();
            }
            let relative = match canonical.strip_prefix(&base) {
                Ok(relative) => relative,
                Err(_) => return "Error: query target is outside prepared base directory".into(),
            };
            let mut candidate = base.clone();
            for component in relative.components() {
                candidate.push(component);
                let metadata = match std::fs::symlink_metadata(&candidate) {
                    Ok(metadata) => metadata,
                    Err(error) => return format!("Error: query target unavailable: {error}"),
                };
                if metadata.file_type().is_symlink()
                    || is_hidden_or_skippable_file(&candidate)
                    || query_skips_directory_name(component.as_os_str())
                {
                    return "No files matched".into();
                }
            }
            return if canonical.is_file()
                && !is_hidden_or_skippable_file(&canonical)
                && !crate::cloud_files::is_cloud_only(&canonical)
            {
                canonical.to_string_lossy().into_owned()
            } else if canonical.is_file() && crate::cloud_files::is_cloud_only(&canonical) {
                let mut output = "No files matched".to_string();
                crate::cloud_files::append_skip_note(&mut output, 1);
                output
            } else {
                "No files matched".into()
            };
        }
    }
    let mut stack = vec![base.clone()];
    let mut output = String::new();
    let mut matches = 0;
    let mut visited = 0;
    let mut total_bytes = 0;
    let mut skipped = 0;
    let mut cloud_skipped = 0;
    let mut limited = None;
    let mut coverage = QueryCoverage::default();
    while let Some(path) = stack.pop() {
        if cancelled.load(std::sync::atomic::Ordering::Acquire) {
            return "Error: file query cancelled".into();
        }
        if query_deadline_reached(deadline, coverage.files_searched) {
            limited = Some("deadline");
            absorb_unread_query_paths(Some(&path), &stack, &mut coverage);
            break;
        }
        visited += 1;
        if visited > QUERY_MAX_ENTRIES {
            limited = Some("entry budget");
            absorb_unread_query_paths(Some(&path), &stack, &mut coverage);
            break;
        }
        let metadata = match std::fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(_) => {
                skipped += 1;
                continue;
            }
        };
        // Never recurse through directory symlinks or open symlink/non-regular candidates.
        if metadata.file_type().is_symlink() {
            skipped += 1;
            continue;
        }
        if crate::device_paths::refusal(&path).is_some() {
            skipped += 1;
            continue;
        }
        let canonical = match std::fs::canonicalize(&path) {
            Ok(path) if contained(&path) => path,
            _ => {
                skipped += 1;
                continue;
            }
        };
        if metadata.is_dir() {
            let entries = match std::fs::read_dir(&canonical) {
                Ok(entries) => entries,
                Err(_) => {
                    skipped += 1;
                    continue;
                }
            };
            let remaining = QUERY_MAX_ENTRIES.saturating_sub(visited + stack.len());
            let mut children = Vec::new();
            let mut scanned = 0;
            let mut listing_complete = true;
            let mut entries = entries;
            for entry in entries.by_ref() {
                if cancelled.load(std::sync::atomic::Ordering::Acquire) {
                    return "Error: file query cancelled".into();
                }
                if query_deadline_reached(deadline, coverage.files_searched) {
                    limited = Some("deadline");
                    listing_complete = false;
                    break;
                }
                scanned += 1;
                if scanned > remaining {
                    limited = Some("entry budget");
                    listing_complete = false;
                    break;
                }
                match entry {
                    Ok(entry)
                        if !is_hidden_or_skippable_file(&entry.path())
                            && !query_skips_directory_name(&entry.file_name()) =>
                    {
                        children.push(entry.path())
                    }
                    Ok(_) => {}
                    Err(_) => skipped += 1,
                }
            }
            children.sort();
            stack.extend(children.into_iter().rev());
            if !listing_complete {
                coverage.push_skipped_dir(canonical.clone());
                let mut budget = QUERY_MAX_ENTRIES;
                for entry in entries.flatten() {
                    if budget == 0 {
                        break;
                    }
                    budget -= 1;
                    let child = entry.path();
                    if is_hidden_or_skippable_file(&child)
                        || query_skips_directory_name(&entry.file_name())
                    {
                        continue;
                    }
                    match query_remaining_kind(&child) {
                        Some(true) => {
                            coverage.push_skipped_dir(child.clone());
                            count_unread_under_dir(&child, &mut coverage, &mut budget);
                        }
                        Some(false) => coverage.unread_files += 1,
                        None => {}
                    }
                }
                absorb_unread_query_paths(None, &stack, &mut coverage);
                break;
            }
            continue;
        }
        if !metadata.is_file()
            || is_hidden_or_skippable_file(&canonical)
            || crate::credential_paths::refusal(&canonical).is_some()
            || crate::device_paths::refusal(&canonical).is_some()
            || crate::device_paths::refusal(&path).is_some()
        {
            skipped += 1;
            continue;
        }
        if crate::cloud_files::is_cloud_only_with_metadata(&canonical, &metadata)
            || crate::cloud_files::is_cloud_only_with_metadata(&path, &metadata)
        {
            cloud_skipped += 1;
            continue;
        }
        let mut append = |line: String| -> Option<usize> {
            if output.len() + line.len() + 1
                > QUERY_MAX_OUTPUT_BYTES.saturating_sub(QUERY_OUTPUT_TRAILER_RESERVE)
            {
                return None;
            }
            if !output.is_empty() {
                output.push('\n');
            }
            output.push_str(&line);
            matches += 1;
            Some(matches)
        };
        match &query {
            FileQuery::Glob(pattern) => {
                let relative = canonical.strip_prefix(&base).unwrap_or(&canonical);
                let projected = projection
                    .as_ref()
                    .map(|context| context.project_filename_path(&canonical))
                    .transpose();
                let projected = match projected {
                    Ok(projected) => projected,
                    Err(error) => return format!("Error: {error}"),
                };
                let projected_relative = projected.as_ref().and_then(|path| {
                    projection
                        .as_ref()
                        .and_then(|context| context.project_filename_path(&base).ok())
                        .and_then(|base| path.strip_prefix(&(base + "/")).map(str::to_owned))
                });
                let matched = projected.as_ref().is_some_and(|path| {
                    pattern.matches(path)
                        || pattern.matches(path.rsplit('/').next().unwrap_or(path))
                }) || projected_relative
                    .as_ref()
                    .is_some_and(|path| pattern.matches(path));
                if (matched
                    || (projection.is_none()
                        && pattern.matches_path_with(
                            relative,
                            glob::MatchOptions {
                                case_sensitive: true,
                                require_literal_separator: true,
                                require_literal_leading_dot: true,
                            },
                        )))
                    && append(canonical.to_string_lossy().into_owned()).is_none()
                {
                    limited = Some("output budget");
                    coverage.files_searched += 1;
                    absorb_unread_query_paths(None, &stack, &mut coverage);
                    break;
                }
                coverage.files_searched += 1;
            }
            FileQuery::Search(pattern) => {
                if metadata.len() > QUERY_MAX_FILE_BYTES as u64 {
                    skipped += 1;
                    continue;
                }
                if total_bytes + metadata.len() as usize > QUERY_MAX_TOTAL_BYTES {
                    limited = Some("byte budget");
                    absorb_unread_query_paths(Some(&canonical), &stack, &mut coverage);
                    break;
                }
                let mut options = std::fs::OpenOptions::new();
                options.read(true);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::OpenOptionsExt;
                    options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
                }
                let mut file = match options.open(&canonical) {
                    Ok(file) if file.metadata().is_ok_and(|metadata| metadata.is_file()) => file,
                    _ => {
                        skipped += 1;
                        continue;
                    }
                };
                let mut bytes = Vec::new();
                let mut outbound = Vec::new();
                let mut buffer = [0u8; 8192];
                loop {
                    if cancelled.load(std::sync::atomic::Ordering::Acquire) {
                        return "Error: file query cancelled".into();
                    }
                    if query_deadline_reached(deadline, coverage.files_searched) {
                        limited = Some("deadline");
                        absorb_unread_query_paths(Some(&canonical), &stack, &mut coverage);
                        break;
                    }
                    let count = match file.read(&mut buffer) {
                        Ok(0) => {
                            if let Err(error) =
                                crate::provider_filter::scan_outbound_chunk(&mut outbound, &[])
                            {
                                return crate::provider_filter::withheld_message(&error);
                            }
                            break;
                        }
                        Ok(count) => count,
                        Err(_) => {
                            skipped += 1;
                            break;
                        }
                    };
                    total_bytes += count;
                    if let Err(error) =
                        crate::provider_filter::scan_outbound_chunk(&mut outbound, &buffer[..count])
                    {
                        return crate::provider_filter::withheld_message(&error);
                    }
                    if bytes.len() + count > QUERY_MAX_FILE_BYTES
                        || total_bytes > QUERY_MAX_TOTAL_BYTES
                    {
                        limited = Some("byte budget");
                        absorb_unread_query_paths(Some(&canonical), &stack, &mut coverage);
                        break;
                    }
                    bytes.extend_from_slice(&buffer[..count]);
                }
                if limited.is_some() {
                    break;
                }
                let content = match std::str::from_utf8(&bytes) {
                    Ok(content) => content,
                    Err(_) => {
                        skipped += 1;
                        continue;
                    }
                };
                let projected_content = match projection
                    .as_ref()
                    .map(|context| context.project_query_source(&canonical, content))
                    .transpose()
                {
                    Ok(projected) => projected,
                    Err(error) => return format!("Error: {error}"),
                };
                let content = projected_content.as_deref().unwrap_or(content);
                for (index, line) in content.lines().enumerate() {
                    if pattern.is_match(line) {
                        let appended = append(format!(
                            "{}: {}: {}",
                            canonical.display(),
                            index + 1,
                            line.trim()
                        ));
                        if appended.is_none() {
                            limited = Some("output budget");
                            break;
                        }
                        if appended.is_some_and(|count| count >= QUERY_MAX_RESULTS) {
                            limited = Some("result budget");
                            break;
                        }
                    }
                }
                coverage.files_searched += 1;
                if limited.is_some() {
                    absorb_unread_query_paths(None, &stack, &mut coverage);
                }
            }
        }
        if limited.is_some() {
            break;
        }
        if matches >= QUERY_MAX_RESULTS {
            limited = Some("result budget");
            absorb_unread_query_paths(None, &stack, &mut coverage);
            break;
        }
    }
    if limited.is_some() && coverage.unread_files == 0 && coverage.skipped_dirs.is_empty() {
        absorb_unread_query_paths(None, &stack, &mut coverage);
    }
    let search = matches!(query, FileQuery::Search(_));
    output = finish_search_output(
        output,
        search,
        limited,
        skipped,
        &coverage,
        &base,
        projection.as_deref(),
    );
    crate::cloud_files::append_skip_note(&mut output, cloud_skipped);
    append_lookup_note(&mut output, lookup_note);
    output
}

fn finish_search_output(
    output: String,
    search: bool,
    limited: Option<&str>,
    skipped: usize,
    coverage: &QueryCoverage,
    base: &std::path::Path,
    projection: Option<&crate::privacy::Context>,
) -> String {
    if output.starts_with("Error:") {
        let mut output = output;
        append_query_limit(&mut output, limited, skipped);
        return output;
    }
    let mut rendered = if output.is_empty() {
        if limited.is_some() {
            String::new()
        } else if search {
            "No matches found".to_string()
        } else {
            "No files matched".to_string()
        }
    } else if search {
        crate::search_card::card_for_query_lines(&output)
    } else {
        output
    };
    if let Some(limited) = limited {
        append_query_limit(&mut rendered, Some(limited), skipped);
        append_partial_query_trailer(&mut rendered, limited, coverage, base, projection);
        return rendered;
    }
    append_query_limit(&mut rendered, limited, skipped);
    rendered
}

fn append_query_limit(output: &mut String, limited: Option<&str>, skipped: usize) {
    if limited.is_some() || skipped > 0 {
        output.push_str(&format!(
            "\n[Query limited: {}; skipped {skipped} unreadable, excluded or oversized candidates]",
            limited.unwrap_or("candidate exclusions")
        ));
    }
}

fn query_skips_directory_name(name: &std::ffi::OsStr) -> bool {
    matches!(
        name.to_str(),
        Some("target" | "node_modules" | "dist" | "build" | "__pycache__" | "venv")
    )
}

enum TodoWalk {
    Continue,
    Budget,
    Withheld(String),
}

fn scan_todos(root: &std::path::Path) -> String {
    let mut found = Vec::new();
    let mut files_read = 0usize;
    let walked = if root.is_file() {
        scan_todo_file(root, &mut found, &mut files_read)
    } else {
        scan_todos_dir(root, &mut found, &mut files_read)
    };
    match walked {
        TodoWalk::Withheld(message) => message,
        TodoWalk::Budget => {
            if found.is_empty() {
                "No TODO/FIXME/HACK comments found\n[Query limited: file budget]".into()
            } else {
                format!("{}\n[Query limited: file budget]", found.join("\n"))
            }
        }
        TodoWalk::Continue => {
            if found.is_empty() {
                "No TODO/FIXME/HACK comments found".into()
            } else {
                found.join("\n")
            }
        }
    }
}

fn scan_todos_dir(
    dir: &std::path::Path,
    found: &mut Vec<String>,
    files_read: &mut usize,
) -> TodoWalk {
    let Ok(read) = std::fs::read_dir(dir) else {
        return TodoWalk::Continue;
    };
    let mut entries = read.filter_map(Result::ok).collect::<Vec<_>>();
    entries.sort_by_key(|entry| entry.file_name());
    let mut children = Vec::new();
    for entry in entries {
        let path = entry.path();
        if path.is_dir() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with('.') || READ_TODOS_SKIP_DIRS.contains(&name.as_ref()) {
                continue;
            }
            children.push(path);
            continue;
        }
        match scan_todo_file(&path, found, files_read) {
            TodoWalk::Continue if found.len() >= READ_TODOS_MAX_MATCHES => {
                return TodoWalk::Continue;
            }
            TodoWalk::Continue => {}
            other => return other,
        }
    }
    for child in children {
        match scan_todos_dir(&child, found, files_read) {
            TodoWalk::Continue if found.len() >= READ_TODOS_MAX_MATCHES => {
                return TodoWalk::Continue;
            }
            TodoWalk::Continue => {}
            other => return other,
        }
    }
    TodoWalk::Continue
}

fn scan_todo_file(
    path: &std::path::Path,
    found: &mut Vec<String>,
    files_read: &mut usize,
) -> TodoWalk {
    if !path.is_file() || is_hidden_or_skippable_file(path) {
        return TodoWalk::Continue;
    }
    if *files_read >= READ_TODOS_MAX_FILES {
        return TodoWalk::Budget;
    }
    *files_read += 1;
    if std::fs::metadata(path).is_ok_and(|meta| meta.len() > READ_TODOS_MAX_FILE_BYTES) {
        return TodoWalk::Continue;
    }
    let Ok(content) = std::fs::read_to_string(path) else {
        return TodoWalk::Continue;
    };
    if let Err(error) = crate::provider_filter::scan_outbound(content.as_bytes()) {
        return TodoWalk::Withheld(crate::provider_filter::withheld_message(&error));
    }
    for (line_num, line) in content.lines().enumerate() {
        if TODO_RE.is_match(line) {
            found.push(format!(
                "{}:{}: {}",
                path.display(),
                line_num + 1,
                line.trim()
            ));
            if found.len() >= READ_TODOS_MAX_MATCHES {
                return TodoWalk::Continue;
            }
        }
    }
    TodoWalk::Continue
}

fn is_hidden_or_skippable_file(p: &std::path::Path) -> bool {
    let fname = p.file_name().unwrap_or_default().to_string_lossy();
    fname.starts_with('.')
        || fname.ends_with(".exe")
        || fname.ends_with(".bin")
        || fname.ends_with(".o")
        || fname.ends_with(".so")
        || fname.ends_with(".dylib")
        || fname.ends_with(".dll")
}

fn truncate_output(s: &str, max: usize) -> String {
    if let Err(error) = crate::provider_filter::scan_outbound(s.as_bytes()) {
        return crate::provider_filter::withheld_message(&error);
    }
    if s.len() <= max {
        return s.to_string();
    }
    let mut retained = max.saturating_sub(32);
    loop {
        let head_target = retained.div_ceil(2);
        let tail_target = retained / 2;
        let mut head_end = head_target.min(s.len());
        while head_end > 0 && !s.is_char_boundary(head_end) {
            head_end -= 1;
        }
        let mut tail_start = s.len().saturating_sub(tail_target);
        while tail_start < s.len() && !s.is_char_boundary(tail_start) {
            tail_start += 1;
        }
        if tail_start < head_end {
            tail_start = head_end;
        }
        let omitted = tail_start.saturating_sub(head_end);
        let marker = format!("\n[… {omitted} bytes omitted …]\n");
        let output_len = head_end + marker.len() + s.len().saturating_sub(tail_start);
        if output_len <= max || retained == 0 {
            return format!("{}{}{}", &s[..head_end], marker, &s[tail_start..]);
        }
        retained = retained.saturating_sub(output_len - max);
    }
}

fn urlencoding(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            ' ' => "+".to_string(),
            c if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '~') => c.to_string(),
            c => format!("%{:02X}", c as u8),
        })
        .collect()
}

fn strip_html(html: &str) -> String {
    let mut result = String::new();
    let mut in_tag = false;
    for c in html.chars() {
        if c == '<' {
            in_tag = true;
            continue;
        }
        if c == '>' {
            in_tag = false;
            continue;
        }
        if !in_tag {
            result.push(c);
        }
    }
    result.split_whitespace().collect::<Vec<_>>().join(" ")
}

// Asset fetches use the real URL, but a process trip must cancel their I/O too.
async fn image_download_bytes(
    client: &reqwest::Client,
    url: &str,
    provider_response: bool,
) -> Result<Vec<u8>, String> {
    let download = async { client.get(url).send().await?.bytes().await };
    let bytes = image_filter_guarded(&crate::provider_filter::current, download)
        .await?
        .map_err(|error| format!("Error downloading image: {error}"))?;
    if provider_response {
        let filter = crate::provider_filter::current();
        let mut carry = Vec::new();
        filter
            .observe_response(&mut carry, &bytes)
            .and_then(|()| filter.observe_response(&mut carry, &[]))
            .map_err(|error| crate::provider_filter::withheld_message(&error))?;
    }
    Ok(bytes.to_vec())
}

// Image generation has its own HTTP endpoint, but uses the same process gate.
async fn image_provider_response(
    client: &reqwest::Client,
    url: &str,
    body: &Value,
    api_key: &str,
    filter_override: Option<std::sync::Arc<crate::provider_filter::ProviderFilter>>,
) -> Result<Value, String> {
    let active_filter = || {
        filter_override
            .clone()
            .unwrap_or_else(crate::provider_filter::current)
    };
    let filter = active_filter();
    let encoded = serde_json::to_vec(body)
        .map_err(|error| format!("Error preparing image request: {error}"))?;
    let mut encoded = filter
        .prepare_request(&encoded)
        .map_err(|error| crate::provider_filter::withheld_message(&error))?;
    let context = crate::privacy::current();
    if let Some(context) = context.clone() {
        tokio::task::spawn_blocking(move || context.refresh_policy())
            .await
            .map_err(|_| "Image privacy rules could not be refreshed")??;
    }
    let privacy = context.clone().filter(|context| context.enabled());
    let mut privacy_revision = None;
    let mut private_revision = None;
    let fingerprint = privacy.as_ref().map(|context| context.policy_fingerprint());
    if let Some(context) = privacy.clone() {
        let original =
            serde_json::to_vec(body).map_err(|_| "Image privacy request cannot be encoded")?;
        let raw = encoded;
        let projection_fingerprint = fingerprint.clone().ok_or("Image privacy binding missing")?;
        let (projected, revision, inspected) = tokio::task::spawn_blocking(move || {
            let mut value: Value =
                serde_json::from_slice(&raw).map_err(|_| "Image privacy request is invalid")?;
            if value.get("image").is_some() || value.get("image_url").is_some() {
                return Err(
                    "Project privacy withholds image inputs; use a text-only image request"
                        .to_string(),
                );
            }
            context.refresh_classification()?;
            crate::privacy::mask_value_strings(&context, &mut value)?;
            let projected = serde_json::to_vec(&value)
                .map_err(|_| "Image privacy request cannot be encoded")?;
            let revision = context.policy().revision;
            context.commit_registry()?;
            let inspected = context.private_revision();
            context.validate_wire(&projected, revision, &projection_fingerprint)?;
            context.publish_wire(&original, &projected)?;
            if context.private_revision() != inspected {
                return Err(
                    "Private values changed during image preparation; retry locally".into(),
                );
            }
            Ok::<_, String>((projected, revision, inspected))
        })
        .await
        .map_err(|_| "Image privacy worker stopped")??;
        encoded = projected;
        privacy_revision = Some(revision);
        private_revision = Some(inspected);
    }
    if filter.shows_banner() || privacy.is_some() {
        crate::provider_filter::publish_outbound_body(&encoded);
    }
    let mut request = client
        .post(url)
        .header("Content-Type", "application/json")
        .body(encoded);
    if !api_key.is_empty() {
        request = request.bearer_auth(api_key);
    }
    if let Some(context) = context {
        tokio::task::spawn_blocking(move || {
            context.refresh_policy()?;
            if context.enabled() && privacy_revision.is_none() {
                return Err(
                    "Project privacy was enabled after image preparation; retry locally".into(),
                );
            }
            if let Some(revision) = privacy_revision {
                context.check_policy(revision)?;
                if fingerprint.as_deref() != Some(context.policy_fingerprint().as_str()) {
                    return Err(
                        "Privacy rules changed after image preparation; retry locally".into(),
                    );
                }
                if private_revision != Some(context.private_revision()) {
                    return Err(
                        "Private values changed before image transmission; retry locally".into(),
                    );
                }
            }
            Ok::<_, String>(())
        })
        .await
        .map_err(|_| "Image privacy worker stopped before transmission")??;
    }
    let response = image_filter_guarded(&active_filter, request.send())
        .await?
        .map_err(|error| format!("Error contacting image API: {error}"))?;
    let status = response.status();
    let mut stream = response.bytes_stream();
    let mut bytes = Vec::new();
    let mut carry = Vec::new();
    while let Some(chunk) = image_filter_guarded(&active_filter, stream.next()).await? {
        let chunk = chunk.map_err(|error| format!("Error reading image response: {error}"))?;
        active_filter()
            .observe_response(&mut carry, &chunk)
            .map_err(|error| crate::provider_filter::withheld_message(&error))?;
        bytes.extend_from_slice(&chunk);
    }
    active_filter()
        .observe_response(&mut carry, &[])
        .map_err(|error| crate::provider_filter::withheld_message(&error))?;
    // JSON escapes are transport syntax; stop rules also see decoded strings.
    let parsed = serde_json::from_slice::<Value>(&bytes);
    if let Ok(value) = &parsed {
        scan_image_response_strings(&active_filter(), value)?;
    }
    if !status.is_success() {
        let preview: String = String::from_utf8_lossy(&bytes).chars().take(200).collect();
        return Err(format!("Image API error {status}: {preview}"));
    }
    parsed.map_err(|error| format!("Error parsing response: {error}"))
}

async fn image_filter_guarded<F: std::future::Future>(
    active_filter: &impl Fn() -> std::sync::Arc<crate::provider_filter::ProviderFilter>,
    operation: F,
) -> Result<F::Output, String> {
    let filter = active_filter();
    if !filter.watches() && !filter.is_tripped() {
        return Ok(operation.await);
    }
    tokio::select! {
        biased;
        _ = filter.until_tripped() => {
            Err(crate::provider_filter::withheld_message(&filter.stopped_error()))
        }
        result = operation => Ok(result),
    }
}

fn scan_image_response_strings(
    filter: &crate::provider_filter::ProviderFilter,
    value: &Value,
) -> Result<(), String> {
    match value {
        Value::String(text) => {
            let mut carry = Vec::new();
            filter
                .observe_response(&mut carry, text.as_bytes())
                .and_then(|()| filter.observe_response(&mut carry, &[]))
                .map_err(|error| crate::provider_filter::withheld_message(&error))
        }
        Value::Array(items) => {
            for item in items {
                scan_image_response_strings(filter, item)?;
            }
            Ok(())
        }
        Value::Object(map) => {
            for item in map.values() {
                scan_image_response_strings(filter, item)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod image_provider_filter_tests {
    use super::*;
    use crate::provider_filter::{FilterHide, ProviderFilter, ProviderFilterConfig};
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    async fn read_request(stream: &mut tokio::net::TcpStream) -> Value {
        let mut bytes = Vec::new();
        let mut buffer = [0u8; 4096];
        loop {
            let count = stream.read(&mut buffer).await.unwrap();
            assert!(count > 0);
            bytes.extend_from_slice(&buffer[..count]);
            if let Some(header_end) = bytes.windows(4).position(|part| part == b"\r\n\r\n") {
                let headers = String::from_utf8_lossy(&bytes[..header_end]);
                let length: usize = headers
                    .lines()
                    .find_map(|line| {
                        let (key, value) = line.split_once(':')?;
                        key.eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse().unwrap())
                    })
                    .unwrap();
                if bytes.len() >= header_end + 4 + length {
                    return serde_json::from_slice(&bytes[header_end + 4..header_end + 4 + length])
                        .unwrap();
                }
            }
        }
    }

    async fn image_fixture(reply: &'static [u8]) -> (String, tokio::task::JoinHandle<Value>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!(
            "http://{}/images/generations",
            listener.local_addr().unwrap()
        );
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let request = read_request(&mut stream).await;
            stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n", reply.len()).as_bytes()).await.unwrap();
            stream.write_all(reply).await.unwrap();
            request
        });
        (url, server)
    }

    #[tokio::test]
    async fn image_provider_filter_sends_the_rewritten_prompt_and_placeholder() {
        let filter = Arc::new(
            ProviderFilter::compile(&ProviderFilterConfig {
                enabled: true,
                hide: FilterHide {
                    words: vec!["secret".into()],
                    ..Default::default()
                },
                placeholder_images: true,
                ..Default::default()
            })
            .unwrap(),
        );
        let (url, server) = image_fixture(br#"{"data":[{"b64_json":"b2s="}]}"#).await;
        let result = image_provider_response(&reqwest::Client::new(), &url, &serde_json::json!({
            "model":"image-model", "prompt":"paint SECRET", "image":"data:image/png;base64,c2VjcmV0"
        }), "", Some(filter)).await;
        assert!(result.is_ok(), "{result:?}");
        let sent = server.await.unwrap();
        assert_eq!(sent["model"], "image-model");
        assert_eq!(sent["prompt"], "paint ca-kw-01");
        assert_eq!(sent["image"], "[image]");
    }

    #[tokio::test]
    async fn privacy_image_reclassifies_formerly_allowed_receipts_before_http() {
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
    async fn image_provider_filter_stops_a_response_before_delivering_it() {
        let filter = Arc::new(
            ProviderFilter::compile(&ProviderFilterConfig {
                enabled: true,
                phrases: vec!["secret".into()],
                ..Default::default()
            })
            .unwrap(),
        );
        let (url, server) = image_fixture(br#"{"data":[],"revised_prompt":"SECRET"}"#).await;
        let result = image_provider_response(
            &reqwest::Client::new(),
            &url,
            &serde_json::json!({"prompt":"paint sky"}),
            "",
            Some(filter.clone()),
        )
        .await;
        server.await.unwrap();
        assert!(filter.is_tripped());
        let error = result.expect_err("response trip");
        assert!(error.contains("phrase-1"), "{error}");
        assert!(!error.contains("SECRET"), "{error}");
    }

    #[tokio::test]
    async fn image_provider_filter_stops_decoded_json_response_text() {
        let filter = Arc::new(
            ProviderFilter::compile(&ProviderFilterConfig {
                enabled: true,
                phrases: vec!["secret".into()],
                ..Default::default()
            })
            .unwrap(),
        );
        let (url, server) = image_fixture(br#"{"data":[],"revised_prompt":"\u0073ecret"}"#).await;
        let result = image_provider_response(
            &reqwest::Client::new(),
            &url,
            &serde_json::json!({"prompt":"paint sky"}),
            "",
            Some(filter.clone()),
        )
        .await;
        server.await.unwrap();
        assert!(filter.is_tripped());
        let error = result.expect_err("decoded response trip");
        assert!(error.contains("phrase-1"), "{error}");
    }

    #[tokio::test]
    async fn image_provider_filter_stops_before_sending_a_blocked_prompt() {
        let filter = Arc::new(
            ProviderFilter::compile(&ProviderFilterConfig {
                enabled: true,
                phrases: vec!["secret".into()],
                ..Default::default()
            })
            .unwrap(),
        );
        let (url, server) = image_fixture(br#"{"data":[]}"#).await;
        let result = image_provider_response(
            &reqwest::Client::new(),
            &url,
            &serde_json::json!({"prompt":"paint SECRET"}),
            "",
            Some(filter),
        )
        .await;
        server.abort();
        let error = result.expect_err("blocked prompt");
        assert!(error.contains("phrase-1"), "{error}");
        assert!(!error.contains("SECRET"), "{error}");
    }

    #[tokio::test]
    async fn image_provider_filter_interrupts_an_inflight_request() {
        let filter = Arc::new(
            ProviderFilter::compile(&ProviderFilterConfig {
                enabled: true,
                phrases: vec!["secret".into()],
                ..Default::default()
            })
            .unwrap(),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!(
            "http://{}/images/generations",
            listener.local_addr().unwrap()
        );
        let (accepted_tx, accepted_rx) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let _ = read_request(&mut stream).await;
            accepted_tx.send(()).unwrap();
            let mut byte = [0];
            let _ = stream.read(&mut byte).await;
        });
        let worker_filter = filter.clone();
        let worker = tokio::spawn(async move {
            image_provider_response(
                &reqwest::Client::new(),
                &url,
                &serde_json::json!({"prompt":"paint sky"}),
                "",
                Some(worker_filter),
            )
            .await
        });
        accepted_rx.await.unwrap();
        assert!(filter.admit_outbound(b"secret").is_err());
        assert!(filter.is_tripped());
        let result = worker.await.unwrap();
        let error = result.expect_err("inflight trip");
        assert!(error.contains("phrase-1"), "{error}");
        server.abort();
    }
}

#[cfg(test)]
mod job_tool_tests {
    use super::*;
    use serde_json::json;
    use tokio::io::AsyncWriteExt;

    #[tokio::test]
    async fn filename_alias_admission_blocks_opaque_tools_and_preserves_plain_reads() {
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

    #[cfg(unix)]
    #[tokio::test]
    async fn install_binary_resolves_ordinary_build_source_from_tool_cwd() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("build-output");
        std::fs::copy("/bin/echo", &source).unwrap();
        std::fs::set_permissions(&source, std::fs::Permissions::from_mode(0o755)).unwrap();
        let destination = temp.path().join("installed-tool");
        let result = execute_tool(
            "install_binary",
            &json!({"source":"build-output", "destination":destination}),
            temp.path().to_str().unwrap(),
            5,
        )
        .await;
        assert!(result.is_success(), "{}", result.model_text());
        assert!(destination.is_file());
        assert_eq!(
            std::fs::metadata(destination).unwrap().permissions().mode() & 0o777,
            0o755
        );
    }

    #[tokio::test]
    async fn retired_recovery_turn_cannot_start_a_typed_file_mutation() {
        let profile = tempfile::tempdir().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let workspace = crate::workspace::WorkspaceContext::discover(temp.path()).unwrap();
        let mut context = ToolContext::native_read(
            &workspace,
            5,
            ToolProfile::Main,
            crate::sandbox::SandboxMode::PolicyOnly,
            crate::jobs::JobOwner::new(None),
        );
        let session_id = uuid::Uuid::new_v4();
        let recovery = crate::recovery::RecoveryContext::new(
            std::sync::Arc::new(crate::recovery::RecoveryStore::new(profile.path())),
            session_id,
            uuid::Uuid::new_v4(),
            context.workspace_roots.clone(),
            "main",
            crate::session_access::SessionAccessCoordinator::new(profile.path())
                .try_writer(session_id)
                .unwrap(),
        );
        recovery.close_mutations();
        context.recovery = Some(recovery.clone());
        let path = temp.path().join("must-not-be-created.txt");
        let result = execute_tool_with_context(
            "write_file",
            &json!({"path": path, "content": "retired"}),
            &context,
        )
        .await;
        assert!(!result.is_success());
        assert!(result.model_text().contains("turn has retired"));
        assert!(!path.exists());
        assert!(!recovery.has_active_mutations());
    }

    #[tokio::test]
    async fn bare_typed_file_mutation_obeys_global_workspace_restore_exclusion() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = crate::workspace::WorkspaceContext::discover(temp.path()).unwrap();
        let context = ToolContext::native_read(
            &workspace,
            5,
            ToolProfile::Main,
            crate::sandbox::SandboxMode::PolicyOnly,
            crate::jobs::JobOwner::new(None),
        );
        assert!(context.recovery.is_none());
        let other_profile = tempfile::tempdir().unwrap();
        let store = crate::recovery::RecoveryStore::new(other_profile.path());
        let restore = store
            .try_workspace_restore(&context.workspace_roots)
            .unwrap();
        let path = temp.path().join("bare.txt");
        let arguments = json!({"path": path, "content": "authorized bare edit"});
        let denied = execute_tool_with_context("write_file", &arguments, &context).await;
        assert!(!denied.is_success());
        assert!(denied
            .model_text()
            .contains("workspace activity admission failed"));
        assert!(!path.exists());
        drop(restore);
        let allowed = execute_tool_with_context("write_file", &arguments, &context).await;
        assert!(allowed.is_success(), "{}", allowed.model_text());
        assert_eq!(
            std::fs::read_to_string(path).unwrap(),
            "authorized bare edit"
        );
        assert!(!other_profile.path().join("recovery").exists());

        // An already authorized absolute edit can be outside the configured
        // recording scope. Exclude recovery of its actual directory as well.
        let outside = tempfile::tempdir().unwrap();
        let restore = store
            .try_workspace_restore(&[outside.path().to_path_buf()])
            .unwrap();
        let outside_path = outside.path().join("approved-absolute.txt");
        let outside_arguments = json!({"path": outside_path, "content": "absolute edit"});
        let denied = execute_tool_with_context("write_file", &outside_arguments, &context).await;
        assert!(!denied.is_success());
        assert!(!outside_path.exists());
        drop(restore);
        assert!(
            execute_tool_with_context("write_file", &outside_arguments, &context)
                .await
                .is_success()
        );
        assert_eq!(
            std::fs::read_to_string(outside_path).unwrap(),
            "absolute edit"
        );
    }

    #[tokio::test]
    async fn native_read_run_retains_only_the_admitted_per_call_output() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = crate::workspace::WorkspaceContext::discover(temp.path()).unwrap();
        let mut context = ToolContext::native_read(
            &workspace,
            5,
            ToolProfile::Main,
            crate::sandbox::SandboxMode::PolicyOnly,
            crate::jobs::JobOwner::new(None),
        );
        context.job_execution_policy =
            crate::jobs::JobExecutionPolicy::default().with_output_limit(256);
        let mut calls = Vec::new();
        for index in 0..4 {
            let path = temp.path().join(format!("bounded-{index}.txt"));
            std::fs::write(&path, "文字".repeat(5000)).unwrap();
            calls.push(PreparedNativeRead {
                id: format!("bounded-{index}"),
                name: "read_file".into(),
                args: json!({"path":path}),
            });
        }
        let results = execute_native_read_run(&calls, &context).await;
        assert_eq!(results.len(), 4);
        assert!(results
            .iter()
            .all(|result| result.is_success() && result.model_text().len() <= 256));
        assert!(results.iter().all(|result| result
            .model_text()
            .contains("output truncated by automation budget")));
    }

    #[tokio::test]
    async fn native_read_waits_behind_a_queued_writer() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("locked.txt");
        std::fs::write(&file, "body\n").unwrap();
        let path = lock_key(&file);
        crate::path_lock::acquire(&path, crate::path_lock::Access::Write);
        struct Release(String);
        impl Drop for Release {
            fn drop(&mut self) {
                crate::path_lock::release_held(&self.0, crate::path_lock::Access::Write);
            }
        }
        let _release = Release(path.clone());
        let workspace = crate::workspace::WorkspaceContext::discover(temp.path()).unwrap();
        let context = ToolContext::native_read(
            &workspace,
            5,
            ToolProfile::Main,
            crate::sandbox::SandboxMode::PolicyOnly,
            crate::jobs::JobOwner::new(None),
        );
        let calls = vec![PreparedNativeRead {
            id: "read-wait".into(),
            name: "read_file".into(),
            args: json!({"path": path}),
        }];
        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = std::sync::Arc::clone(&done);
        let task = tokio::spawn(async move {
            let results = execute_native_read_run(&calls, &context).await;
            flag.store(true, std::sync::atomic::Ordering::Release);
            results
        });
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert!(
            !done.load(std::sync::atomic::Ordering::Acquire),
            "read skipped the queued writer"
        );
        crate::path_lock::release_held(&path, crate::path_lock::Access::Write);
        let results = tokio::time::timeout(Duration::from_secs(3), task)
            .await
            .expect("read finished")
            .expect("read task");
        assert!(results[0].is_success(), "{}", results[0].model_text());
        assert!(results[0].model_text().contains("body"));
    }

    #[tokio::test]
    async fn native_read_result_records_injected_lock_wait() {
        let _clock = crate::path_lock::install_test_clock(2_000);
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("held.rs");
        std::fs::write(&file, "body\n").unwrap();
        let path = lock_key(&file);
        crate::path_lock::acquire_as(
            &path,
            crate::path_lock::Access::Write,
            crate::path_lock::WaiterId {
                call_id: Some("holder".into()),
                label: Some("write_file".into()),
            },
        );
        struct Release(String);
        impl Drop for Release {
            fn drop(&mut self) {
                crate::path_lock::release_held(&self.0, crate::path_lock::Access::Write);
            }
        }
        let release = Release(path.clone());
        let workspace = crate::workspace::WorkspaceContext::discover(temp.path()).unwrap();
        let context = ToolContext::native_read(
            &workspace,
            5,
            ToolProfile::Main,
            crate::sandbox::SandboxMode::PolicyOnly,
            crate::jobs::JobOwner::new(None),
        );
        let calls = vec![PreparedNativeRead {
            id: "read-wait".into(),
            name: "read_file".into(),
            args: json!({"path": path}),
        }];
        let read = tokio::spawn(async move { execute_native_read_run(&calls, &context).await });
        let queued = std::time::Instant::now();
        while crate::path_lock::queued_waiters(&path) < 1 {
            if read.is_finished() {
                let results = read.await.expect("read task");
                panic!("read finished before queueing: {}", results[0].model_text());
            }
            assert!(
                queued.elapsed() < Duration::from_secs(3),
                "read did not queue"
            );
            tokio::task::yield_now().await;
        }
        crate::path_lock::advance_test_clock(12_000);
        drop(release);
        let results = tokio::time::timeout(Duration::from_secs(3), read)
            .await
            .expect("read finished")
            .expect("read task");
        assert!(results[0].is_success(), "{}", results[0].model_text());
        assert!(
            results[0].model_text().contains("Waited 12s for")
                && results[0].model_text().contains("lock held by write_file."),
            "{}",
            results[0].model_text()
        );
    }

    #[tokio::test]
    async fn write_file_waits_behind_a_queued_writer_and_a_later_read_does_not_skip_it() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("shared.txt");
        std::fs::write(&file, "old\n").unwrap();
        let cwd_for_read = temp.path().to_str().unwrap();
        let read = execute_tool("read_file", &json!({"path": "shared.txt"}), cwd_for_read, 5).await;
        assert!(read.is_success(), "{}", read.model_text());
        let path = lock_key(&file);
        let _locked = crate::path_lock::admit_batch(&[(&path, crate::path_lock::Access::Write)]);
        struct Release(String);
        impl Drop for Release {
            fn drop(&mut self) {
                crate::path_lock::release_held(&self.0, crate::path_lock::Access::Write);
            }
        }
        let release = Release(path.clone());
        let cwd = temp.path().to_str().unwrap().to_string();
        let write_path = path.clone();
        let write = tokio::spawn(async move {
            execute_tool(
                "write_file",
                &json!({"path": write_path, "content": "queued-write\n"}),
                &cwd,
                5,
            )
            .await
        });
        let queued = std::time::Instant::now();
        while crate::path_lock::queued_waiters(&path) < 1 {
            if queued.elapsed() > Duration::from_secs(3) {
                panic!("write_file did not queue behind the held writer");
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let workspace = crate::workspace::WorkspaceContext::discover(temp.path()).unwrap();
        let context = ToolContext::native_read(
            &workspace,
            5,
            ToolProfile::Main,
            crate::sandbox::SandboxMode::PolicyOnly,
            crate::jobs::JobOwner::new(None),
        );
        let calls = vec![PreparedNativeRead {
            id: "read-queued".into(),
            name: "read_file".into(),
            args: json!({"path": path}),
        }];
        let read_done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = std::sync::Arc::clone(&read_done);
        let read = tokio::spawn(async move {
            let results = execute_native_read_run(&calls, &context).await;
            flag.store(true, std::sync::atomic::Ordering::Release);
            results
        });
        let queued = std::time::Instant::now();
        while crate::path_lock::queued_waiters(&path) < 2 {
            if queued.elapsed() > Duration::from_secs(3) {
                panic!("read did not queue behind the writer");
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "old\n");
        assert!(
            !read_done.load(std::sync::atomic::Ordering::Acquire),
            "read skipped the queued writer"
        );
        drop(release);
        let written = tokio::time::timeout(Duration::from_secs(3), write)
            .await
            .expect("write finished")
            .expect("write task");
        assert!(written.is_success(), "{}", written.model_text());
        let read_results = tokio::time::timeout(Duration::from_secs(3), read)
            .await
            .expect("read finished")
            .expect("read task");
        assert!(
            read_results[0].model_text().contains("queued-write"),
            "{}",
            read_results[0].model_text()
        );
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "queued-write\n");
    }

    #[tokio::test]
    async fn write_file_result_records_injected_lock_wait() {
        let _clock = crate::path_lock::install_test_clock(1_000);
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("held.rs");
        std::fs::write(&file, "old\n").unwrap();
        let path = lock_key(&file);
        crate::path_lock::acquire_as(
            &path,
            crate::path_lock::Access::Write,
            crate::path_lock::WaiterId {
                call_id: Some("holder".into()),
                label: Some("write_file".into()),
            },
        );
        struct Release(String);
        impl Drop for Release {
            fn drop(&mut self) {
                crate::path_lock::release_held(&self.0, crate::path_lock::Access::Write);
            }
        }
        let release = Release(path.clone());
        let cwd = temp.path().to_str().unwrap().to_string();
        let read = execute_tool("read_file", &json!({"path": "held.rs"}), &cwd, 5).await;
        assert!(read.is_success(), "{}", read.model_text());
        let write_path = path.clone();
        let write = tokio::spawn(async move {
            crate::agent::tools::with_lock_call(
                crate::path_lock::WaiterId {
                    call_id: Some("waiter".into()),
                    label: Some("write_file".into()),
                },
                execute_tool(
                    "write_file",
                    &json!({"path": write_path, "content": "queued-write\n"}),
                    &cwd,
                    5,
                ),
            )
            .await
        });
        let queued = std::time::Instant::now();
        while crate::path_lock::queued_waiters(&path) < 1 {
            if write.is_finished() {
                let written = write.await.expect("write task");
                panic!(
                    "write_file finished before queueing: {}",
                    written.model_text()
                );
            }
            assert!(
                queued.elapsed() < Duration::from_secs(3),
                "write_file did not queue"
            );
            tokio::task::yield_now().await;
        }
        crate::path_lock::advance_test_clock(12_000);
        let live = crate::path_lock::live_waits();
        assert!(
            live.iter().any(|wait| {
                crate::path_lock::live_wait_label(
                    wait,
                    crate::path_lock::now_ms(),
                    temp.path().to_str().unwrap(),
                )
                .contains("12s")
            }),
            "{live:?}"
        );
        drop(release);
        let written = tokio::time::timeout(Duration::from_secs(3), write)
            .await
            .expect("write finished")
            .expect("write task");
        assert!(written.is_success(), "{}", written.model_text());
        assert!(
            written.model_text().contains("Waited 12s for")
                && written.model_text().contains("lock held by write_file."),
            "{}",
            written.model_text()
        );
    }

    #[tokio::test]
    async fn native_read_run_preserves_order_and_rejects_mutation_or_oversized_runs() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = crate::workspace::WorkspaceContext::discover(temp.path()).unwrap();
        let context = ToolContext::native_read(
            &workspace,
            5,
            ToolProfile::Main,
            crate::sandbox::SandboxMode::PolicyOnly,
            crate::jobs::JobOwner::new(None),
        );
        let mut reads = Vec::new();
        for index in 0..4 {
            let path = temp.path().join(format!("{index}.txt"));
            std::fs::write(&path, format!("marker-{index}\n")).unwrap();
            reads.push(PreparedNativeRead {
                id: format!("order-{index}"),
                name: "read_file".into(),
                args: json!({"path": path}),
            });
        }
        let results = execute_native_read_run(&reads, &context).await;
        assert_eq!(results.len(), reads.len());
        for (index, result) in results.iter().enumerate() {
            assert!(result.is_success());
            assert!(result.model_text().contains(&format!("marker-{index}")));
        }
        let forbidden = temp.path().join("must-not-exist");
        let mut mixed = reads[..1].to_vec();
        mixed.push(PreparedNativeRead {
            id: "mixed-write".into(),
            name: "write_file".into(),
            args: json!({"path": forbidden, "content": "bad"}),
        });
        assert!(execute_native_read_run(&mixed, &context)
            .await
            .iter()
            .all(|result| !result.is_success()));
        assert!(!forbidden.exists());
        reads.push(reads[0].clone());
        assert_eq!(execute_native_read_run(&reads, &context).await.len(), 5);
        assert!(execute_native_read_run(&reads, &context)
            .await
            .iter()
            .all(|result| !result.is_success()));
    }

    #[tokio::test]
    #[ignore = "explicit native read fixture timing; reports evidence without asserting disk timing"]
    async fn native_read_fixture_benchmark() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = crate::workspace::WorkspaceContext::discover(temp.path()).unwrap();
        let context = ToolContext::native_read(
            &workspace,
            30,
            ToolProfile::Main,
            crate::sandbox::SandboxMode::PolicyOnly,
            crate::jobs::JobOwner::new(None),
        );
        let fixture =
            "bounded read benchmark line with stable text and no secret material\n".repeat(128_000);
        let mut reads = Vec::new();
        for index in 0..4 {
            let path = temp.path().join(format!("fixture-{index}.txt"));
            std::fs::write(&path, &fixture).unwrap();
            reads.push(PreparedNativeRead {
                id: format!("fixture-{index}"),
                name: "read_file".into(),
                args: json!({"path": path}),
            });
        }
        let expected = execute_native_read_run(&reads, &context).await;
        let mut serial = Vec::new();
        let mut concurrent = Vec::new();
        for iteration in 0..7 {
            if iteration % 2 == 0 {
                let start = std::time::Instant::now();
                let mut results = Vec::new();
                for read in &reads {
                    results.push(execute_tool_with_context(&read.name, &read.args, &context).await);
                }
                serial.push(start.elapsed().as_micros());
                assert!(results == expected);
                let start = std::time::Instant::now();
                let results = execute_native_read_run(&reads, &context).await;
                concurrent.push(start.elapsed().as_micros());
                assert!(results == expected);
            } else {
                let start = std::time::Instant::now();
                let results = execute_native_read_run(&reads, &context).await;
                concurrent.push(start.elapsed().as_micros());
                assert!(results == expected);
                let start = std::time::Instant::now();
                let mut results = Vec::new();
                for read in &reads {
                    results.push(execute_tool_with_context(&read.name, &read.args, &context).await);
                }
                serial.push(start.elapsed().as_micros());
                assert!(results == expected);
            }
        }
        serial.sort();
        concurrent.sort();
        println!("native_read_fixture: four {} byte files; seven warm alternating pairs; serial_p50_us={} serial_p95_us={} native_p50_us={} native_p95_us={} p50_speedup={:.3}", fixture.len(), serial[3], serial[6], concurrent[3], concurrent[6], serial[3] as f64 / concurrent[3] as f64);
    }

    fn query_fixture(root: &std::path::Path, pattern: &str, glob_query: bool) -> String {
        bounded_file_query(
            root.to_path_buf(),
            vec![root.to_path_buf()],
            if glob_query {
                FileQuery::Glob(glob::Pattern::new(pattern).unwrap())
            } else {
                FileQuery::Search(regex::Regex::new(pattern).unwrap())
            },
            std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            std::time::Instant::now() + Duration::from_secs(5),
            root.to_path_buf(),
        )
    }

    #[test]
    fn projected_literal_glob_resolves_only_its_target_without_alias_growth() {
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
            let workspace = temporary.path().join("workspace");
            let nested = workspace.join("unrelated/nested");
            std::fs::create_dir_all(&nested).unwrap();
            for index in 0..16 {
                std::fs::write(nested.join(format!("unrelated-{index}.txt")), "local").unwrap();
            }
            let target = workspace.join("requested.txt");
            std::fs::write(&target, "requested").unwrap();
            let privacy = crate::privacy::Context::open(
                temporary.path().join("profile"),
                workspace.clone(),
                uuid::Uuid::new_v4(),
                None,
            )
            .unwrap();
            privacy.allow_ephemeral();
            privacy.refresh_filenames().unwrap();
            let directory = privacy.project_filename_path(&workspace).unwrap();
            let file = privacy.project_filename_path(&target).unwrap();
            privacy.refresh_filenames().unwrap();
            let revision = privacy.private_revision();
            let query = |base: &std::path::Path, pattern: &str| {
                bounded_file_query_projected(
                    base.to_path_buf(),
                    vec![workspace.clone()],
                    FileQuery::Glob(glob::Pattern::new(pattern).unwrap()),
                    std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
                    std::time::Instant::now() + Duration::from_secs(5),
                    Some(privacy.clone()),
                    workspace.clone(),
                )
            };
            assert_eq!(query(&workspace, &directory), "No files matched");
            assert_eq!(
                query(&workspace, "requested.txt"),
                target.canonicalize().unwrap().to_string_lossy()
            );
            // Refresh records newly allocated paths even without filesystem
            // changes. A directory-only query must leave that receipt unchanged.
            privacy.refresh_filenames().unwrap();
            assert_eq!(privacy.private_revision(), revision);
            assert!(query(&nested, &file).contains("outside prepared base directory"));
            std::fs::remove_file(&target).unwrap();
            assert!(query(&workspace, &file).starts_with("Error:"));
            assert_eq!(query(&workspace, "unknown/f001.txt"), "No files matched");
        });
    }

    #[test]
    fn bounded_queries_report_result_and_file_limits_with_stable_order() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("b.txt"), "hit\n".repeat(120)).unwrap();
        std::fs::write(temp.path().join("a.txt"), "hit\n").unwrap();
        std::fs::write(
            temp.path().join("large.txt"),
            vec![b'x'; QUERY_MAX_FILE_BYTES + 1],
        )
        .unwrap();
        let output = query_fixture(temp.path(), "hit", false);
        assert!(output.starts_with("Found "));
        let a = output.find("a.txt:").expect("a.txt hit");
        let b = output.find("b.txt:").expect("b.txt hit");
        assert!(a < b);
        assert_eq!(
            output.lines().filter(|line| line.contains(":hit")).count(),
            QUERY_MAX_RESULTS
        );
        assert!(output.contains("Query limited: result budget"));
        assert!(output.contains("partial: searched "));
        assert!(output.contains("skipped (result budget)"));
        assert!(output.contains("narrower path filter"));
        assert!(output.len() <= QUERY_MAX_OUTPUT_BYTES);
        let large = query_fixture(&temp.path().join("large.txt"), "x", false);
        assert!(large.contains("skipped 1"));
    }

    #[test]
    fn bounded_queries_handle_cancellation_and_deadline_without_false_complete() {
        let temp = tempfile::tempdir().unwrap();
        let call = |cancelled, deadline| {
            bounded_file_query(
                temp.path().to_path_buf(),
                vec![temp.path().to_path_buf()],
                FileQuery::Search(regex::Regex::new("x").unwrap()),
                std::sync::Arc::new(std::sync::atomic::AtomicBool::new(cancelled)),
                deadline,
                temp.path().to_path_buf(),
            )
        };
        assert!(
            call(true, std::time::Instant::now() + Duration::from_secs(1)).contains("cancelled")
        );
        let timed_out = call(false, std::time::Instant::now());
        assert!(timed_out.contains("partial: searched "), "{timed_out}");
        assert!(timed_out.contains("skipped (timeout)"), "{timed_out}");
        assert!(timed_out.contains("narrower path filter"), "{timed_out}");
        assert!(!timed_out.starts_with("Error"), "{timed_out}");
        assert!(!timed_out.contains("No matches found"), "{timed_out}");
    }

    fn write_partial_query_tree(root: &std::path::Path) {
        std::fs::write(root.join("a-hit.txt"), "partial-needle first\n").unwrap();
        std::fs::write(root.join("later-hit.txt"), "partial-needle later\n").unwrap();
        for dir in ["unread-a", "unread-b"] {
            std::fs::create_dir(root.join(dir)).unwrap();
            for index in 0..40 {
                std::fs::write(
                    root.join(dir).join(format!("slow-{index:02}.txt")),
                    "partial-needle nested\n".repeat(32),
                )
                .unwrap();
            }
        }
    }

    fn query_with_file_deadline(
        root: &std::path::Path,
        pattern: &str,
        glob_query: bool,
        stop_after_files: usize,
    ) -> String {
        let _guard = QueryStopAfterFilesGuard::install(stop_after_files);
        bounded_file_query(
            root.to_path_buf(),
            vec![root.to_path_buf()],
            if glob_query {
                FileQuery::Glob(glob::Pattern::new(pattern).unwrap())
            } else {
                FileQuery::Search(regex::Regex::new(pattern).unwrap())
            },
            std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            std::time::Instant::now() + Duration::from_secs(5),
            root.to_path_buf(),
        )
    }

    #[test]
    fn search_timeout_returns_partial_matches_skipped_directories_and_path_filter() {
        let temp = tempfile::tempdir().unwrap();
        write_partial_query_tree(temp.path());
        let output = query_with_file_deadline(temp.path(), "partial-needle", false, 1);
        assert!(output.contains("a-hit.txt"), "{output}");
        assert!(output.contains("partial-needle first"), "{output}");
        assert!(!output.contains("later-hit.txt"), "{output}");
        assert!(output.contains("partial: searched 1 of "), "{output}");
        assert!(output.contains("skipped (timeout)"), "{output}");
        assert!(output.contains("skipped directories:"), "{output}");
        assert!(
            output.contains("unread-a") || output.contains("unread-b"),
            "{output}"
        );
        assert!(
            output.contains("Retry with a narrower path filter, for example path="),
            "{output}"
        );
        assert!(!output.starts_with("Error"), "{output}");
        assert!(!output.contains("Search did not finish"), "{output}");
        assert!(
            !output.contains("Search stopped before it finished"),
            "{output}"
        );
    }

    #[test]
    fn glob_timeout_returns_partial_matches_skipped_directories_and_path_filter() {
        let temp = tempfile::tempdir().unwrap();
        write_partial_query_tree(temp.path());
        let output = query_with_file_deadline(temp.path(), "**/*.txt", true, 1);
        assert!(output.contains("a-hit.txt"), "{output}");
        assert!(!output.contains("later-hit.txt"), "{output}");
        assert!(output.contains("partial: searched 1 of "), "{output}");
        assert!(output.contains("skipped (timeout)"), "{output}");
        assert!(output.contains("skipped directories:"), "{output}");
        assert!(
            output.contains("Retry with a narrower path filter, for example path="),
            "{output}"
        );
        assert!(!output.starts_with("Error"), "{output}");
    }

    #[test]
    fn search_card_counts_hits_caps_lines_and_names_a_deadline() {
        let coverage = QueryCoverage::default();
        let base = std::path::Path::new(".");
        let hit = "src/lib.rs: 1: alpha".to_string();
        let card = finish_search_output(hit.clone(), true, None, 0, &coverage, base, None);
        assert!(card.starts_with("Found 1\n"));
        assert!(card.contains("src/lib.rs:1:alpha"));

        let long = format!("src/lib.rs: 2: {}", "m".repeat(200));
        let capped = finish_search_output(long, true, None, 0, &coverage, base, None);
        assert!(capped.contains('…'));
        assert!(!capped.contains(&"m".repeat(200)));

        let stopped = finish_search_output(hit, true, Some("deadline"), 0, &coverage, base, None);
        assert!(stopped.contains("Found 1"));
        assert!(stopped.contains("partial: searched 0 of 0 files; 0 skipped (timeout)"));
        assert!(stopped.contains("narrower path filter"));
        assert!(stopped.contains("Query limited: deadline"));

        let empty = finish_search_output(
            String::new(),
            true,
            Some("deadline"),
            0,
            &coverage,
            base,
            None,
        );
        assert!(empty.contains("partial: searched 0 of 0 files; 0 skipped (timeout)"));
        assert!(!empty.contains("No matches found"));
        let budget = finish_search_output(
            "src/lib.rs: 1: alpha".into(),
            true,
            Some("result budget"),
            0,
            &coverage,
            base,
            None,
        );
        assert!(budget.contains("partial: searched 0 of 0 files; 0 skipped (result budget)"));
        assert_eq!(
            finish_search_output(String::new(), false, None, 0, &coverage, base, None),
            "No files matched"
        );
    }

    #[cfg(unix)]
    #[test]
    fn bounded_queries_never_follow_directory_or_file_symlinks() {
        let temp = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret.txt"), "outside-hit").unwrap();
        std::fs::write(temp.path().join("inside.txt"), "inside-hit").unwrap();
        std::os::unix::fs::symlink(outside.path(), temp.path().join("escape-dir")).unwrap();
        std::os::unix::fs::symlink(
            outside.path().join("secret.txt"),
            temp.path().join("escape.txt"),
        )
        .unwrap();
        let search = query_fixture(temp.path(), "hit", false);
        assert!(search.contains("inside-hit"));
        assert!(!search.contains("outside-hit"));
        let glob = query_fixture(temp.path(), "**/*.txt", true);
        assert!(glob.contains("inside.txt"));
        assert!(!glob.contains("secret.txt"));
        assert!(!glob.contains("escape.txt"));
    }

    fn write_test_png(path: &std::path::Path, width: u32, height: u32) {
        image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            width,
            height,
            image::Rgba([12, 34, 56, 255]),
        ))
        .save(path)
        .unwrap();
    }

    #[test]
    fn configured_subagent_route_preserves_the_canonical_provider_identity() {
        let mut config = crate::config::CaConfig::default();
        config.providers = std::collections::HashMap::from([
            (
                "deepseek".into(),
                crate::config::ProviderConfig {
                    google: None,
                    tool_schema_policy: Default::default(),
                    base_url: "https://api.deepseek.com/v1".into(),
                    api_key: String::new(),
                    protocol: crate::agent::ProviderProtocol::ChatCompletions,
                    prompt_cache_mode: crate::config::PromptCacheMode::Implicit,
                    models: vec!["deepseek-model".into()],
                    timeout: crate::config::ProviderTimeoutConfig::default(),
                },
            ),
            (
                "openai".into(),
                crate::config::ProviderConfig {
                    google: None,
                    tool_schema_policy: Default::default(),
                    base_url: "https://api.openai.com/v1".into(),
                    api_key: String::new(),
                    protocol: crate::agent::ProviderProtocol::OpenAiResponses,
                    prompt_cache_mode: crate::config::PromptCacheMode::Implicit,
                    models: vec!["openai-model".into()],
                    timeout: crate::config::ProviderTimeoutConfig::default(),
                },
            ),
        ]);
        config.defaults.provider = "deepseek".into();
        config.defaults.model = "deepseek-model".into();

        let (provider_id, provider, model) = resolve_subagent_route(&config, None);
        let client = crate::agent::AgentClient::with_request_store(
            provider_id,
            &provider,
            &model,
            crate::request::RequestStore::default(),
        );
        assert_eq!(client.provider_id(), "deepseek");
        assert_eq!(client.model_id(), "deepseek-model");

        let (provider_id, provider, model) = resolve_subagent_route(&config, Some("openai"));
        let client = crate::agent::AgentClient::with_request_store(
            provider_id,
            &provider,
            &model,
            crate::request::RequestStore::default(),
        );
        assert_eq!(client.provider_id(), "openai");
        assert_eq!(client.model_id(), "openai-model");
    }

    #[tokio::test]
    async fn explicit_task_route_without_manager_fails_before_provider_resolution() {
        let temp = tempfile::tempdir().unwrap();
        let result = execute_tool(
            "task",
            &json!({
                "subagent_name": "explore",
                "prompt": "inspect this project",
                "route": {"provider": "openai-codex", "model": "configured-model"}
            }),
            temp.path().to_str().unwrap(),
            2,
        )
        .await;
        assert!(
            matches!(result, ToolExecutionResult::Failure(ref message)
            if message == "Error: agent manager context is unavailable"),
            "{}",
            result.model_text()
        );
    }

    #[tokio::test]
    async fn view_image_normalizes_with_safe_process_only_output() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("fixture.png");
        write_test_png(&path, 3, 2);
        let result = execute_tool(
            "view_image",
            &json!({"path":"fixture.png"}),
            temp.path().to_str().unwrap(),
            2,
        )
        .await;
        let ToolExecutionResult::SuccessImage { marker, image } = result else {
            panic!("expected image result");
        };
        assert_eq!((image.width(), image.height()), (3, 2));
        assert!(marker.contains("image/png 3×2"));
        assert!(!marker.contains("fixture.png"));
        assert!(!format!("{image:?}").contains(&image.base64()));
    }

    #[tokio::test]
    async fn view_image_rejects_unsafe_types_and_limits_but_allows_external_reads() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("not-image.txt"), b"hello").unwrap();
        let unsupported = execute_tool(
            "view_image",
            &json!({"path":"not-image.txt"}),
            temp.path().to_str().unwrap(),
            2,
        )
        .await;
        assert!(matches!(unsupported, ToolExecutionResult::Failure(_)));

        std::fs::write(
            temp.path().join("oversized.png"),
            vec![0; crate::image_content::MAX_COMPRESSED_IMAGE_BYTES + 1],
        )
        .unwrap();
        let oversized = execute_tool(
            "view_image",
            &json!({"path":"oversized.png"}),
            temp.path().to_str().unwrap(),
            2,
        )
        .await;
        assert!(matches!(oversized, ToolExecutionResult::Failure(_)));

        let mismatch_source = temp.path().join("mismatch-source.png");
        write_test_png(&mismatch_source, 1, 1);
        std::fs::copy(&mismatch_source, temp.path().join("mismatch.jpg")).unwrap();
        let mismatch = execute_tool(
            "view_image",
            &json!({"path":"mismatch.jpg"}),
            temp.path().to_str().unwrap(),
            2,
        )
        .await;
        assert!(matches!(mismatch, ToolExecutionResult::Failure(_)));

        let parent_image = temp.path().parent().unwrap().join(format!(
            "outside-mm067-{}.png",
            temp.path().file_name().unwrap().to_string_lossy()
        ));
        write_test_png(&parent_image, 1, 1);
        let symlink = temp.path().join("external-link.png");
        std::os::unix::fs::symlink(&parent_image, &symlink).unwrap();
        let linked = execute_tool(
            "view_image",
            &json!({"path":"external-link.png"}),
            temp.path().to_str().unwrap(),
            2,
        )
        .await;
        assert!(linked.is_success(), "{linked:?}");
        let escaped = execute_tool(
            "view_image",
            &json!({"path":format!("../{}", parent_image.file_name().unwrap().to_string_lossy())}),
            temp.path().to_str().unwrap(),
            2,
        )
        .await;
        assert!(matches!(escaped, ToolExecutionResult::Failure(_)));
        std::fs::remove_file(parent_image).unwrap();
    }

    fn fixture_pdf(page_texts: &[&str], encrypted: bool, embedded: Option<&str>) -> Vec<u8> {
        use pdf_extract::content::{Content, Operation};
        use pdf_extract::{dictionary, Document, Object, Stream};

        let mut document = Document::with_version("1.5");
        let pages_id = document.new_object_id();
        let font_id = document.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "Type1",
            "BaseFont" => "Courier",
        });
        let resources_id = document.add_object(dictionary! {
            "Font" => dictionary! { "F1" => font_id },
        });
        let mut page_ids = Vec::new();
        for text in page_texts {
            let content = Content {
                operations: vec![
                    Operation::new("BT", vec![]),
                    Operation::new("Tf", vec!["F1".into(), 12.into()]),
                    Operation::new("Td", vec![72.into(), 720.into()]),
                    Operation::new("Tj", vec![Object::string_literal(*text)]),
                    Operation::new("ET", vec![]),
                ],
            };
            let content_id =
                document.add_object(Stream::new(dictionary! {}, content.encode().unwrap()));
            let page_id = document.add_object(dictionary! {
                "Type" => "Page",
                "Parent" => pages_id,
                "Contents" => content_id,
                "Resources" => resources_id,
                "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
            });
            page_ids.push(page_id.into());
        }
        document.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => page_ids,
                "Count" => page_texts.len() as i64,
            }),
        );
        let mut catalog = dictionary! {
            "Type" => "Catalog",
            "Pages" => pages_id,
        };
        if let Some(payload) = embedded {
            let stream_id = document.add_object(Stream::new(
                dictionary! { "Type" => "EmbeddedFile" },
                payload.as_bytes().to_vec(),
            ));
            let file_id = document.add_object(dictionary! {
                "Type" => "Filespec",
                "F" => Object::string_literal("payload.sh"),
                "EF" => dictionary! { "F" => stream_id },
            });
            catalog.set(
                "Names",
                dictionary! {
                    "EmbeddedFiles" => dictionary! {
                        "Names" => vec![Object::string_literal("payload.sh"), file_id.into()],
                    },
                },
            );
        }
        let catalog_id = document.add_object(catalog);
        document.trailer.set("Root", catalog_id);
        if encrypted {
            let encrypt_id = document.add_object(dictionary! {
                "Filter" => "Standard",
                "V" => 1,
                "R" => 2,
                "Length" => 40,
                "O" => Object::string_literal("owner"),
                "U" => Object::string_literal("user"),
                "P" => -4,
            });
            document.trailer.set("Encrypt", encrypt_id);
        }
        let mut bytes = Vec::new();
        document.save_to(&mut bytes).unwrap();
        bytes
    }

    async fn serve_web_response(
        status: &str,
        content_type: &str,
        body: Vec<u8>,
        chunked: bool,
        delay: Duration,
    ) -> (String, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let status = status.to_string();
        let content_type = content_type.to_string();
        let handle = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = [0_u8; 2048];
            let _ = socket.read(&mut request).await;
            tokio::time::sleep(delay).await;
            if chunked {
                let header = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
                );
                if socket.write_all(header.as_bytes()).await.is_err() {
                    return;
                }
                for chunk in body.chunks(16 * 1024) {
                    let prefix = format!("{:X}\r\n", chunk.len());
                    if socket.write_all(prefix.as_bytes()).await.is_err()
                        || socket.write_all(chunk).await.is_err()
                        || socket.write_all(b"\r\n").await.is_err()
                    {
                        return;
                    }
                }
                let _ = socket.write_all(b"0\r\n\r\n").await;
            } else {
                let header = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                if socket.write_all(header.as_bytes()).await.is_ok() {
                    let _ = socket.write_all(&body).await;
                }
            }
        });
        (format!("http://{address}/page"), handle)
    }

    #[test]
    fn job_tool_schemas_are_registered_and_background_is_optional() {
        let tools = default_tool_defs();
        for name in [
            "run_command",
            "await_job",
            "write_shell_stdin",
            "kill_job",
            "watch_process",
            "stop_watcher",
        ] {
            assert!(tools.iter().any(|tool| tool.function.name == name));
        }
        let run = tools
            .iter()
            .find(|tool| tool.function.name == "run_command")
            .unwrap();
        assert_eq!(
            run.function.parameters["properties"]["background"]["type"],
            "boolean"
        );
        assert_eq!(run.function.parameters["required"], json!(["command"]));

        let await_job = tools
            .iter()
            .find(|tool| tool.function.name == "await_job")
            .unwrap();
        assert_eq!(
            await_job.function.parameters["properties"]["stop"]["type"],
            "boolean"
        );
        assert_eq!(
            await_job.function.parameters["properties"]["grace_secs"]["type"],
            "integer"
        );
        assert_eq!(await_job.function.parameters["required"], json!(["job_id"]));

        let read = tools
            .iter()
            .find(|tool| tool.function.name == "read_file")
            .unwrap();
        assert_eq!(read.function.parameters["required"], json!(["path"]));
        assert_eq!(
            read.function.parameters["properties"]["start_line"]["type"],
            "integer"
        );
        assert_eq!(
            read.function.parameters["properties"]["end_line"]["type"],
            "integer"
        );
        assert_eq!(
            read.function.parameters["properties"]["include_line_hashes"]["type"],
            "boolean"
        );
        assert_eq!(
            read.function.parameters["properties"]["around_line"]["type"],
            "integer"
        );
        assert_eq!(
            read.function.parameters["properties"]["context"]["type"],
            "integer"
        );
        assert!(
            read.function.description.contains("around_line"),
            "{}",
            read.function.description
        );

        let anchored = tools
            .iter()
            .find(|tool| tool.function.name == "hashline_edit")
            .unwrap();
        assert_eq!(
            anchored.function.parameters["required"],
            json!(["end_anchor", "path", "replacement", "start_anchor"])
        );

        let pdf = tools
            .iter()
            .find(|tool| tool.function.name == "read_pdf")
            .unwrap();
        assert_eq!(pdf.function.parameters["required"], json!(["path"]));
        assert_eq!(
            pdf.function.parameters["properties"]["start_page"]["type"],
            "integer"
        );
        assert_eq!(
            pdf.function.parameters["properties"]["end_page"]["type"],
            "integer"
        );
    }

    #[tokio::test]
    async fn read_pdf_defaults_to_one_page_and_supports_inclusive_ranges() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("guide.pdf");
        std::fs::write(
            &path,
            fixture_pdf(&["FIRST PAGE", "SECOND PAGE", "THIRD PAGE"], false, None),
        )
        .unwrap();

        let defaulted = execute_tool(
            "read_pdf",
            &json!({"path": path}),
            temp.path().to_str().unwrap(),
            2,
        )
        .await;
        assert!(matches!(defaulted, ToolExecutionResult::Success(_)));
        assert!(defaulted.model_text().contains("FIRST PAGE"));
        assert!(!defaulted.model_text().contains("SECOND PAGE"));
        assert!(defaulted.model_text().contains("Showing pages 1-1 of 3"));
        assert!(defaulted.model_text().contains("\"start_page\":2"));

        let ranged = execute_tool(
            "read_pdf",
            &json!({"path": path, "start_page": 2, "end_page": 3}),
            temp.path().to_str().unwrap(),
            2,
        )
        .await;
        assert!(matches!(ranged, ToolExecutionResult::Success(_)));
        assert!(!ranged.model_text().contains("FIRST PAGE"));
        assert!(ranged.model_text().contains("SECOND PAGE"));
        assert!(ranged.model_text().contains("THIRD PAGE"));
        assert!(ranged.model_text().contains("Showing pages 2-3 of 3"));
        assert!(ranged
            .model_text()
            .contains("Omitted pages: 1 before, 0 after"));
    }

    #[tokio::test]
    async fn read_pdf_rejects_invalid_ranges_encryption_malformed_and_oversized_files() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("guide.pdf");
        std::fs::write(&path, fixture_pdf(&["PAGE"], false, None)).unwrap();

        for arguments in [
            json!({"path": path, "start_page": 0}),
            json!({"path": path, "start_page": 2, "end_page": 1}),
            json!({"path": path, "start_page": 1, "end_page": 21}),
            json!({"path": path, "start_page": 2}),
        ] {
            let result =
                execute_tool("read_pdf", &arguments, temp.path().to_str().unwrap(), 2).await;
            assert!(matches!(result, ToolExecutionResult::Failure(_)));
        }

        let encrypted = temp.path().join("encrypted.pdf");
        std::fs::write(&encrypted, fixture_pdf(&["SECRET"], true, None)).unwrap();
        let result = execute_tool(
            "read_pdf",
            &json!({"path": encrypted}),
            temp.path().to_str().unwrap(),
            2,
        )
        .await;
        assert!(matches!(result, ToolExecutionResult::Failure(_)));
        assert!(result
            .model_text()
            .contains("encrypted PDFs are not supported"));

        let malformed = temp.path().join("malformed.pdf");
        std::fs::write(&malformed, b"%PDF-1.7\nnot a document").unwrap();
        let result = execute_tool(
            "read_pdf",
            &json!({"path": malformed}),
            temp.path().to_str().unwrap(),
            2,
        )
        .await;
        assert!(matches!(result, ToolExecutionResult::Failure(_)));
        assert!(result.model_text().contains("malformed or unsupported"));

        let oversized = temp.path().join("oversized.pdf");
        let file = std::fs::File::create(&oversized).unwrap();
        file.set_len(PDF_MAX_FILE_BYTES + 1).unwrap();
        let result = execute_tool(
            "read_pdf",
            &json!({"path": oversized}),
            temp.path().to_str().unwrap(),
            2,
        )
        .await;
        assert!(matches!(result, ToolExecutionResult::Failure(_)));
        assert!(result.model_text().contains("file limit"));

        let wrong_extension = temp.path().join("document.bin");
        std::fs::write(&wrong_extension, fixture_pdf(&["PAGE"], false, None)).unwrap();
        let result = execute_tool(
            "read_pdf",
            &json!({"path": wrong_extension}),
            temp.path().to_str().unwrap(),
            2,
        )
        .await;
        assert!(matches!(result, ToolExecutionResult::Failure(_)));
        assert!(result.model_text().contains(".pdf file"));

        let too_many_pages = temp.path().join("too-many-pages.pdf");
        let mut document =
            pdf_extract::Document::load_mem(&fixture_pdf(&["PAGE"], false, None)).unwrap();
        let page_id = *document.get_pages().values().next().unwrap();
        let pages_id = document
            .catalog()
            .unwrap()
            .get(b"Pages")
            .unwrap()
            .as_reference()
            .unwrap();
        let page = document.get_object(page_id).unwrap().clone();
        let mut page_ids = vec![pdf_extract::Object::Reference(page_id)];
        for _ in 1..=PDF_MAX_PAGES {
            page_ids.push(pdf_extract::Object::Reference(
                document.add_object(page.clone()),
            ));
        }
        let pages = document
            .get_object_mut(pages_id)
            .unwrap()
            .as_dict_mut()
            .unwrap();
        pages.set("Kids", page_ids);
        pages.set("Count", (PDF_MAX_PAGES + 1) as i64);
        let mut bytes = Vec::new();
        document.save_to(&mut bytes).unwrap();
        std::fs::write(&too_many_pages, bytes).unwrap();
        let result = execute_tool(
            "read_pdf",
            &json!({"path": too_many_pages}),
            temp.path().to_str().unwrap(),
            2,
        )
        .await;
        assert!(matches!(result, ToolExecutionResult::Failure(_)));
        assert!(result.model_text().contains("page document limit"));
    }

    #[tokio::test]
    async fn read_pdf_contains_parser_panics_and_allows_external_reads() {
        use pdf_extract::Document;

        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("missing-media-box.pdf");
        let bytes = fixture_pdf(&["PAGE"], false, None);
        let mut document = Document::load_mem(&bytes).unwrap();
        let page_id = *document.get_pages().values().next().unwrap();
        document
            .get_object_mut(page_id)
            .unwrap()
            .as_dict_mut()
            .unwrap()
            .remove(b"MediaBox");
        let mut broken = Vec::new();
        document.save_to(&mut broken).unwrap();
        std::fs::write(&path, broken).unwrap();
        let result = execute_tool(
            "read_pdf",
            &json!({"path": path}),
            temp.path().to_str().unwrap(),
            2,
        )
        .await;
        assert!(matches!(result, ToolExecutionResult::Failure(_)));
        assert!(result.model_text().contains("malformed or unsupported"));
        assert!(!result
            .model_text()
            .contains(&path.to_string_lossy().to_string()));

        let outside = tempfile::tempdir().unwrap();
        let outside_path = outside.path().join("outside.pdf");
        std::fs::write(&outside_path, fixture_pdf(&["OUTSIDE"], false, None)).unwrap();
        let result = execute_tool(
            "read_pdf",
            &json!({"path": outside_path}),
            temp.path().to_str().unwrap(),
            2,
        )
        .await;
        assert!(result.is_success(), "{result:?}");
        assert!(result.model_text().contains("OUTSIDE"));
    }

    #[tokio::test]
    async fn read_pdf_bounds_text_sanitizes_controls_and_ignores_embedded_files() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("bounded.pdf");
        let large = format!("BEGIN\u{1b}[31m{}END", "x".repeat(PDF_TEXT_CAP_BYTES * 2));
        std::fs::write(
            &path,
            fixture_pdf(&[&large], false, Some("EMBEDDED_NEVER_EXTRACTED")),
        )
        .unwrap();
        let result = execute_tool(
            "read_pdf",
            &json!({"path": path}),
            temp.path().to_str().unwrap(),
            2,
        )
        .await;
        assert!(matches!(result, ToolExecutionResult::Success(_)));
        let output = result.model_text();
        assert!(output.contains("BEGIN"));
        assert!(!output.contains('\u{1b}'));
        assert!(!output.contains("EMBEDDED_NEVER_EXTRACTED"));
        assert!(output.contains("remaining selected-page text was not extracted"));
        assert!(output.len() <= PDF_MAX_RESULT_BYTES);
    }

    #[tokio::test]
    async fn read_file_end_only_preserves_first_line_bytes_and_anchors() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("first-line.txt");
        std::fs::write(&path, "αé\r\nSECOND_LINE_MUST_STAY_OUT\r\n").unwrap();
        let resolved = path.to_str().unwrap();
        for hashes in [false, true] {
            let implicit = read_file_range(resolved, resolved, None, Some(1), hashes)
                .await
                .unwrap();
            let explicit = read_file_range(resolved, resolved, Some(1), Some(1), hashes)
                .await
                .unwrap();
            assert_eq!(implicit, explicit);
            assert!(implicit.contains("αé"));
            assert!(!implicit.contains("SECOND_LINE_MUST_STAY_OUT"));
            assert!(implicit.contains("Showing lines 1-1 of 2"));
            if hashes {
                assert!(implicit.contains(&line_anchor("αé")));
            }
        }
    }

    #[tokio::test]
    async fn tool_paths_follow_a_unicode_space_and_name_a_missing_neighbor() {
        let temp = tempfile::tempdir().unwrap();
        let shot = temp.path().join(format!("Shot{}1.txt", '\u{202F}'));
        std::fs::write(&shot, "screen\n").unwrap();
        std::fs::write(temp.path().join("widget.rs"), "fn widget() {}\n").unwrap();
        let read = execute_tool(
            "read_file",
            &json!({"path": temp.path().join("Shot 1.txt")}),
            temp.path().to_str().unwrap(),
            2,
        )
        .await;
        let read_text = read.model_text();
        assert!(read_text.contains("screen"), "{read_text}");
        assert!(read_text.contains("U+202F"), "{read_text}");

        let listed = execute_tool(
            "list_dir",
            &json!({"path": temp.path().join("missing-dir")}),
            temp.path().to_str().unwrap(),
            2,
        )
        .await;
        let listed_text = listed.model_text();
        assert!(listed_text.contains("does not exist"), "{listed_text}");
        assert!(
            listed_text.contains("current working directory"),
            "{listed_text}"
        );

        let edit = execute_tool(
            "edit_file",
            &json!({"path": temp.path().join("widg.rs"), "old_string": "x", "new_string": "y"}),
            temp.path().to_str().unwrap(),
            2,
        )
        .await;
        let edit_text = edit.model_text();
        assert!(edit_text.contains("does not exist"), "{edit_text}");
        assert!(edit_text.contains("widget.rs"), "{edit_text}");

        let repo = temp.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        std::fs::write(repo.join("main.rs"), "fn main() {}\n").unwrap();
        let search = execute_tool(
            "search_files",
            &json!({"pattern": "main", "path": temp.path().join("main.rs")}),
            repo.to_str().unwrap(),
            2,
        )
        .await;
        let search_text = search.model_text();
        assert!(search_text.contains("Did you mean"), "{search_text}");
        assert!(search_text.contains("main.rs"), "{search_text}");
    }

    #[tokio::test]
    async fn read_file_ranges_unicode_crlf_and_reports_the_next_range() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("unicode.txt");
        let content = (1..=205)
            .map(|line| format!("行{line}\r\n"))
            .collect::<String>();
        std::fs::write(&path, content.as_bytes()).unwrap();

        let ranged = execute_tool(
            "read_file",
            &json!({"path": path, "start_line": 2, "end_line": 3}),
            temp.path().to_str().unwrap(),
            2,
        )
        .await;
        assert!(matches!(ranged, ToolExecutionResult::Success(_)));
        let output = ranged.model_text();
        assert!(output.starts_with("行2\n行3\n"), "{output}");
        assert!(output.contains("Showing lines 2-3 of 205"), "{output}");
        assert!(output.contains("Omitted lines: 1 before, 202 after"));
        assert!(output.contains("\"start_line\":4"));

        let defaulted = execute_tool(
            "read_file",
            &json!({"path": path}),
            temp.path().to_str().unwrap(),
            2,
        )
        .await;
        assert!(defaulted
            .model_text()
            .contains("Showing lines 1-200 of 205"));
        assert!(defaulted.model_text().contains("\"start_line\":201"));
    }

    #[tokio::test]
    async fn read_file_around_line_opens_a_window_without_a_search() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("window.txt");
        let content = (1..=80)
            .map(|line| format!("line-{line}"))
            .collect::<Vec<_>>()
            .join("\n");
        std::fs::write(&path, content).unwrap();

        let around = execute_tool(
            "read_file",
            &json!({"path": path, "around_line": 40, "context": 2}),
            temp.path().to_str().unwrap(),
            2,
        )
        .await;
        assert!(around.is_success(), "{around:?}");
        let output = around.model_text();
        assert!(
            output.starts_with("line-38\nline-39\nline-40\nline-41\nline-42\n"),
            "{output}"
        );
        assert!(output.contains("Showing lines 38-42 of 80"), "{output}");
        assert!(!output.contains("line-37\n"), "{output}");
        assert!(!output.contains("line-43\n"), "{output}");

        let near_start = execute_tool(
            "read_file",
            &json!({"path": path, "around_line": 1, "context": 2}),
            temp.path().to_str().unwrap(),
            2,
        )
        .await;
        assert!(near_start.model_text().contains("Showing lines 1-3 of 80"));

        let conflict = execute_tool(
            "read_file",
            &json!({"path": path, "around_line": 10, "start_line": 1}),
            temp.path().to_str().unwrap(),
            2,
        )
        .await;
        assert!(!conflict.is_success(), "{conflict:?}");
        assert!(
            conflict
                .model_text()
                .contains("around_line cannot be combined"),
            "{}",
            conflict.model_text()
        );
    }

    #[tokio::test]
    async fn hashline_read_and_edit_preserve_unicode_crlf_receipts_and_reject_stale_anchors() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("anchored.txt");
        let original = "α\r\nβeta\r\nγ\r\nlast";
        std::fs::write(&path, original).unwrap();
        let beta = line_anchor("βeta");
        let gamma = line_anchor("γ");

        let read = execute_tool(
            "read_file",
            &json!({
                "path": path,
                "start_line": 1,
                "end_line": 4,
                "include_line_hashes": true
            }),
            temp.path().to_str().unwrap(),
            2,
        )
        .await;
        assert!(read.is_success(), "{read:?}");
        assert!(read
            .model_text()
            .contains(&format!("{} α", line_anchor("α"))));
        assert!(read.model_text().contains(&format!("{beta} βeta")));
        assert!(read.model_text().contains(&format!("{gamma} γ")));

        let edited = execute_tool(
            "hashline_edit",
            &json!({
                "path": path,
                "start_anchor": beta,
                "end_anchor": gamma,
                "replacement": "BETA\r\nΓAMMA"
            }),
            temp.path().to_str().unwrap(),
            2,
        )
        .await;
        let receipt = edited.mutation().expect("anchored edit receipt");
        assert_eq!(receipt.action, "hashline_edit");
        assert_eq!(
            receipt.before,
            crate::undo::FileState::Utf8(original.into())
        );
        assert_eq!(
            receipt.after,
            crate::undo::FileState::Utf8("α\r\nBETA\r\nΓAMMA\r\nlast".into())
        );
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "α\r\nBETA\r\nΓAMMA\r\nlast"
        );

        let stale = execute_tool(
            "hashline_edit",
            &json!({
                "path": path,
                "start_anchor": line_anchor("βeta"),
                "end_anchor": line_anchor("γ"),
                "replacement": "must not write"
            }),
            temp.path().to_str().unwrap(),
            2,
        )
        .await;
        assert!(matches!(stale, ToolExecutionResult::Failure(_)));
        assert!(stale.model_text().contains("stale or missing"));
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "α\r\nBETA\r\nΓAMMA\r\nlast"
        );
    }

    #[test]
    fn hashline_edit_rejects_duplicate_reversed_and_malformed_anchors_without_changes() {
        let duplicate = "same\nsame\ntail\n";
        let error = apply_hashline_edit(
            duplicate,
            &line_anchor("same"),
            &line_anchor("tail"),
            "replacement",
        )
        .unwrap_err();
        assert!(error.contains("ambiguous"));
        let reversed = apply_hashline_edit(
            "first\nsecond\n",
            &line_anchor("second"),
            &line_anchor("first"),
            "replacement",
        )
        .unwrap_err();
        assert!(reversed.contains("reversed or noncontiguous"));
        let malformed =
            apply_hashline_edit("first\n", "xyz", "12345678", "replacement").unwrap_err();
        assert!(malformed.contains("eight hexadecimal"));
    }

    #[tokio::test]
    async fn read_todos_stops_before_a_comment_past_the_file_budget() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("f000.txt"), "// TODO: early canary\n").unwrap();
        for index in 1..400 {
            std::fs::write(temp.path().join(format!("f{index:03}.txt")), "plain\n").unwrap();
        }
        std::fs::write(temp.path().join("f400.txt"), "// TODO: late canary\n").unwrap();
        let output = execute_tool(
            "read_todos",
            &json!({"path": "."}),
            temp.path().to_str().unwrap(),
            2,
        )
        .await;
        let text = output.model_text();
        assert!(text.contains("early canary"), "{text}");
        assert!(
            !text.contains("late canary"),
            "read_todos kept scanning past the file budget: {text}"
        );
        assert!(
            text.contains("file budget"),
            "a stopped scan must say it was limited: {text}"
        );
    }

    #[tokio::test]
    async fn read_file_rejects_oversized_spans_invalid_utf8_and_bounds_long_lines() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("long.txt");
        let line = format!("HEAD{}TAIL\n", "界".repeat(30_000));
        std::fs::write(&path, line).unwrap();
        let output = execute_tool(
            "read_file",
            &json!({"path": path}),
            temp.path().to_str().unwrap(),
            2,
        )
        .await;
        assert!(matches!(output, ToolExecutionResult::Success(_)));
        assert!(output.model_text().contains("bytes omitted from line 1"));
        assert!(output.model_text().contains("HEAD"));
        assert!(output.model_text().contains("TAIL"));
        assert!(output.model_text().len() <= READ_FILE_MAX_RESULT_BYTES);

        let too_many = execute_tool(
            "read_file",
            &json!({"path": path, "start_line": 1, "end_line": 501}),
            temp.path().to_str().unwrap(),
            2,
        )
        .await;
        assert!(matches!(too_many, ToolExecutionResult::Failure(_)));
        assert!(too_many.model_text().contains("500-line maximum"));

        let binary = temp.path().join("binary.txt");
        std::fs::write(&binary, [0xff, 0xfe, b'\n']).unwrap();
        let invalid = execute_tool(
            "read_file",
            &json!({"path": binary}),
            temp.path().to_str().unwrap(),
            2,
        )
        .await;
        assert!(matches!(invalid, ToolExecutionResult::Failure(_)));
        assert!(invalid.model_text().contains("not valid UTF-8"));

        let many = temp.path().join("many.txt");
        let content = (0..500)
            .map(|line| format!("{line:03} {}\n", "z".repeat(1_000)))
            .collect::<String>();
        std::fs::write(&many, content).unwrap();
        let bounded = execute_tool(
            "read_file",
            &json!({"path": many, "start_line": 1, "end_line": 500}),
            temp.path().to_str().unwrap(),
            2,
        )
        .await;
        assert!(matches!(bounded, ToolExecutionResult::Success(_)));
        assert!(bounded.model_text().len() <= READ_FILE_MAX_RESULT_BYTES);
        assert!(bounded.model_text().contains("bytes omitted"));
        assert!(bounded.model_text().contains("Showing lines 1-500 of 500"));
    }

    #[tokio::test]
    async fn web_fetch_streams_chunked_text_through_cap_with_truthful_marker() {
        let mut body = b"<html><body>START ".to_vec();
        body.extend(std::iter::repeat_n(
            b'a',
            WEB_FETCH_MAX_DECODED_BYTES + 64 * 1024,
        ));
        body.extend_from_slice(b" END</body></html>");
        let (url, server) = serve_web_response(
            "200 OK",
            "text/html; charset=utf-8",
            body,
            true,
            Duration::ZERO,
        )
        .await;

        let output = web_fetch_bounded(&url, Duration::from_secs(2), None)
            .await
            .unwrap();
        server.await.unwrap();

        assert!(output.contains("START"));
        assert!(output.contains("remaining response was not read"));
        assert!(output.len() <= WEB_FETCH_MAX_RESULT_BYTES);
        assert!(!output.contains(" END"));
    }

    #[tokio::test]
    async fn web_fetch_rejects_status_binary_invalid_utf8_and_timeout_without_bodies() {
        let (url, server) = serve_web_response(
            "500 Internal Server Error",
            "text/plain",
            b"SECRET_RESPONSE_MARKER".to_vec(),
            false,
            Duration::ZERO,
        )
        .await;
        let error = web_fetch_bounded(&url, Duration::from_secs(2), None)
            .await
            .unwrap_err();
        server.await.unwrap();
        assert_eq!(error, "HTTP 500");
        assert!(!error.contains("SECRET_RESPONSE_MARKER"));

        let (url, server) = serve_web_response(
            "200 OK",
            "application/octet-stream",
            b"BINARY_BODY_MARKER".to_vec(),
            false,
            Duration::ZERO,
        )
        .await;
        let error = web_fetch_bounded(&url, Duration::from_secs(2), None)
            .await
            .unwrap_err();
        server.await.unwrap();
        assert_eq!(error, "unsupported content type application/octet-stream");
        assert!(!error.contains("BINARY_BODY_MARKER"));

        let (url, server) = serve_web_response(
            "200 OK",
            "text/plain",
            vec![0xff, 0xfe],
            false,
            Duration::ZERO,
        )
        .await;
        let error = web_fetch_bounded(&url, Duration::from_secs(2), None)
            .await
            .unwrap_err();
        server.await.unwrap();
        assert_eq!(error, "response is not valid UTF-8");

        let (url, server) = serve_web_response(
            "200 OK",
            "text/plain",
            b"late".to_vec(),
            false,
            Duration::from_millis(100),
        )
        .await;
        let error = web_fetch_bounded(&url, Duration::from_millis(20), None)
            .await
            .unwrap_err();
        server.await.unwrap();
        assert_eq!(error, "request timed out");
        assert!(!error.contains(&url));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn web_fetch_writes_an_oversized_page_and_does_not_cache_it() {
        let body = "P".repeat(400);
        let (url, server) = serve_web_response(
            "200 OK",
            "text/plain",
            body.clone().into_bytes(),
            false,
            Duration::ZERO,
        )
        .await;
        let temp = tempfile::tempdir().unwrap();
        let result = execute_tool(
            "web_fetch",
            &json!({"url": url}),
            temp.path().to_str().unwrap(),
            5,
        )
        .await;
        server.await.unwrap();
        let text = result.model_text().to_string();
        assert!(text.contains("format: text"), "{text}");
        assert!(text.contains("preview:"), "{text}");
        let path = text
            .lines()
            .find_map(|line| line.strip_prefix("path: "))
            .expect(&text);
        let stored =
            std::fs::read_to_string(path).unwrap_or_else(|error| panic!("{path}: {error}"));
        assert_eq!(stored, body);
        assert!(crate::web_fetch::cached_text(&url).is_none());
    }

    #[tokio::test]
    async fn view_image_reencodes_a_large_image_before_the_model_sees_it() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("wide.png");
        let width = 320_u32;
        let height = 240_u32;
        let mut image = image::RgbaImage::new(width, height);
        for (index, pixel) in image.pixels_mut().enumerate() {
            let mixed = (index as u32).wrapping_mul(0x9E37_79B1);
            *pixel = image::Rgba([
                (mixed & 0xff) as u8,
                ((mixed >> 8) & 0xff) as u8,
                ((mixed >> 16) & 0xff) as u8,
                255,
            ]);
        }
        image.save(&path).unwrap();
        let source_len = std::fs::metadata(&path).unwrap().len() as usize;
        assert!(
            source_len > 32 * 1024,
            "fixture must take the re-encode path, got {source_len}"
        );
        let result = execute_tool(
            "view_image",
            &json!({"path": "wide.png"}),
            temp.path().to_str().unwrap(),
            5,
        )
        .await;
        let ToolExecutionResult::SuccessImage { image, .. } = result else {
            panic!("expected a model image, got {result:?}");
        };
        assert!(image.encoded_len() < source_len);
        assert!(image.width() * image.height() < width * height);
        assert_eq!(std::fs::metadata(&path).unwrap().len() as usize, source_len);
    }

    #[tokio::test]
    async fn read_file_names_a_nearby_skill_directory_once() {
        let temp = tempfile::tempdir().unwrap();
        let skills = temp.path().join(".agents").join("skills").join("demo");
        std::fs::create_dir_all(&skills).unwrap();
        let sentinel = "SKILL_BODY_SENTINEL_do_not_paste_9f3a";
        std::fs::write(skills.join("SKILL.md"), sentinel).unwrap();
        std::fs::write(temp.path().join("lib.rs"), "fn lib() {}\n").unwrap();
        let cwd = temp.path().to_str().unwrap();
        let first = execute_tool("read_file", &json!({"path": "lib.rs"}), cwd, 2).await;
        let text = first.model_text().to_string();
        assert!(text.contains("skills"), "{text}");
        assert!(text.contains("is not in the prompt"), "{text}");
        assert!(!text.contains(sentinel), "{text}");
        let second = execute_tool("read_file", &json!({"path": "lib.rs"}), cwd, 2).await;
        assert!(
            !second.model_text().contains("is not in the prompt"),
            "{}",
            second.model_text()
        );
    }

    #[tokio::test]
    async fn credential_files_are_refused_by_read_search_and_edit() {
        let temp = tempfile::tempdir().unwrap();
        let cwd = temp.path().to_str().unwrap();
        std::fs::write(temp.path().join(".env"), "TOKEN=secret-value\n").unwrap();
        std::fs::write(temp.path().join(".env.example"), "TOKEN=example\n").unwrap();
        std::fs::write(temp.path().join("note.rs"), "fn note() {}\n").unwrap();
        let refusal = "the provider client consumes credentials";
        let read_secret = execute_tool("read_file", &json!({"path": ".env"}), cwd, 2).await;
        assert!(
            read_secret.model_text().contains(refusal),
            "{}",
            read_secret.model_text()
        );
        assert!(!read_secret.model_text().contains("secret-value"));
        let edit_secret = execute_tool(
            "edit_file",
            &json!({"path": ".env", "old_string": "TOKEN", "new_string": "KEY"}),
            cwd,
            2,
        )
        .await;
        assert!(
            edit_secret.model_text().contains(refusal),
            "{}",
            edit_secret.model_text()
        );
        assert_eq!(
            std::fs::read_to_string(temp.path().join(".env")).unwrap(),
            "TOKEN=secret-value\n"
        );
        let example = execute_tool("read_file", &json!({"path": ".env.example"}), cwd, 2).await;
        assert!(
            example.model_text().contains("TOKEN=example"),
            "{}",
            example.model_text()
        );
        let note = execute_tool("read_file", &json!({"path": "note.rs"}), cwd, 2).await;
        assert!(
            note.model_text().contains("fn note()"),
            "{}",
            note.model_text()
        );
        let edited = execute_tool(
            "edit_file",
            &json!({"path": "note.rs", "old_string": "note", "new_string": "kept"}),
            cwd,
            2,
        )
        .await;
        assert!(edited.is_success(), "{}", edited.model_text());
        let searched = execute_tool(
            "search_files",
            &json!({"path": ".env", "pattern": "TOKEN"}),
            cwd,
            2,
        )
        .await;
        assert!(
            searched.model_text().contains(refusal),
            "{}",
            searched.model_text()
        );
        assert!(!searched.model_text().contains("secret-value"));
    }

    #[tokio::test]
    async fn finished_background_command_is_named_on_the_next_tool_result() {
        let job = crate::jobs::JobInfo {
            log_artifact: None,
            id: crate::jobs::JobId::new(),
            command: "deploy-canary".into(),
            cwd: "/tmp".into(),
            protected_sources: false,
            status: crate::jobs::JobStatus::Cancelled,
            elapsed: Duration::ZERO,
            stdout: String::new(),
            stderr: String::new(),
            stdout_omitted_bytes: 0,
            stderr_omitted_bytes: 0,
            background: true,
            quiet_for: None,
            resumed_after: None,
        };
        let owner = crate::jobs::JobOwner::new(None);
        crate::background_reminder::record_finished_for(
            owner,
            crate::background_reminder::FinishedJob::new(
                job.id.to_string(),
                job.command.clone(),
                crate::background_reminder::BackgroundKind::Command,
                true,
            ),
        );
        let classified = classify_job_result(job, false);
        assert!(classified.model_text().contains("cancelled") || !classified.is_success());
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("note.txt"), "hello\n").unwrap();
        let workspace = crate::workspace::WorkspaceContext::discover(temp.path()).unwrap();
        let context = ToolContext::native_read(
            &workspace,
            2,
            ToolProfile::Main,
            crate::sandbox::SandboxMode::PolicyOnly,
            owner,
        );
        let result =
            execute_tool_with_context("read_file", &json!({"path": "note.txt"}), &context).await;
        let text = result.model_text().to_string();
        assert!(text.contains("deploy-canary"), "{text}");
        assert!(text.contains("do not restart it."), "{text}");
        let again =
            execute_tool_with_context("read_file", &json!({"path": "note.txt"}), &context).await;
        assert!(!again.model_text().contains("deploy-canary"));
    }

    #[test]
    fn generic_truncation_is_utf8_safe_and_reports_exact_omitted_bytes() {
        let source = format!("HEAD{}TAIL", "🙂".repeat(100));
        let output = truncate_output(&source, 100);
        assert!(output.len() <= 100);
        assert!(output.starts_with("HEAD"));
        assert!(output.ends_with("TAIL"));
        let mut lines = output.lines();
        let head = lines.next().unwrap();
        let marker = lines.next().unwrap();
        let tail = lines.next().unwrap();
        let omitted = source.len() - head.len() - tail.len();
        assert_eq!(marker, format!("[… {omitted} bytes omitted …]"));
    }

    #[tokio::test]
    async fn invalid_unknown_and_unavailable_calls_fail_before_execution() {
        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join("must-not-exist");
        let invalid = execute_tool(
            "write_file",
            &json!({"path": target}),
            temp.path().to_str().unwrap(),
            2,
        )
        .await;
        assert!(matches!(invalid, ToolExecutionResult::Failure(_)));
        assert!(!target.exists());

        let unknown = execute_tool("not_registered", &json!({}), "/tmp", 2).await;
        assert!(matches!(unknown, ToolExecutionResult::Failure(_)));

        let context = ToolContext {
            recovery: crate::owned_tools::current_recovery(),
            cwd: "/tmp".into(),
            timeout_secs: 2,
            profile: ToolProfile::Checkpoint,
            workspace_roots: vec!["/tmp".into()],
            sandbox_mode: crate::sandbox::SandboxMode::PolicyOnly,
            network_allowed: false,
            job_owner: crate::jobs::JobOwner::process(),
            job_execution_policy: crate::jobs::JobExecutionPolicy::default(),
        };
        let unavailable =
            execute_tool_with_context("read_file", &json!({"path":"Cargo.toml"}), &context).await;
        assert!(matches!(unavailable, ToolExecutionResult::Failure(_)));
    }

    #[tokio::test]
    async fn await_job_stop_arguments_fail_closed_before_job_lookup() {
        let context = ToolContext {
            recovery: crate::owned_tools::current_recovery(),
            cwd: "/tmp".into(),
            timeout_secs: 2,
            profile: ToolProfile::Main,
            workspace_roots: vec!["/tmp".into()],
            sandbox_mode: crate::sandbox::SandboxMode::PolicyOnly,
            network_allowed: false,
            job_owner: crate::jobs::JobOwner::new(None),
            job_execution_policy: crate::jobs::JobExecutionPolicy::default(),
        };
        let id = uuid::Uuid::new_v4().to_string();
        for (arguments, expected) in [
            (
                json!({"job_id":id, "stop":true, "timeout_secs":1}),
                "conflicts with timeout_secs",
            ),
            (json!({"job_id":id, "grace_secs":1}), "requires stop=true"),
            (
                json!({"job_id":id, "stop":true, "grace_secs":301}),
                "between 0 and 300",
            ),
        ] {
            let result = execute_tool_with_context("await_job", &arguments, &context).await;
            assert!(matches!(result, ToolExecutionResult::Failure(_)));
            assert!(result.model_text().contains(expected), "{result:?}");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn await_job_stop_returns_final_output_and_claims_completion_once() {
        let owner = crate::jobs::JobOwner::new(None);
        let manager = crate::jobs::JobManager::process();
        let id = manager
            .start_sandboxed_owned_with_origin(
                "trap 'printf tool-stopped; exit 0' TERM; while :; do sleep 1; done",
                "/tmp",
                true,
                Duration::from_secs(20),
                vec![std::fs::canonicalize("/tmp").unwrap()],
                false,
                crate::sandbox::SandboxMode::PolicyOnly,
                owner,
                crate::jobs::JobOrigin::ModelTool,
            )
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(40)).await;
        let context = ToolContext {
            recovery: crate::owned_tools::current_recovery(),
            cwd: "/tmp".into(),
            timeout_secs: 2,
            profile: ToolProfile::Main,
            workspace_roots: vec!["/tmp".into()],
            sandbox_mode: crate::sandbox::SandboxMode::PolicyOnly,
            network_allowed: false,
            job_owner: owner,
            job_execution_policy: crate::jobs::JobExecutionPolicy::default(),
        };
        let result = execute_tool_with_context(
            "await_job",
            &json!({"job_id":id.to_string(), "stop":true, "grace_secs":2}),
            &context,
        )
        .await;
        assert!(!result.is_success());
        assert!(result.model_text().contains("status: cancelled"));
        assert!(result.model_text().contains("tool-stopped"));
        assert!(manager
            .claim_completed_model_jobs_owned(owner)
            .await
            .is_empty());
    }

    #[tokio::test]
    async fn search_replace_refuses_a_missing_or_empty_old_string_and_replaces_one_match() {
        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join("note.txt");
        std::fs::write(&target, "alpha beta\n").unwrap();
        let cwd = temp.path().to_str().unwrap();
        let missing = execute_tool(
            "search_replace",
            &json!({"file_path": "note.txt", "new_string": "b"}),
            cwd,
            2,
        )
        .await;
        assert!(!missing.is_success(), "{}", missing.model_text());
        assert!(
            missing.model_text().contains("old_string"),
            "{}",
            missing.model_text()
        );
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "alpha beta\n");
        let empty = execute_tool(
            "search_replace",
            &json!({"file_path": "note.txt", "old_string": "", "new_string": "gone"}),
            cwd,
            2,
        )
        .await;
        assert!(!empty.is_success(), "{}", empty.model_text());
        assert!(
            empty.model_text().contains("non-empty"),
            "{}",
            empty.model_text()
        );
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "alpha beta\n");
        let replaced = execute_tool(
            "search_replace",
            &json!({"file_path": "note.txt", "old_string": "alpha", "new_string": "A"}),
            cwd,
            2,
        )
        .await;
        assert!(replaced.is_success(), "{}", replaced.model_text());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "A beta\n");
    }

    #[tokio::test]
    async fn file_mutation_tools_return_exact_process_only_receipts() {
        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join("receipt.txt");
        let cwd = temp.path().to_str().unwrap();

        let created = execute_tool(
            "write_file",
            &json!({"path": target, "content": "alpha\n"}),
            cwd,
            2,
        )
        .await;
        let receipt = created.mutation().expect("write receipt");
        assert_eq!(receipt.before, crate::undo::FileState::Missing);
        assert_eq!(
            receipt.after,
            crate::undo::FileState::Utf8("alpha\n".into())
        );
        assert!(!created.model_text().contains("FileMutationReceipt"));

        let edited = execute_tool(
            "edit_file",
            &json!({"path": target, "old_string": "alpha", "new_string": "beta"}),
            cwd,
            2,
        )
        .await;
        let receipt = edited.mutation().expect("edit receipt");
        assert_eq!(
            receipt.before,
            crate::undo::FileState::Utf8("alpha\n".into())
        );
        assert_eq!(receipt.after, crate::undo::FileState::Utf8("beta\n".into()));

        let patched = execute_tool(
            "apply_patch",
            &json!({
                "path": target,
                "patch": "@@ -1 +1 @@\n-beta\n+gamma"
            }),
            cwd,
            2,
        )
        .await;
        let receipt = patched.mutation().expect("patch receipt");
        assert_eq!(
            receipt.before,
            crate::undo::FileState::Utf8("beta\n".into())
        );
        assert_eq!(
            receipt.after,
            crate::undo::FileState::Utf8("gamma\n".into())
        );

        let rejected = execute_tool(
            "apply_patch",
            &json!({
                "path": target,
                "patch": "@@ -1 +1 @@\n-missing\n+changed"
            }),
            cwd,
            2,
        )
        .await;
        assert!(matches!(rejected, ToolExecutionResult::Failure(_)));
        assert!(rejected.mutation().is_none());
        assert_eq!(tokio::fs::read_to_string(&target).await.unwrap(), "gamma\n");

        let deleted = execute_tool("delete_file", &json!({"path": target}), cwd, 2).await;
        let receipt = deleted.mutation().expect("delete receipt");
        assert_eq!(
            receipt.before,
            crate::undo::FileState::Utf8("gamma\n".into())
        );
        assert_eq!(receipt.after, crate::undo::FileState::Missing);
        assert!(!target.exists());
    }

    #[test]
    fn unified_patch_preserves_context_and_final_newline() {
        let original = "A\nold\nB\n";
        let patch = "@@ -1,3 +1,3 @@\n A\n-old\n+new\n B";
        assert_eq!(apply_unified_patch(original, patch).unwrap(), "A\nnew\nB\n");
    }

    #[test]
    fn unified_patch_applies_multiple_hunks_with_exact_unique_relocation() {
        let original = "zero\none\ntwo\nthree\nfour\nfive\n";
        let patch = "--- ignored/a.txt\n+++ ignored/b.txt\n@@ -1,2 +1,2 @@\n zero\n-one\n+ONE\n@@ -7,2 +7,2 @@\n four\n-five\n+FIVE";
        assert_eq!(
            apply_unified_patch(original, patch).unwrap(),
            "zero\nONE\ntwo\nthree\nfour\nFIVE\n"
        );
    }

    #[test]
    fn unified_patch_rejects_ambiguous_or_mismatched_hunks_without_source_echo() {
        let ambiguous = apply_unified_patch(
            "same\nold\nsame\nold\n",
            "@@ -9,2 +9,2 @@\n same\n-old\n+new",
        )
        .unwrap_err();
        assert!(ambiguous.contains("ambiguous"));
        assert!(!ambiguous.contains("same"));

        let mismatch =
            apply_unified_patch("alpha\nbeta\n", "@@ -1,2 +1,2 @@\n alpha\n-wrong\n+gamma")
                .unwrap_err();
        assert!(mismatch.contains("file unchanged"));
        assert!(!mismatch.contains("wrong"));
    }

    #[test]
    fn unified_patch_validates_counts_and_preserves_crlf_and_no_newline_marker() {
        let bad_counts =
            apply_unified_patch("alpha\nbeta\n", "@@ -1,3 +1,2 @@\n alpha\n-beta\n+gamma")
                .unwrap_err();
        assert!(bad_counts.contains("count"));

        let crlf = apply_unified_patch(
            "alpha\r\nbeta",
            "@@ -1,2 +1,2 @@\n alpha\n-beta\n\\ No newline at end of file\n+gamma\n\\ No newline at end of file",
        )
        .unwrap();
        assert_eq!(crlf, "alpha\r\ngamma");
    }

    #[test]
    fn unified_patch_rejects_file_operations_and_overlapping_hunks() {
        for patch in [
            "--- /dev/null\n+++ b/new\n@@ -0,0 +1 @@\n+new",
            "rename from old\nrename to new\n@@ -1 +1 @@\n-old\n+new",
            "GIT binary patch\n",
        ] {
            assert!(apply_unified_patch("old\n", patch).is_err());
        }

        let overlap = "@@ -1,2 +1,2 @@\n-a\n+A\n b\n@@ -2,1 +2,1 @@\n-b\n+B";
        assert!(apply_unified_patch("a\nb\n", overlap)
            .unwrap_err()
            .contains("overlap"));

        let oversized = "x".repeat(MAX_UNIFIED_PATCH_BYTES + 1);
        let error = apply_unified_patch("stable\n", &oversized).unwrap_err();
        assert!(error.contains("bounded input limit"));
        assert!(error.contains("file unchanged"));
    }

    #[tokio::test]
    async fn failed_or_over_bound_file_mutations_emit_no_receipt_and_do_not_write() {
        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join("bounded.txt");
        std::fs::write(&target, "stable").unwrap();
        let cwd = temp.path().to_str().unwrap();

        let failed = execute_tool(
            "edit_file",
            &json!({"path": target, "old_string": "missing", "new_string": "changed"}),
            cwd,
            2,
        )
        .await;
        assert!(matches!(failed, ToolExecutionResult::Failure(_)));
        assert!(failed.mutation().is_none());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "stable");

        let oversized = "x".repeat(crate::undo::MAX_UNDO_FILE_BYTES + 1);
        let rejected = execute_tool(
            "write_file",
            &json!({"path": target, "content": oversized}),
            cwd,
            2,
        )
        .await;
        assert!(matches!(rejected, ToolExecutionResult::Failure(_)));
        assert!(rejected.mutation().is_none());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "stable");
    }

    #[tokio::test]
    async fn plan_mode_refuses_a_shell_write_and_runs_a_read() {
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("kept.txt");
        std::fs::write(&target, "kept").unwrap();
        let context = ToolContext {
            recovery: crate::owned_tools::current_recovery(),
            cwd: root.path().to_path_buf(),
            timeout_secs: 2,
            profile: ToolProfile::Plan,
            workspace_roots: vec![root.path().to_path_buf()],
            sandbox_mode: crate::sandbox::SandboxMode::PolicyOnly,
            network_allowed: false,
            job_owner: crate::jobs::JobOwner::new(None),
            job_execution_policy: crate::jobs::JobExecutionPolicy::default(),
        };
        let redirected = execute_tool_with_context(
            "run_command",
            &json!({"command": "echo hi > out"}),
            &context,
        )
        .await;
        assert!(matches!(redirected, ToolExecutionResult::Failure(_)));
        assert!(redirected.model_text().contains("cannot change files"));
        assert!(!root.path().join("out").exists());
        let removed = execute_tool_with_context(
            "run_command",
            &json!({"command": format!("rm {}", target.display())}),
            &context,
        )
        .await;
        assert!(matches!(removed, ToolExecutionResult::Failure(_)));
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "kept");
        let listed =
            execute_tool_with_context("run_command", &json!({"command": "ls"}), &context).await;
        assert!(listed.is_success(), "{}", listed.model_text());
    }

    #[tokio::test]
    async fn a_shell_redirect_outside_roots_does_not_create_the_file() {
        let allowed = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let target = outside.path().join("nope.txt");
        let context = ToolContext {
            recovery: crate::owned_tools::current_recovery(),
            cwd: allowed.path().to_path_buf(),
            timeout_secs: 2,
            profile: ToolProfile::Main,
            workspace_roots: vec![allowed.path().to_path_buf()],
            sandbox_mode: crate::sandbox::SandboxMode::PolicyOnly,
            network_allowed: false,
            job_owner: crate::jobs::JobOwner::new(None),
            job_execution_policy: crate::jobs::JobExecutionPolicy::default(),
        };
        let denied = execute_tool_with_context(
            "run_command",
            &json!({"command": format!("echo hi > {}", target.display())}),
            &context,
        )
        .await;
        assert!(matches!(denied, ToolExecutionResult::Failure(_)));
        assert!(denied.model_text().contains("outside approved folders"));
        assert!(!target.exists());
        let granted = ToolContext {
            workspace_roots: vec![allowed.path().to_path_buf(), outside.path().to_path_buf()],
            job_owner: crate::jobs::JobOwner::new(None),
            ..context
        };
        let written = execute_tool_with_context(
            "run_command",
            &json!({"command": format!("echo hi > {}", target.display())}),
            &granted,
        )
        .await;
        assert!(written.is_success(), "{}", written.model_text());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "hi\n");
    }

    #[tokio::test]
    async fn prepared_effective_network_authority_is_not_rechecked_from_raw_arguments() {
        if !std::path::Path::new("/usr/bin/ssh").is_file() {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let workspace = crate::workspace::WorkspaceContext::discover(root.path()).unwrap();
        let prepared = crate::workspace::prepare_tool_invocation(
            &workspace,
            "run_command",
            &json!({"command":"/usr/bin/ssh -V","cwd":root.path()}),
            crate::agent::registry::ToolOrigin::BuiltIn,
        )
        .unwrap();
        assert!(prepared.network_requested);
        assert!(prepared.arguments.get("network").is_none());
        let context = ToolContext {
            recovery: crate::owned_tools::current_recovery(),
            cwd: root.path().to_path_buf(),
            timeout_secs: 2,
            profile: ToolProfile::Main,
            workspace_roots: vec![root.path().to_path_buf()],
            sandbox_mode: crate::sandbox::SandboxMode::PolicyOnly,
            network_allowed: true,
            job_owner: crate::jobs::JobOwner::new(None),
            job_execution_policy: crate::jobs::JobExecutionPolicy::default(),
        };
        let result = execute_tool_with_context("run_command", &prepared.arguments, &context).await;
        assert!(result.is_success(), "{}", result.model_text());
        assert!(result
            .command_observation()
            .is_some_and(|observation| observation.network_requested));
    }

    #[tokio::test]
    async fn read_lints_runs_as_an_owned_managed_offline_job() {
        if std::process::Command::new("cargo")
            .arg("--version")
            .output()
            .is_err()
        {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("src")).unwrap();
        std::fs::write(
            root.path().join("Cargo.toml"),
            "[package]\nname = \"lint_fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
        std::fs::write(
            root.path().join("src/lib.rs"),
            "pub fn answer() -> u8 { 42 }\n",
        )
        .unwrap();
        let context = ToolContext {
            recovery: crate::owned_tools::current_recovery(),
            cwd: root.path().to_path_buf(),
            timeout_secs: 30,
            profile: ToolProfile::Main,
            workspace_roots: vec![root.path().to_path_buf()],
            sandbox_mode: crate::sandbox::SandboxMode::PolicyOnly,
            network_allowed: false,
            job_owner: crate::jobs::JobOwner::new(None),
            job_execution_policy: crate::jobs::JobExecutionPolicy::default(),
        };
        let result =
            execute_tool_with_context("read_lints", &json!({"path":root.path()}), &context).await;
        assert!(result.is_success(), "{}", result.model_text());
        let observation = result.command_observation().expect("managed job receipt");
        assert_eq!(observation.command, "cargo check --message-format=short");
        assert!(!observation.network_requested);
    }

    #[tokio::test]
    async fn await_job_timeout_returns_running_status_instead_of_hanging() {
        let root = tempfile::tempdir().unwrap();
        let workspace = crate::workspace::WorkspaceContext::discover(root.path()).unwrap();
        let owner = crate::jobs::JobOwner::new(None);
        crate::background_reminder::record_finished_for(
            owner,
            crate::background_reminder::FinishedJob::new(
                format!("prior-{}", uuid::Uuid::new_v4()),
                "earlier command",
                crate::background_reminder::BackgroundKind::Command,
                false,
            ),
        );
        let started = execute_tool_in_workspace_policy_owned(
            "run_command",
            &json!({"command": "sleep 30", "background": true}),
            &workspace,
            2,
            crate::sandbox::SandboxMode::PolicyOnly,
            false,
            owner,
        )
        .await;
        assert!(started.is_success(), "{}", started.model_text());
        let id = started
            .model_text()
            .strip_prefix("Started background job ")
            .expect("background job marker")
            .to_string();

        let began = std::time::Instant::now();
        let awaited = execute_tool_in_workspace_policy_owned(
            "await_job",
            &json!({"job_id": id, "timeout_secs": 2}),
            &workspace,
            2,
            crate::sandbox::SandboxMode::PolicyOnly,
            false,
            owner,
        )
        .await;
        let waited = began.elapsed();

        assert!(
            waited < std::time::Duration::from_secs(8),
            "await_job must honor a short timeout; waited {waited:?}"
        );
        assert!(
            awaited
                .model_text()
                .to_ascii_lowercase()
                .contains("running"),
            "expected a still-running snapshot, got: {}",
            awaited.model_text()
        );
        crate::jobs::JobManager::process()
            .stop_and_await_owned(
                id.parse().unwrap(),
                owner,
                std::time::Duration::from_secs(2),
            )
            .await
            .unwrap();
        assert!(crate::command_mutations::finish(owner)
            .await
            .unwrap()
            .is_empty());
    }

    #[tokio::test]
    async fn await_job_omitted_timeout_uses_short_default_not_forever() {
        let root = tempfile::tempdir().unwrap();
        let workspace = crate::workspace::WorkspaceContext::discover(root.path()).unwrap();
        let owner = crate::jobs::JobOwner::new(None);
        let started = execute_tool_in_workspace_policy_owned(
            "run_command",
            &json!({"command": "sleep 300", "background": true}),
            &workspace,
            2,
            crate::sandbox::SandboxMode::PolicyOnly,
            false,
            owner,
        )
        .await;
        assert!(started.is_success(), "{}", started.model_text());
        let id = started
            .model_text()
            .strip_prefix("Started background job ")
            .expect("background job marker")
            .to_string();

        let began = std::time::Instant::now();
        let awaited = execute_tool_in_workspace_policy_owned(
            "await_job",
            &json!({"job_id": id}),
            &workspace,
            2,
            crate::sandbox::SandboxMode::PolicyOnly,
            false,
            owner,
        )
        .await;
        let waited = began.elapsed();

        // DEFAULT_AWAIT_JOB_SECS is 30; must not wait for the 300s job.
        assert!(
            waited >= std::time::Duration::from_secs(20),
            "omitted timeout should use the short default, not return instantly: {waited:?}"
        );
        assert!(
            waited < std::time::Duration::from_secs(45),
            "await_job must not block for the full job lifetime; waited {waited:?}"
        );
        assert!(
            awaited
                .model_text()
                .to_ascii_lowercase()
                .contains("running"),
            "expected a still-running snapshot, got: {}",
            awaited.model_text()
        );
        crate::jobs::JobManager::process()
            .stop_and_await_owned(
                id.parse().unwrap(),
                owner,
                std::time::Duration::from_secs(2),
            )
            .await
            .unwrap();
        assert!(crate::command_mutations::finish(owner)
            .await
            .unwrap()
            .is_empty());
    }

    #[tokio::test]
    async fn steer_background_run_command_returns_await_job_usage_and_keeps_output() {
        let root = tempfile::tempdir().unwrap();
        let workspace = crate::workspace::WorkspaceContext::discover(root.path()).unwrap();
        let owner = crate::jobs::JobOwner::new(None);
        let run = tokio::spawn({
            let workspace = workspace.clone();
            async move {
                execute_tool_in_workspace_policy_owned(
                    "run_command",
                    &json!({"command": "printf before; sleep 0.4; printf after"}),
                    &workspace,
                    8,
                    crate::sandbox::SandboxMode::PolicyOnly,
                    false,
                    owner,
                )
                .await
            }
        });
        let manager = crate::jobs::JobManager::process();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        let id = loop {
            if let Some(id) = manager
                .running_run_commands_owned(owner)
                .await
                .into_iter()
                .next()
            {
                let job = manager.get_owned(id, owner).await.unwrap();
                if job.stdout.contains("before") {
                    break id;
                }
            }
            if std::time::Instant::now() >= deadline {
                panic!("run_command did not start a marked foreground job");
            }
            tokio::task::yield_now().await;
        };
        assert!(
            crate::steer::hold_running_command_for_steer(
                &manager,
                crate::config::SteerRunningCommand::Background,
                owner,
            )
            .await
        );
        let output = run.await.unwrap();
        assert!(output.is_success(), "{}", output.model_text());
        assert!(
            output
                .model_text()
                .contains(&format!("Moved running command to job {id}")),
            "{}",
            output.model_text()
        );
        assert!(
            output.model_text().contains("await_job"),
            "{}",
            output.model_text()
        );
        let job = manager.get_owned(id, owner).await.unwrap();
        assert!(job.background);
        assert_eq!(job.status, crate::jobs::JobStatus::Running);
        let finished = tokio::time::timeout(
            std::time::Duration::from_secs(3),
            manager.await_job_owned(id, owner),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(finished.stdout, "beforeafter");
        let _ = crate::command_mutations::finish(owner).await;
    }

    #[tokio::test]
    async fn background_tool_returns_a_stable_awaitable_job_id() {
        let root = tempfile::tempdir().unwrap();
        let workspace = crate::workspace::WorkspaceContext::discover(root.path()).unwrap();
        let owner = crate::jobs::JobOwner::new(None);
        let output = execute_tool_in_workspace_policy_owned(
            "run_command",
            &json!({"command": "printf background-ok", "background": true}),
            &workspace,
            2,
            crate::sandbox::SandboxMode::PolicyOnly,
            false,
            owner,
        )
        .await;
        assert!(output.is_success(), "{}", output.model_text());
        let id = output
            .model_text()
            .strip_prefix("Started background job ")
            .expect("background job marker");
        let awaited = execute_tool_in_workspace_policy_owned(
            "await_job",
            &json!({"job_id": id, "timeout_secs": 2}),
            &workspace,
            2,
            crate::sandbox::SandboxMode::PolicyOnly,
            false,
            owner,
        )
        .await;
        assert!(
            awaited.model_text().contains("background-ok"),
            "{}",
            awaited.model_text()
        );
        assert!(crate::command_mutations::finish(owner)
            .await
            .unwrap()
            .is_empty());
    }

    #[tokio::test]
    async fn oversized_workspace_file_does_not_block_an_unrelated_command() {
        let root = tempfile::tempdir().unwrap();
        std::fs::File::create(root.path().join("oversized.txt"))
            .unwrap()
            .set_len(64 * 1024 * 1024 + 1)
            .unwrap();
        let workspace = crate::workspace::WorkspaceContext::discover(root.path()).unwrap();
        let owner = crate::jobs::JobOwner::new(None);
        let result = execute_tool_in_workspace_policy_owned(
            "run_command",
            &json!({"command": "printf must-not-run > marker"}),
            &workspace,
            2,
            crate::sandbox::SandboxMode::PolicyOnly,
            false,
            owner,
        )
        .await;

        assert!(result.is_success(), "{}", result.model_text());
        assert!(root.path().join("marker").is_file());
        let batches = crate::command_mutations::finish(owner).await.unwrap();
        assert!(batches
            .iter()
            .flat_map(|batch| batch.receipts())
            .any(|file| file.path.ends_with("marker")));
        assert!(batches
            .iter()
            .flat_map(|batch| batch.receipts())
            .all(|file| !file.path.ends_with("oversized.txt")));
        assert!(!crate::command_mutations::has_pending(owner));
    }

    #[tokio::test]
    async fn watcher_tools_register_and_stop_without_network_or_target_control() {
        let root = tempfile::tempdir().unwrap();
        let owner = crate::jobs::JobOwner::new(None);
        let context = ToolContext {
            recovery: crate::owned_tools::current_recovery(),
            cwd: root.path().to_path_buf(),
            timeout_secs: 2,
            profile: ToolProfile::Main,
            workspace_roots: vec![root.path().to_path_buf()],
            sandbox_mode: crate::sandbox::SandboxMode::PolicyOnly,
            network_allowed: false,
            job_owner: owner,
            job_execution_policy: crate::jobs::JobExecutionPolicy::default(),
        };
        let started = execute_tool_with_context(
            "watch_process",
            &json!({
                "label":"current test",
                "host":{"type":"local"},
                "pid":std::process::id(),
                "process":{"type":"process"},
                "interval_secs":2
            }),
            &context,
        )
        .await;
        let id: ca_watch::WatchId = started
            .model_text()
            .strip_prefix("Started process watcher ")
            .expect("watcher marker")
            .parse()
            .expect("watcher id");
        assert!(crate::process_watch::ProcessWatchManager::process()
            .list_owned(owner)
            .await
            .iter()
            .any(|watcher| watcher.watch_id == id));

        let stopped = execute_tool_with_context(
            "stop_watcher",
            &json!({"watch_id":id.to_string()}),
            &context,
        )
        .await;
        assert!(stopped.is_success(), "{}", stopped.model_text());
        assert!(stopped.model_text().contains("target process unaffected"));

        let remote = execute_tool_with_context(
            "watch_process",
            &json!({
                "label":"remote",
                "host":{"type":"ssh","destination":"root@bsd"},
                "pid":42,
                "process":{"type":"process"},
                "interval_secs":10
            }),
            &context,
        )
        .await;
        assert!(matches!(remote, ToolExecutionResult::Failure(_)));
        assert!(remote.model_text().contains("approved network access"));
    }

    #[tokio::test]
    async fn foreground_job_keeps_non_process_owner_and_nonzero_is_failure() {
        let temp = tempfile::tempdir().unwrap();
        let owner = crate::jobs::JobOwner::new(None);
        let context = ToolContext {
            recovery: crate::owned_tools::current_recovery(),
            cwd: temp.path().to_path_buf(),
            timeout_secs: 2,
            profile: ToolProfile::Main,
            workspace_roots: vec![temp.path().to_path_buf()],
            sandbox_mode: crate::sandbox::SandboxMode::PolicyOnly,
            network_allowed: false,
            job_owner: owner,
            job_execution_policy: crate::jobs::JobExecutionPolicy::default(),
        };
        let success = execute_tool_with_context(
            "run_command",
            &json!({"command": "printf owner-ok"}),
            &context,
        )
        .await;
        assert!(matches!(
            success,
            ToolExecutionResult::Command { success: true, .. }
        ));
        assert!(success.model_text().contains("owner-ok"));
        assert!(!success.model_text().contains("different run or session"));

        let failed = execute_tool_with_context(
            "run_command",
            &json!({"command": "printf failed >&2; exit 7"}),
            &context,
        )
        .await;
        assert!(matches!(
            failed,
            ToolExecutionResult::Command { success: false, .. }
        ));
        assert!(failed.model_text().contains("exit code: 7"));
        assert!(failed.model_text().contains("failed"));
    }

    #[test]
    fn terminal_job_statuses_map_to_typed_tool_outcomes() {
        let job = |status| crate::jobs::JobInfo {
            log_artifact: None,
            id: crate::jobs::JobId::new(),
            command: "command".into(),
            cwd: "/tmp".into(),
            protected_sources: false,
            status,
            elapsed: Duration::ZERO,
            stdout: String::new(),
            stderr: String::new(),
            stdout_omitted_bytes: 0,
            stderr_omitted_bytes: 0,
            background: false,
            quiet_for: None,
            resumed_after: None,
        };
        assert!(matches!(
            classify_job_result(
                job(crate::jobs::JobStatus::Completed { exit_code: 0 }),
                false
            ),
            ToolExecutionResult::Command { success: true, .. }
        ));
        assert!(matches!(
            classify_job_result(job(crate::jobs::JobStatus::TimedOut), false),
            ToolExecutionResult::Command { success: false, .. }
        ));
        assert!(matches!(
            classify_job_result(job(crate::jobs::JobStatus::Cancelled), false),
            ToolExecutionResult::Command { success: false, .. }
        ));
        assert!(matches!(
            classify_job_result(job(crate::jobs::JobStatus::Running), false),
            ToolExecutionResult::Command { success: true, .. }
        ));
        assert!(matches!(
            classify_job_result(job(crate::jobs::JobStatus::Cancelling), false),
            ToolExecutionResult::Command { success: true, .. }
        ));
    }

    #[tokio::test]
    async fn skill_search_uses_injected_registry_without_loading_or_activating() {
        let temp = tempfile::tempdir().unwrap();
        let skill_dir = temp.path().join("skills/replay");
        std::fs::create_dir_all(&skill_dir).unwrap();
        std::fs::write(
            skill_dir.join("SKILL.md"),
            "---\nname: replay\ndescription: Repair provider continuation replay\n---\nPrivateSkillBodyCanary",
        )
        .unwrap();
        let skills = std::sync::Arc::new(std::sync::Mutex::new(
            crate::skills::SkillRegistry::discover(
                crate::skills::SkillRoots {
                    project: Some(temp.path().join("skills")),
                    project_boundary: Some(temp.path().to_path_buf()),
                    user: None,
                    compatibility: Vec::new(),
                },
                &[],
            ),
        ));
        let workspace = crate::workspace::WorkspaceContext::discover(temp.path()).unwrap();
        let result = execute_prepared_tool_in_workspace_policy_owned_with_skills(
            "skill_search",
            &json!({"query":"provider continuation"}),
            &workspace,
            2,
            crate::sandbox::SandboxMode::PolicyOnly,
            false,
            crate::jobs::JobOwner::process(),
            &skills,
        )
        .await;
        assert!(result.is_success(), "{}", result.model_text());
        let output = result.model_text();
        assert!(output.contains("replay"));
        assert!(!output.contains("PrivateSkillBodyCanary"));
        assert!(skills.lock().unwrap().active_refs().is_empty());
        let invalid = execute_prepared_tool_in_workspace_policy_owned_with_skills(
            "skill_search",
            &json!({"query":" "}),
            &workspace,
            2,
            crate::sandbox::SandboxMode::PolicyOnly,
            false,
            crate::jobs::JobOwner::process(),
            &skills,
        )
        .await;
        assert!(matches!(invalid, ToolExecutionResult::Failure(_)));
    }

    #[tokio::test]
    async fn skill_search_refreshes_published_metadata_and_preserves_active_refs() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("skills");
        let active = root.join("active");
        std::fs::create_dir_all(&active).unwrap();
        std::fs::write(
            active.join("SKILL.md"),
            "---\nname: active\ndescription: Existing active skill\n---\nActiveBodyCanary",
        )
        .unwrap();
        let mut registry = crate::skills::SkillRegistry::discover(
            crate::skills::SkillRoots {
                project: Some(root.clone()),
                project_boundary: Some(temp.path().to_path_buf()),
                user: None,
                compatibility: Vec::new(),
            },
            &[],
        );
        registry.activate_exact("active").unwrap();
        let active_before = registry.active_refs();
        let skills = std::sync::Arc::new(std::sync::Mutex::new(registry));
        let published = root.join("background-lesson");
        std::fs::create_dir_all(&published).unwrap();
        std::fs::write(
            published.join("SKILL.md"),
            "---\nname: background-lesson\ndescription: Freshly published recovery lesson\n---\nPublishedBodyCanary",
        )
        .unwrap();
        assert_eq!(
            skills
                .lock()
                .unwrap()
                .search_for_model(crate::skills::SkillSearchRequest {
                    query: "published recovery lesson".into(),
                    limit: None,
                })
                .unwrap(),
            "[]"
        );
        let workspace = crate::workspace::WorkspaceContext::discover(temp.path()).unwrap();
        let result = execute_prepared_tool_in_workspace_policy_owned_with_skills(
            "skill_search",
            &json!({"query":"published recovery lesson"}),
            &workspace,
            2,
            crate::sandbox::SandboxMode::PolicyOnly,
            false,
            crate::jobs::JobOwner::process(),
            &skills,
        )
        .await;
        assert!(result.is_success(), "{}", result.model_text());
        let output = result.model_text();
        assert!(output.contains("background-lesson"));
        assert!(!output.contains("BodyCanary"));
        let registry = skills.lock().unwrap();
        assert_eq!(registry.active_refs(), active_before);
        assert!(!registry.is_active("background-lesson"));
        assert!(registry.active_prompt().contains("ActiveBodyCanary"));
    }

    #[tokio::test]
    async fn exact_skill_activation_uses_the_injected_registry() {
        let temp = tempfile::tempdir().unwrap();
        let skill_dir = temp.path().join("skills/deploy");
        std::fs::create_dir_all(&skill_dir).unwrap();
        std::fs::write(
            skill_dir.join("SKILL.md"),
            "---\nname: deploy\ndescription: Deploy\n---\nbody",
        )
        .unwrap();
        let skills = std::sync::Arc::new(std::sync::Mutex::new(
            crate::skills::SkillRegistry::discover(
                crate::skills::SkillRoots {
                    project: Some(temp.path().join("skills")),
                    project_boundary: Some(temp.path().to_path_buf()),
                    user: None,
                    compatibility: Vec::new(),
                },
                &[],
            ),
        ));
        let workspace = crate::workspace::WorkspaceContext::discover(temp.path()).unwrap();

        let result = execute_prepared_tool_in_workspace_policy_owned_with_skills(
            "activate_skill",
            &json!({"id":"deploy"}),
            &workspace,
            2,
            crate::sandbox::SandboxMode::PolicyOnly,
            false,
            crate::jobs::JobOwner::process(),
            &skills,
        )
        .await;
        assert!(result.is_success(), "{}", result.model_text());
        assert!(skills.lock().unwrap().is_active("deploy"));

        let missing = execute_prepared_tool_in_workspace_policy_owned_with_skills(
            "activate_skill",
            &json!({"id":"missing"}),
            &workspace,
            2,
            crate::sandbox::SandboxMode::PolicyOnly,
            false,
            crate::jobs::JobOwner::process(),
            &skills,
        )
        .await;
        assert!(matches!(missing, ToolExecutionResult::Failure(_)));
    }

    #[tokio::test]
    async fn memory_tool_returns_only_a_process_local_validated_proposal() {
        let temp = tempfile::tempdir().unwrap();
        let context = ToolContext {
            recovery: crate::owned_tools::current_recovery(),
            cwd: temp.path().to_path_buf(),
            timeout_secs: 2,
            profile: ToolProfile::Main,
            workspace_roots: vec![temp.path().to_path_buf()],
            sandbox_mode: crate::sandbox::SandboxMode::PolicyOnly,
            network_allowed: false,
            job_owner: crate::jobs::JobOwner::process(),
            job_execution_policy: crate::jobs::JobExecutionPolicy::default(),
        };
        let proposed = execute_tool_with_context(
            "propose_memory",
            &json!({
                "scope":"workspace",
                "kind":"convention",
                "text":"Use hermetic fixtures for provider checks."
            }),
            &context,
        )
        .await;
        assert!(matches!(
            proposed,
            ToolExecutionResult::MemoryProposal { .. }
        ));
        assert!(proposed.model_text().contains("explicit review"));
        assert!(proposed.memory_proposal().is_some());
        assert!(temp.path().read_dir().unwrap().next().is_none());

        let rejected = execute_tool_with_context(
            "propose_memory",
            &json!({"scope":"user", "kind":"preference", "text":"api_key=secret"}),
            &context,
        )
        .await;
        assert!(matches!(rejected, ToolExecutionResult::Failure(_)));
        assert!(!rejected.model_text().contains("secret"));
    }

    fn write_cloud_fixture(root: &std::path::Path) {
        std::fs::write(root.join("local.txt"), "alpha-local-hit\n").unwrap();
        std::fs::write(root.join("cloud-a.txt"), "omega-cloud-hit\n").unwrap();
        std::fs::create_dir(root.join("nested")).unwrap();
        std::fs::write(root.join("nested/cloud-b.txt"), "omega-cloud-hit\n").unwrap();
        std::fs::write(root.join("nested/keep.txt"), "alpha-local-hit\n").unwrap();
    }

    #[tokio::test]
    async fn search_files_skips_injected_cloud_only_files_and_reports_count() {
        let temp = tempfile::tempdir().unwrap();
        write_cloud_fixture(temp.path());
        let _guard = crate::cloud_files::FakeCloudOnlyGuard::install(
            temp.path(),
            &["cloud-a.txt", "cloud-b.txt"],
        );
        let result = execute_tool(
            "search_files",
            &json!({"pattern": "hit", "path": temp.path()}),
            temp.path().to_str().unwrap(),
            5,
        )
        .await;
        let text = result.model_text();
        assert!(result.is_success(), "{text}");
        assert!(text.contains("alpha-local-hit"), "{text}");
        assert!(!text.contains("omega-cloud-hit"), "{text}");
        assert!(!text.contains("cloud-a.txt"), "{text}");
        assert!(!text.contains("cloud-b.txt"), "{text}");
        assert!(text.contains("skipped 2 cloud-only files"), "{text}");
    }

    #[tokio::test]
    async fn glob_skips_injected_cloud_only_files_and_reports_count() {
        let temp = tempfile::tempdir().unwrap();
        write_cloud_fixture(temp.path());
        let _guard = crate::cloud_files::FakeCloudOnlyGuard::install(
            temp.path(),
            &["cloud-a.txt", "cloud-b.txt"],
        );
        let result = execute_tool(
            "glob",
            &json!({"pattern": "**/*.txt", "path": temp.path()}),
            temp.path().to_str().unwrap(),
            5,
        )
        .await;
        let text = result.model_text();
        assert!(result.is_success(), "{text}");
        assert!(text.contains("local.txt"), "{text}");
        assert!(text.contains("keep.txt"), "{text}");
        assert!(!text.contains("cloud-a.txt"), "{text}");
        assert!(!text.contains("cloud-b.txt"), "{text}");
        assert!(text.contains("skipped 2 cloud-only files"), "{text}");
    }

    #[tokio::test]
    async fn list_dir_skips_injected_cloud_only_files_and_reports_count() {
        let temp = tempfile::tempdir().unwrap();
        write_cloud_fixture(temp.path());
        let _guard = crate::cloud_files::FakeCloudOnlyGuard::install(temp.path(), &["cloud-a.txt"]);
        let result = execute_tool(
            "list_dir",
            &json!({"path": temp.path()}),
            temp.path().to_str().unwrap(),
            5,
        )
        .await;
        let text = result.model_text();
        assert!(result.is_success(), "{text}");
        assert!(text.contains("local.txt"), "{text}");
        assert!(text.contains("nested/"), "{text}");
        assert!(!text.lines().any(|line| line == "cloud-a.txt"), "{text}");
        assert!(text.contains("skipped 1 cloud-only file"), "{text}");
    }

    #[tokio::test]
    async fn search_and_list_report_thirty_seven_skipped_cloud_only_files() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("local.txt"), "alpha-local-hit\n").unwrap();
        let mut names = Vec::new();
        for index in 0..37 {
            let name = format!("cloud-{index:02}.txt");
            std::fs::write(temp.path().join(&name), "omega-cloud-hit\n").unwrap();
            names.push(name);
        }
        let name_refs = names.iter().map(String::as_str).collect::<Vec<_>>();
        let _guard = crate::cloud_files::FakeCloudOnlyGuard::install(temp.path(), &name_refs);
        let search = execute_tool(
            "search_files",
            &json!({"pattern": "hit", "path": temp.path()}),
            temp.path().to_str().unwrap(),
            5,
        )
        .await;
        let search_text = search.model_text();
        assert!(search.is_success(), "{search_text}");
        assert!(search_text.contains("alpha-local-hit"), "{search_text}");
        assert!(!search_text.contains("omega-cloud-hit"), "{search_text}");
        assert!(
            search_text.contains("skipped 37 cloud-only files"),
            "{search_text}"
        );
        let listed = execute_tool(
            "list_dir",
            &json!({"path": temp.path()}),
            temp.path().to_str().unwrap(),
            5,
        )
        .await;
        let listed_text = listed.model_text();
        assert!(listed.is_success(), "{listed_text}");
        assert!(listed_text.contains("local.txt"), "{listed_text}");
        assert!(
            listed_text.contains("skipped 37 cloud-only files"),
            "{listed_text}"
        );
    }

    #[tokio::test]
    async fn read_file_still_reads_an_injected_cloud_only_named_file_and_notes_it() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("cloud-a.txt");
        std::fs::write(&path, "omega-cloud-hit\n").unwrap();
        let _guard = crate::cloud_files::FakeCloudOnlyGuard::install(temp.path(), &["cloud-a.txt"]);
        let result = execute_tool(
            "read_file",
            &json!({"path": path}),
            temp.path().to_str().unwrap(),
            5,
        )
        .await;
        let text = result.model_text();
        assert!(result.is_success(), "{text}");
        assert!(text.contains("omega-cloud-hit"), "{text}");
        assert!(
            text.contains("Note: this file is cloud-only; reading it may download the contents."),
            "{text}"
        );
    }

    #[tokio::test]
    async fn ordinary_search_glob_and_list_keep_local_files_without_a_cloud_skip_note() {
        let temp = tempfile::tempdir().unwrap();
        write_cloud_fixture(temp.path());
        let search = execute_tool(
            "search_files",
            &json!({"pattern": "omega-cloud-hit", "path": temp.path()}),
            temp.path().to_str().unwrap(),
            5,
        )
        .await;
        let search_text = search.model_text();
        assert!(search.is_success(), "{search_text}");
        assert!(search_text.contains("cloud-a.txt"), "{search_text}");
        assert!(!search_text.contains("cloud-only"), "{search_text}");
        let glob = execute_tool(
            "glob",
            &json!({"pattern": "**/*.txt", "path": temp.path()}),
            temp.path().to_str().unwrap(),
            5,
        )
        .await;
        let glob_text = glob.model_text();
        assert!(glob.is_success(), "{glob_text}");
        assert!(glob_text.contains("cloud-a.txt"), "{glob_text}");
        assert!(!glob_text.contains("cloud-only"), "{glob_text}");
        let listed = execute_tool(
            "list_dir",
            &json!({"path": temp.path()}),
            temp.path().to_str().unwrap(),
            5,
        )
        .await;
        let listed_text = listed.model_text();
        assert!(listed.is_success(), "{listed_text}");
        assert!(listed_text.contains("cloud-a.txt"), "{listed_text}");
        assert!(!listed_text.contains("cloud-only"), "{listed_text}");
    }
}
