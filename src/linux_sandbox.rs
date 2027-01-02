use std::collections::HashSet;
use std::os::unix::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;

use nono::sandbox::SeccompNetFallback;
use nono::{
    AccessMode, CapabilitySet, FsCapability, NetworkMode, ProcessInfoMode, Sandbox, SeccompOpts,
    SignalMode,
};
use serde::{Deserialize, Serialize};

use crate::sandbox::{PreparedProcess, SandboxError, SandboxPolicy};

pub const CONFINE_FLAG: &str = "--internal-linux-confine";
const MAX_REQUEST_BYTES: usize = 64 * 1024;

pub fn claims_confine_launch(args: impl IntoIterator<Item = impl AsRef<std::ffi::OsStr>>) -> bool {
    args.into_iter()
        .nth(1)
        .is_some_and(|arg| arg.as_ref() == CONFINE_FLAG)
}

pub fn confinement_available() -> bool {
    static READY: OnceLock<bool> = OnceLock::new();
    *READY.get_or_init(|| {
        Sandbox::is_supported()
            && matches!(
                nono::sandbox::probe_seccomp_block_network_support(),
                Ok(true)
            )
    })
}

pub fn run_confine_wrapper() -> i32 {
    let args: Vec<std::ffi::OsString> = std::env::args_os().collect();
    if args.len() < 5 || args[1] != CONFINE_FLAG || args[3] != "--" {
        eprintln!("linux confinement refused: wrapper arguments are incomplete");
        return 2;
    }
    let Some(json) = args[2].to_str() else {
        eprintln!("linux confinement refused: request is not utf-8");
        return 2;
    };
    if json.len() > MAX_REQUEST_BYTES {
        eprintln!("linux confinement refused: request exceeds its bound");
        return 2;
    }
    let request: ConfinementRequest = match serde_json::from_str(json) {
        Ok(request) => request,
        Err(_) => {
            eprintln!("linux confinement refused: request is invalid");
            return 2;
        }
    };
    if let Err(error) = apply_request(&request) {
        eprintln!("linux confinement refused: {error}");
        return 2;
    }
    unsafe {
        let _ = libc::close_range(3, u32::MAX, 0);
    }
    let error = std::process::Command::new(&args[4]).args(&args[5..]).exec();
    eprintln!("linux confinement refused: {error}");
    2
}

pub(crate) fn prepare(
    program: &Path,
    arguments: &[String],
    policy: &SandboxPolicy,
    denied_paths: &[PathBuf],
    protected_paths: &[PathBuf],
) -> Result<PreparedProcess, SandboxError> {
    if !confinement_available() {
        return Err(SandboxError::Unavailable);
    }
    let request = ConfinementRequest::from_policy(policy, denied_paths, protected_paths);
    let caps = capability_set(&request)?;
    let program_path = program
        .canonicalize()
        .unwrap_or_else(|_| program.to_path_buf());
    if !grants_any(&caps, &program_path) {
        return Err(SandboxError::ExecutableOutsidePolicy(
            program_path.display().to_string(),
        ));
    }
    let json = serde_json::to_string(&request)
        .map_err(|error| SandboxError::LinuxPolicy(error.to_string()))?;
    if json.len() > MAX_REQUEST_BYTES {
        return Err(SandboxError::LinuxPolicy(
            "confinement request exceeds its bound".into(),
        ));
    }
    let mut prepared_arguments = vec![
        CONFINE_FLAG.into(),
        json,
        "--".into(),
        program.to_string_lossy().into_owned(),
    ];
    prepared_arguments.extend(arguments.iter().cloned());
    Ok(PreparedProcess {
        program: wrapper_executable()?,
        arguments: prepared_arguments,
    })
}

fn wrapper_executable() -> Result<PathBuf, SandboxError> {
    #[cfg(not(test))]
    {
        std::env::current_exe().map_err(|error| SandboxError::LinuxPolicy(error.to_string()))
    }
    #[cfg(test)]
    {
        if let Ok(path) = std::env::var("CA_LINUX_CONFINE_BIN") {
            let path = PathBuf::from(path);
            if path.is_file() {
                return Ok(path);
            }
        }
        crate::test_ca_bin::ensure_ca_bin().map_err(SandboxError::LinuxPolicy)
    }
}

fn apply_request(request: &ConfinementRequest) -> Result<(), SandboxError> {
    let caps = capability_set(request)?;
    let fallback = Sandbox::apply_seccomp(&caps, SeccompOpts::network_baseline())
        .map_err(|error| SandboxError::LinuxPolicy(error.to_string()))?;
    if matches!(fallback, SeccompNetFallback::ProxyOnly { .. }) {
        return Err(SandboxError::NetworkUnmediated);
    }
    if !request.network_allowed && !network_socket_is_blocked() {
        return Err(SandboxError::NetworkUnmediated);
    }
    Ok(())
}

fn network_socket_is_blocked() -> bool {
    let fd = unsafe { libc::socket(libc::AF_INET, libc::SOCK_STREAM, 0) };
    if fd < 0 {
        return std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM);
    }
    unsafe { libc::close(fd) };
    false
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ConfinementRequest {
    roots: Vec<PathBuf>,
    read_only_roots: Vec<PathBuf>,
    temporary_directory: PathBuf,
    network_allowed: bool,
    host_credentials: bool,
    #[serde(default)]
    host_credentials_writable: bool,
    proxy_port: Option<u16>,
    hide_other_processes: bool,
    denied_paths: Vec<PathBuf>,
    protected_paths: Vec<PathBuf>,
}

impl ConfinementRequest {
    fn from_policy(
        policy: &SandboxPolicy,
        denied_paths: &[PathBuf],
        protected_paths: &[PathBuf],
    ) -> Self {
        Self {
            roots: policy.roots.clone(),
            read_only_roots: policy.read_only_roots.clone(),
            temporary_directory: policy.temporary_directory.clone(),
            network_allowed: policy.network_allowed,
            host_credentials: policy.host_credentials,
            host_credentials_writable: policy.host_credentials_writable,
            proxy_port: policy.proxy_port,
            hide_other_processes: policy.hide_other_processes,
            denied_paths: denied_paths.to_vec(),
            protected_paths: protected_paths.to_vec(),
        }
    }
}

fn capability_set(request: &ConfinementRequest) -> Result<CapabilitySet, SandboxError> {
    if request.proxy_port.is_some() {
        return Err(SandboxError::NetworkUnmediated);
    }
    let mut caps = CapabilitySet::new();
    let mut seen = HashSet::new();
    for path in request
        .roots
        .iter()
        .chain(std::iter::once(&request.temporary_directory))
    {
        grant(&mut caps, &mut seen, path, AccessMode::ReadWrite)?;
    }
    for path in &request.read_only_roots {
        grant(&mut caps, &mut seen, path, AccessMode::Read)?;
    }
    for path in system_reads() {
        grant_existing(&mut caps, &mut seen, Path::new(path), AccessMode::Read)?;
    }
    grant_existing(
        &mut caps,
        &mut seen,
        Path::new("/dev/null"),
        AccessMode::ReadWrite,
    )?;
    if request.network_allowed && request.host_credentials {
        grant_credential_paths(&mut caps, &mut seen, request.host_credentials_writable)?;
    }
    for path in &request.denied_paths {
        let path = concrete_path(path)?;
        if grants_any(&caps, &path) {
            return Err(SandboxError::UnenforceablePath(path.display().to_string()));
        }
    }
    for path in &request.protected_paths {
        let path = concrete_path(path)?;
        if grants_access(&caps, &path, AccessMode::Write) {
            return Err(SandboxError::UnenforceablePath(path.display().to_string()));
        }
    }
    let network = if request.network_allowed {
        NetworkMode::AllowAll
    } else {
        NetworkMode::Blocked
    };
    let mut caps = caps.set_network_mode(network);
    if request.hide_other_processes {
        caps = caps
            .set_signal_mode(SignalMode::Isolated)
            .set_process_info_mode(ProcessInfoMode::Isolated);
    } else {
        caps = caps
            .set_signal_mode(SignalMode::AllowAll)
            .set_process_info_mode(ProcessInfoMode::AllowAll);
    }
    Ok(caps)
}

fn system_reads() -> &'static [&'static str] {
    &[
        "/usr", "/bin", "/sbin", "/lib", "/lib64", "/etc", "/dev", "/proc",
    ]
}

fn grant_credential_paths(
    caps: &mut CapabilitySet,
    seen: &mut HashSet<PathBuf>,
    writable: bool,
) -> Result<(), SandboxError> {
    let Some(home) = std::env::var_os("HOME") else {
        return Ok(());
    };
    let home = PathBuf::from(home);
    let mode = if writable {
        AccessMode::ReadWrite
    } else {
        AccessMode::Read
    };
    for relative in [".ssh", ".config/gh", ".config/git"] {
        grant_existing(caps, seen, &home.join(relative), mode)?;
    }
    for relative in [".gitconfig", ".git-credentials"] {
        grant_existing(caps, seen, &home.join(relative), mode)?;
    }
    Ok(())
}

fn grant_existing(
    caps: &mut CapabilitySet,
    seen: &mut HashSet<PathBuf>,
    path: &Path,
    mode: AccessMode,
) -> Result<(), SandboxError> {
    if path.exists() {
        grant(caps, seen, path, mode)?;
    }
    Ok(())
}

fn grant(
    caps: &mut CapabilitySet,
    seen: &mut HashSet<PathBuf>,
    path: &Path,
    mode: AccessMode,
) -> Result<(), SandboxError> {
    reject_odd_path(path)?;
    if !path.exists() {
        return Err(SandboxError::LinuxPolicy(format!(
            "{} does not exist",
            path.display()
        )));
    }
    let resolved = path
        .canonicalize()
        .map_err(|error| SandboxError::LinuxPolicy(error.to_string()))?;
    if !seen.insert(resolved.clone()) {
        return Ok(());
    }
    let metadata = resolved
        .metadata()
        .map_err(|error| SandboxError::LinuxPolicy(error.to_string()))?;
    if metadata.is_dir() {
        let capability = FsCapability::new_dir(&resolved, mode)
            .map_err(|error| SandboxError::LinuxPolicy(error.to_string()))?;
        caps.add_fs(capability);
    } else {
        caps.allow_file_mut(&resolved, mode)
            .map_err(|error| SandboxError::LinuxPolicy(error.to_string()))?;
    }
    Ok(())
}

fn concrete_path(path: &Path) -> Result<PathBuf, SandboxError> {
    reject_odd_path(path)?;
    if !path.is_absolute()
        || path
            .components()
            .any(|part| matches!(part, Component::ParentDir))
    {
        return Err(SandboxError::InvalidPath(path.display().to_string()));
    }
    if path.exists() {
        path.canonicalize()
            .map_err(|error| SandboxError::LinuxPolicy(error.to_string()))
    } else {
        Ok(path.to_path_buf())
    }
}

fn reject_odd_path(path: &Path) -> Result<(), SandboxError> {
    let value = path.to_string_lossy();
    if value.contains(['\n', '\r', '\0']) {
        return Err(SandboxError::InvalidPath(value.into_owned()));
    }
    Ok(())
}

fn grants_any(caps: &CapabilitySet, path: &Path) -> bool {
    caps.fs_capabilities().iter().any(|cap| covers(cap, path))
}

fn grants_access(caps: &CapabilitySet, path: &Path, mode: AccessMode) -> bool {
    caps.fs_capabilities()
        .iter()
        .any(|cap| covers(cap, path) && cap.access.contains(mode))
}

fn covers(cap: &FsCapability, path: &Path) -> bool {
    if cap.is_file {
        cap.resolved == path
    } else {
        path.starts_with(&cap.resolved)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sandbox::{SandboxBackend, SandboxMode};

    fn policy(root: &Path, network_allowed: bool, proxy_port: Option<u16>) -> SandboxPolicy {
        SandboxPolicy {
            roots: vec![root.to_path_buf()],
            read_only_roots: Vec::new(),
            temporary_directory: root.to_path_buf(),
            network_allowed,
            host_credentials: false,
            host_credentials_writable: false,
            proxy_port,
            hide_other_processes: true,
        }
    }

    #[test]
    fn proxy_destination_and_covered_path_denial_fail_closed() {
        let root = tempfile::tempdir().unwrap();
        let backend = SandboxBackend::new(SandboxMode::Required);
        let proxied = policy(root.path(), true, Some(9));
        assert_eq!(
            backend.prepare_shell("true", &proxied).unwrap_err(),
            SandboxError::NetworkUnmediated
        );
        let closed = policy(root.path(), false, None);
        let private = root.path().join("private");
        std::fs::create_dir(&private).unwrap();
        let error = backend
            .prepare_process_with_denied_paths(
                Path::new("/bin/sh"),
                &["-c".into(), "true".into()],
                &closed,
                &[private],
            )
            .unwrap_err();
        assert!(
            matches!(error, SandboxError::UnenforceablePath(_)),
            "{error}"
        );
    }

    #[test]
    fn linux_confinement_denies_sibling_io_and_blocks_tcp_and_udp() {
        assert!(
            confinement_available(),
            "this host cannot fail-close linux confinement"
        );
        let root = tempfile::tempdir().unwrap();
        let work = root.path().join("work");
        let outside = root.path().join("outside");
        std::fs::create_dir(&work).unwrap();
        std::fs::create_dir(&outside).unwrap();
        let visible = work.join("visible.txt");
        let hidden = outside.join("hidden.txt");
        std::fs::write(&visible, "visible").unwrap();
        std::fs::write(&hidden, "hidden-secret").unwrap();
        let result = work.join("result.txt");
        let script = "import pathlib,socket,sys\n\
             work, outside, result = sys.argv[1:]\n\
             def probe(action):\n\
             \ttry:\n\
             \t\taction()\n\
             \t\treturn 'ok'\n\
             \texcept OSError:\n\
             \t\treturn 'err'\n\
             lines = [\n\
             \t'read=' + probe(lambda: pathlib.Path(work, 'visible.txt').read_text()),\n\
             \t'denied=' + probe(lambda: pathlib.Path(outside, 'hidden.txt').read_text()),\n\
             \t'write_ok=' + probe(lambda: pathlib.Path(work, 'wrote.txt').write_text('x')),\n\
             \t'write_denied=' + probe(lambda: pathlib.Path(outside, 'nope.txt').write_text('x')),\n\
             \t'tcp=' + probe(lambda: socket.socket(socket.AF_INET, socket.SOCK_STREAM)),\n\
             \t'udp=' + probe(lambda: socket.socket(socket.AF_INET, socket.SOCK_DGRAM)),\n\
             ]\n\
             pathlib.Path(result).write_text('\\n'.join(lines) + '\\n')\n";
        let args = vec![
            "-c".to_string(),
            script.to_string(),
            work.display().to_string(),
            outside.display().to_string(),
            result.display().to_string(),
        ];
        let open = std::process::Command::new("/usr/bin/python3")
            .args(&args)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", &work)
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .output()
            .unwrap();
        assert!(
            open.status.success(),
            "unsandboxed probe failed: {}",
            String::from_utf8_lossy(&open.stderr)
        );
        let open_body = std::fs::read_to_string(&result).unwrap();
        assert!(open_body.contains("denied=ok"), "{open_body}");
        assert!(open_body.contains("tcp=ok"), "{open_body}");
        assert!(open_body.contains("udp=ok"), "{open_body}");
        std::fs::remove_file(&result).unwrap();
        let _ = std::fs::remove_file(work.join("wrote.txt"));
        let _ = std::fs::remove_file(outside.join("nope.txt"));
        let prepared = SandboxBackend::new(SandboxMode::Required)
            .prepare_process(
                Path::new("/usr/bin/python3"),
                &args,
                &policy(&work, false, None),
            )
            .unwrap();
        assert_eq!(prepared.arguments[0], CONFINE_FLAG);
        let body: serde_json::Value = serde_json::from_str(&prepared.arguments[1]).unwrap();
        assert_eq!(body["network_allowed"], false);
        assert!(body["proxy_port"].is_null());
        let confined = std::process::Command::new(&prepared.program)
            .args(&prepared.arguments)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", &work)
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .output()
            .unwrap();
        let report = std::fs::read_to_string(&result).unwrap_or_default();
        assert!(
            confined.status.success(),
            "confined probe failed: {} {}",
            String::from_utf8_lossy(&confined.stderr),
            report
        );
        assert!(report.contains("read=ok"), "{report}");
        assert!(report.contains("denied=err"), "{report}");
        assert!(report.contains("write_ok=ok"), "{report}");
        assert!(report.contains("write_denied=err"), "{report}");
        assert!(report.contains("tcp=err"), "{report}");
        assert!(report.contains("udp=err"), "{report}");
        assert_eq!(std::fs::read_to_string(&hidden).unwrap(), "hidden-secret");
        assert!(!outside.join("nope.txt").exists());
    }

    fn credential_home() -> tempfile::TempDir {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir(home.path().join(".ssh")).unwrap();
        std::fs::write(home.path().join(".ssh/config"), "Host example\n").unwrap();
        std::fs::write(home.path().join(".git-credentials"), "https://example\n").unwrap();
        home
    }

    fn credential_probe_script() -> &'static str {
        "import pathlib,sys\n\
         home, result = sys.argv[1:]\n\
         ssh = pathlib.Path(home, '.ssh', 'config')\n\
         creds = pathlib.Path(home, '.git-credentials')\n\
         def probe(action):\n\
         \ttry:\n\
         \t\taction()\n\
         \t\treturn 'ok'\n\
         \texcept OSError:\n\
         \t\treturn 'err'\n\
         lines = [\n\
         \t'ssh_read=' + probe(lambda: ssh.read_text()),\n\
         \t'creds_read=' + probe(lambda: creds.read_text()),\n\
         \t'ssh_write=' + probe(lambda: ssh.write_text(ssh.read_text() + 'x')),\n\
         \t'creds_write=' + probe(lambda: creds.write_text(creds.read_text() + 'x')),\n\
         ]\n\
         pathlib.Path(result).write_text('\\n'.join(lines) + '\\n')\n"
    }

    fn run_credential_probe(work: &Path, home: &Path, writable: bool) -> String {
        let result = work.join("credentials.txt");
        let args = vec![
            "-c".to_string(),
            credential_probe_script().to_string(),
            home.display().to_string(),
            result.display().to_string(),
        ];
        let policy = SandboxPolicy {
            roots: vec![work.to_path_buf()],
            read_only_roots: Vec::new(),
            temporary_directory: work.to_path_buf(),
            network_allowed: true,
            host_credentials: true,
            host_credentials_writable: writable,
            proxy_port: None,
            hide_other_processes: true,
        };
        let prepared = SandboxBackend::new(SandboxMode::Required)
            .prepare_process(Path::new("/usr/bin/python3"), &args, &policy)
            .unwrap();
        let confined = std::process::Command::new(&prepared.program)
            .args(&prepared.arguments)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", home)
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .output()
            .unwrap();
        let report = std::fs::read_to_string(&result).unwrap_or_default();
        assert!(
            confined.status.success(),
            "credential probe failed: {} {report}",
            String::from_utf8_lossy(&confined.stderr)
        );
        report
    }

    #[test]
    fn linux_read_only_host_credentials_allow_reads_and_deny_writes() {
        assert!(
            confinement_available(),
            "this host cannot fail-close linux confinement"
        );
        let work = tempfile::tempdir().unwrap();
        let home = credential_home();
        let report = run_credential_probe(work.path(), home.path(), false);
        assert!(report.contains("ssh_read=ok"), "{report}");
        assert!(report.contains("creds_read=ok"), "{report}");
        assert!(report.contains("ssh_write=err"), "{report}");
        assert!(report.contains("creds_write=err"), "{report}");
        assert_eq!(
            std::fs::read_to_string(home.path().join(".ssh/config")).unwrap(),
            "Host example\n"
        );
        assert_eq!(
            std::fs::read_to_string(home.path().join(".git-credentials")).unwrap(),
            "https://example\n"
        );
    }

    #[test]
    fn linux_writable_host_credentials_keep_ordinary_command_writes() {
        assert!(
            confinement_available(),
            "this host cannot fail-close linux confinement"
        );
        let work = tempfile::tempdir().unwrap();
        let home = credential_home();
        let report = run_credential_probe(work.path(), home.path(), true);
        assert!(report.contains("ssh_read=ok"), "{report}");
        assert!(report.contains("creds_read=ok"), "{report}");
        assert!(report.contains("ssh_write=ok"), "{report}");
        assert!(report.contains("creds_write=ok"), "{report}");
    }
}
