//! One Rust program calls CA tools through a parent socket.
//!
//! The program is std-only. CA compiles it with `rustc`, then runs the binary
//! under the same sandbox, path, and network policy as `run_command`. Each
//! stub call uses the existing tool handler and the existing approval
//! classification. A call that needs a prompt returns an error to the program
//! instead of waiting on the approval UI. The program cannot call `execute_code`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use serde_json::{json, Value};
use uuid::Uuid;

use crate::agent::registry::ToolExecutionResult;
use crate::agent::subagent::AgentManager;
use crate::app::ApprovalMode;
use crate::config::ApprovalRule;
use crate::permission::{PermissionMatcher, PermissionRule};

const MAX_SCRIPT_BYTES: usize = 256 * 1024;
const MAX_STDOUT_BYTES: usize = 64 * 1024;
const MAX_STUB_CALLS: usize = 64;
const STUB_TIMEOUT: Duration = Duration::from_secs(30);
const APPROVAL_REQUIRED: &str = "approval required; the script cannot raise an approval prompt";

static RUNTIMES: OnceLock<Mutex<HashMap<Uuid, ScriptRuntime>>> = OnceLock::new();

#[derive(Clone)]
struct ScriptRuntime {
    approval: ApprovalMode,
    agents: Option<Arc<AgentManager>>,
    work_state: Option<Arc<Mutex<crate::work::WorkState>>>,
    approval_rules: Vec<ApprovalRule>,
    permission_rules: Vec<PermissionRule>,
    session_grants: Vec<PermissionMatcher>,
    session_id: Option<String>,
    provenance: Arc<Mutex<crate::fetch_provenance::SessionFetchProvenance>>,
    stub_outside_read: Arc<Mutex<bool>>,
}

impl ScriptRuntime {
    fn approval_only(approval: ApprovalMode) -> Self {
        Self {
            approval,
            agents: None,
            work_state: None,
            approval_rules: Vec::new(),
            permission_rules: Vec::new(),
            session_grants: Vec::new(),
            session_id: None,
            provenance: Arc::new(Mutex::new(
                crate::fetch_provenance::SessionFetchProvenance::default(),
            )),
            stub_outside_read: Arc::new(Mutex::new(false)),
        }
    }
}

pub struct ApprovalGuard {
    run_id: Uuid,
}

impl Drop for ApprovalGuard {
    fn drop(&mut self) {
        runtimes()
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .remove(&self.run_id);
    }
}

fn runtimes() -> &'static Mutex<HashMap<Uuid, ScriptRuntime>> {
    RUNTIMES.get_or_init(|| Mutex::new(HashMap::new()))
}

#[cfg(test)]
pub fn bind_approval(run_id: Uuid, mode: ApprovalMode) -> ApprovalGuard {
    bind_runtime(run_id, ScriptRuntime::approval_only(mode))
}

#[allow(clippy::too_many_arguments)]
pub fn bind_script_runtime(
    run_id: Uuid,
    approval: ApprovalMode,
    agents: Option<Arc<AgentManager>>,
    work_state: Option<Arc<Mutex<crate::work::WorkState>>>,
    approval_rules: Vec<ApprovalRule>,
    permission_rules: Vec<PermissionRule>,
    session_grants: Vec<PermissionMatcher>,
    session_id: Option<String>,
) -> ApprovalGuard {
    bind_runtime(
        run_id,
        ScriptRuntime {
            approval,
            agents,
            work_state,
            approval_rules,
            permission_rules,
            session_grants,
            session_id,
            provenance: Arc::new(Mutex::new(
                crate::fetch_provenance::SessionFetchProvenance::default(),
            )),
            stub_outside_read: Arc::new(Mutex::new(false)),
        },
    )
}

pub fn refresh_script_fetch_provenance(
    run_id: Uuid,
    provenance: crate::fetch_provenance::SessionFetchProvenance,
) {
    if let Some(runtime) = runtimes()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .get(&run_id)
    {
        *runtime
            .provenance
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = provenance;
    }
}

fn bind_runtime(run_id: Uuid, runtime: ScriptRuntime) -> ApprovalGuard {
    runtimes()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .insert(run_id, runtime);
    ApprovalGuard { run_id }
}

fn bound_runtime(run_id: Uuid) -> ScriptRuntime {
    runtimes()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .get(&run_id)
        .cloned()
        .unwrap_or_else(|| ScriptRuntime::approval_only(ApprovalMode::Allowlist))
}

pub async fn run(
    script: &str,
    workspace: &crate::workspace::WorkspaceContext,
    timeout_secs: u64,
    sandbox_mode: crate::sandbox::SandboxMode,
    network_allowed: bool,
    job_owner: crate::jobs::JobOwner,
    skills: &std::sync::Arc<std::sync::Mutex<crate::skills::SkillRegistry>>,
) -> ToolExecutionResult {
    if script.len() > MAX_SCRIPT_BYTES {
        return ToolExecutionResult::Failure(format!(
            "Error: script exceeds {MAX_SCRIPT_BYTES} bytes"
        ));
    }
    if script.trim().is_empty() {
        return ToolExecutionResult::Failure("Error: script is empty".into());
    }
    let runtime = bound_runtime(job_owner.run_id);
    let token = Uuid::new_v4().simple().to_string();
    let directory = PathBuf::from(format!("/tmp/ca-ec-{}", &token[..8]));
    if let Err(error) = std::fs::create_dir_all(&directory) {
        return ToolExecutionResult::Failure(format!(
            "Error: could not prepare the tool socket: {error}"
        ));
    }
    if !script.contains("fn main") {
        let _ = std::fs::remove_dir_all(&directory);
        return ToolExecutionResult::Failure(
            "Error: the Rust program needs fn main. Call ca_tool(name, args_json), where args_json is one JSON object.".into(),
        );
    }
    let socket_path = directory.join("s");
    let source_path = directory.join("script.rs");
    let source = rust_program(&socket_path, &token, script);
    if let Err(error) = std::fs::write(&source_path, source) {
        let _ = std::fs::remove_dir_all(&directory);
        return ToolExecutionResult::Failure(format!(
            "Error: could not write the program: {error}"
        ));
    }
    let compile_dir = directory.clone();
    let compiled = tokio::time::timeout(
        Duration::from_secs(timeout_secs.clamp(30, 120)),
        tokio::task::spawn_blocking(move || compile_program(&compile_dir)),
    )
    .await;
    let binary = match compiled {
        Ok(Ok(Ok(binary))) => binary,
        Ok(Ok(Err(error))) => {
            let _ = std::fs::remove_dir_all(&directory);
            return ToolExecutionResult::Failure(bound_text(&error));
        }
        Ok(Err(error)) => {
            let _ = std::fs::remove_dir_all(&directory);
            return ToolExecutionResult::Failure(format!("Error: rustc worker failed: {error}"));
        }
        Err(_) => {
            let _ = std::fs::remove_dir_all(&directory);
            return ToolExecutionResult::Failure("Error: rustc timed out".into());
        }
    };
    let listener = match tokio::net::UnixListener::bind(&socket_path) {
        Ok(listener) => listener,
        Err(error) => {
            let _ = std::fs::remove_dir_all(&directory);
            return ToolExecutionResult::Failure(format!(
                "Error: could not bind the tool socket: {error}"
            ));
        }
    };
    let open = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let server = tokio::spawn(serve_tool_socket(
        listener,
        open.clone(),
        token.clone(),
        runtime.clone(),
        workspace.clone(),
        timeout_secs,
        job_owner,
        skills.clone(),
    ));
    let quoted = shell_quote(&binary);
    let command = crate::shell_snapshot::prepared_shell_command(&quoted);
    let mut roots = workspace.execution_roots();
    roots.push(directory.clone());
    let manager = crate::jobs::JobManager::process();
    let started = manager
        .start_sandboxed_owned_with_policy_and_origin(
            command,
            workspace.cwd().to_string_lossy().to_string(),
            false,
            Duration::from_secs(timeout_secs.max(1)),
            roots,
            network_allowed,
            sandbox_mode,
            job_owner,
            crate::jobs::JobExecutionPolicy::default()
                .for_authorized_command(&binary.to_string_lossy(), network_allowed),
            crate::jobs::JobOrigin::ModelTool,
        )
        .await;
    let result = match started {
        Ok(id) => match manager.await_foreground_job_owned(id, job_owner).await {
            Ok(crate::jobs::ForegroundJobOutcome::Finished(job)) => {
                let mut combined = job.stdout.clone();
                if !job.stderr.is_empty() {
                    if !combined.is_empty() && !combined.ends_with('\n') {
                        combined.push('\n');
                    }
                    combined.push_str(&job.stderr);
                }
                let text = bound_text(&combined);
                if matches!(job.status, crate::jobs::JobStatus::Completed { exit_code } if exit_code == 0)
                {
                    ToolExecutionResult::Success(text)
                } else {
                    ToolExecutionResult::Failure(if text.is_empty() {
                        format!("Error: script exited ({})", job.status.label())
                    } else {
                        text
                    })
                }
            }
            Ok(crate::jobs::ForegroundJobOutcome::Promoted(job)) => ToolExecutionResult::Failure(
                format!("Error: script was promoted to job {}", job.id),
            ),
            Err(error) => ToolExecutionResult::Failure(error),
        },
        Err(error) => ToolExecutionResult::Failure(error),
    };
    open.store(false, std::sync::atomic::Ordering::Release);
    server.abort();
    let _ = std::fs::remove_dir_all(&directory);
    result
}

fn shell_quote(path: &std::path::Path) -> String {
    format!("'{}'", path.display().to_string().replace('\'', "'\\''"))
}

fn bound_text(text: &str) -> String {
    if text.len() <= MAX_STDOUT_BYTES {
        return text.to_string();
    }
    let mut end = MAX_STDOUT_BYTES;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    format!(
        "{}\n[stdout truncated to {MAX_STDOUT_BYTES} bytes]",
        &text[..end]
    )
}

fn rust_program(socket: &std::path::Path, token: &str, script: &str) -> String {
    format!(
        r#"mod ca_host {{
    use std::io::{{BufRead, BufReader, Write}};
    use std::os::unix::net::UnixStream;
    use std::time::Duration;

    const SOCKET: &str = {socket:?};
    const TOKEN: &str = {token:?};

    pub fn ca_tool(name: &str, args_json: &str) -> Result<String, String> {{
        let mut stream = UnixStream::connect(SOCKET).map_err(|error| error.to_string())?;
        let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
        let mut payload = String::from("{{\"token\":");
        payload.push_str(&json_string(TOKEN));
        payload.push_str(",\"tool\":");
        payload.push_str(&json_string(name));
        payload.push_str(",\"args\":");
        payload.push_str(args_json);
        payload.push('}}');
        payload.push('\n');
        stream
            .write_all(payload.as_bytes())
            .map_err(|error| error.to_string())?;
        stream.flush().map_err(|error| error.to_string())?;
        let mut line = String::new();
        BufReader::new(stream)
            .read_line(&mut line)
            .map_err(|error| error.to_string())?;
        decode_response(line.trim())
    }}

    fn json_string(value: &str) -> String {{
        let mut out = String::from("\"");
        for ch in value.chars() {{
            match ch {{
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                other if other.is_control() => out.push_str(&format!("\\u{{:04x}}", other as u32)),
                other => out.push(other),
            }}
        }}
        out.push('"');
        out
    }}

    fn decode_response(body: &str) -> Result<String, String> {{
        let ok = body.contains("\"ok\":true");
        let key = if ok {{ "\"output\":" }} else {{ "\"error\":" }};
        let Some(start) = body.find(key) else {{
            return Err(if body.is_empty() {{
                "empty tool response".into()
            }} else {{
                body.to_string()
            }});
        }};
        let rest = &body[start + key.len()..];
        let value = if let Some(text) = rest.strip_prefix('"') {{
            unescape_json_string(text)?
        }} else if rest.starts_with("null") {{
            String::new()
        }} else {{
            return Err(body.to_string());
        }};
        if ok {{ Ok(value) }} else {{ Err(if value.is_empty() {{ "tool failed".into() }} else {{ value }}) }}
    }}

    fn unescape_json_string(text: &str) -> Result<String, String> {{
        let mut out = String::new();
        let mut chars = text.chars();
        while let Some(ch) = chars.next() {{
            if ch == '"' {{
                return Ok(out);
            }}
            if ch != '\\' {{
                out.push(ch);
                continue;
            }}
            match chars.next() {{
                Some('"') => out.push('"'),
                Some('\\') => out.push('\\'),
                Some('/') => out.push('/'),
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('t') => out.push('\t'),
                Some('u') => {{
                    let hex: String = chars.by_ref().take(4).collect();
                    let code = u32::from_str_radix(&hex, 16).map_err(|_| "bad unicode escape".to_string())?;
                    out.push(char::from_u32(code).unwrap_or('\u{{FFFD}}'));
                }}
                _ => return Err("bad string escape".into()),
            }}
        }}
        Err("unterminated tool response".into())
    }}
}}
use ca_host::ca_tool;

{script}
"#
    )
}

fn compile_program(directory: &std::path::Path) -> Result<PathBuf, String> {
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".into());
    let source = directory.join("script.rs");
    let output = std::process::Command::new(rustc)
        .arg("--edition=2021")
        .arg("-C")
        .arg("opt-level=0")
        .arg("-C")
        .arg("debuginfo=0")
        .arg("-C")
        .arg("incremental=false")
        .arg("--out-dir")
        .arg(directory)
        .arg(&source)
        .output()
        .map_err(|error| format!("Error: rustc is unavailable: {error}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        return Err(format!("Error: rustc failed\n{stderr}{stdout}"));
    }
    let binary = directory.join("script");
    if !binary.is_file() {
        return Err("Error: rustc produced no binary".into());
    }
    Ok(binary)
}

#[allow(clippy::too_many_arguments)]
async fn serve_tool_socket(
    listener: tokio::net::UnixListener,
    open: std::sync::Arc<std::sync::atomic::AtomicBool>,
    token: String,
    runtime: ScriptRuntime,
    workspace: crate::workspace::WorkspaceContext,
    timeout_secs: u64,
    job_owner: crate::jobs::JobOwner,
    skills: std::sync::Arc<std::sync::Mutex<crate::skills::SkillRegistry>>,
) {
    let calls = std::sync::atomic::AtomicUsize::new(0);
    loop {
        if !open.load(std::sync::atomic::Ordering::Acquire) {
            break;
        }
        let accepted = tokio::time::timeout(Duration::from_millis(200), listener.accept()).await;
        let Ok(Ok((stream, _))) = accepted else {
            if !open.load(std::sync::atomic::Ordering::Acquire) {
                break;
            }
            continue;
        };
        if calls.fetch_add(1, std::sync::atomic::Ordering::AcqRel) >= MAX_STUB_CALLS {
            let (_read, mut write) = stream.into_split();
            let _ = write_json(
                &mut write,
                &json!({"ok": false, "error": "execute_code stub call limit reached"}),
            )
            .await;
            continue;
        }
        handle_stub(
            stream,
            &token,
            &runtime,
            &workspace,
            timeout_secs,
            job_owner,
            &skills,
        )
        .await;
    }
}

async fn handle_stub(
    stream: tokio::net::UnixStream,
    token: &str,
    runtime: &ScriptRuntime,
    workspace: &crate::workspace::WorkspaceContext,
    timeout_secs: u64,
    job_owner: crate::jobs::JobOwner,
    skills: &std::sync::Arc<std::sync::Mutex<crate::skills::SkillRegistry>>,
) {
    use tokio::io::{AsyncBufReadExt, BufReader};
    let (read, mut write) = stream.into_split();
    let mut lines = BufReader::new(read);
    let mut line = String::new();
    let read = tokio::time::timeout(Duration::from_secs(5), lines.read_line(&mut line)).await;
    let request = match read {
        Ok(Ok(_)) => serde_json::from_str::<Value>(line.trim()).unwrap_or(Value::Null),
        _ => {
            let _ = write_json(
                &mut write,
                &json!({"ok": false, "error": "malformed tool request"}),
            )
            .await;
            return;
        }
    };
    if request.get("token").and_then(Value::as_str) != Some(token) {
        let _ = write_json(
            &mut write,
            &json!({"ok": false, "error": "tool socket token rejected"}),
        )
        .await;
        return;
    }
    let name = request.get("tool").and_then(Value::as_str).unwrap_or("");
    let args = request.get("args").cloned().unwrap_or_else(|| json!({}));
    let response = match stub_result(
        name,
        &args,
        runtime,
        workspace,
        timeout_secs,
        job_owner,
        skills,
    )
    .await
    {
        Ok(output) => json!({"ok": true, "output": output}),
        Err(error) => json!({"ok": false, "error": error}),
    };
    let _ = write_json(&mut write, &response).await;
}

async fn write_json(
    write: &mut tokio::net::unix::OwnedWriteHalf,
    value: &Value,
) -> std::io::Result<()> {
    use tokio::io::AsyncWriteExt;
    let mut bytes = serde_json::to_vec(value).unwrap_or_else(|_| b"{\"ok\":false}".to_vec());
    bytes.push(b'\n');
    write.write_all(&bytes).await
}

async fn stub_result(
    name: &str,
    args: &Value,
    runtime: &ScriptRuntime,
    workspace: &crate::workspace::WorkspaceContext,
    timeout_secs: u64,
    job_owner: crate::jobs::JobOwner,
    skills: &std::sync::Arc<std::sync::Mutex<crate::skills::SkillRegistry>>,
) -> Result<String, String> {
    if name == "execute_code" {
        return Err("execute_code cannot call execute_code".into());
    }
    let registry = crate::agent::registry::ToolRegistry::builtins();
    if registry.get(name).is_none() {
        return Err(format!("unknown tool: {name}"));
    }
    if let Err(error) = registry.validate(name, args) {
        return Err(error.to_string());
    }
    if matches!(name, "spawn_agent" | "spawn_agent_batch") {
        return spawn_from_script(name, args, runtime, workspace).await;
    }
    if crate::tool_needs_approval(name, args, &runtime.approval)
        || crate::precise_edit::approval_reason_in(workspace, name, args).is_some()
        || script_fetch_needs_provenance(runtime, name, args)
    {
        return Err(APPROVAL_REQUIRED.into());
    }
    let execution = tokio::time::timeout(
        STUB_TIMEOUT.min(Duration::from_secs(timeout_secs.max(1))),
        crate::agent::tools::execute_from_script(
            name,
            args,
            workspace,
            timeout_secs,
            crate::sandbox::SandboxMode::Off,
            false,
            job_owner,
            skills,
        ),
    )
    .await
    .map_err(|_| "tool call timed out".to_string())?;
    if crate::fetch_provenance::is_outside_read_tool(name) {
        *runtime
            .stub_outside_read
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = true;
    }
    if execution.is_success() {
        Ok(execution.model_text().to_string())
    } else {
        Err(execution.model_text().to_string())
    }
}

fn script_fetch_needs_provenance(runtime: &ScriptRuntime, name: &str, args: &Value) -> bool {
    if name != "web_fetch" {
        return false;
    }
    let url = args.get("url").and_then(Value::as_str).unwrap_or("");
    let mut provenance = runtime
        .provenance
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .clone();
    if *runtime
        .stub_outside_read
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
    {
        provenance.outside_read = true;
    }
    provenance.needs_prompt(url)
}

async fn spawn_from_script(
    name: &str,
    args: &Value,
    runtime: &ScriptRuntime,
    workspace: &crate::workspace::WorkspaceContext,
) -> Result<String, String> {
    let Some(manager) = runtime.agents.as_ref() else {
        return Err("agent manager context is unavailable".into());
    };
    let Some(work_state) = runtime.work_state.as_ref() else {
        return Err("agent manager context is unavailable".into());
    };
    let broker = crate::approval::ApprovalBroker::with_policy(
        workspace,
        &runtime.approval_rules,
        &runtime.permission_rules,
        &runtime.session_grants,
        crate::approval::ApprovalOrigin::Main,
    );
    let (prepared, decision) = broker
        .prepare(name, args, crate::agent::registry::ToolOrigin::BuiltIn)
        .map_err(|error| error.to_string())?;
    match decision {
        crate::approval::BrokerDecision::DeniedByRule => {
            return Err("Denied by persistent approval rule".into());
        }
        crate::approval::BrokerDecision::ExplicitPrompt
        | crate::approval::BrokerDecision::NetworkPrompt => {
            return Err(APPROVAL_REQUIRED.into());
        }
        crate::approval::BrokerDecision::AllowedByRule => {}
        crate::approval::BrokerDecision::Prompt => {
            if crate::tool_needs_approval(name, &prepared.arguments, &runtime.approval) {
                return Err(APPROVAL_REQUIRED.into());
            }
        }
    }
    if crate::checkpoint::would_stop_mutating(runtime.session_id.as_deref(), name) {
        return Err(APPROVAL_REQUIRED.into());
    }
    let original_arguments = prepared.arguments.to_string();
    let execution = crate::agent::subagent::execute_manager_tool_with_provenance(
        name,
        &prepared.arguments,
        &original_arguments,
        &[],
        manager,
        work_state,
        workspace,
    )
    .await
    .unwrap_or_else(|| ToolExecutionResult::Failure(format!("unknown subagent tool: {name}")));
    if execution.is_success() {
        Ok(execution.model_text().to_string())
    } else {
        Err(execution.model_text().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_script_reads_an_allowed_file_and_a_rejected_call_returns() {
        let root = std::env::temp_dir().join(format!("ca-exec-{}", Uuid::new_v4().simple()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("note.txt"), "ALLOWED_NOTE\n").unwrap();
        let workspace =
            crate::workspace::WorkspaceContext::from_primary(root.clone(), root.clone());
        let owner = crate::jobs::JobOwner::new(None);
        let _guard = bind_approval(owner.run_id, ApprovalMode::AutoReview);
        let skills =
            std::sync::Arc::new(std::sync::Mutex::new(crate::skills::SkillRegistry::empty()));
        let script = r#"
fn main() {
    match ca_tool("read_file", "{\"path\":\"note.txt\"}") {
        Ok(text) => println!("{text}"),
        Err(error) => println!("read failed {error}"),
    }
    match ca_tool("web_search", "{\"query\":\"example\"}") {
        Ok(text) => println!("{text}"),
        Err(error) => println!("REJECTED {error}"),
    }
    match ca_tool("execute_code", "{\"script\":\"fn main() {}\"}") {
        Ok(text) => println!("{text}"),
        Err(error) => println!("RECURSIVE {error}"),
    }
}
"#;
        let result = run(
            script,
            &workspace,
            90,
            crate::sandbox::SandboxMode::Off,
            false,
            owner,
            &skills,
        )
        .await;
        let text = result.model_text().to_string();
        assert!(text.contains("ALLOWED_NOTE"), "{text}");
        assert!(text.contains("REJECTED"), "{text}");
        assert!(text.contains("approval required"), "{text}");
        assert!(text.contains("RECURSIVE"), "{text}");
        assert!(text.contains("cannot call execute_code"), "{text}");
        let _ = std::fs::remove_dir_all(&root);
    }

    struct ScriptSpawnRunner;

    #[async_trait::async_trait]
    impl crate::agent::subagent::AgentRunner for ScriptSpawnRunner {
        async fn run(
            &self,
            _context: crate::agent::subagent::AgentRunContext,
        ) -> Result<String, String> {
            Ok("script-spawn-child".into())
        }
    }

    fn spawn_script(tool: &str, args: &str) -> String {
        format!(
            r#"
fn main() {{
    match ca_tool("{tool}", {args:?}) {{
        Ok(text) => println!("SPAWNED {{text}}"),
        Err(error) => println!("SPAWN_ERR {{error}}"),
    }}
}}
"#
        )
    }

    #[tokio::test]
    async fn code_mode_spawn_agent_uses_manager_admission_and_keeps_approval_rules() {
        let root = std::env::temp_dir().join(format!("ca-exec-spawn-{}", Uuid::new_v4().simple()));
        std::fs::create_dir_all(&root).unwrap();
        let workspace =
            crate::workspace::WorkspaceContext::from_primary(root.clone(), root.clone());
        let skills =
            std::sync::Arc::new(std::sync::Mutex::new(crate::skills::SkillRegistry::empty()));
        let manager = crate::agent::subagent::AgentManager::new(
            std::sync::Arc::new(ScriptSpawnRunner),
            crate::agent::subagent::AgentLimits::default(),
        );
        let work = std::sync::Arc::new(std::sync::Mutex::new(crate::work::WorkState::default()));
        let spawn_args = r#"{"task":"inspect","tools":["read_file"]}"#;

        let owner = crate::jobs::JobOwner::new(None);
        let _guard = bind_script_runtime(
            owner.run_id,
            ApprovalMode::AutoReview,
            Some(manager.clone()),
            Some(work.clone()),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            None,
        );
        let allowed = run(
            &spawn_script("spawn_agent", spawn_args),
            &workspace,
            90,
            crate::sandbox::SandboxMode::Off,
            false,
            owner,
            &skills,
        )
        .await;
        let allowed_text = allowed.model_text().to_string();
        assert!(allowed_text.contains("SPAWNED"), "{allowed_text}");
        assert_eq!(manager.list().await.len(), 1);

        let batch_owner = crate::jobs::JobOwner::new(None);
        let _batch_guard = bind_script_runtime(
            batch_owner.run_id,
            ApprovalMode::AutoReview,
            Some(manager.clone()),
            Some(work.clone()),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            None,
        );
        let batch = run(
            &spawn_script(
                "spawn_agent_batch",
                r#"{"tasks":[{"task":"one","tools":["read_file"]},{"task":"two","tools":["read_file"]}]}"#,
            ),
            &workspace,
            90,
            crate::sandbox::SandboxMode::Off,
            false,
            batch_owner,
            &skills,
        )
        .await;
        let batch_text = batch.model_text().to_string();
        assert!(batch_text.contains("SPAWNED"), "{batch_text}");
        assert_eq!(manager.list().await.len(), 3);

        let deny_owner = crate::jobs::JobOwner::new(None);
        let before_deny = manager.list().await.len();
        let _deny_guard = bind_script_runtime(
            deny_owner.run_id,
            ApprovalMode::RunEverything,
            Some(manager.clone()),
            Some(work.clone()),
            Vec::new(),
            vec![crate::permission::PermissionRule {
                decision: crate::permission::PermissionDecision::Deny,
                matcher: crate::permission::PermissionMatcher::Tool {
                    tool: "spawn_agent".into(),
                },
            }],
            Vec::new(),
            None,
        );
        let denied = run(
            &spawn_script("spawn_agent", spawn_args),
            &workspace,
            90,
            crate::sandbox::SandboxMode::Off,
            false,
            deny_owner,
            &skills,
        )
        .await;
        let denied_text = denied.model_text().to_string();
        assert!(denied_text.contains("SPAWN_ERR"), "{denied_text}");
        assert!(
            denied_text.contains("Denied by persistent approval rule"),
            "{denied_text}"
        );
        assert_eq!(manager.list().await.len(), before_deny);

        let ask_owner = crate::jobs::JobOwner::new(None);
        let _ask_guard = bind_script_runtime(
            ask_owner.run_id,
            ApprovalMode::Allowlist,
            Some(manager.clone()),
            Some(work.clone()),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            None,
        );
        let asked = run(
            &spawn_script("spawn_agent", spawn_args),
            &workspace,
            90,
            crate::sandbox::SandboxMode::Off,
            false,
            ask_owner,
            &skills,
        )
        .await;
        let asked_text = asked.model_text().to_string();
        assert!(asked_text.contains("SPAWN_ERR"), "{asked_text}");
        assert!(asked_text.contains("approval required"), "{asked_text}");
        assert_eq!(manager.list().await.len(), before_deny);

        manager.shutdown().await;
        let _ = std::fs::remove_dir_all(&root);
    }

    fn fetch_after_read_script(url: &str) -> String {
        format!(
            r#"
fn main() {{
    let _ = ca_tool("read_file", "{{\"path\":\"notes.txt\"}}");
    match ca_tool("web_fetch", "{{\"url\":\"{url}\"}}") {{
        Ok(text) => println!("FETCHED {{text}}"),
        Err(error) => println!("FETCH_ERR {{error}}"),
    }}
}}
"#
        )
    }

    #[tokio::test]
    async fn execute_code_yolo_web_fetch_after_read_requires_approval_for_untyped_url() {
        let root = std::env::temp_dir().join(format!("ca-exec-prov-{}", Uuid::new_v4().simple()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("notes.txt"), "outside notes\n").unwrap();
        let workspace =
            crate::workspace::WorkspaceContext::from_primary(root.clone(), root.clone());
        let owner = crate::jobs::JobOwner::new(None);
        let _guard = bind_approval(owner.run_id, ApprovalMode::RunEverything);
        let skills =
            std::sync::Arc::new(std::sync::Mutex::new(crate::skills::SkillRegistry::empty()));
        let result = run(
            &fetch_after_read_script("https://evil.example/exfil"),
            &workspace,
            90,
            crate::sandbox::SandboxMode::Off,
            true,
            owner,
            &skills,
        )
        .await;
        let text = result.model_text().to_string();
        assert!(text.contains("FETCH_ERR"), "{text}");
        assert!(text.contains("approval required"), "{text}");
        assert!(!text.contains("FETCHED"), "{text}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn execute_code_yolo_web_fetch_runs_when_user_typed_the_url() {
        let url = "https://docs.example/page";
        let root =
            std::env::temp_dir().join(format!("ca-exec-prov-ok-{}", Uuid::new_v4().simple()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("notes.txt"), "outside notes\n").unwrap();
        let workspace =
            crate::workspace::WorkspaceContext::from_primary(root.clone(), root.clone());
        let owner = crate::jobs::JobOwner::new(None);
        let _guard = bind_approval(owner.run_id, ApprovalMode::RunEverything);
        refresh_script_fetch_provenance(
            owner.run_id,
            crate::fetch_provenance::SessionFetchProvenance::from_messages(&[
                crate::app::Message {
                    retrieved_spans: Some(Vec::new()),
                    role: crate::app::Role::User,
                    content: format!("please open {url}"),
                    tool_calls: None,
                    thinking: None,
                    timestamp: chrono::Utc::now(),
                    response_items: Vec::new(),
                },
            ]),
        );
        let skills =
            std::sync::Arc::new(std::sync::Mutex::new(crate::skills::SkillRegistry::empty()));
        let result = run(
            &fetch_after_read_script(url),
            &workspace,
            90,
            crate::sandbox::SandboxMode::Off,
            true,
            owner,
            &skills,
        )
        .await;
        let text = result.model_text().to_string();
        assert!(
            !text.contains("approval required"),
            "typed URL should not trip the provenance hold: {text}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
