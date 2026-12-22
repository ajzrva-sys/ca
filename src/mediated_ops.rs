//! Host-mediated HTTP, Git, and SSH. The child names a destination. The host
//! pins the program and arguments and does not hand over credentials.
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedCommand {
    pub program: PathBuf,
    pub args: Vec<String>,
}

/// One request header. A named pair, matching the object item schema Grok
/// publishes for array fields. A `(String, String)` tuple becomes draft-07
/// `items: [schema, schema]`, which the Responses API rejects.
#[derive(Debug, Clone, Deserialize, JsonSchema, PartialEq, Eq)]
pub struct HttpHeader {
    pub name: String,
    pub value: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct HttpRequest {
    pub method: String,
    pub path: String,
    pub body: String,
    #[serde(default)]
    pub headers: Vec<HttpHeader>,
    pub destination: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct GitOperation {
    pub repository: String,
    pub remote: String,
    pub operation: String,
    pub git_ref: String,
    pub path: String,
}

fn default_stop_on_error() -> bool {
    true
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SshOperation {
    pub user: String,
    pub host: String,
    pub port: u16,
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub commands: Vec<String>,
    #[serde(default = "default_stop_on_error")]
    pub stop_on_error: bool,
    pub destination: String,
}

pub fn plan_http(request: &HttpRequest) -> Result<PlannedCommand, String> {
    if request.method.is_empty() || !request.path.starts_with('/') || request.destination.is_empty()
    {
        return Err("http request is incomplete".into());
    }
    for header in &request.headers {
        if matches!(
            header.name.to_ascii_lowercase().as_str(),
            "authorization" | "proxy-authorization" | "cookie"
        ) {
            return Err("authentication headers stay on the host".into());
        }
    }
    Ok(PlannedCommand {
        program: PathBuf::from("http_request"),
        args: vec![
            request.method.clone(),
            request.path.clone(),
            request.destination.clone(),
        ],
    })
}

pub fn plan_git(request: &GitOperation) -> Result<PlannedCommand, String> {
    if request.repository.is_empty() || request.operation.is_empty() {
        return Err("git operation is incomplete".into());
    }
    if request.operation.contains("config") || request.path.contains("hooks") {
        return Err("repository config is not authority".into());
    }
    Ok(PlannedCommand {
        program: PathBuf::from("/usr/bin/git"),
        args: vec![
            "-c".into(),
            "core.hooksPath=/dev/null".into(),
            "-c".into(),
            "credential.helper=".into(),
            "-c".into(),
            "protocol.ext.allow=never".into(),
            request.operation.clone(),
            request.remote.clone(),
            request.git_ref.clone(),
        ],
    })
}

pub fn ssh_commands(request: &SshOperation) -> Result<Vec<String>, String> {
    let mut commands = Vec::new();
    if !request.command.is_empty() {
        commands.push(request.command.clone());
    }
    for command in &request.commands {
        if command.is_empty() {
            return Err("ssh operation is incomplete".into());
        }
        commands.push(command.clone());
    }
    if request.user.is_empty()
        || request.host.is_empty()
        || request.destination.is_empty()
        || commands.is_empty()
    {
        return Err("ssh operation is incomplete".into());
    }
    if commands
        .iter()
        .any(|command| command.contains("ProxyCommand"))
    {
        return Err("ssh forwarding and alternate commands are not admitted".into());
    }
    Ok(commands)
}

pub fn ssh_remote_command(request: &SshOperation) -> Result<String, String> {
    let commands = ssh_commands(request)?;
    if commands.len() == 1 && request.commands.is_empty() {
        return Ok(commands[0].clone());
    }
    Ok(ssh_batch_script(&commands, request.stop_on_error))
}

fn ssh_batch_script(commands: &[String], stop_on_error: bool) -> String {
    let mut script = String::from("set +e\n__ca_ssh_status=0\n");
    for (index, command) in commands.iter().enumerate() {
        let n = index + 1;
        script.push_str(&format!("printf '%s\\n' 'CA_SSH_BEGIN {n}'\n(\n"));
        script.push_str(command);
        if !command.ends_with('\n') {
            script.push('\n');
        }
        script.push_str(")\n__ca_ec=$?\n");
        script.push_str(&format!("printf '%s\\n' \"CA_SSH_END {n} $__ca_ec\"\n"));
        script.push_str("if [ \"$__ca_ec\" -ne 0 ]; then __ca_ssh_status=$__ca_ec; fi\n");
        if stop_on_error {
            script.push_str("if [ \"$__ca_ec\" -ne 0 ]; then exit \"$__ca_ec\"; fi\n");
        }
    }
    script.push_str("exit \"$__ca_ssh_status\"\n");
    script
}

pub fn ssh_control_directory() -> Result<PathBuf, String> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
    let directory = std::env::temp_dir().join(format!("ca-ssh-{}", unsafe { libc::geteuid() }));
    if !directory.exists() {
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&directory)
            .map_err(|error| format!("ssh control directory: {error}"))?;
    }
    let metadata = std::fs::symlink_metadata(&directory)
        .map_err(|error| format!("ssh control directory: {error}"))?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err("ssh control directory is not a private directory".into());
    }
    if metadata.uid() != unsafe { libc::geteuid() } || metadata.permissions().mode() & 0o077 != 0 {
        return Err("ssh control directory ownership or permissions are unsafe".into());
    }
    cleanup_ssh_control_sockets(&directory);
    Ok(directory)
}

fn cleanup_ssh_control_sockets(directory: &std::path::Path) {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return;
    };
    let now = std::time::SystemTime::now();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if !name.starts_with("cm-") {
            continue;
        }
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        let stale = metadata
            .modified()
            .ok()
            .and_then(|modified| now.duration_since(modified).ok())
            .is_some_and(|age| age > std::time::Duration::from_secs(120));
        if stale {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

pub fn ssh_client_args(request: &SshOperation, multiplex: bool) -> Result<Vec<String>, String> {
    let remote = ssh_remote_command(request)?;
    let mut args = vec![
        "-o".into(),
        "BatchMode=yes".into(),
        "-o".into(),
        "ConnectTimeout=8".into(),
        "-o".into(),
        "ForwardAgent=no".into(),
        "-o".into(),
        "ClearAllForwardings=yes".into(),
    ];
    if multiplex {
        if let Ok(directory) = ssh_control_directory() {
            let control_path = directory.join("cm-%C");
            args.extend([
                "-o".into(),
                "ControlMaster=auto".into(),
                "-o".into(),
                "ControlPersist=60".into(),
                "-o".into(),
                format!("ControlPath={}", control_path.display()),
            ]);
        }
    }
    args.extend([
        "-p".into(),
        request.port.to_string(),
        format!("{}@{}", request.user, request.host),
        remote,
    ]);
    Ok(args)
}

fn ssh_mux_failed(status: Option<i32>, stdout: &str, stderr: &str) -> bool {
    status == Some(255)
        && stdout.is_empty()
        && (stderr.contains("ControlSocket")
            || stderr.contains("ControlPath")
            || stderr.contains("mux_client")
            || stderr.contains("unix_listener"))
}

pub fn plan_ssh(request: &SshOperation) -> Result<PlannedCommand, String> {
    let mut args = vec!["-F".into(), "/dev/null".into()];
    let multiplex = ssh_control_directory().is_ok();
    args.extend(ssh_client_args(request, multiplex)?);
    if request.destination.is_empty() {
        return Err("ssh forwarding and alternate commands are not admitted".into());
    }
    Ok(PlannedCommand {
        program: PathBuf::from("/usr/bin/ssh"),
        args,
    })
}

/// Run an effect once. A second call sees the confirmed result and does not
/// invoke the effect again. A failed publication after the effect leaves the
/// outcome unknown instead of repeating it.
#[allow(dead_code)]
pub fn perform_once(
    seen: &mut Option<Value>,
    effect: impl FnOnce() -> Result<Value, String>,
) -> Result<Value, String> {
    if let Some(existing) = seen.clone() {
        return Ok(existing);
    }
    let value = effect()?;
    *seen = Some(value.clone());
    Ok(value)
}

pub fn execute_named(name: &str, arguments: &Value) -> Option<Result<Value, String>> {
    match name {
        "http_request" => Some(execute_http(arguments)),
        "git_operation" => Some(execute_git(arguments)),
        "ssh_operation" => Some(execute_ssh(arguments)),
        _ => None,
    }
}

fn execute_http(arguments: &Value) -> Result<Value, String> {
    let request: HttpRequest =
        serde_json::from_value(arguments.clone()).map_err(|error| error.to_string())?;
    let planned = plan_http(&request)?;
    Ok(json!({
        "program": planned.program,
        "args": planned.args,
        "body": request.body,
    }))
}

fn execute_git(arguments: &Value) -> Result<Value, String> {
    let request: GitOperation =
        serde_json::from_value(arguments.clone()).map_err(|error| error.to_string())?;
    let planned = plan_git(&request)?;
    Ok(json!({ "program": planned.program, "args": planned.args }))
}

fn execute_ssh(arguments: &Value) -> Result<Value, String> {
    let request: SshOperation =
        serde_json::from_value(arguments.clone()).map_err(|error| error.to_string())?;
    run_ssh(&request)
}

fn run_ssh_with_args(
    args: &[String],
    timeout: std::time::Duration,
) -> Result<(std::process::ExitStatus, String, String), String> {
    let mut command = std::process::Command::new("/usr/bin/ssh");
    command
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|error| format!("ssh failed to start: {error}"))?;
    let started = std::time::Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() > timeout => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("ssh timed out before the host answered".into());
            }
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(50)),
            Err(error) => return Err(format!("ssh failed while waiting: {error}")),
        }
    };
    let mut stdout = String::new();
    let mut stderr = String::new();
    if let Some(mut output) = child.stdout.take() {
        let _ = std::io::Read::read_to_string(&mut output, &mut stdout);
    }
    if let Some(mut output) = child.stderr.take() {
        let _ = std::io::Read::read_to_string(&mut output, &mut stderr);
    }
    let limit = 64 * 1024;
    if stdout.len() > limit {
        stdout.truncate(limit);
    }
    if stderr.len() > limit {
        stderr.truncate(limit);
    }
    Ok((status, stdout, stderr))
}

pub fn run_ssh(request: &SshOperation) -> Result<Value, String> {
    let commands = ssh_commands(request)?;
    let timeout = std::time::Duration::from_secs(20 + 10 * commands.len().saturating_sub(1) as u64)
        .min(std::time::Duration::from_secs(120));
    let multiplexed = ssh_client_args(request, true)?;
    let used_multiplex = multiplexed.iter().any(|arg| arg == "ControlMaster=auto");
    let (status, stdout, stderr) = match run_ssh_with_args(&multiplexed, timeout) {
        Ok(result) if used_multiplex && ssh_mux_failed(result.0.code(), &result.1, &result.2) => {
            run_ssh_with_args(&ssh_client_args(request, false)?, timeout)?
        }
        Ok(result) => result,
        Err(error) => return Err(error),
    };
    Ok(json!({
        "program": "/usr/bin/ssh",
        "status": status.code(),
        "stdout": stdout,
        "stderr": stderr,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_operations_pin_argv_and_reject_host_credentials() {
        let http = plan_http(&HttpRequest {
            method: "GET".into(),
            path: "/once".into(),
            body: String::new(),
            headers: vec![],
            destination: "local-http".into(),
        })
        .unwrap();
        assert_eq!(http.args[0], "GET");
        assert!(plan_http(&HttpRequest {
            method: "GET".into(),
            path: "/once".into(),
            body: String::new(),
            headers: vec![HttpHeader {
                name: "Authorization".into(),
                value: "secret".into(),
            }],
            destination: "local-http".into(),
        })
        .is_err());
        let schema = serde_json::to_value(schemars::schema_for!(HttpRequest)).unwrap();
        let items = &schema["properties"]["headers"]["items"];
        let items = items
            .get("$ref")
            .and_then(serde_json::Value::as_str)
            .and_then(|reference| reference.strip_prefix("#/"))
            .and_then(|pointer| schema.pointer(&format!("/{pointer}")))
            .unwrap_or(items);
        assert_eq!(items["type"], "object");
        assert_eq!(items["properties"]["name"]["type"], "string");
        assert_eq!(items["properties"]["value"]["type"], "string");
        assert!(!items.get("items").is_some_and(serde_json::Value::is_array));
        let git = plan_git(&GitOperation {
            repository: "/work".into(),
            remote: "origin".into(),
            operation: "fetch".into(),
            git_ref: "main".into(),
            path: ".".into(),
        })
        .unwrap();
        assert!(git.args.iter().any(|arg| arg == "credential.helper="));
        assert!(git.args.iter().any(|arg| arg == "core.hooksPath=/dev/null"));
        let ssh = plan_ssh(&SshOperation {
            user: "runner".into(),
            host: "example.test".into(),
            port: 22,
            command: "true".into(),
            commands: Vec::new(),
            stop_on_error: true,
            destination: "local-ssh".into(),
        })
        .unwrap();
        assert!(ssh.args.iter().any(|arg| arg == "ForwardAgent=no"));
        assert!(ssh.args.iter().any(|arg| arg == "/dev/null"));
        let refused = run_ssh(&SshOperation {
            user: "nobody".into(),
            host: "127.0.0.1".into(),
            port: 1,
            command: "true".into(),
            commands: Vec::new(),
            stop_on_error: true,
            destination: "local-ssh".into(),
        })
        .unwrap();
        assert!(refused.get("stdout").is_some());
        assert!(refused.get("stderr").is_some());
        assert_ne!(refused["status"], 0);
    }

    #[test]
    fn ssh_operation_keeps_single_command_backward_compatible() {
        let request: SshOperation = serde_json::from_value(json!({
            "user": "runner",
            "host": "example.test",
            "port": 22,
            "command": "true",
            "destination": "local-ssh"
        }))
        .unwrap();
        let planned = plan_ssh(&request).unwrap();
        assert_eq!(planned.program, PathBuf::from("/usr/bin/ssh"));
        assert_eq!(planned.args.last().map(String::as_str), Some("true"));
        assert!(planned.args.iter().any(|arg| arg == "ForwardAgent=no"));
        assert!(planned.args.iter().any(|arg| arg == "BatchMode=yes"));
    }

    #[test]
    fn ssh_operation_batches_commands_into_one_remote_argument() {
        let request: SshOperation = serde_json::from_value(json!({
            "user": "runner",
            "host": "example.test",
            "port": 22,
            "command": "",
            "commands": ["echo one", "cat /tmp/shot.py", "ls -la /tmp"],
            "destination": "local-ssh"
        }))
        .unwrap();
        let planned = plan_ssh(&request).unwrap();
        let remote = planned.args.last().expect("remote command");
        assert!(remote.contains("echo one"), "{remote}");
        assert!(remote.contains("cat /tmp/shot.py"), "{remote}");
        assert!(remote.contains("ls -la /tmp"), "{remote}");
        assert!(remote.contains("CA_SSH_BEGIN 1"), "{remote}");
        assert!(remote.contains("CA_SSH_BEGIN 2"), "{remote}");
        assert!(remote.contains("CA_SSH_BEGIN 3"), "{remote}");
        assert_eq!(
            planned
                .args
                .iter()
                .filter(|arg| arg.contains("example.test") || *arg == "runner@example.test")
                .count(),
            1
        );
    }

    #[test]
    fn ssh_operation_batch_rejects_proxycommand_in_any_command() {
        let request: SshOperation = serde_json::from_value(json!({
            "user": "runner",
            "host": "example.test",
            "port": 22,
            "command": "true",
            "commands": ["echo ok", "ProxyCommand=evil"],
            "destination": "local-ssh"
        }))
        .unwrap();
        assert!(plan_ssh(&request).is_err());
    }

    #[test]
    fn ssh_controlmaster_args_use_private_path_and_fallback_omits_them() {
        let request = SshOperation {
            user: "runner".into(),
            host: "example.test".into(),
            port: 22,
            command: "true".into(),
            commands: Vec::new(),
            stop_on_error: true,
            destination: "local-ssh".into(),
        };
        let multiplexed = ssh_client_args(&request, true).unwrap();
        assert!(multiplexed.iter().any(|arg| arg == "ControlMaster=auto"));
        assert!(multiplexed.iter().any(|arg| arg == "ControlPersist=60"));
        let control_path = multiplexed
            .iter()
            .find(|arg| arg.starts_with("ControlPath="))
            .expect("ControlPath");
        assert!(control_path.contains("ca-ssh-"), "{control_path}");
        assert!(control_path.contains("%C"), "{control_path}");
        let directory = ssh_control_directory().expect("private control directory");
        let metadata = std::fs::metadata(&directory).unwrap();
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        assert_eq!(metadata.uid(), unsafe { libc::geteuid() });
        assert_eq!(metadata.permissions().mode() & 0o077, 0);
        let fallback = ssh_client_args(&request, false).unwrap();
        assert!(!fallback.iter().any(|arg| arg.starts_with("ControlMaster=")));
        assert!(!fallback.iter().any(|arg| arg.starts_with("ControlPath=")));
        assert!(fallback.iter().any(|arg| arg == "BatchMode=yes"));
        assert_eq!(fallback.last().map(String::as_str), Some("true"));
    }

    #[test]
    fn one_effect_is_not_repeated() {
        let mut seen = None;
        let mut hits = 0;
        let first = perform_once(&mut seen, || {
            hits += 1;
            Ok(json!({"ok": true}))
        })
        .unwrap();
        let second = perform_once(&mut seen, || {
            hits += 1;
            Ok(json!({"ok": false}))
        })
        .unwrap();
        assert_eq!(first, second);
        assert_eq!(hits, 1);
    }
}
