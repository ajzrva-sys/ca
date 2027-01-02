use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex as StdMutex};
use std::time::{Duration, Instant};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{broadcast, Mutex, Notify};
use uuid::Uuid;

const DEFAULT_BUFFER_BYTES: usize = 64 * 1024;
/// How many finished jobs stay readable after they stop being live. Past this
/// the oldest retired records are dropped, so a long session cannot grow the
/// registry without bound.
const FINISHED_RETAINED: usize = 64;
/// Upper bound on waiting for pipe readers after a child exits. A reader that
/// outlives this window must not pin the terminal transition forever.
const READER_DRAIN_TIMEOUT: Duration = Duration::from_secs(5);
pub const QUIET_OUTPUT_THRESHOLD: Duration = Duration::from_secs(10);

pub(crate) trait JobClock: Send + Sync {
    fn now(&self) -> Instant;
}

struct SystemJobClock;

impl JobClock for SystemJobClock {
    fn now(&self) -> Instant {
        Instant::now()
    }
}

#[derive(Clone)]
struct SharedJobClock(Arc<dyn JobClock>);

impl fmt::Debug for SharedJobClock {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("JobClock")
    }
}

impl SharedJobClock {
    fn system() -> Self {
        Self(Arc::new(SystemJobClock))
    }

    fn now(&self) -> Instant {
        self.0.now()
    }
}

tokio::task_local! {
    /// Supplied by ca's validated automation coordinator, outside tool grants.
    pub(crate) static AUTOMATION_PRIVATE_PATHS: Vec<std::path::PathBuf>;
}
pub(crate) fn automation_private_paths() -> Vec<std::path::PathBuf> {
    let mut paths = AUTOMATION_PRIVATE_PATHS
        .try_with(Clone::clone)
        .unwrap_or_default();
    if let Some(store) = ca_automation::runtime::current_run_store() {
        paths.push(store.context().state_root.clone());
        paths.push(store.context().lease_root.clone());
    }
    if let Some(binding) = crate::privacy::tasks::remote_binding() {
        paths.push(binding.directory().to_path_buf());
    }
    if let Some(context) = crate::privacy::current().filter(|c| c.enabled()) {
        paths.push(context.private_metadata_root());
    }
    paths.sort();
    paths.dedup();
    paths
}
const EXPERIMENT_PATH: &str = "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin";

#[derive(Debug, Clone, Default)]
enum JobEnvironmentPolicy {
    #[default]
    Inherit,
    #[cfg(test)]
    ExperimentClean {
        home: std::path::PathBuf,
        cargo_home: std::path::PathBuf,
        cargo_target_dir: std::path::PathBuf,
    },
    /// Applied after ordinary environment preparation. The child receives a
    /// fresh allowlist and cannot restore ambient credentials through overlays.
    AdmittedChild {
        read_scopes: Vec<std::path::PathBuf>,
        write_scopes: Vec<std::path::PathBuf>,
        toolchain_reads: Vec<std::path::PathBuf>,
    },
}

/// Process policy for one spawned tool command. Ordinary jobs inherit their
/// existing behavior; experiment jobs use a closed, non-secret environment
/// and a sandbox profile that denies process inspection.
#[derive(Clone, Default)]
pub struct JobExecutionPolicy {
    environment: JobEnvironmentPolicy,
    hide_other_processes: bool,
    authorized_command: Option<String>,
    effective_network_allowed: bool,
    output_bytes: Option<usize>,
    proxy_port: Option<u16>,
}

impl fmt::Debug for JobExecutionPolicy {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("JobExecutionPolicy")
            .field(
                "environment",
                &match &self.environment {
                    JobEnvironmentPolicy::Inherit => "inherit",
                    #[cfg(test)]
                    JobEnvironmentPolicy::ExperimentClean { .. } => "experiment_clean",
                    JobEnvironmentPolicy::AdmittedChild { .. } => "admitted_child",
                },
            )
            .field("hide_other_processes", &self.hide_other_processes)
            .field(
                "authorized_command",
                &self.authorized_command.as_ref().map(|_| "[REDACTED]"),
            )
            .field("effective_network_allowed", &self.effective_network_allowed)
            .finish()
    }
}

impl JobExecutionPolicy {
    #[cfg(test)]
    pub fn experiment_clean(
        home: std::path::PathBuf,
        cargo_home: std::path::PathBuf,
        cargo_target_dir: std::path::PathBuf,
    ) -> Result<Self, String> {
        for path in [&home, &cargo_home, &cargo_target_dir] {
            if !path.is_absolute() || path.as_os_str().is_empty() {
                return Err("experiment command directories must be absolute".into());
            }
        }
        Ok(Self {
            environment: JobEnvironmentPolicy::ExperimentClean {
                home,
                cargo_home,
                cargo_target_dir,
            },
            hide_other_processes: true,
            authorized_command: None,
            effective_network_allowed: false,
            output_bytes: None,
            proxy_port: None,
        })
    }

    pub fn for_authorized_command(&self, command: &str, network_allowed: bool) -> Self {
        let mut policy = self.clone();
        if matches!(
            policy.environment,
            JobEnvironmentPolicy::Inherit | JobEnvironmentPolicy::AdmittedChild { .. }
        ) {
            policy.authorized_command = Some(command.to_string());
            policy.effective_network_allowed = network_allowed
                && !matches!(
                    policy.environment,
                    JobEnvironmentPolicy::AdmittedChild { .. }
                );
        }
        policy
    }

    pub fn admitted_child(
        read_scopes: Vec<std::path::PathBuf>,
        write_scopes: Vec<std::path::PathBuf>,
        toolchain_reads: Vec<std::path::PathBuf>,
    ) -> Self {
        Self {
            environment: JobEnvironmentPolicy::AdmittedChild {
                read_scopes,
                write_scopes,
                toolchain_reads,
            },
            hide_other_processes: true,
            authorized_command: None,
            effective_network_allowed: false,
            output_bytes: None,
            proxy_port: None,
        }
    }

    #[allow(dead_code)]
    pub fn with_proxy_port(mut self, port: u16) -> Self {
        self.proxy_port = Some(port);
        self
    }

    pub fn proxy_port(&self) -> Option<u16> {
        self.proxy_port
    }

    /// Admitted children do not receive the host Keychain, SSH agent, or VCS
    /// credential paths. Ordinary inherited jobs still do.
    pub fn grants_host_credentials(&self) -> bool {
        !matches!(self.environment, JobEnvironmentPolicy::AdmittedChild { .. })
    }

    pub fn with_output_limit(mut self, bytes: usize) -> Self {
        self.output_bytes = Some(bytes);
        self
    }

    pub fn retained_output_limit(&self) -> Option<usize> {
        self.output_bytes
    }

    fn apply(&self, process: &mut Command, temporary_directory: &std::path::Path) {
        match &self.environment {
            JobEnvironmentPolicy::Inherit => {
                let module_cache = temporary_directory.join("clang-module-cache");
                let _ = std::fs::create_dir_all(&module_cache);
                process
                    .env("TMPDIR", temporary_directory)
                    .env("TMP", temporary_directory)
                    .env("TEMP", temporary_directory)
                    // swiftc writes its standard-library module here. The
                    // default ~/.cache/clang/ModuleCache is not writable in
                    // the sandbox, which fails the compile with
                    // "unable to load standard library".
                    .env("CLANG_MODULE_CACHE_PATH", module_cache);
                if self
                    .authorized_command
                    .as_deref()
                    .is_some_and(|command| command_has_literal_program(command, "cargo"))
                    && !self.effective_network_allowed
                {
                    process.env("CARGO_NET_OFFLINE", "true");
                }
            }
            #[cfg(test)]
            JobEnvironmentPolicy::ExperimentClean {
                home,
                cargo_home,
                cargo_target_dir,
            } => {
                process
                    .env_clear()
                    .env("PATH", EXPERIMENT_PATH)
                    .env("HOME", home)
                    .env("CARGO_HOME", cargo_home)
                    .env("CARGO_TARGET_DIR", cargo_target_dir)
                    .env("CARGO_NET_OFFLINE", "true")
                    // Cargo otherwise queries host parallelism before it can
                    // honor the experiment's sandboxed build policy. A fixed
                    // single-worker build is deterministic and avoids
                    // granting that host-inspection surface.
                    .env("CARGO_BUILD_JOBS", "1")
                    .env("RUST_TEST_THREADS", "1")
                    .env("GIT_CONFIG_NOSYSTEM", "1")
                    .env("GIT_CONFIG_GLOBAL", "/dev/null")
                    .env("LC_ALL", "C")
                    .env("LANG", "C")
                    .env("TZ", "UTC")
                    .env("TMPDIR", temporary_directory);
            }
            JobEnvironmentPolicy::AdmittedChild { .. } => {
                self.install_admitted_environment(process, temporary_directory);
            }
        }
    }

    fn install_admitted_environment(
        &self,
        process: &mut Command,
        temporary_directory: &std::path::Path,
    ) {
        let home = temporary_directory.join("home");
        let build = temporary_directory.join("build");
        let _ = std::fs::create_dir_all(&home);
        let _ = std::fs::create_dir_all(&build);
        process
            .env_clear()
            .env("PATH", EXPERIMENT_PATH)
            .env("HOME", &home)
            .env("TMPDIR", temporary_directory)
            .env("TMP", temporary_directory)
            .env("TEMP", temporary_directory)
            .env("CARGO_TARGET_DIR", &build)
            .env("CARGO_NET_OFFLINE", "true")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("LC_ALL", "C")
            .env("LANG", "C")
            .env("TZ", "UTC");
    }

    /// Re-apply the admitted environment after ordinary overlays. Overlays must
    /// not restore HOME, SSH sockets, proxy bypasses, loader variables, or
    /// compiler wrappers.
    pub fn seal_after_overlay(&self, process: &mut Command, temporary_directory: &std::path::Path) {
        if matches!(self.environment, JobEnvironmentPolicy::AdmittedChild { .. }) {
            self.install_admitted_environment(process, temporary_directory);
        }
    }

    fn extend_sandbox_roots(
        &self,
        _writable: &mut Vec<std::path::PathBuf>,
        _read_only: &mut Vec<std::path::PathBuf>,
    ) {
        if matches!(self.environment, JobEnvironmentPolicy::Inherit) {
            _writable.push(std::path::PathBuf::from("/tmp"));
            #[cfg(not(target_os = "freebsd"))]
            _read_only.push(std::path::PathBuf::from("/"));
            // The native jail grants concrete installed runtime paths; an
            // implicit full-host-root view is unsupported. Explicit policies
            // still pass through the backend's strict validation unchanged.
            #[cfg(target_os = "freebsd")]
            _read_only.extend(ca_automation::freebsd_sandbox::system_reads());
            for path in trusted_developer_roots() {
                if !_read_only.contains(&path) {
                    _read_only.push(path);
                }
            }
            if let Some(command) = self.authorized_command.as_deref() {
                for executable in literal_absolute_programs(command) {
                    if !_read_only.contains(&executable) {
                        _read_only.push(executable);
                    }
                }
                if command_has_literal_program(command, "cargo") {
                    if let Some(registry) = cargo_registry_root() {
                        if !_read_only.contains(&registry) {
                            _read_only.push(registry);
                        }
                    }
                }
            }
        }
        if let JobEnvironmentPolicy::AdmittedChild {
            read_scopes,
            write_scopes,
            toolchain_reads,
        } = &self.environment
        {
            _writable.clear();
            _read_only.clear();
            _writable.extend(write_scopes.iter().cloned());
            for path in read_scopes.iter().chain(toolchain_reads) {
                if !_read_only.contains(path) {
                    _read_only.push(path.clone());
                }
            }
        }
        #[cfg(test)]
        if let JobEnvironmentPolicy::ExperimentClean {
            home,
            cargo_home,
            cargo_target_dir,
        } = &self.environment
        {
            for path in [home, cargo_home, cargo_target_dir] {
                if !_writable.contains(path) {
                    _writable.push(path.clone());
                }
            }
            // The compiler may be Homebrew-installed while the Darwin linker
            // resolves its SDK through the system-selected Xcode tree. These
            // are explicit read-only toolchain roots, never user data roots.
            for path in ["/opt/homebrew", "/usr/local", "/Applications/Xcode.app"] {
                let path = std::path::PathBuf::from(path);
                if path.exists() && !_read_only.contains(&path) {
                    _read_only.push(path);
                }
            }
        }
    }
}

#[cfg(test)]
pub fn trusted_executable(path: &std::path::Path) -> bool {
    let Ok(canonical) = path.canonicalize() else {
        return false;
    };
    let Ok(metadata) = std::fs::metadata(&canonical) else {
        return false;
    };
    let fixed_app_bundle = canonical.starts_with("/Applications/ChatGPT.app/Contents/Resources");
    if !metadata.is_file()
        || (!trusted_executable_metadata(&metadata)
            && !(fixed_app_bundle && immutable_foreign_executable_metadata(&metadata)))
    {
        return false;
    }
    trusted_system_roots()
        .into_iter()
        .chain(trusted_developer_roots())
        .any(|root| canonical.starts_with(root))
}

#[cfg(test)]
fn trusted_system_roots() -> Vec<std::path::PathBuf> {
    ["/System", "/usr", "/bin", "/sbin", "/Library"]
        .into_iter()
        .map(std::path::PathBuf::from)
        .collect()
}

fn trusted_developer_roots() -> Vec<std::path::PathBuf> {
    let mut roots = [
        "/opt/homebrew",
        "/usr/local",
        "/Applications/Xcode.app",
        "/Applications/ChatGPT.app/Contents/Resources",
    ]
    .into_iter()
    .map(std::path::PathBuf::from)
    .filter(|path| path.exists())
    .collect::<Vec<_>>();
    if let Some(cargo_home) = cargo_home() {
        let bin = cargo_home.join("bin");
        if bin.is_dir() {
            roots.push(bin);
        }
    }
    if let Some(rustup_home) = crate::run_environment::var_os("RUSTUP_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| user_home().map(|home| home.join(".rustup")))
        .filter(|path| path.is_dir())
    {
        let toolchains = rustup_home.join("toolchains");
        if toolchains.is_dir() {
            roots.push(toolchains);
        }
    }
    roots
}

#[cfg(all(test, unix))]
fn trusted_executable_metadata(metadata: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    let owner = metadata.uid();
    (owner == 0 || owner == unsafe { libc::geteuid() }) && metadata.mode() & 0o002 == 0
}

#[cfg(all(test, unix))]
fn immutable_foreign_executable_metadata(metadata: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    metadata.mode() & 0o022 == 0
}

#[cfg(all(test, not(unix)))]
fn trusted_executable_metadata(_metadata: &std::fs::Metadata) -> bool {
    false
}

#[cfg(all(test, not(unix)))]
fn immutable_foreign_executable_metadata(_metadata: &std::fs::Metadata) -> bool {
    false
}

fn cargo_home() -> Option<std::path::PathBuf> {
    crate::run_environment::var_os("CARGO_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| user_home().map(|home| home.join(".cargo")))
}

fn cargo_registry_root() -> Option<std::path::PathBuf> {
    cargo_home()
        .map(|home| home.join("registry"))
        .filter(|path| path.is_dir())
}

fn user_home() -> Option<std::path::PathBuf> {
    crate::run_environment::var_os("HOME").map(std::path::PathBuf::from)
}

fn command_has_literal_program(command: &str, wanted: &str) -> bool {
    literal_command_programs(command).iter().any(|program| {
        std::path::Path::new(program)
            .file_name()
            .and_then(|name| name.to_str())
            == Some(wanted)
    })
}

fn literal_absolute_programs(command: &str) -> Vec<std::path::PathBuf> {
    literal_command_programs(command)
        .into_iter()
        .map(std::path::PathBuf::from)
        .filter(|path| path.is_absolute() && path.is_file())
        .filter_map(|path| path.canonicalize().ok())
        .collect()
}

fn literal_command_programs(command: &str) -> Vec<String> {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Quote {
        None,
        Single,
        Double,
    }
    let mut programs = Vec::new();
    let mut word = String::new();
    let mut quote = Quote::None;
    let mut escaped = false;
    let mut command_position = true;
    let finish_word =
        |word: &mut String, command_position: &mut bool, programs: &mut Vec<String>| {
            if word.is_empty() {
                return;
            }
            if *command_position {
                if !word.contains(['$', '`']) && !word.contains('=') {
                    programs.push(std::mem::take(word));
                    *command_position = false;
                    return;
                }
                if word.contains('=') {
                    word.clear();
                    return;
                }
            }
            word.clear();
        };
    for character in command.chars() {
        if escaped {
            word.push(character);
            escaped = false;
            continue;
        }
        match quote {
            Quote::Single if character == '\'' => quote = Quote::None,
            Quote::Single => word.push(character),
            Quote::Double if character == '"' => quote = Quote::None,
            Quote::Double if character == '\\' => escaped = true,
            Quote::Double => word.push(character),
            Quote::None if character == '\'' => quote = Quote::Single,
            Quote::None if character == '"' => quote = Quote::Double,
            Quote::None if character == '\\' => escaped = true,
            Quote::None if character.is_whitespace() => {
                finish_word(&mut word, &mut command_position, &mut programs);
            }
            Quote::None if matches!(character, ';' | '|' | '&') => {
                finish_word(&mut word, &mut command_position, &mut programs);
                command_position = true;
            }
            Quote::None => word.push(character),
        }
    }
    if quote == Quote::None && !escaped {
        finish_word(&mut word, &mut command_position, &mut programs);
    }
    programs
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct JobId(Uuid);

impl JobId {
    pub fn new() -> Self {
        Self(Uuid::new_v4())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct JobOwner {
    pub run_id: Uuid,
    pub session_id: Option<Uuid>,
}

impl JobOwner {
    pub fn new(session_id: Option<Uuid>) -> Self {
        Self {
            run_id: Uuid::new_v4(),
            session_id,
        }
    }

    pub fn process() -> Self {
        Self {
            run_id: Uuid::nil(),
            session_id: None,
        }
    }
}

impl fmt::Display for JobId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

impl FromStr for JobId {
    type Err = uuid::Error;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Uuid::parse_str(value).map(Self)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobStatus {
    Running,
    Cancelling,
    Completed { exit_code: i32 },
    Failed { exit_code: Option<i32> },
    Cancelled,
    TimedOut,
}

/// Identifies who launched a job so lifecycle delivery cannot confuse model
/// tools with direct shell commands or host-internal work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobOrigin {
    ModelTool,
    DirectShell,
    Internal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CompletionDelivery {
    Pending,
    AwaitReserved,
    AwaitDelivered,
    AutomaticDelivered,
}

#[derive(Debug, Clone)]
pub enum ForegroundJobOutcome {
    Finished(JobInfo),
    Promoted(JobInfo),
}

impl JobStatus {
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Completed { .. } | Self::Failed { .. } | Self::Cancelled | Self::TimedOut
        )
    }

    pub fn label(self) -> String {
        match self {
            Self::Running => "running".into(),
            Self::Cancelling => "cancelling".into(),
            Self::Completed { exit_code } => format!("completed ({exit_code})"),
            Self::Failed { exit_code } => {
                exit_code.map_or_else(|| "failed".into(), |code| format!("failed ({code})"))
            }
            Self::Cancelled => "cancelled".into(),
            Self::TimedOut => "timed out".into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobStream {
    Stdout,
    Stderr,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobEvent {
    Started(JobId),
    Output {
        id: JobId,
        stream: JobStream,
        text: String,
    },
    Status {
        id: JobId,
        status: JobStatus,
    },
}

#[derive(Debug, Clone)]
pub struct JobInfo {
    pub id: JobId,
    pub command: String,
    pub cwd: String,
    pub protected_sources: bool,
    pub status: JobStatus,
    pub elapsed: Duration,
    pub stdout: String,
    pub stderr: String,
    pub stdout_omitted_bytes: usize,
    pub stderr_omitted_bytes: usize,
    pub background: bool,
    pub quiet_for: Option<Duration>,
    pub resumed_after: Option<Duration>,
    /// Immutable original output, independent of the bounded display buffers.
    pub log_artifact: Option<crate::inference_artifacts::JobLogArtifact>,
}

impl JobInfo {
    pub fn output_activity_note(&self) -> Option<String> {
        if let Some(quiet) = self.quiet_for {
            return Some(format!("no output for {}s", quiet.as_secs()));
        }
        self.resumed_after
            .map(|quiet| format!("resumed after {}s", quiet.as_secs()))
    }

    pub fn formatted_output(&self) -> String {
        let mut result = match self.status {
            JobStatus::Completed { exit_code }
            | JobStatus::Failed {
                exit_code: Some(exit_code),
            } => format!("exit code: {exit_code}"),
            _ => format!("status: {}", self.status.label()),
        };
        if let Some(note) = self.output_activity_note() {
            result.push('\n');
            result.push_str(&note);
        }
        if let Some(comparison) = timing_comparison_for_job(self.id) {
            result.push('\n');
            result.push_str(&comparison);
        }
        let stdout_present = !self.stdout.is_empty() || self.stdout_omitted_bytes > 0;
        let stderr_present = !self.stderr.is_empty() || self.stderr_omitted_bytes > 0;
        let labels = usize::from(stdout_present) * "\nstdout:\n".len()
            + usize::from(stderr_present) * "\nstderr:\n".len();
        let available = (4_usize * 1024).saturating_sub(result.len() + labels);
        let stdout_budget = if stdout_present && stderr_present {
            available.div_ceil(2)
        } else if stdout_present {
            available
        } else {
            0
        };
        let stderr_budget = if stdout_present && stderr_present {
            available / 2
        } else if stderr_present {
            available
        } else {
            0
        };
        if stdout_present {
            result.push_str("\nstdout:\n");
            result.push_str(&model_stream_output(
                &self.stdout,
                self.stdout_omitted_bytes,
                "stdout",
                stdout_budget,
            ));
        }
        if stderr_present {
            result.push_str("\nstderr:\n");
            result.push_str(&model_stream_output(
                &self.stderr,
                self.stderr_omitted_bytes,
                "stderr",
                stderr_budget,
            ));
        }
        result
    }
}

const TIMING_HISTORY_SCHEMA: &str = "ca.job-timing-history.v1";
const TIMING_HISTORY_PER_COMMAND: usize = 32;
const TIMING_HISTORY_TOTAL: usize = 512;
const TIMING_HISTORY_FILE: &str = "timing-history.json";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct TimingHistoryFile {
    schema: String,
    records: Vec<TimingRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct TimingRecord {
    command_hash: String,
    kind: String,
    duration_ms: u64,
    exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tests_passed: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tests_failed: Option<u32>,
}

#[derive(Debug, Default)]
struct TimingHistoryState {
    enabled: bool,
    directory: Option<PathBuf>,
    comparisons: HashMap<JobId, String>,
}

static TIMING_HISTORY: LazyLock<StdMutex<TimingHistoryState>> =
    LazyLock::new(|| StdMutex::new(TimingHistoryState::default()));

#[cfg(test)]
static TIMING_HISTORY_TEST_LOCK: StdMutex<()> = StdMutex::new(());

pub fn arm_timing_history(enabled: bool, directory: PathBuf) {
    let mut state = TIMING_HISTORY
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    state.enabled = enabled;
    state.directory = Some(directory);
}

pub fn timing_comparison_for_job(id: JobId) -> Option<String> {
    TIMING_HISTORY
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .comparisons
        .get(&id)
        .cloned()
}

pub fn timing_comparison_line(text: &str) -> Option<&str> {
    text.lines()
        .find(|line| line.contains("(median ") && line.contains(" runs"))
}

pub fn clear_timing_history(directory: &Path) -> io::Result<()> {
    let path = directory.join(TIMING_HISTORY_FILE);
    match fs::symlink_metadata(&path) {
        Ok(metadata) if metadata.file_type().is_symlink() => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "timing history file is a symlink",
        )),
        Ok(_) => fs::remove_file(path),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

pub fn timing_history_summary(directory: &Path) -> io::Result<String> {
    let records = load_timing_records(&directory.join(TIMING_HISTORY_FILE))?;
    if records.is_empty() {
        return Ok("No job timing history.".into());
    }
    let mut groups: Vec<(String, String, usize)> = Vec::new();
    for record in &records {
        if let Some((_, _, count)) = groups
            .iter_mut()
            .find(|(hash, _, _)| hash == &record.command_hash)
        {
            *count += 1;
        } else {
            groups.push((record.command_hash.clone(), record.kind.clone(), 1));
        }
    }
    let mut lines = vec![format!("{} timing records", records.len())];
    for (hash, kind, count) in groups {
        let short = hash.get(..12).unwrap_or(&hash);
        lines.push(format!("{kind}: {count} runs · {short}"));
    }
    Ok(lines.join("\n"))
}

#[derive(Debug, Clone)]
pub struct JobsCliArgs {
    pub clear: bool,
    pub profile: crate::runtime::ActiveProfile,
}

pub fn parse_jobs_cli<I, T>(args: I) -> Result<JobsCliArgs, clap::Error>
where
    I: IntoIterator<Item = T>,
    T: Into<std::ffi::OsString> + Clone,
{
    use clap::{CommandFactory, Parser, Subcommand};

    #[derive(Debug, Parser)]
    #[command(name = "ca jobs", about = "Inspect or clear opt-in job timing history")]
    struct RawJobsArgs {
        #[command(subcommand)]
        command: RawJobsCommand,
    }

    #[derive(Debug, Subcommand)]
    enum RawJobsCommand {
        History {
            #[arg(long)]
            clear: bool,
            #[arg(long, value_name = "NAME")]
            profile: Option<String>,
        },
    }

    let raw = RawJobsArgs::try_parse_from(args)?;
    match raw.command {
        RawJobsCommand::History { clear, profile } => {
            let profile =
                crate::runtime::ActiveProfile::parse(profile.as_deref()).map_err(|error| {
                    RawJobsArgs::command()
                        .error(clap::error::ErrorKind::InvalidValue, error.to_string())
                })?;
            Ok(JobsCliArgs { clear, profile })
        }
    }
}

pub fn run_jobs_cli(cli: JobsCliArgs) -> i32 {
    let paths = match crate::runtime::RuntimePaths::discover() {
        Ok(paths) => paths,
        Err(_) => {
            eprintln!("ca jobs: runtime paths are unavailable");
            return 1;
        }
    };
    let directory = paths.profile_data_dir(&cli.profile).join("jobs");
    if cli.clear {
        return match clear_timing_history(&directory) {
            Ok(()) => {
                println!("Cleared job timing history.");
                0
            }
            Err(_) => {
                eprintln!("ca jobs: could not clear timing history");
                1
            }
        };
    }
    match timing_history_summary(&directory) {
        Ok(summary) => {
            println!("{summary}");
            0
        }
        Err(_) => {
            eprintln!("ca jobs: could not read timing history");
            1
        }
    }
}

fn record_finished_job_timing(
    id: JobId,
    command: &str,
    cwd: &str,
    elapsed: Duration,
    status: JobStatus,
    stdout: &str,
    stderr: &str,
) {
    let Some(kind) = timing_kind_label(command) else {
        return;
    };
    let exit_code = match status {
        JobStatus::Completed { exit_code } => Some(exit_code),
        JobStatus::Failed { exit_code } => exit_code,
        _ => return,
    };
    let mut store = TIMING_HISTORY
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    if !store.enabled {
        return;
    }
    let Some(directory) = store.directory.clone() else {
        return;
    };
    let path = directory.join(TIMING_HISTORY_FILE);
    let mut records = load_timing_records(&path).unwrap_or_default();
    let command_hash = timing_command_hash(command, cwd);
    let previous: Vec<u64> = records
        .iter()
        .filter(|record| record.command_hash == command_hash)
        .map(|record| record.duration_ms)
        .collect();
    let duration_ms = u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX);
    if let Some(comparison) = format_timing_comparison(kind, duration_ms, &previous) {
        store.comparisons.insert(id, comparison);
        if store.comparisons.len() > FINISHED_RETAINED {
            if let Some(oldest) = store.comparisons.keys().next().copied() {
                store.comparisons.remove(&oldest);
            }
        }
    }
    let (tests_passed, tests_failed) = match crate::command_output::recognized_test_counts(
        &timing_classification_command(command),
        stdout,
        stderr,
    ) {
        Some((passed, failed)) => (Some(passed), Some(failed)),
        None => (None, None),
    };
    records.push(TimingRecord {
        command_hash,
        kind: kind.to_string(),
        duration_ms,
        exit_code,
        tests_passed,
        tests_failed,
    });
    prune_timing_records(&mut records);
    let _ = save_timing_records(&directory, &path, &records);
}

fn timing_kind_label(command: &str) -> Option<&'static str> {
    let classified = timing_classification_command(command);
    if let Some(kind) = crate::command_output::classify_command(&classified) {
        return match kind {
            crate::command_output::CommandKind::CargoTest => Some("cargo test"),
            crate::command_output::CommandKind::CargoClippy => Some("cargo clippy"),
            crate::command_output::CommandKind::Pytest => Some("pytest"),
            crate::command_output::CommandKind::Jest => Some("jest"),
            crate::command_output::CommandKind::Vitest => Some("vitest"),
            crate::command_output::CommandKind::Tsc => Some("tsc"),
            crate::command_output::CommandKind::GoTest => Some("go test"),
            crate::command_output::CommandKind::GitStatus
            | crate::command_output::CommandKind::GitDiff
            | crate::command_output::CommandKind::Gh => None,
        };
    }
    let words = crate::command_output::closed_shell_words(&classified)?;
    match words.as_slice() {
        [program, subcommand, ..] if program == "cargo" && subcommand == "build" => {
            Some("cargo build")
        }
        [program, subcommand, ..] if program == "cargo" && subcommand == "check" => {
            Some("cargo check")
        }
        _ => None,
    }
}

fn timing_classification_command(command: &str) -> String {
    let Some(words) = crate::command_output::closed_shell_words(command) else {
        return command.to_string();
    };
    let start = words
        .iter()
        .take_while(|word| {
            word.split_once('=').is_some_and(|(name, _)| {
                !name.is_empty()
                    && name
                        .chars()
                        .all(|character| character.is_ascii_alphanumeric() || character == '_')
            })
        })
        .count();
    words[start..].join(" ")
}

fn timing_command_hash(command: &str, cwd: &str) -> String {
    let normalized = command.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut hasher = Sha256::new();
    hasher.update(normalized.as_bytes());
    hasher.update([0]);
    hasher.update(cwd.as_bytes());
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn format_timing_comparison(kind: &str, duration_ms: u64, previous: &[u64]) -> Option<String> {
    if previous.is_empty() {
        return None;
    }
    let median = median_duration_ms(previous);
    let current = format_timing_duration(duration_ms);
    let median_text = format_timing_duration(median);
    let runs = previous.len();
    let run_word = if runs == 1 { "run" } else { "runs" };
    if median == 0 {
        return Some(format!(
            "{kind}: {current} (median {median_text} over {runs} {run_word})"
        ));
    }
    let delta = duration_ms as i128 - median as i128;
    let percent = ((delta as f64 / median as f64) * 100.0).round() as i64;
    let sign = if percent > 0 { "+" } else { "" };
    Some(format!(
        "{kind}: {current} (median {median_text} over {runs} {run_word}, {sign}{percent}%)"
    ))
}

fn median_duration_ms(values: &[u64]) -> u64 {
    let mut sorted = values.to_vec();
    sorted.sort_unstable();
    let mid = sorted.len() / 2;
    if sorted.len() % 2 == 1 {
        sorted[mid]
    } else {
        sorted[mid - 1].saturating_add(sorted[mid]) / 2
    }
}

fn format_timing_duration(duration_ms: u64) -> String {
    if duration_ms < 1000 {
        return format!("{duration_ms}ms");
    }
    let seconds = duration_ms / 1000;
    if seconds < 60 {
        if duration_ms.is_multiple_of(1000) {
            format!("{seconds}s")
        } else {
            format!("{:.1}s", duration_ms as f64 / 1000.0)
        }
    } else {
        format!("{}m{:02}s", seconds / 60, seconds % 60)
    }
}

fn prune_timing_records(records: &mut Vec<TimingRecord>) {
    let mut kept_for_hash: HashMap<String, usize> = HashMap::new();
    let mut kept = Vec::new();
    for record in records.iter().rev() {
        let count = kept_for_hash
            .entry(record.command_hash.clone())
            .or_insert(0);
        if *count >= TIMING_HISTORY_PER_COMMAND {
            continue;
        }
        *count += 1;
        kept.push(record.clone());
        if kept.len() >= TIMING_HISTORY_TOTAL {
            break;
        }
    }
    kept.reverse();
    *records = kept;
}

fn load_timing_records(path: &Path) -> io::Result<Vec<TimingRecord>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "timing history file is a symlink",
            ));
        }
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    }
    match fs::read(path) {
        Ok(bytes) => {
            let parsed: TimingHistoryFile = serde_json::from_slice(&bytes)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?;
            if parsed.schema != TIMING_HISTORY_SCHEMA {
                return Ok(Vec::new());
            }
            Ok(parsed.records)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error),
    }
}

fn save_timing_records(directory: &Path, path: &Path, records: &[TimingRecord]) -> io::Result<()> {
    ensure_timing_history_dir(directory)?;
    if let Ok(metadata) = fs::symlink_metadata(path) {
        if metadata.file_type().is_symlink() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "timing history file is a symlink",
            ));
        }
    }
    let payload = TimingHistoryFile {
        schema: TIMING_HISTORY_SCHEMA.into(),
        records: records.to_vec(),
    };
    let bytes = serde_json::to_vec_pretty(&payload)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?;
    let tmp = directory.join("timing-history.json.tmp");
    {
        let mut file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&tmp)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = file.set_permissions(fs::Permissions::from_mode(0o600));
        }
        file.write_all(&bytes)?;
        file.sync_all()?;
    }
    fs::rename(tmp, path)?;
    Ok(())
}

fn ensure_timing_history_dir(directory: &Path) -> io::Result<()> {
    if let Ok(metadata) = fs::symlink_metadata(directory) {
        if metadata.file_type().is_symlink() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "timing history directory is a symlink",
            ));
        }
    }
    fs::create_dir_all(directory)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(directory, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

#[cfg(test)]
fn reset_timing_history_for_test() {
    let mut state = TIMING_HISTORY
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    *state = TimingHistoryState::default();
}

#[cfg(test)]
pub fn set_timing_comparison_for_test(id: JobId, comparison: impl Into<String>) {
    TIMING_HISTORY
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .comparisons
        .insert(id, comparison.into());
}

#[cfg(test)]
pub fn clear_timing_comparison_for_test(id: JobId) {
    TIMING_HISTORY
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .comparisons
        .remove(&id);
}

fn model_stream_output(value: &str, capture_omitted: usize, label: &str, budget: usize) -> String {
    if value.len() <= budget {
        return value.to_string();
    }
    let original_marker = format!("\n[… {label}: {capture_omitted} bytes omitted …]\n");
    if capture_omitted > 0 {
        if let Some((head, tail)) = value.split_once(&original_marker) {
            let retained = budget.saturating_sub(original_marker.len());
            let head = utf8_prefix(head, retained.div_ceil(2));
            let tail = utf8_suffix(tail, retained / 2);
            return format!("{head}{original_marker}{tail}");
        }
    }
    bounded_utf8(value, budget, label)
}

fn bounded_utf8(value: &str, budget: usize, label: &str) -> String {
    if value.len() <= budget {
        return value.into();
    }
    let mut retained = budget.saturating_sub(40 + label.len());
    loop {
        let head = utf8_prefix(value, retained.div_ceil(2));
        let tail = utf8_suffix(value, retained / 2);
        let omitted = value.len().saturating_sub(head.len() + tail.len());
        let marker = format!("\n[… {label}: {omitted} bytes omitted …]\n");
        let len = head.len() + marker.len() + tail.len();
        if len <= budget || retained == 0 {
            return format!("{head}{marker}{tail}");
        }
        retained = retained.saturating_sub(len - budget);
    }
}

fn utf8_prefix(value: &str, bytes: usize) -> &str {
    let mut end = bytes.min(value.len());
    while end > 0 && !value.is_char_boundary(end) {
        end -= 1;
    }
    &value[..end]
}

fn utf8_suffix(value: &str, bytes: usize) -> &str {
    let mut start = value.len().saturating_sub(bytes);
    while start < value.len() && !value.is_char_boundary(start) {
        start += 1;
    }
    &value[start..]
}

#[derive(Debug)]
struct JobState {
    command: String,
    cwd: String,
    status: JobStatus,
    started_at: Instant,
    finished_at: Option<Instant>,
    stdout: BoundedText,
    stderr: BoundedText,
    last_output_at: Instant,
    resumed_after: Option<Duration>,
    background: bool,
    owner: JobOwner,
    origin: JobOrigin,
    protected_sources: bool,
    completion_delivery: CompletionDelivery,
    timeout_forced: bool,
    run_command: bool,
    steer_detached: bool,
    keep_awake_lease: Option<crate::keep_awake::KeepAwakeLease>,
    workspace_activity_lease: Option<crate::recovery::WorkspaceActivityLease>,
    /// Immutable snapshot taken once the job is terminal and its readers have
    /// drained. Read paths return this instead of re-rendering live buffers.
    retired: Option<Box<JobInfo>>,
}

#[derive(Debug)]
struct JobRecord {
    state: Mutex<JobState>,
    child: Mutex<Option<Child>>,
    stdin: Mutex<Option<ChildStdin>>,
    notify: Notify,
    readers_remaining: AtomicUsize,
    readers_notify: Notify,
    temporary_directory: std::path::PathBuf,
    independent_process_group: bool,
    log_capture: Option<crate::inference_artifacts::JobLogCapture>,
    log_capture_error: Option<String>,
    clock: SharedJobClock,
}

#[derive(Debug)]
struct Inner {
    jobs: Mutex<HashMap<JobId, Arc<JobRecord>>>,
    /// Retirement order of finished records, bounding how many stay readable
    /// after they stop being live. Oldest entries are evicted past the cap.
    finished_order: Mutex<VecDeque<JobId>>,
    events: broadcast::Sender<JobEvent>,
    buffer_bytes: usize,
    clock: SharedJobClock,
    temp_root: std::path::PathBuf,
}

#[derive(Debug, Clone)]
pub struct JobManager {
    inner: Arc<Inner>,
}

/// A foreground command belongs to the task awaiting it, unless explicitly
/// promoted. Aborting that task must stop the command, not just its waiter.
struct ForegroundWaitGuard {
    manager: JobManager,
    id: JobId,
    owner: JobOwner,
}

impl Drop for ForegroundWaitGuard {
    fn drop(&mut self) {
        let manager = self.manager.clone();
        let id = self.id;
        let owner = self.owner;
        tokio::spawn(async move {
            let _ = manager.cancel_owned(id, owner, true).await;
        });
    }
}

static PROCESS_JOB_MANAGER: LazyLock<JobManager> = LazyLock::new(JobManager::new);
static WORKER_CONTAINMENT: AtomicBool = AtomicBool::new(false);

/// Host-only initialization for the private schedule worker. Native commands
/// inherit this owned group so the supervising parent can drain them together.
pub(crate) fn enable_worker_containment() -> Result<(), String> {
    #[cfg(unix)]
    {
        if nix::unistd::getpgrp() != nix::unistd::getpid() {
            return Err("Schedule worker must own its containment process group".into());
        }
        WORKER_CONTAINMENT.store(true, Ordering::Release);
    }
    Ok(())
}

/// A nested schedule worker stays in the native worker's already owned group.
/// Its caller must first validate the execution context and inherited leases.
/// Group membership remains sufficient if the dispatching parent has exited;
/// the leases retain authority until the last contained worker exits.
pub(crate) fn enable_inherited_worker_containment(expected_group: i32) -> Result<(), String> {
    validate_inherited_worker_group(expected_group)?;
    WORKER_CONTAINMENT.store(true, Ordering::Release);
    Ok(())
}

fn validate_inherited_worker_group(expected_group: i32) -> Result<(), String> {
    #[cfg(unix)]
    {
        if expected_group <= 1 || nix::unistd::getpgrp().as_raw() != expected_group {
            return Err("Schedule worker does not belong to its admitted process group".into());
        }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        let _ = expected_group;
        Err("Inherited schedule worker containment is unavailable on this platform".into())
    }
}

pub(crate) fn worker_contained() -> bool {
    WORKER_CONTAINMENT.load(Ordering::Acquire)
}

/// Internal harness transports carry no resource authority into the trial.
/// This marker only retains the parent's already selected process group.
pub(crate) fn inherit_harness_worker_containment() -> Result<(), String> {
    if let Some(value) = std::env::var_os("CA_HARNESS_PARENT_GROUP") {
        let group = value
            .to_str()
            .and_then(|value| value.parse::<i32>().ok())
            .ok_or("Invalid harness containment group")?;
        enable_inherited_worker_containment(group)?;
    }
    Ok(())
}

#[cfg(unix)]
pub(crate) fn owned_child_process_group() -> i32 {
    if worker_contained() {
        nix::unistd::getpgrp().as_raw()
    } else {
        0
    }
}

impl JobManager {
    pub fn new() -> Self {
        Self::with_buffer_bytes(DEFAULT_BUFFER_BYTES)
    }
    pub fn process() -> Self {
        PROCESS_JOB_MANAGER.clone()
    }
    pub fn process_started() -> Option<Self> {
        LazyLock::get(&PROCESS_JOB_MANAGER).cloned()
    }
    pub fn with_buffer_bytes(buffer_bytes: usize) -> Self {
        Self::with_buffer_bytes_and_clock(buffer_bytes, SharedJobClock::system())
    }

    fn with_buffer_bytes_and_clock(buffer_bytes: usize, clock: SharedJobClock) -> Self {
        Self::with_buffer_bytes_clock_and_temp_root(buffer_bytes, clock, std::env::temp_dir())
    }

    fn with_buffer_bytes_clock_and_temp_root(
        buffer_bytes: usize,
        clock: SharedJobClock,
        temp_root: std::path::PathBuf,
    ) -> Self {
        let (events, _) = broadcast::channel(256);
        Self {
            inner: Arc::new(Inner {
                jobs: Mutex::new(HashMap::new()),
                finished_order: Mutex::new(VecDeque::new()),
                events,
                buffer_bytes: buffer_bytes.max(1),
                clock,
                temp_root,
            }),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_clock(clock: Arc<dyn JobClock>) -> Self {
        Self::with_buffer_bytes_and_clock(DEFAULT_BUFFER_BYTES, SharedJobClock(clock))
    }

    #[cfg(test)]
    pub(crate) fn with_temp_root(temp_root: std::path::PathBuf) -> Self {
        Self::with_buffer_bytes_clock_and_temp_root(
            DEFAULT_BUFFER_BYTES,
            SharedJobClock::system(),
            temp_root,
        )
    }
    pub fn subscribe(&self) -> broadcast::Receiver<JobEvent> {
        self.inner.events.subscribe()
    }

    #[allow(dead_code)] // compatibility entry point for existing embedders/tests
    pub async fn start(
        &self,
        command: impl Into<String>,
        cwd: impl Into<String>,
        background: bool,
        timeout: Duration,
    ) -> Result<JobId, String> {
        self.start_sandboxed(
            command,
            cwd,
            background,
            timeout,
            Vec::new(),
            false,
            crate::sandbox::SandboxMode::PolicyOnly,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    #[allow(dead_code)] // ownerless compatibility wrapper
    pub async fn start_sandboxed(
        &self,
        command: impl Into<String>,
        cwd: impl Into<String>,
        background: bool,
        timeout: Duration,
        roots: Vec<std::path::PathBuf>,
        network_allowed: bool,
        sandbox_mode: crate::sandbox::SandboxMode,
    ) -> Result<JobId, String> {
        self.start_sandboxed_owned(
            command,
            cwd,
            background,
            timeout,
            roots,
            network_allowed,
            sandbox_mode,
            JobOwner::process(),
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn start_sandboxed_owned(
        &self,
        command: impl Into<String>,
        cwd: impl Into<String>,
        background: bool,
        timeout: Duration,
        roots: Vec<std::path::PathBuf>,
        network_allowed: bool,
        sandbox_mode: crate::sandbox::SandboxMode,
        owner: JobOwner,
    ) -> Result<JobId, String> {
        self.start_sandboxed_owned_with_policy(
            command,
            cwd,
            background,
            timeout,
            roots,
            network_allowed,
            sandbox_mode,
            owner,
            JobExecutionPolicy::default(),
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn start_sandboxed_owned_with_origin(
        &self,
        command: impl Into<String>,
        cwd: impl Into<String>,
        background: bool,
        timeout: Duration,
        roots: Vec<std::path::PathBuf>,
        network_allowed: bool,
        sandbox_mode: crate::sandbox::SandboxMode,
        owner: JobOwner,
        origin: JobOrigin,
    ) -> Result<JobId, String> {
        self.start_sandboxed_owned_with_policy_and_origin(
            command,
            cwd,
            background,
            timeout,
            roots,
            network_allowed,
            sandbox_mode,
            owner,
            JobExecutionPolicy::default(),
            origin,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn start_sandboxed_owned_with_policy(
        &self,
        command: impl Into<String>,
        cwd: impl Into<String>,
        background: bool,
        timeout: Duration,
        roots: Vec<std::path::PathBuf>,
        network_allowed: bool,
        sandbox_mode: crate::sandbox::SandboxMode,
        owner: JobOwner,
        execution_policy: JobExecutionPolicy,
    ) -> Result<JobId, String> {
        self.start_sandboxed_owned_with_policy_and_origin(
            command,
            cwd,
            background,
            timeout,
            roots,
            network_allowed,
            sandbox_mode,
            owner,
            execution_policy,
            JobOrigin::Internal,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn start_sandboxed_owned_with_policy_and_origin(
        &self,
        command: impl Into<String>,
        cwd: impl Into<String>,
        background: bool,
        timeout: Duration,
        roots: Vec<std::path::PathBuf>,
        network_allowed: bool,
        sandbox_mode: crate::sandbox::SandboxMode,
        owner: JobOwner,
        execution_policy: JobExecutionPolicy,
        origin: JobOrigin,
    ) -> Result<JobId, String> {
        let mut command = command.into();
        // Native job identity remains the admitted invocation; only physical
        // execution receives the private-copy paths and diagnostic prefix.
        let admitted_command = command.clone();
        let mut cwd = cwd.into();
        let mut roots = roots;
        if origin == JobOrigin::ModelTool {
            if let Some(context) =
                crate::privacy::for_owner(owner).filter(|context| context.filenames_enabled())
            {
                let source_command = command.clone();
                let source_cwd = cwd.clone();
                let source_roots = roots.clone();
                let view = tokio::task::spawn_blocking(move || {
                    context.prepare_command_workspace(&source_command, &source_cwd, &source_roots)
                })
                .await
                .map_err(|_| "Command workspace preparation worker stopped")??;
                command = view.command;
                cwd = view.cwd;
                roots = view.roots;
                // Source identity is emitted as public diagnostic metadata, not
                // as a path. Artifacts outlive the managed job's temp folder.
                command = format!(
                    "printf '%s\\n' 'command_source_generation: {}' 'command_artifact_directory: {}'\n{}",
                    view.generation, view.artifact_directory, command
                );
            }
        }
        // The job owns its workspace independently of the provider/UI waiter,
        // including manual shell commands and promoted background commands.
        // The transient registry never creates or changes a profile store.
        let mut activity_roots = roots.clone();
        activity_roots.push(std::path::PathBuf::from(&cwd));
        let workspace_activity_lease = tokio::task::spawn_blocking(move || {
            crate::recovery::RecoveryStore::new(std::env::temp_dir())
                .try_workspace_activity(&activity_roots)
        })
        .await
        .map_err(|_| "Workspace ownership worker stopped before command dispatch".to_string())?
        .map_err(|error| format!("Workspace ownership refused command dispatch: {error}"))?;
        let temporary_directory = job_temporary_directory(&self.inner.temp_root, &owner)?;
        let mut read_only_roots = Vec::new();
        execution_policy.extend_sandbox_roots(&mut roots, &mut read_only_roots);
        let cwd_path = std::path::PathBuf::from(&cwd);
        if !roots.iter().any(|root| cwd_path.starts_with(root))
            && !read_only_roots
                .iter()
                .any(|root| cwd_path.starts_with(root))
        {
            read_only_roots.push(cwd_path);
        }
        let protected_workspace: Option<std::path::PathBuf> = None;
        let protected_paths = Vec::new();
        let backend = crate::sandbox::SandboxBackend::new(if protected_workspace.is_some() {
            crate::sandbox::SandboxMode::Required
        } else {
            crate::automation_runtime::admitted_sandbox_mode(sandbox_mode)
        });
        let native_command = ca_automation::runtime::current_run_store().is_some()
            || crate::automation_runtime::current_sandbox_binding().is_some();
        let private_paths = automation_private_paths();
        let prepared = match backend.prepare_process_with_read_only_paths(
            std::path::Path::new("/bin/sh"),
            &["-c".into(), command.clone()],
            &crate::sandbox::SandboxPolicy {
                roots,
                read_only_roots,
                temporary_directory: temporary_directory.clone(),
                network_allowed,
                host_credentials: execution_policy.grants_host_credentials(),
                host_credentials_writable: execution_policy.grants_host_credentials(),
                proxy_port: execution_policy.proxy_port(),
                hide_other_processes: execution_policy.hide_other_processes || native_command,
            },
            &private_paths,
            &protected_paths,
        ) {
            Ok(prepared) => prepared,
            Err(error) => {
                discard_unused_job_temp(&temporary_directory);
                return Err(error.to_string());
            }
        };
        let mut process = Command::new(&prepared.program);
        process
            .args(&prepared.arguments)
            .current_dir(&cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if native_command {
            // Provider credentials belong to the trusted ca runner. A physical
            // command receives only ordinary runtime/toolchain variables.
            process.env_clear();
            for name in [
                "HOME",
                "PATH",
                "USER",
                "LOGNAME",
                "LANG",
                "LC_ALL",
                "CARGO_HOME",
                "RUSTUP_HOME",
            ] {
                if let Some(value) = std::env::var_os(name) {
                    process.env(name, value);
                }
            }
        }
        execution_policy.apply(&mut process, &temporary_directory);
        if !native_command {
            crate::run_environment::apply_tokio(&mut process);
        }
        execution_policy.seal_after_overlay(&mut process, &temporary_directory);
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            if !WORKER_CONTAINMENT.load(Ordering::Acquire) {
                process.as_std_mut().process_group(0);
            }
        }
        let id = JobId::new();
        if origin == JobOrigin::ModelTool {
            if let Some(context) =
                crate::privacy::for_owner(owner).filter(|context| context.filenames_enabled())
            {
                let binding =
                    tokio::task::spawn_blocking(move || context.bind_native_id("JOB", id.0))
                        .await
                        .map_err(|_| "Job identity worker stopped before command dispatch")?;
                if let Err(error) = binding {
                    discard_unused_job_temp(&temporary_directory);
                    return Err(error);
                }
            }
        }
        let capture = match crate::inference_artifacts::ArtifactStore::for_owner(owner) {
            Ok(store) => match execution_policy.retained_output_limit() {
                Some(limit) => store.begin_capture_limit(limit).await,
                None => store.begin_capture().await,
            },
            Err(error) => Err(error),
        };
        let (mut log_capture, log_capture_error) = match capture {
            Ok(capture) => (Some(capture), None),
            Err(error) => (None, Some(error)),
        };
        let mut child = match process.spawn() {
            Ok(child) => child,
            Err(error) => {
                if let Some(capture) = log_capture.take() {
                    capture.discard_unstarted().await;
                }
                discard_unused_job_temp(&temporary_directory);
                return Err(format!("Error running command: {error}"));
            }
        };
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "Command stdout was unavailable".to_string())?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| "Command stderr was unavailable".to_string())?;
        let stdin = child.stdin.take();
        let buffer_bytes = execution_policy
            .output_bytes
            .map_or(self.inner.buffer_bytes, |bytes| {
                self.inner
                    .buffer_bytes
                    // Invalid UTF-8 can expand to three bytes per captured
                    // byte when rendered. Split that worst case across both
                    // streams and reserve space for omission labels/framing.
                    .min(bytes.saturating_sub(512).saturating_div(6).max(1))
            });
        let record = Arc::new(JobRecord {
            state: Mutex::new(JobState {
                command: admitted_command,
                cwd,
                status: JobStatus::Running,
                started_at: Instant::now(),
                finished_at: None,
                stdout: BoundedText::new(buffer_bytes),
                stderr: BoundedText::new(buffer_bytes),
                last_output_at: self.inner.clock.now(),
                resumed_after: None,
                background,
                owner,
                origin,
                protected_sources: protected_workspace.is_some(),
                completion_delivery: CompletionDelivery::Pending,
                timeout_forced: false,
                run_command: false,
                steer_detached: false,
                keep_awake_lease: (origin == JobOrigin::ModelTool)
                    .then(crate::keep_awake::acquire_process)
                    .flatten(),
                workspace_activity_lease: Some(workspace_activity_lease),
                retired: None,
            }),
            child: Mutex::new(Some(child)),
            stdin: Mutex::new(stdin),
            notify: Notify::new(),
            readers_remaining: AtomicUsize::new(2),
            readers_notify: Notify::new(),
            temporary_directory,
            independent_process_group: !WORKER_CONTAINMENT.load(Ordering::Acquire),
            log_capture,
            log_capture_error,
            clock: self.inner.clock.clone(),
        });
        self.inner.jobs.lock().await.insert(id, record.clone());
        let _ = self.inner.events.send(JobEvent::Started(id));
        self.spawn_reader(id, record.clone(), stdout, JobStream::Stdout);
        self.spawn_reader(id, record.clone(), stderr, JobStream::Stderr);
        self.spawn_watcher(id, record, timeout);
        Ok(id)
    }

    fn spawn_reader<R>(&self, id: JobId, record: Arc<JobRecord>, mut reader: R, stream: JobStream)
    where
        R: AsyncRead + Unpin + Send + 'static,
    {
        let inner = self.inner.clone();
        tokio::spawn(async move {
            let mut chunk = [0u8; 4096];
            loop {
                let count = match reader.read(&mut chunk).await {
                    Ok(0) => {
                        let mut state = record.state.lock().await;
                        match stream {
                            JobStream::Stdout => state.stdout.push(&[]),
                            JobStream::Stderr => state.stderr.push(&[]),
                        }
                        break;
                    }
                    Err(_) => {
                        if let Some(capture) = &record.log_capture {
                            capture.mark_read_error().await;
                        }
                        break;
                    }
                    Ok(count) => count,
                };
                let text = String::from_utf8_lossy(&chunk[..count]).into_owned();
                if let Some(capture) = &record.log_capture {
                    let stream = match stream {
                        JobStream::Stdout => crate::inference_artifacts::LogStream::Stdout,
                        JobStream::Stderr => crate::inference_artifacts::LogStream::Stderr,
                    };
                    capture.append(stream, &chunk[..count]).await;
                }
                let mut state = record.state.lock().await;
                match stream {
                    JobStream::Stdout => state.stdout.push(&chunk[..count]),
                    JobStream::Stderr => state.stderr.push(&chunk[..count]),
                }
                note_job_output(&mut state, record.clock.now());
                drop(state);
                let _ = inner.events.send(JobEvent::Output { id, stream, text });
            }
            record.readers_remaining.fetch_sub(1, Ordering::AcqRel);
            record.readers_notify.notify_waiters();
            inner.retire_finished(id, &record).await;
        });
    }

    fn spawn_watcher(&self, id: JobId, record: Arc<JobRecord>, timeout: Duration) {
        let inner = self.inner.clone();
        tokio::spawn(async move {
            let started_at = Instant::now();
            let mut forced_status = None;
            loop {
                let exit = {
                    let mut child = record.child.lock().await;
                    match child.as_mut() {
                        Some(child) => child.try_wait(),
                        None => break,
                    }
                };
                match exit {
                    Ok(Some(exit)) => {
                        *record.child.lock().await = None;
                        *record.stdin.lock().await = None;
                        drain_readers(&record).await;
                        let status = if let Some(status) = forced_status {
                            status
                        } else {
                            let current = record.state.lock().await.status;
                            if current == JobStatus::Cancelling {
                                JobStatus::Cancelled
                            } else if exit.success() {
                                JobStatus::Completed {
                                    exit_code: exit.code().unwrap_or(0),
                                }
                            } else {
                                JobStatus::Failed {
                                    exit_code: exit.code(),
                                }
                            }
                        };
                        set_terminal_status(&inner, id, &record, status).await;
                        cleanup_job_temp(&record.temporary_directory);
                        break;
                    }
                    Ok(None) => {}
                    Err(_) => {
                        if let Some(capture) = &record.log_capture {
                            capture.mark_read_error().await;
                        }
                        set_terminal_status(
                            &inner,
                            id,
                            &record,
                            forced_status.unwrap_or(JobStatus::Failed { exit_code: None }),
                        )
                        .await;
                        cleanup_job_temp(&record.temporary_directory);
                        break;
                    }
                }
                if forced_status.is_none() && started_at.elapsed() >= timeout {
                    let should_timeout = {
                        let mut state = record.state.lock().await;
                        if state.background || state.timeout_forced || state.status.is_terminal() {
                            false
                        } else {
                            state.timeout_forced = true;
                            true
                        }
                    };
                    if should_timeout {
                        forced_status = Some(JobStatus::TimedOut);
                        terminate_child(&record).await;
                    }
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        });
    }

    #[allow(dead_code)] // ownerless compatibility wrapper
    pub async fn list(&self) -> Vec<JobInfo> {
        let records = self
            .inner
            .jobs
            .lock()
            .await
            .iter()
            .map(|(id, record)| (*id, record.clone()))
            .collect::<Vec<_>>();
        let mut jobs = Vec::with_capacity(records.len());
        for (id, record) in records {
            jobs.push(snapshot_record(id, &record).await);
        }
        jobs.sort_by_key(|job| std::cmp::Reverse(job.elapsed));
        jobs
    }

    pub async fn list_owned(&self, owner: JobOwner) -> Vec<JobInfo> {
        let records = self
            .inner
            .jobs
            .lock()
            .await
            .iter()
            .map(|(id, record)| (*id, record.clone()))
            .collect::<Vec<_>>();
        let mut jobs = Vec::new();
        for (id, record) in records {
            if ensure_owner(&record, owner).await.is_ok() {
                jobs.push(snapshot_record(id, &record).await);
            }
        }
        jobs.sort_by_key(|job| std::cmp::Reverse(job.elapsed));
        jobs
    }

    pub async fn get(&self, id: JobId) -> Option<JobInfo> {
        let record = self.inner.jobs.lock().await.get(&id).cloned()?;
        Some(snapshot_record(id, &record).await)
    }

    #[allow(dead_code)] // compatibility entry point for existing embedders/tests
    pub async fn get_owned(&self, id: JobId, owner: JobOwner) -> Option<JobInfo> {
        let record = self.inner.jobs.lock().await.get(&id).cloned()?;
        ensure_owner(&record, owner).await.ok()?;
        Some(snapshot_record(id, &record).await)
    }

    #[allow(dead_code)] // ownerless compatibility wrapper
    pub async fn await_job(&self, id: JobId) -> Result<JobInfo, String> {
        self.await_job_owned(id, JobOwner::process()).await
    }

    pub async fn await_job_owned(&self, id: JobId, owner: JobOwner) -> Result<JobInfo, String> {
        let record = self
            .inner
            .jobs
            .lock()
            .await
            .get(&id)
            .cloned()
            .ok_or_else(|| format!("Unknown job: {id}"))?;
        ensure_owner(&record, owner).await?;
        loop {
            let notified = record.notify.notified();
            if record.state.lock().await.status.is_terminal() {
                return Ok(snapshot_record(id, &record).await);
            }
            notified.await;
        }
    }

    /// Wait for an initially foreground job. Promotion wakes the waiter and
    /// transfers lifecycle responsibility without restarting the process.
    pub async fn await_foreground_job_owned(
        &self,
        id: JobId,
        owner: JobOwner,
    ) -> Result<ForegroundJobOutcome, String> {
        let _guard = ForegroundWaitGuard {
            manager: self.clone(),
            id,
            owner,
        };
        let record = self
            .inner
            .jobs
            .lock()
            .await
            .get(&id)
            .cloned()
            .ok_or_else(|| format!("Unknown job: {id}"))?;
        ensure_owner(&record, owner).await?;
        loop {
            let notified = record.notify.notified();
            let state = record.state.lock().await;
            if state.status.is_terminal() {
                drop(state);
                return Ok(ForegroundJobOutcome::Finished(
                    snapshot_record(id, &record).await,
                ));
            }
            if state.background {
                drop(state);
                return Ok(ForegroundJobOutcome::Promoted(
                    snapshot_record(id, &record).await,
                ));
            }
            drop(state);
            notified.await;
        }
    }

    pub async fn promote_owned(&self, id: JobId, owner: JobOwner) -> Result<JobInfo, String> {
        let record = self
            .inner
            .jobs
            .lock()
            .await
            .get(&id)
            .cloned()
            .ok_or_else(|| format!("Unknown job: {id}"))?;
        ensure_owner(&record, owner).await?;
        {
            let mut state = record.state.lock().await;
            if state.status.is_terminal() {
                return Err(format!("Job {id} has already finished"));
            }
            if state.status == JobStatus::Cancelling {
                return Err(format!("Job {id} is already stopping"));
            }
            if state.timeout_forced {
                return Err(format!("Job {id} is already timing out"));
            }
            if state.background {
                return Err(format!("Job {id} is already in the background"));
            }
            if !matches!(state.origin, JobOrigin::ModelTool | JobOrigin::DirectShell) {
                return Err(format!("Job {id} cannot be promoted"));
            }
            state.background = true;
        }
        record.notify.notify_waiters();
        Ok(snapshot_record(id, &record).await)
    }

    pub async fn promotable_foreground_owned(&self, owner: JobOwner) -> Option<JobId> {
        let records = self
            .inner
            .jobs
            .lock()
            .await
            .iter()
            .map(|(id, record)| (*id, record.clone()))
            .collect::<Vec<_>>();
        let mut selected = None;
        for (id, record) in records {
            let state = record.state.lock().await;
            if state.owner == owner
                && state.status == JobStatus::Running
                && !state.background
                && !state.timeout_forced
                && matches!(state.origin, JobOrigin::ModelTool | JobOrigin::DirectShell)
                && selected
                    .as_ref()
                    .is_none_or(|(_, started_at)| state.started_at > *started_at)
            {
                selected = Some((id, state.started_at));
            }
        }
        selected.map(|(id, _)| id)
    }

    pub async fn mark_run_command_owned(&self, id: JobId, owner: JobOwner) -> Result<(), String> {
        let record = self
            .inner
            .jobs
            .lock()
            .await
            .get(&id)
            .cloned()
            .ok_or_else(|| format!("Unknown job: {id}"))?;
        ensure_owner(&record, owner).await?;
        let mut state = record.state.lock().await;
        if state.origin == JobOrigin::ModelTool {
            state.run_command = true;
        }
        Ok(())
    }

    pub async fn running_run_commands_owned(&self, owner: JobOwner) -> Vec<JobId> {
        let records = self
            .inner
            .jobs
            .lock()
            .await
            .iter()
            .map(|(id, record)| (*id, record.clone()))
            .collect::<Vec<_>>();
        let mut ids = Vec::new();
        for (id, record) in records {
            let state = record.state.lock().await;
            if state.owner == owner
                && state.run_command
                && state.status == JobStatus::Running
                && !state.background
                && !state.timeout_forced
            {
                ids.push(id);
            }
        }
        ids
    }

    pub async fn promote_for_steer_owned(
        &self,
        id: JobId,
        owner: JobOwner,
    ) -> Result<JobInfo, String> {
        let record = self
            .inner
            .jobs
            .lock()
            .await
            .get(&id)
            .cloned()
            .ok_or_else(|| format!("Unknown job: {id}"))?;
        ensure_owner(&record, owner).await?;
        record.state.lock().await.steer_detached = true;
        match self.promote_owned(id, owner).await {
            Ok(job) => Ok(job),
            Err(error) => {
                record.state.lock().await.steer_detached = false;
                Err(error)
            }
        }
    }

    pub async fn steer_detached_owned(&self, id: JobId, owner: JobOwner) -> bool {
        let Some(record) = self.inner.jobs.lock().await.get(&id).cloned() else {
            return false;
        };
        if ensure_owner(&record, owner).await.is_err() {
            return false;
        }
        let detached = record.state.lock().await.steer_detached;
        detached
    }

    /// Reserve explicit completion observation before waiting. Automatic
    /// delivery skips reserved jobs, closing the terminal-event race.
    pub async fn reserve_completion_await_owned(
        &self,
        id: JobId,
        owner: JobOwner,
    ) -> Result<(), String> {
        let record = self
            .inner
            .jobs
            .lock()
            .await
            .get(&id)
            .cloned()
            .ok_or_else(|| format!("Unknown job: {id}"))?;
        ensure_owner(&record, owner).await?;
        let mut state = record.state.lock().await;
        if state.origin == JobOrigin::ModelTool
            && state.completion_delivery == CompletionDelivery::Pending
        {
            state.completion_delivery = CompletionDelivery::AwaitReserved;
        }
        Ok(())
    }

    pub async fn finish_completion_await_owned(
        &self,
        id: JobId,
        owner: JobOwner,
        timed_out: bool,
    ) -> Result<JobInfo, String> {
        let record = self
            .inner
            .jobs
            .lock()
            .await
            .get(&id)
            .cloned()
            .ok_or_else(|| format!("Unknown job: {id}"))?;
        ensure_owner(&record, owner).await?;
        {
            let mut state = record.state.lock().await;
            if state.completion_delivery == CompletionDelivery::AwaitReserved {
                if state.status.is_terminal() || !timed_out {
                    state.completion_delivery = CompletionDelivery::AwaitDelivered;
                } else {
                    state.completion_delivery = CompletionDelivery::Pending;
                }
            }
        }
        Ok(snapshot_record(id, &record).await)
    }

    /// Atomically claims all completed, background, model-originated jobs for
    /// one host-authored continuation. Claimed jobs can never be claimed by an
    /// explicit await or another automatic continuation.
    pub async fn claim_completed_model_jobs_owned(&self, owner: JobOwner) -> Vec<JobInfo> {
        let records = self
            .inner
            .jobs
            .lock()
            .await
            .iter()
            .map(|(id, record)| (*id, record.clone()))
            .collect::<Vec<_>>();
        let mut claimed = Vec::new();
        for (id, record) in records {
            let claim = {
                let mut state = record.state.lock().await;
                if state.owner == owner
                    && state.origin == JobOrigin::ModelTool
                    && state.background
                    && state.status.is_terminal()
                    && state.completion_delivery == CompletionDelivery::Pending
                {
                    state.completion_delivery = CompletionDelivery::AutomaticDelivered;
                    true
                } else {
                    false
                }
            };
            if claim {
                claimed.push(snapshot_record(id, &record).await);
            }
        }
        claimed.sort_by_key(|job| job.elapsed);
        claimed
    }

    pub async fn active_model_background_jobs_owned(&self, owner: JobOwner) -> Vec<JobInfo> {
        let records = self
            .inner
            .jobs
            .lock()
            .await
            .iter()
            .map(|(id, record)| (*id, record.clone()))
            .collect::<Vec<_>>();
        let mut active = Vec::new();
        for (id, record) in records {
            let include = {
                let state = record.state.lock().await;
                state.owner == owner
                    && state.origin == JobOrigin::ModelTool
                    && state.background
                    && !state.status.is_terminal()
            };
            if include {
                active.push(snapshot_record(id, &record).await);
            }
        }
        active
    }

    pub async fn shutdown_model_background_jobs_owned(&self, owner: JobOwner) -> Vec<JobInfo> {
        let active = self.active_model_background_jobs_owned(owner).await;
        for job in &active {
            let _ = self.kill_owned(job.id, owner).await;
        }
        let mut outcomes = Vec::with_capacity(active.len());
        for job in active {
            if let Ok(Ok(outcome)) =
                tokio::time::timeout(Duration::from_secs(2), self.await_job_owned(job.id, owner))
                    .await
            {
                outcomes.push(outcome);
            }
        }
        outcomes
    }

    #[allow(dead_code)] // ownerless compatibility wrapper
    pub async fn write_stdin(&self, id: JobId, input: &str) -> Result<(), String> {
        self.write_stdin_owned(id, input, JobOwner::process()).await
    }

    pub async fn write_stdin_owned(
        &self,
        id: JobId,
        input: &str,
        owner: JobOwner,
    ) -> Result<(), String> {
        let record = self
            .inner
            .jobs
            .lock()
            .await
            .get(&id)
            .cloned()
            .ok_or_else(|| format!("Unknown job: {id}"))?;
        ensure_owner(&record, owner).await?;
        if record.state.lock().await.status != JobStatus::Running {
            return Err(format!("Job {id} is not running"));
        }
        let mut stdin = record.stdin.lock().await;
        let stdin = stdin
            .as_mut()
            .ok_or_else(|| format!("Job {id} stdin is closed"))?;
        stdin
            .write_all(input.as_bytes())
            .await
            .map_err(|error| format!("Unable to write job stdin: {error}"))?;
        stdin
            .flush()
            .await
            .map_err(|error| format!("Unable to flush job stdin: {error}"))
    }

    #[allow(dead_code)] // ownerless compatibility wrapper
    pub async fn kill(&self, id: JobId) -> Result<(), String> {
        self.kill_owned(id, JobOwner::process()).await
    }

    pub async fn kill_owned(&self, id: JobId, owner: JobOwner) -> Result<(), String> {
        self.cancel_owned(id, owner, false).await
    }

    async fn cancel_owned(
        &self,
        id: JobId,
        owner: JobOwner,
        foreground_only: bool,
    ) -> Result<(), String> {
        let record = self
            .inner
            .jobs
            .lock()
            .await
            .get(&id)
            .cloned()
            .ok_or_else(|| format!("Unknown job: {id}"))?;
        ensure_owner(&record, owner).await?;
        {
            let mut state = record.state.lock().await;
            if state.status.is_terminal() || (foreground_only && state.background) {
                return Ok(());
            }
            state.status = JobStatus::Cancelling;
        }
        let _ = self.inner.events.send(JobEvent::Status {
            id,
            status: JobStatus::Cancelling,
        });
        terminate_child(&record).await;
        Ok(())
    }

    pub async fn stop_and_await_owned(
        &self,
        id: JobId,
        owner: JobOwner,
        grace: Duration,
    ) -> Result<JobInfo, String> {
        if grace > Duration::from_secs(300) {
            return Err("grace_secs must be between 0 and 300".into());
        }
        let record = self
            .inner
            .jobs
            .lock()
            .await
            .get(&id)
            .cloned()
            .ok_or_else(|| format!("Unknown job: {id}"))?;
        ensure_owner(&record, owner).await?;
        {
            let mut state = record.state.lock().await;
            if state.status.is_terminal() {
                drop(state);
                return Ok(snapshot_record(id, &record).await);
            }
            state.status = JobStatus::Cancelling;
        }
        let _ = self.inner.events.send(JobEvent::Status {
            id,
            status: JobStatus::Cancelling,
        });
        terminate_child_gracefully(&record).await;
        if !grace.is_zero()
            && tokio::time::timeout(grace, wait_for_terminal(&record))
                .await
                .is_ok()
        {
            return Ok(snapshot_record(id, &record).await);
        }
        terminate_child(&record).await;
        tokio::time::timeout(Duration::from_secs(5), wait_for_terminal(&record))
            .await
            .map_err(|_| format!("Job {id} did not terminate after process-group escalation"))?;
        Ok(snapshot_record(id, &record).await)
    }

    pub async fn shutdown(&self) {
        let records = self
            .inner
            .jobs
            .lock()
            .await
            .iter()
            .map(|(id, record)| (*id, record.clone()))
            .collect::<Vec<_>>();
        let mut active = Vec::new();
        for (id, record) in records {
            let state = record.state.lock().await;
            if !state.status.is_terminal() {
                active.push((id, state.owner));
            }
        }
        for (id, owner) in &active {
            let _ = self.kill_owned(*id, *owner).await;
        }
        for (id, owner) in active {
            let _ =
                tokio::time::timeout(Duration::from_secs(2), self.await_job_owned(id, owner)).await;
        }
    }
}

fn job_temporary_directory(
    temp_root: &std::path::Path,
    owner: &JobOwner,
) -> Result<std::path::PathBuf, String> {
    // Commands in one session share a temporary directory. A later command
    // can run a binary an earlier command compiled into `$TMPDIR`. A private
    // directory per command made that path disappear (exit 127).
    if let Some(session_id) = owner.session_id {
        return ensure_session_temporary_directory_in(temp_root, session_id);
    }
    let path = temp_root.join(format!("ca-job-{}", Uuid::new_v4()));
    std::fs::create_dir(&path)
        .map_err(|error| format!("Error creating job temporary directory: {error}"))?;
    Ok(path)
}

fn discard_unused_job_temp(path: &std::path::Path) {
    if path
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with("ca-job-"))
    {
        let _ = std::fs::remove_dir_all(path);
    }
}

fn cleanup_job_temp(path: &std::path::Path) {
    if path
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with("ca-job-"))
    {
        let _ = std::fs::remove_dir_all(path);
    }
}

const SESSION_TEMP_PREFIX: &str = "ca-session-";
const SESSION_TEMP_OWNER_FILE: &str = ".ca-owner";

static SESSION_TEMP_OWNERS: LazyLock<
    std::sync::Mutex<std::collections::HashMap<(std::path::PathBuf, Uuid), std::fs::File>>,
> = LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

fn session_temporary_directory_path(
    temp_root: &std::path::Path,
    session_id: Uuid,
) -> std::path::PathBuf {
    temp_root.join(format!("{SESSION_TEMP_PREFIX}{session_id}"))
}

fn session_temp_owner_key(
    temp_root: &std::path::Path,
    session_id: Uuid,
) -> (std::path::PathBuf, Uuid) {
    let root = std::fs::canonicalize(temp_root).unwrap_or_else(|_| temp_root.to_path_buf());
    (root, session_id)
}

fn current_uid() -> Option<u32> {
    #[cfg(unix)]
    {
        Some(unsafe { libc::getuid() })
    }
    #[cfg(not(unix))]
    {
        None
    }
}

fn metadata_owned_by_current_user(metadata: &std::fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        current_uid().is_some_and(|uid| metadata.uid() == uid)
    }
    #[cfg(not(unix))]
    {
        let _ = metadata;
        true
    }
}

fn parse_session_temp_name(name: &str) -> Option<Uuid> {
    name.strip_prefix(SESSION_TEMP_PREFIX)
        .and_then(|rest| Uuid::parse_str(rest).ok())
}

fn ensure_session_temporary_directory_in(
    temp_root: &std::path::Path,
    session_id: Uuid,
) -> Result<std::path::PathBuf, String> {
    let path = session_temporary_directory_path(temp_root, session_id);
    match std::fs::symlink_metadata(&path) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            return Err("Session temporary directory path is a symlink".into());
        }
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => {
            return Err("Session temporary directory path is not a directory".into());
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            std::fs::create_dir(&path)
                .map_err(|error| format!("Error creating session temporary directory: {error}"))?;
        }
        Err(error) => {
            return Err(format!(
                "Error creating session temporary directory: {error}"
            ));
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700));
    }
    hold_session_temp_owner(temp_root, session_id, &path)?;
    Ok(path)
}

fn hold_session_temp_owner(
    temp_root: &std::path::Path,
    session_id: Uuid,
    directory: &std::path::Path,
) -> Result<(), String> {
    let key = session_temp_owner_key(temp_root, session_id);
    let mut owners = SESSION_TEMP_OWNERS
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    if owners.contains_key(&key) {
        return Ok(());
    }
    let owner_path = directory.join(SESSION_TEMP_OWNER_FILE);
    if let Ok(metadata) = std::fs::symlink_metadata(&owner_path) {
        if metadata.file_type().is_symlink() || !metadata.is_file() {
            return Err("Session temporary directory owner lock is not a regular file".into());
        }
    }
    let file = open_session_temp_owner(&owner_path)
        .map_err(|error| format!("Error locking session temporary directory: {error}"))?;
    lock_session_temp_owner(&file)
        .map_err(|error| format!("Error locking session temporary directory: {error}"))?;
    owners.insert(key, file);
    Ok(())
}

fn open_session_temp_owner(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
    }
    options.open(path)
}

fn lock_session_temp_owner(file: &std::fs::File) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
            return Ok(());
        }
        Err(std::io::Error::last_os_error())
    }
    #[cfg(not(unix))]
    {
        let _ = file;
        Ok(())
    }
}

fn session_temp_owner_is_held(directory: &std::path::Path) -> bool {
    let owner_path = directory.join(SESSION_TEMP_OWNER_FILE);
    let Ok(metadata) = std::fs::symlink_metadata(&owner_path) else {
        return false;
    };
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return true;
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
    }
    let Ok(file) = options.open(&owner_path) else {
        return true;
    };
    match lock_session_temp_owner(&file) {
        Ok(()) => false,
        Err(_) => true,
    }
}

fn release_session_temp_owner(temp_root: &std::path::Path, session_id: Uuid) {
    let key = session_temp_owner_key(temp_root, session_id);
    SESSION_TEMP_OWNERS
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .remove(&key);
}

fn remove_session_temporary_directory_if_safe(path: &std::path::Path) {
    let Ok(metadata) = std::fs::symlink_metadata(path) else {
        return;
    };
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return;
    }
    if !metadata_owned_by_current_user(&metadata) {
        return;
    }
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return;
    };
    if parse_session_temp_name(name).is_none() {
        return;
    }
    let _ = std::fs::remove_dir_all(path);
}

pub(crate) fn close_session_temporary_directory(session_id: Uuid) {
    close_session_temporary_directory_in(&std::env::temp_dir(), session_id);
}

pub(crate) fn close_session_temporary_directory_in(temp_root: &std::path::Path, session_id: Uuid) {
    release_session_temp_owner(temp_root, session_id);
    remove_session_temporary_directory_if_safe(&session_temporary_directory_path(
        temp_root, session_id,
    ));
}

pub(crate) fn sweep_stale_session_temporary_directories() {
    let _ = sweep_stale_session_temporary_directories_in(
        &std::env::temp_dir(),
        &session_access_scopes_for_sweep(),
    );
}

fn session_access_scopes_for_sweep() -> Vec<crate::session_access::SessionAccessCoordinator> {
    let Ok(paths) = crate::runtime::RuntimePaths::discover() else {
        return Vec::new();
    };
    let mut scopes = vec![crate::session_access::SessionAccessCoordinator::new(
        paths.data_dir.clone(),
    )];
    if let Ok(entries) = std::fs::read_dir(paths.data_dir.join("profiles")) {
        for entry in entries.flatten() {
            let path = entry.path();
            if std::fs::symlink_metadata(&path)
                .map(|metadata| metadata.is_dir() && !metadata.file_type().is_symlink())
                .unwrap_or(false)
            {
                scopes.push(crate::session_access::SessionAccessCoordinator::new(path));
            }
        }
    }
    scopes
}

pub(crate) fn sweep_stale_session_temporary_directories_in(
    temp_root: &std::path::Path,
    access: &[crate::session_access::SessionAccessCoordinator],
) -> usize {
    let entries = match std::fs::read_dir(temp_root) {
        Ok(entries) => entries,
        Err(_) => return 0,
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(metadata) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if metadata.file_type().is_symlink() || !metadata.is_dir() {
            continue;
        }
        if !metadata_owned_by_current_user(&metadata) {
            continue;
        }
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        let Some(session_id) = parse_session_temp_name(name) else {
            continue;
        };
        if session_temporary_directory_is_live(temp_root, session_id, &path, access) {
            continue;
        }
        if std::fs::remove_dir_all(&path).is_ok() {
            removed += 1;
        }
    }
    removed
}

fn session_temporary_directory_is_live(
    temp_root: &std::path::Path,
    session_id: Uuid,
    directory: &std::path::Path,
    access: &[crate::session_access::SessionAccessCoordinator],
) -> bool {
    let key = session_temp_owner_key(temp_root, session_id);
    if SESSION_TEMP_OWNERS
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .contains_key(&key)
    {
        return true;
    }
    if session_temp_owner_is_held(directory) {
        return true;
    }
    access
        .iter()
        .any(|coordinator| coordinator.writer_is_held(session_id))
}

impl JobManager {
    pub async fn shutdown_owned(&self, owner: JobOwner) {
        let records = self
            .inner
            .jobs
            .lock()
            .await
            .iter()
            .map(|(id, record)| (*id, record.clone()))
            .collect::<Vec<_>>();
        let mut active = Vec::new();
        for (id, record) in records {
            let state = record.state.lock().await;
            if state.owner == owner && !state.status.is_terminal() {
                active.push(id);
            }
        }
        for id in &active {
            let _ = self.kill_owned(*id, owner).await;
        }
        for id in active {
            let _ =
                tokio::time::timeout(Duration::from_secs(2), self.await_job_owned(id, owner)).await;
        }
    }

    pub async fn close_session_after_jobs(&self, owner: JobOwner) {
        self.shutdown_owned(owner).await;
        if let Some(session_id) = owner.session_id {
            close_session_temporary_directory_in(&self.inner.temp_root, session_id);
        }
    }
}

impl Default for JobManager {
    fn default() -> Self {
        Self::new()
    }
}

fn note_job_output(state: &mut JobState, now: Instant) {
    let quiet = now.saturating_duration_since(state.last_output_at);
    if quiet >= QUIET_OUTPUT_THRESHOLD {
        state.resumed_after = Some(quiet);
    }
    state.last_output_at = now;
}

fn output_activity_snapshot(
    state: &JobState,
    now: Instant,
) -> (Option<Duration>, Option<Duration>) {
    if state.status.is_terminal() {
        return (None, None);
    }
    let quiet = now.saturating_duration_since(state.last_output_at);
    if quiet >= QUIET_OUTPUT_THRESHOLD {
        (Some(quiet), None)
    } else {
        (None, state.resumed_after)
    }
}

async fn snapshot_record(id: JobId, record: &JobRecord) -> JobInfo {
    let state = record.state.lock().await;
    if let Some(retired) = &state.retired {
        return (**retired).clone();
    }
    let (quiet_for, resumed_after) = output_activity_snapshot(&state, record.clock.now());
    JobInfo {
        id,
        command: state.command.clone(),
        cwd: state.cwd.clone(),
        protected_sources: state.protected_sources,
        status: state.status,
        elapsed: state
            .finished_at
            .unwrap_or_else(Instant::now)
            .duration_since(state.started_at),
        stdout: state.stdout.render("stdout"),
        stderr: state.stderr.render("stderr"),
        stdout_omitted_bytes: state.stdout.omitted_bytes(),
        stderr_omitted_bytes: state.stderr.omitted_bytes(),
        background: state.background,
        quiet_for,
        resumed_after,
        log_artifact: match &record.log_capture {
            Some(capture) => capture.receipt().await,
            None => record.log_capture_error.as_ref().map(|error| {
                crate::inference_artifacts::JobLogArtifact {
                    artifact_id: String::new(),
                    stdout_bytes: 0,
                    stderr_bytes: 0,
                    total_bytes: 0,
                    complete: false,
                    error: Some(error.clone()),
                }
            }),
        },
    }
}

async fn ensure_owner(record: &JobRecord, owner: JobOwner) -> Result<(), String> {
    if record.state.lock().await.owner == owner {
        Ok(())
    } else {
        Err("Job belongs to a different run or session".into())
    }
}

async fn set_terminal_status(inner: &Inner, id: JobId, record: &Arc<JobRecord>, status: JobStatus) {
    if let Some(capture) = &record.log_capture {
        capture.finish_terminal(status).await;
    }
    let timing = {
        let mut state = record.state.lock().await;
        state.status = status;
        state.finished_at = Some(Instant::now());
        state.keep_awake_lease.take();
        state.workspace_activity_lease.take();
        let elapsed = state
            .finished_at
            .unwrap_or_else(Instant::now)
            .duration_since(state.started_at);
        (
            state.command.clone(),
            state.cwd.clone(),
            elapsed,
            state.status,
            state.stdout.render("stdout"),
            state.stderr.render("stderr"),
        )
    };
    record_finished_job_timing(
        id, &timing.0, &timing.1, timing.2, timing.3, &timing.4, &timing.5,
    );
    inner.retire_finished(id, record).await;
    record.notify.notify_waiters();
    let _ = inner.events.send(JobEvent::Status { id, status });
}

impl Inner {
    /// Replace a terminal, fully drained record with its immutable snapshot so
    /// the registry stays bounded and a finished job cannot pin live capture
    /// state. Retirement is idempotent and races with a concurrent snapshot.
    async fn retire_finished(&self, id: JobId, record: &Arc<JobRecord>) {
        if record.readers_remaining.load(Ordering::Acquire) != 0 {
            return;
        }
        if !record.state.lock().await.status.is_terminal() {
            return;
        }
        let info = snapshot_record(id, record).await;
        {
            let mut state = record.state.lock().await;
            if !state.status.is_terminal() || state.retired.is_some() {
                return;
            }
            if record.readers_remaining.load(Ordering::Acquire) != 0 {
                return;
            }
            state.retired = Some(Box::new(info));
            state.stdout = BoundedText::new(0);
            state.stderr = BoundedText::new(0);
        }
        let mut jobs = self.jobs.lock().await;
        if !jobs
            .get(&id)
            .is_some_and(|entry| Arc::ptr_eq(entry, record))
        {
            return;
        }
        let mut finished_order = self.finished_order.lock().await;
        finished_order.push_back(id);
        while finished_order.len() > FINISHED_RETAINED {
            let Some(oldest) = finished_order.pop_front() else {
                break;
            };
            jobs.remove(&oldest);
        }
    }
}

async fn wait_for_terminal(record: &JobRecord) {
    loop {
        let notified = record.notify.notified();
        if record.state.lock().await.status.is_terminal() {
            return;
        }
        notified.await;
    }
}

/// Wait for both pipe readers to finish after the child exits. Bounded so a
/// reader that never returns cannot hold the terminal transition open.
async fn drain_readers(record: &JobRecord) {
    let wait = async {
        while record.readers_remaining.load(Ordering::Acquire) != 0 {
            let notified = record.readers_notify.notified();
            if record.readers_remaining.load(Ordering::Acquire) == 0 {
                break;
            }
            notified.await;
        }
    };
    if tokio::time::timeout(READER_DRAIN_TIMEOUT, wait)
        .await
        .is_err()
    {
        if let Some(capture) = &record.log_capture {
            capture.mark_read_error().await;
        }
    }
}

async fn terminate_child_gracefully(record: &JobRecord) {
    let mut child = record.child.lock().await;
    if let Some(child) = child.as_mut() {
        #[cfg(unix)]
        if let Some(pid) = child.id() {
            if record.independent_process_group {
                signal_process_group(pid, nix::sys::signal::Signal::SIGTERM);
            } else if let Ok(pid) = i32::try_from(pid) {
                let _ = nix::sys::signal::kill(
                    nix::unistd::Pid::from_raw(pid),
                    nix::sys::signal::Signal::SIGTERM,
                );
            }
        }
        #[cfg(not(unix))]
        let _ = child.start_kill();
    }
}

async fn terminate_child(record: &JobRecord) {
    let mut child = record.child.lock().await;
    if let Some(child) = child.as_mut() {
        #[cfg(unix)]
        if let Some(pid) = child.id().filter(|_| record.independent_process_group) {
            signal_process_group(pid, nix::sys::signal::Signal::SIGKILL);
        }
        let _ = child.start_kill();
    }
}

#[cfg(unix)]
fn signal_process_group(pid: u32, signal: nix::sys::signal::Signal) {
    if let Ok(pid) = i32::try_from(pid) {
        let _ = nix::sys::signal::killpg(nix::unistd::Pid::from_raw(pid), signal);
    }
}

#[derive(Debug)]
struct BoundedText {
    head: Vec<u8>,
    tail: Vec<u8>,
    total_bytes: usize,
    capacity: usize,
    filter_carry: Vec<u8>,
}
impl BoundedText {
    fn new(capacity: usize) -> Self {
        Self {
            head: Vec::new(),
            tail: Vec::new(),
            total_bytes: 0,
            capacity,
            filter_carry: Vec::new(),
        }
    }
    fn push(&mut self, bytes: &[u8]) {
        if crate::provider_filter::scan_outbound_chunk(&mut self.filter_carry, bytes).is_err() {
            self.head.clear();
            self.tail.clear();
            self.total_bytes = 0;
            self.filter_carry.clear();
            return;
        }
        self.total_bytes = self.total_bytes.saturating_add(bytes.len());
        let head_capacity = self.capacity.div_ceil(2);
        let tail_capacity = self.capacity / 2;
        let head_remaining = head_capacity.saturating_sub(self.head.len());
        self.head
            .extend_from_slice(&bytes[..bytes.len().min(head_remaining)]);
        self.tail.extend_from_slice(bytes);
        if self.tail.len() > tail_capacity {
            let remove = self.tail.len() - tail_capacity;
            self.tail.drain(..remove);
        }
    }

    fn omitted_bytes(&self) -> usize {
        self.total_bytes.saturating_sub(self.capacity)
    }

    fn render(&self, label: &str) -> String {
        if self.total_bytes <= self.capacity {
            let suffix_len = self.total_bytes.saturating_sub(self.head.len());
            let mut full = self.head.clone();
            if suffix_len > 0 {
                full.extend_from_slice(&self.tail[self.tail.len() - suffix_len..]);
            }
            return String::from_utf8_lossy(&full).into_owned();
        }
        let omitted = self.omitted_bytes();
        format!(
            "{}\n[… {label}: {omitted} bytes omitted …]\n{}",
            String::from_utf8_lossy(&self.head),
            String::from_utf8_lossy(&self.tail)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn isolated_job_cwd() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    fn job_cwd(dir: &tempfile::TempDir) -> String {
        dir.path().to_string_lossy().into_owned()
    }

    fn job_roots(dir: &tempfile::TempDir) -> Vec<std::path::PathBuf> {
        vec![std::fs::canonicalize(dir.path()).unwrap()]
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn privacy_command_workspace_retains_admitted_invocation_and_terminal_evidence() {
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

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn privacy_model_shell_is_read_only_despite_off_mode_and_broad_grants() {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("project");
        let output = root.path().join("output");
        std::fs::create_dir(&workspace).unwrap();
        std::fs::create_dir(&output).unwrap();
        let source = workspace.join("source.txt");
        std::fs::write(&source, "protected-original").unwrap();
        let session_id = Uuid::new_v4();
        let context = crate::privacy::Context::open(
            root.path().join("profile"),
            workspace.clone(),
            session_id,
            None,
        )
        .unwrap();
        context
            .save_policy(crate::privacy::policy::Policy {
                enabled: true,
                ..context.policy()
            })
            .unwrap();
        let owner = JobOwner::new(Some(session_id));
        let manager = JobManager::new();
        let roots = vec![root.path().to_path_buf(), workspace.clone(), output];
        let read = manager
            .start_sandboxed_owned_with_origin(
                "cat source.txt",
                workspace.to_string_lossy(),
                false,
                Duration::from_secs(3),
                roots.clone(),
                false,
                crate::sandbox::SandboxMode::Off,
                owner,
                JobOrigin::ModelTool,
            )
            .await
            .unwrap();
        let read = manager.await_job_owned(read, owner).await.unwrap();
        assert_eq!(read.status, JobStatus::Completed { exit_code: 0 });
        assert_eq!(read.stdout, "protected-original");
        let write = manager
            .start_sandboxed_owned_with_origin(
                "printf changed > source.txt",
                workspace.to_string_lossy(),
                false,
                Duration::from_secs(3),
                roots.clone(),
                false,
                crate::sandbox::SandboxMode::Off,
                owner,
                JobOrigin::ModelTool,
            )
            .await
            .unwrap();
        let write = manager.await_job_owned(write, owner).await.unwrap();
        assert_eq!(write.status, JobStatus::Completed { exit_code: 0 });
        assert_eq!(std::fs::read_to_string(&source).unwrap(), "changed");
        // Host verification retains its existing explicit authority.
        let host = manager
            .start_sandboxed_owned_with_origin(
                "printf host > host-authority.txt",
                workspace.to_string_lossy(),
                false,
                Duration::from_secs(3),
                roots,
                false,
                crate::sandbox::SandboxMode::PolicyOnly,
                owner,
                JobOrigin::Internal,
            )
            .await
            .unwrap();
        assert_eq!(
            manager.await_job_owned(host, owner).await.unwrap().status,
            JobStatus::Completed { exit_code: 0 }
        );
        assert_eq!(
            std::fs::read_to_string(workspace.join("host-authority.txt")).unwrap(),
            "host"
        );
        assert!(!context.enabled());
    }

    #[cfg(unix)]
    #[test]
    fn inherited_worker_containment_requires_the_admitted_group() {
        let group = nix::unistd::getpgrp().as_raw();
        assert!(validate_inherited_worker_group(group).is_ok());
        assert!(validate_inherited_worker_group(0).is_err());
        assert!(validate_inherited_worker_group(1).is_err());
        assert!(validate_inherited_worker_group(group.saturating_add(1)).is_err());
    }

    #[tokio::test]
    async fn workspace_restore_blocks_native_command_before_process_spawn() {
        let root = tempfile::tempdir().unwrap();
        let roots = vec![root.path().to_path_buf()];
        let store = crate::recovery::RecoveryStore::new(root.path().join("unused-profile"));
        let restore = store.try_workspace_restore(&roots).unwrap();
        let manager = JobManager::new();
        let result = manager
            .start_sandboxed(
                "printf started > process-started",
                root.path().to_string_lossy(),
                false,
                Duration::from_secs(2),
                roots.clone(),
                false,
                crate::sandbox::SandboxMode::PolicyOnly,
            )
            .await;
        if let Ok(id) = result.as_ref() {
            manager.await_job(*id).await.unwrap();
        }
        assert!(
            result.is_err(),
            "native command escaped active workspace restore"
        );
        assert!(!root.path().join("process-started").exists());
        drop(restore);
        assert!(!root.path().join("unused-profile").exists());
    }

    #[tokio::test]
    async fn native_command_retains_workspace_activity_until_terminal_status() {
        let root = tempfile::tempdir().unwrap();
        let roots = vec![root.path().to_path_buf()];
        let store = crate::recovery::RecoveryStore::new(root.path().join("unused-profile"));
        let manager = JobManager::new();
        let id = manager
            .start_sandboxed(
                "while [ ! -e release-command ]; do sleep 0.02; done",
                root.path().to_string_lossy(),
                true,
                Duration::from_secs(2),
                roots.clone(),
                false,
                crate::sandbox::SandboxMode::PolicyOnly,
            )
            .await
            .unwrap();
        let restore = store.try_workspace_restore(&roots);
        std::fs::write(root.path().join("release-command"), "release").unwrap();
        let result = tokio::time::timeout(Duration::from_secs(2), manager.await_job(id))
            .await
            .unwrap()
            .unwrap();
        assert!(result.status.is_terminal());
        assert!(
            restore.is_err(),
            "live native command released workspace ownership"
        );
        assert!(store.try_workspace_restore(&roots).is_ok());
        assert!(!root.path().join("unused-profile").exists());
    }

    fn experiment_policy(root: &std::path::Path) -> JobExecutionPolicy {
        let home = root.join("home");
        let cargo_home = root.join("cargo-home");
        let cargo_target = root.join("cargo-target");
        for path in [&home, &cargo_home, &cargo_target] {
            std::fs::create_dir_all(path).unwrap();
        }
        JobExecutionPolicy::experiment_clean(home, cargo_home, cargo_target).unwrap()
    }

    #[tokio::test]
    async fn experiment_environment_is_closed_and_redacted() {
        let root = tempfile::tempdir().unwrap();
        let policy = experiment_policy(root.path());
        assert_eq!(
            format!("{policy:?}"),
            "JobExecutionPolicy { environment: \"experiment_clean\", hide_other_processes: true, authorized_command: None, effective_network_allowed: false }"
        );

        let mut command = Command::new("/usr/bin/env");
        command.env("RND_FAKE_SECRET", "must-not-survive");
        policy.apply(&mut command, root.path());
        let output = command.output().await.unwrap();
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert!(output.status.success(), "{stdout}");
        assert!(!stdout.contains("RND_FAKE_SECRET"));
        assert!(!stdout.contains("must-not-survive"));
        for expected in [
            "CARGO_NET_OFFLINE=true",
            "CARGO_BUILD_JOBS=1",
            "GIT_CONFIG_NOSYSTEM=1",
            "GIT_CONFIG_GLOBAL=/dev/null",
            "LC_ALL=C",
            "LANG=C",
            "TZ=UTC",
        ] {
            assert!(stdout.lines().any(|line| line == expected), "{stdout}");
        }
    }

    #[test]
    fn authorized_command_analysis_finds_only_literal_command_positions() {
        assert!(command_has_literal_program(
            "cargo fmt --all --check && cargo build",
            "cargo"
        ));
        assert!(command_has_literal_program(
            "FOO=bar /opt/homebrew/bin/cargo build",
            "cargo"
        ));
        assert!(!command_has_literal_program("printf cargo", "cargo"));
        assert!(!command_has_literal_program("$TOOL build", "cargo"));
        assert_eq!(
            literal_absolute_programs("/definitely/missing/tool arg"),
            Vec::<std::path::PathBuf>::new()
        );
    }

    #[tokio::test]
    async fn ordinary_cargo_policy_is_offline_and_uses_read_only_registry_only() {
        let policy = JobExecutionPolicy::default()
            .for_authorized_command("cargo fmt --all --check && cargo build", false);
        let mut writable = Vec::new();
        let mut read_only = Vec::new();
        policy.extend_sandbox_roots(&mut writable, &mut read_only);
        assert_eq!(writable, [std::path::PathBuf::from("/tmp")]);
        #[cfg(not(target_os = "freebsd"))]
        assert!(read_only.contains(&std::path::PathBuf::from("/")));
        #[cfg(target_os = "freebsd")]
        {
            assert!(!read_only.contains(&std::path::PathBuf::from("/")));
            for path in ca_automation::freebsd_sandbox::system_reads() {
                assert!(read_only.contains(&path));
            }
        }
        if let Some(registry) = cargo_registry_root() {
            assert!(read_only.contains(&registry));
            assert!(!read_only.iter().any(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with("credentials") || name == "config.toml")
            }));
        }
        let root = tempfile::tempdir().unwrap();
        let mut command = Command::new("/usr/bin/env");
        policy.apply(&mut command, root.path());
        let output = command.output().await.unwrap();
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert!(stdout.lines().any(|line| line == "CARGO_NET_OFFLINE=true"));
        for variable in ["TMPDIR", "TMP", "TEMP"] {
            assert!(
                stdout
                    .lines()
                    .any(|line| line == format!("{variable}={}", root.path().display())),
                "{variable} did not use the private job directory"
            );
        }
        assert!(stdout.lines().any(|line| {
            line == format!(
                "CLANG_MODULE_CACHE_PATH={}",
                root.path().join("clang-module-cache").display()
            )
        }));
    }

    #[tokio::test]
    async fn admitted_child_environment_drops_credential_overlays() {
        let root = tempfile::tempdir().unwrap();
        let readable = root.path().join("src");
        let writable = root.path().join("out");
        std::fs::create_dir(&readable).unwrap();
        std::fs::create_dir(&writable).unwrap();
        let policy = JobExecutionPolicy::admitted_child(
            vec![readable.clone()],
            vec![writable.clone()],
            vec![std::path::PathBuf::from("/usr/bin")],
        );
        let mut writable_roots = vec![std::path::PathBuf::from("/workspace")];
        let mut read_only = vec![std::path::PathBuf::from("/")];
        policy.extend_sandbox_roots(&mut writable_roots, &mut read_only);
        assert_eq!(writable_roots, vec![writable]);
        assert!(read_only.contains(&readable));
        assert!(read_only.contains(&std::path::PathBuf::from("/usr/bin")));
        assert!(!policy.grants_host_credentials());
        assert_eq!(policy.clone().with_proxy_port(9).proxy_port(), Some(9));
        assert!(JobExecutionPolicy::default().grants_host_credentials());
        assert!(!read_only.contains(&std::path::PathBuf::from("/")));
        assert!(!writable_roots
            .iter()
            .any(|path| path == std::path::Path::new("/tmp")));

        let mut command = Command::new("/usr/bin/env");
        policy.apply(&mut command, root.path());
        command.env("HOME", "/Users/victim");
        command.env("SSH_AUTH_SOCK", "/tmp/ssh-agent.sock");
        command.env("NO_PROXY", "*");
        command.env("DYLD_INSERT_LIBRARIES", "/tmp/evil.dylib");
        command.env("LD_PRELOAD", "/tmp/evil.so");
        command.env("CC", "ccache");
        command.env("CARGO_HOME", "/Users/victim/.cargo");
        policy.seal_after_overlay(&mut command, root.path());
        let output = command.output().await.unwrap();
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert!(output.status.success(), "{stdout}");
        assert!(!stdout.contains("victim"));
        assert!(!stdout.contains("SSH_AUTH_SOCK"));
        assert!(!stdout.contains("NO_PROXY"));
        assert!(!stdout.contains("DYLD_INSERT_LIBRARIES"));
        assert!(!stdout.contains("LD_PRELOAD"));
        assert!(!stdout.contains("CC="));
        assert!(!stdout.contains("CARGO_HOME"));
        assert!(stdout.contains(&format!("HOME={}", root.path().join("home").display())));
    }

    #[tokio::test]
    async fn session_commands_share_one_temporary_directory() {
        let temp_root = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let manager = JobManager::with_temp_root(temp_root.path().to_path_buf());
        let owner = JobOwner::new(Some(Uuid::new_v4()));
        let cwd = root.path().to_string_lossy().to_string();
        let roots = vec![root.path().to_path_buf()];
        let first = manager
            .start_sandboxed_owned(
                "mkdir -p \"$TMPDIR/build\" && printf '%s\\n' '#!/bin/sh' 'echo shared' > \"$TMPDIR/build/tool\" && chmod +x \"$TMPDIR/build/tool\" && printf '%s' \"$TMPDIR\"",
                cwd.clone(),
                false,
                Duration::from_secs(3),
                roots.clone(),
                false,
                crate::sandbox::SandboxMode::PolicyOnly,
                owner,
            )
            .await
            .unwrap();
        let first = manager.await_job_owned(first, owner).await.unwrap();
        assert!(
            matches!(first.status, JobStatus::Completed { exit_code: 0 }),
            "{} {}",
            first.stdout,
            first.stderr
        );
        let shared = std::path::PathBuf::from(first.stdout.trim());
        assert!(
            shared
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("ca-session-")),
            "{}",
            first.stdout
        );
        assert!(shared.join("build/tool").is_file());
        let second = manager
            .start_sandboxed_owned(
                "\"$TMPDIR/build/tool\"",
                cwd,
                false,
                Duration::from_secs(3),
                roots,
                false,
                crate::sandbox::SandboxMode::PolicyOnly,
                owner,
            )
            .await
            .unwrap();
        let second = manager.await_job_owned(second, owner).await.unwrap();
        assert!(
            matches!(second.status, JobStatus::Completed { exit_code: 0 }),
            "{} {}",
            second.stdout,
            second.stderr
        );
        assert!(second.stdout.contains("shared"), "{}", second.stdout);
        manager.close_session_after_jobs(owner).await;
        assert!(!shared.exists());
    }

    #[tokio::test]
    async fn session_close_removes_its_temporary_directory() {
        let temp_root = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let manager = JobManager::with_temp_root(temp_root.path().to_path_buf());
        let session_id = Uuid::new_v4();
        let owner = JobOwner::new(Some(session_id));
        let id = manager
            .start_sandboxed_owned(
                "printf '%s' \"$TMPDIR\"",
                workspace.path().to_string_lossy().to_string(),
                false,
                Duration::from_secs(3),
                vec![workspace.path().to_path_buf()],
                false,
                crate::sandbox::SandboxMode::PolicyOnly,
                owner,
            )
            .await
            .unwrap();
        let job = manager.await_job_owned(id, owner).await.unwrap();
        assert!(matches!(job.status, JobStatus::Completed { exit_code: 0 }));
        let shared = std::path::PathBuf::from(job.stdout.trim());
        assert!(shared.starts_with(temp_root.path()));
        assert!(shared.is_dir());
        manager.close_session_after_jobs(owner).await;
        assert!(!shared.exists());
    }

    #[tokio::test]
    async fn live_session_temp_directory_survives_startup_sweep() {
        let temp_root = tempfile::tempdir().unwrap();
        let profile = tempfile::tempdir().unwrap();
        let access = crate::session_access::SessionAccessCoordinator::new(profile.path());
        let session_id = Uuid::new_v4();
        let _lease = access.try_writer(session_id).unwrap();
        let path = temp_root.path().join(format!("ca-session-{session_id}"));
        std::fs::create_dir(&path).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        std::fs::write(path.join("kept"), b"live").unwrap();
        let removed = sweep_stale_session_temporary_directories_in(
            temp_root.path(),
            std::slice::from_ref(&access),
        );
        assert_eq!(removed, 0);
        assert!(path.join("kept").is_file());
    }

    #[tokio::test]
    async fn stale_session_temp_directory_is_removed_by_startup_sweep() {
        let temp_root = tempfile::tempdir().unwrap();
        let profile = tempfile::tempdir().unwrap();
        let access = crate::session_access::SessionAccessCoordinator::new(profile.path());
        let session_id = Uuid::new_v4();
        let path = temp_root.path().join(format!("ca-session-{session_id}"));
        std::fs::create_dir(&path).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        std::fs::write(path.join("stale"), b"gone").unwrap();
        let removed = sweep_stale_session_temporary_directories_in(
            temp_root.path(),
            std::slice::from_ref(&access),
        );
        assert_eq!(removed, 1);
        assert!(!path.exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn session_temp_sweep_does_not_follow_symlink() {
        let temp_root = tempfile::tempdir().unwrap();
        let victim = temp_root.path().join("victim");
        std::fs::create_dir(&victim).unwrap();
        std::fs::write(victim.join("marker"), b"keep").unwrap();
        let link = temp_root.path().join("ca-session-x");
        std::os::unix::fs::symlink(&victim, &link).unwrap();
        let removed = sweep_stale_session_temporary_directories_in(temp_root.path(), &[]);
        assert_eq!(removed, 0);
        assert!(link.symlink_metadata().unwrap().file_type().is_symlink());
        assert_eq!(std::fs::read(victim.join("marker")).unwrap(), b"keep");
    }

    #[tokio::test]
    async fn unscoped_job_temporary_directory_is_private_and_removed() {
        let root = tempfile::tempdir().unwrap();
        let manager = JobManager::new();
        let owner = JobOwner::new(None);
        let id = manager
            .start_sandboxed_owned(
                "printf '%s' \"$TMPDIR\"",
                root.path().to_string_lossy().to_string(),
                false,
                Duration::from_secs(3),
                vec![root.path().to_path_buf()],
                false,
                crate::sandbox::SandboxMode::PolicyOnly,
                owner,
            )
            .await
            .unwrap();
        let job = manager.await_job_owned(id, owner).await.unwrap();
        assert!(matches!(job.status, JobStatus::Completed { exit_code: 0 }));
        let path = std::path::PathBuf::from(job.stdout.trim());
        assert!(
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("ca-job-")),
            "{}",
            job.stdout
        );
        assert!(!path.exists());
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn sandboxed_swiftc_loads_the_standard_library() {
        let swift = tokio::process::Command::new("/usr/bin/xcrun")
            .args(["--find", "swiftc"])
            .output()
            .await;
        if !swift
            .as_ref()
            .is_ok_and(|output| output.status.success() && !output.stdout.is_empty())
        {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("hi.swift"), "print(\"ok\")\n").unwrap();
        let manager = JobManager::new();
        let owner = JobOwner::new(Some(Uuid::new_v4()));
        let id = manager
            .start_sandboxed_owned(
                "swiftc -o hi hi.swift && ./hi",
                root.path().to_string_lossy().to_string(),
                false,
                Duration::from_secs(60),
                vec![std::fs::canonicalize(root.path()).unwrap()],
                false,
                crate::sandbox::SandboxMode::Required,
                owner,
            )
            .await
            .unwrap();
        let job = manager.await_job_owned(id, owner).await.unwrap();
        let output = format!("{}\n{}", job.stdout, job.stderr);
        assert!(
            matches!(job.status, JobStatus::Completed { exit_code: 0 }),
            "{output}"
        );
        assert!(job.stdout.contains("ok"), "{output}");
        assert!(
            !output.contains("unable to load standard library"),
            "{output}"
        );
        assert!(!output.contains("Operation not permitted"), "{output}");
        assert!(
            !output.contains("Failed to start fs event stream"),
            "{output}"
        );
        assert!(!output.contains("DARWIN_USER_CACHE_DIR"), "{output}");
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn ordinary_sandbox_reads_host_files_and_allows_only_workspace_or_temp_writes() {
        let workspace = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let conventional_temp = tempfile::Builder::new()
            .prefix("ca-sandbox-test-")
            .tempdir_in("/tmp")
            .unwrap();
        let source = outside.path().join("source.txt");
        let blocked = outside.path().join("blocked.txt");
        let copied = workspace.path().join("copied.txt");
        let temporary_output = conventional_temp.path().join("temporary.txt");
        let protected =
            std::path::PathBuf::from(format!("/tmp/ca-privilege-test-{}", Uuid::new_v4()));
        std::fs::write(&source, "readable outside the workspace").unwrap();
        for path in [&source, &blocked, &copied, &temporary_output, &protected] {
            assert!(!path.to_string_lossy().contains('\''));
        }
        let command = format!(
            "/bin/cat '{}' > '{}'; /usr/bin/touch '{}' 2>/dev/null || true; /usr/bin/touch '{}'; /bin/mkdir '{}' 2>/dev/null || true",
            source.display(),
            copied.display(),
            blocked.display(),
            temporary_output.display(),
            protected.display()
        );
        let manager = JobManager::new();
        let owner = JobOwner::new(None);
        let id = manager
            .start_sandboxed_owned_with_policy(
                command,
                workspace.path().to_string_lossy(),
                false,
                Duration::from_secs(3),
                vec![std::fs::canonicalize(workspace.path()).unwrap()],
                false,
                crate::sandbox::SandboxMode::Required,
                owner,
                JobExecutionPolicy::default(),
            )
            .await
            .unwrap();
        let job = manager.await_job_owned(id, owner).await.unwrap();
        assert!(matches!(job.status, JobStatus::Completed { exit_code: 0 }));
        assert_eq!(
            std::fs::read_to_string(copied).unwrap(),
            "readable outside the workspace"
        );
        assert!(!blocked.exists());
        assert!(temporary_output.exists());
        assert!(!protected.exists());
        manager.shutdown().await;
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn experiment_sandbox_runs_offline_stdlib_cargo_test() {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        std::fs::create_dir_all(workspace.join("src")).unwrap();
        std::fs::write(
            workspace.join("Cargo.toml"),
            "[package]\nname = \"sandbox_fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
        std::fs::write(
            workspace.join("src/lib.rs"),
            "pub fn answer() -> u8 { 42 }\n#[test]\nfn works() { assert_eq!(answer(), 42); }\n",
        )
        .unwrap();
        let policy = experiment_policy(root.path());
        let manager = JobManager::new();
        let owner = JobOwner::new(None);
        let cargo = crate::run_environment::var_os("CARGO")
            .map(std::path::PathBuf::from)
            .filter(|path| path.is_absolute())
            .unwrap_or_else(|| std::path::PathBuf::from("/opt/homebrew/bin/cargo"));
        assert!(!cargo.to_string_lossy().contains('\''));
        let command = format!(
            "'{}' test --offline --quiet; code=$?; echo CA_EXPERIMENT_EXIT:$code >&2; exit $code",
            cargo.to_string_lossy()
        );
        let id = manager
            .start_sandboxed_owned_with_policy(
                command,
                workspace.to_string_lossy(),
                false,
                Duration::from_secs(60),
                vec![workspace.clone()],
                false,
                crate::sandbox::SandboxMode::Required,
                owner,
                policy,
            )
            .await
            .unwrap();
        let job = manager.await_job_owned(id, owner).await.unwrap();
        assert_eq!(
            job.status,
            JobStatus::Completed { exit_code: 0 },
            "stdout:\n{}\nstderr:\n{}",
            job.stdout,
            job.stderr
        );
        manager.shutdown().await;
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn ordinary_required_sandbox_resolves_the_invoking_user() {
        let root = tempfile::tempdir().unwrap();
        let manager = JobManager::new();
        let owner = JobOwner::new(None);
        let id = manager
            .start_sandboxed_owned(
                "/usr/bin/id -un",
                root.path().to_string_lossy(),
                false,
                Duration::from_secs(5),
                vec![root.path().to_path_buf()],
                false,
                crate::sandbox::SandboxMode::Required,
                owner,
            )
            .await
            .unwrap();
        let job = manager.await_job_owned(id, owner).await.unwrap();
        assert_eq!(
            job.status,
            JobStatus::Completed { exit_code: 0 },
            "stdout:\n{}\nstderr:\n{}",
            job.stdout,
            job.stderr
        );
        let user = job.stdout.trim();
        assert!(!user.is_empty());
        assert!(
            !user.bytes().all(|byte| byte.is_ascii_digit()),
            "sandbox returned numeric uid instead of account name: {user}"
        );
        manager.shutdown().await;
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn ordinary_required_sandbox_supports_git_and_approved_cached_cargo() {
        if std::process::Command::new("cargo")
            .arg("--version")
            .output()
            .is_err()
        {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        std::fs::create_dir_all(workspace.join("src")).unwrap();
        std::fs::write(
            workspace.join("Cargo.toml"),
            "[package]\nname = \"ordinary_sandbox_fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nitoa = \"=1.0.18\"\n",
        )
        .unwrap();
        std::fs::write(
            workspace.join("src/lib.rs"),
            "pub fn answer() -> String {\n    itoa::Buffer::new().format(42).to_owned()\n}\n",
        )
        .unwrap();
        let initialized = std::process::Command::new(ca_automation::git_metadata::EXECUTABLE)
            .args(["init", "--quiet"])
            .current_dir(&workspace)
            .status()
            .unwrap();
        assert!(initialized.success());

        let manager = JobManager::new();
        let owner = JobOwner::new(None);
        for command in [
            "git status --short && git diff -- src/lib.rs",
            "cargo fmt --all --check && cargo build",
        ] {
            let policy = JobExecutionPolicy::default().for_authorized_command(command, false);
            let id = manager
                .start_sandboxed_owned_with_policy(
                    command,
                    workspace.to_string_lossy(),
                    false,
                    Duration::from_secs(60),
                    vec![workspace.clone()],
                    false,
                    crate::sandbox::SandboxMode::Required,
                    owner,
                    policy,
                )
                .await
                .unwrap();
            let job = manager.await_job_owned(id, owner).await.unwrap();
            assert_eq!(
                job.status,
                JobStatus::Completed { exit_code: 0 },
                "command: {command}\nstdout:\n{}\nstderr:\n{}",
                job.stdout,
                job.stderr
            );
            assert!(!job.stderr.contains("/etc/gitconfig"));
            assert!(!job.stderr.contains("command not found"));
        }
        manager.shutdown().await;
    }

    #[tokio::test]
    async fn streams_stdout_and_stderr_and_completes() {
        let job_cwd_dir = isolated_job_cwd();
        let manager = JobManager::new();
        let mut events = manager.subscribe();
        let id = manager
            .start(
                "printf out; printf err >&2",
                job_cwd(&job_cwd_dir),
                false,
                Duration::from_secs(2),
            )
            .await
            .unwrap();
        let job = manager.await_job(id).await.unwrap();
        assert_eq!(job.stdout, "out");
        assert_eq!(job.stderr, "err");
        assert_eq!(job.status, JobStatus::Completed { exit_code: 0 });
        let mut saw_output = false;
        while let Ok(event) = events.try_recv() {
            saw_output |= matches!(event, JobEvent::Output { id: event_id, .. } if event_id == id);
        }
        assert!(saw_output);
    }

    #[tokio::test]
    async fn admitted_command_output_limit_bounds_physical_capture() {
        let temporary = tempfile::tempdir().unwrap();
        let workspace = std::fs::canonicalize(temporary.path()).unwrap();
        let manager = JobManager::new();
        let owner = JobOwner::new(None);
        for (command, produced_bytes) in [
            ("printf '%04096d' 0; printf '%04096d' 0 >&2", 8192),
            ("i=0; while [ \"$i\" -lt 1024 ]; do printf '\\377'; printf '\\377' >&2; i=$((i+1)); done", 2048),
        ] {
        let id = manager
            .start_sandboxed_owned_with_policy_and_origin(
                command,
                workspace.to_string_lossy(),
                false,
                Duration::from_secs(2),
                vec![workspace.clone()],
                false,
                crate::sandbox::SandboxMode::PolicyOnly,
                owner,
                JobExecutionPolicy::default().with_output_limit(1024),
                JobOrigin::ModelTool,
            )
            .await
            .unwrap();
        let job = manager.await_job_owned(id, owner).await.unwrap();
        assert_eq!(job.status, JobStatus::Completed { exit_code: 0 });
        // Rendering adds omission labels; the raw capture occupies at most
        // half the admitted ceiling, leaving room for those labels and framing.
        assert!(job.stdout_omitted_bytes + job.stderr_omitted_bytes >= produced_bytes - 512);
        assert!(job.stdout.len() + job.stderr.len() <= 1024);
        assert!(job.stdout_omitted_bytes > 0 && job.stderr_omitted_bytes > 0);
        assert!(job.formatted_output().len() <= 1024);
        }
        manager.shutdown().await;
    }

    #[tokio::test]
    async fn stdin_reaches_a_running_job() {
        let job_cwd_dir = isolated_job_cwd();
        let manager = JobManager::new();
        let id = manager
            .start(
                "read line; printf '%s' \"$line\"",
                job_cwd(&job_cwd_dir),
                false,
                Duration::from_secs(2),
            )
            .await
            .unwrap();
        manager.write_stdin(id, "hello\n").await.unwrap();
        assert_eq!(manager.await_job(id).await.unwrap().stdout, "hello");
    }

    #[tokio::test]
    async fn cancellation_reaps_the_job() {
        let job_cwd_dir = isolated_job_cwd();
        let manager = JobManager::new();
        let id = manager
            .start(
                "sleep 10",
                job_cwd(&job_cwd_dir),
                true,
                Duration::from_secs(20),
            )
            .await
            .unwrap();
        manager.kill(id).await.unwrap();
        let job = tokio::time::timeout(Duration::from_secs(2), manager.await_job(id))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(job.status, JobStatus::Cancelled);
    }

    fn capture_fd_count(owner: JobOwner) -> usize {
        let key = owner.session_id.unwrap_or(owner.run_id).to_string();
        let Ok(entries) = std::fs::read_dir("/dev/fd") else {
            return 0;
        };
        entries
            .flatten()
            .filter(|entry| {
                std::fs::read_link(entry.path()).ok().is_some_and(|target| {
                    let text = target.to_string_lossy();
                    text.contains("ca-inference-tests-") && text.contains(&key)
                })
            })
            .count()
    }

    async fn wait_until(deadline: Duration, mut ready: impl FnMut() -> bool) -> bool {
        let start = Instant::now();
        while start.elapsed() < deadline {
            if ready() {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        ready()
    }

    /// Start a job that captures its output under an isolated owner, so the
    /// per-session command-log quota cannot be drained by sibling tests.
    async fn start_capture_job(
        manager: &JobManager,
        owner: JobOwner,
        command: &str,
        cwd: impl Into<String>,
        background: bool,
        timeout: Duration,
    ) -> Result<JobId, String> {
        manager
            .start_sandboxed_owned_with_policy_and_origin(
                command,
                cwd,
                background,
                timeout,
                Vec::new(),
                false,
                crate::sandbox::SandboxMode::PolicyOnly,
                owner,
                JobExecutionPolicy::default(),
                JobOrigin::DirectShell,
            )
            .await
    }

    #[tokio::test]
    async fn capture_handles_close_when_a_job_finishes() {
        let job_cwd_dir = isolated_job_cwd();
        let manager = JobManager::new();
        let owner = JobOwner::new(Some(Uuid::new_v4()));
        let warm = start_capture_job(
            &manager,
            owner,
            "true",
            job_cwd(&job_cwd_dir),
            true,
            Duration::from_secs(5),
        )
        .await
        .unwrap();
        manager.await_job_owned(warm, owner).await.unwrap();
        let baseline = capture_fd_count(owner);
        let id = start_capture_job(
            &manager,
            owner,
            "read line",
            job_cwd(&job_cwd_dir),
            true,
            Duration::from_secs(10),
        )
        .await
        .unwrap();
        assert!(
            wait_until(Duration::from_secs(2), || capture_fd_count(owner)
                > baseline)
            .await,
            "a live capture must hold descriptors: baseline {baseline}, live {}",
            capture_fd_count(owner)
        );
        manager.write_stdin_owned(id, "x\n", owner).await.unwrap();
        let job = manager.await_job_owned(id, owner).await.unwrap();
        assert_eq!(job.status, JobStatus::Completed { exit_code: 0 });
        assert!(
            wait_until(Duration::from_secs(2), || capture_fd_count(owner)
                <= baseline)
            .await,
            "finished job leaked descriptors: baseline {baseline}, after {}",
            capture_fd_count(owner)
        );
    }

    #[tokio::test]
    async fn finished_jobs_release_their_capture_descriptors() {
        let job_cwd_dir = isolated_job_cwd();
        let manager = JobManager::new();
        let owner = JobOwner::new(Some(Uuid::new_v4()));
        let warm = start_capture_job(
            &manager,
            owner,
            "true",
            job_cwd(&job_cwd_dir),
            true,
            Duration::from_secs(5),
        )
        .await
        .unwrap();
        manager.await_job_owned(warm, owner).await.unwrap();
        let baseline = capture_fd_count(owner);
        for _ in 0..50 {
            let id = start_capture_job(
                &manager,
                owner,
                "true",
                job_cwd(&job_cwd_dir),
                true,
                Duration::from_secs(5),
            )
            .await
            .unwrap();
            let job = manager.await_job_owned(id, owner).await.unwrap();
            assert_eq!(job.status, JobStatus::Completed { exit_code: 0 });
            assert!(
                job.log_artifact
                    .as_ref()
                    .is_some_and(|artifact| artifact.complete),
                "job must have a committed capture for this test to mean anything"
            );
        }
        assert!(
            wait_until(Duration::from_secs(2), || capture_fd_count(owner)
                <= baseline)
            .await,
            "open descriptors grew from {baseline} to {} across 50 finished jobs",
            capture_fd_count(owner)
        );
    }

    #[tokio::test]
    async fn finished_job_records_are_bounded() {
        let job_cwd_dir = isolated_job_cwd();
        let manager = JobManager::new();
        let owner = JobOwner::new(Some(Uuid::new_v4()));
        let total = FINISHED_RETAINED + 10;
        for index in 0..total {
            let id = start_capture_job(
                &manager,
                owner,
                &format!("printf '%s' {index}"),
                job_cwd(&job_cwd_dir),
                true,
                Duration::from_secs(5),
            )
            .await
            .unwrap();
            let job = manager.await_job_owned(id, owner).await.unwrap();
            assert_eq!(job.status, JobStatus::Completed { exit_code: 0 });
        }
        let retained = manager.list_owned(owner).await;
        assert!(
            retained.len() <= FINISHED_RETAINED,
            "registry kept {} finished records, bound is {FINISHED_RETAINED}",
            retained.len()
        );
        let newest = retained
            .iter()
            .max_by_key(|job| job.elapsed)
            .expect("a finished record survives");
        assert!(newest
            .log_artifact
            .as_ref()
            .is_some_and(|artifact| artifact.complete));
    }

    #[tokio::test]
    async fn interrupting_foreground_waiter_stops_its_command() {
        let job_cwd_dir = isolated_job_cwd();
        let manager = JobManager::new();
        let id = manager
            .start(
                "sleep 30 & wait",
                job_cwd(&job_cwd_dir),
                false,
                Duration::from_secs(40),
            )
            .await
            .unwrap();
        let waiting_manager = manager.clone();
        let waiter = tokio::spawn(async move {
            waiting_manager
                .await_foreground_job_owned(id, JobOwner::process())
                .await
        });
        tokio::task::yield_now().await;
        waiter.abort();
        assert!(waiter.await.unwrap_err().is_cancelled());
        let stopped = tokio::time::timeout(Duration::from_secs(2), manager.await_job(id)).await;
        // Clean up even on the expected pre-fix failure.
        if stopped.is_err() {
            manager.kill(id).await.unwrap();
            manager.await_job(id).await.unwrap();
        }
        assert_eq!(stopped.unwrap().unwrap().status, JobStatus::Cancelled);
    }

    #[tokio::test]
    async fn interrupting_waiter_leaves_promoted_and_other_owner_jobs_running() {
        let job_cwd_dir = isolated_job_cwd();
        let manager = JobManager::new();
        let owner = JobOwner::process();
        let id = manager
            .start_sandboxed_owned_with_origin(
                "sleep 30",
                job_cwd(&job_cwd_dir),
                false,
                Duration::from_secs(40),
                Vec::new(),
                false,
                crate::sandbox::SandboxMode::PolicyOnly,
                owner,
                JobOrigin::ModelTool,
            )
            .await
            .unwrap();
        let waiting_manager = manager.clone();
        let waiter =
            tokio::spawn(
                async move { waiting_manager.await_foreground_job_owned(id, owner).await },
            );
        tokio::task::yield_now().await;
        manager.promote_owned(id, owner).await.unwrap();
        waiter.abort();
        let _ = waiter.await;
        tokio::task::yield_now().await;
        assert_eq!(
            manager.get_owned(id, owner).await.unwrap().status,
            JobStatus::Running
        );
        assert!(manager
            .await_foreground_job_owned(id, JobOwner::new(None))
            .await
            .is_err());
        tokio::task::yield_now().await;
        assert_eq!(
            manager.get_owned(id, owner).await.unwrap().status,
            JobStatus::Running
        );
        manager.kill_owned(id, owner).await.unwrap();
        manager.await_job(id).await.unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn graceful_stop_waits_for_term_handler_and_preserves_final_output_once() {
        let job_cwd_dir = isolated_job_cwd();
        let manager = JobManager::new();
        let owner = JobOwner::new(None);
        let id = manager
            .start_sandboxed_owned_with_origin(
                "trap 'printf graceful; exit 0' TERM; printf ready; while :; do sleep 1; done",
                job_cwd(&job_cwd_dir),
                true,
                Duration::from_secs(20),
                job_roots(&job_cwd_dir),
                false,
                crate::sandbox::SandboxMode::PolicyOnly,
                owner,
                JobOrigin::ModelTool,
            )
            .await
            .unwrap();
        manager
            .reserve_completion_await_owned(id, owner)
            .await
            .unwrap();
        let ready_deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let snapshot = manager.get_owned(id, owner).await.unwrap();
            if snapshot.stdout.contains("ready") {
                break;
            }
            if Instant::now() >= ready_deadline {
                panic!("graceful-stop job did not install its TERM trap: {snapshot:?}");
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let stopped = manager
            .stop_and_await_owned(id, owner, Duration::from_secs(2))
            .await
            .unwrap();
        assert_eq!(stopped.status, JobStatus::Cancelled);
        assert!(stopped.stdout.contains("graceful"), "{stopped:?}");
        let delivered = manager
            .finish_completion_await_owned(id, owner, false)
            .await
            .unwrap();
        assert_eq!(delivered.stdout, stopped.stdout);
        assert!(manager
            .claim_completed_model_jobs_owned(owner)
            .await
            .is_empty());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn graceful_stop_escalates_after_the_exact_grace_and_enforces_ownership() {
        let job_cwd_dir = isolated_job_cwd();
        let manager = JobManager::new();
        let owner = JobOwner::new(None);
        let other = JobOwner::new(None);
        let id = manager
            .start_sandboxed_owned_with_origin(
                "trap '' TERM; while :; do sleep 1; done",
                job_cwd(&job_cwd_dir),
                true,
                Duration::from_secs(20),
                job_roots(&job_cwd_dir),
                false,
                crate::sandbox::SandboxMode::PolicyOnly,
                owner,
                JobOrigin::ModelTool,
            )
            .await
            .unwrap();
        assert!(manager
            .stop_and_await_owned(id, other, Duration::ZERO)
            .await
            .unwrap_err()
            .contains("different run"));
        let started = Instant::now();
        let stopped = manager
            .stop_and_await_owned(id, owner, Duration::from_millis(30))
            .await
            .unwrap();
        assert_eq!(stopped.status, JobStatus::Cancelled);
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(manager
            .stop_and_await_owned(id, owner, Duration::from_secs(301))
            .await
            .unwrap_err()
            .contains("0 and 300"));
    }

    #[tokio::test]
    async fn timeout_terminates_the_job() {
        let job_cwd_dir = isolated_job_cwd();
        let manager = JobManager::new();
        let id = manager
            .start(
                "sleep 10",
                job_cwd(&job_cwd_dir),
                false,
                Duration::from_millis(30),
            )
            .await
            .unwrap();
        let job = tokio::time::timeout(Duration::from_secs(2), manager.await_job(id))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(job.status, JobStatus::TimedOut);
    }

    #[tokio::test]
    async fn explicit_background_jobs_do_not_inherit_the_foreground_timeout() {
        let job_cwd_dir = isolated_job_cwd();
        let manager = JobManager::new();
        let id = manager
            .start(
                "sleep 0.08; printf done",
                job_cwd(&job_cwd_dir),
                true,
                Duration::from_millis(20),
            )
            .await
            .unwrap();
        let job = tokio::time::timeout(Duration::from_secs(2), manager.await_job(id))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(job.status, JobStatus::Completed { exit_code: 0 });
        assert_eq!(job.stdout, "done");
    }

    #[tokio::test]
    async fn promotion_wakes_foreground_waiter_and_removes_timeout_without_restart() {
        let job_cwd_dir = isolated_job_cwd();
        let manager = JobManager::new();
        let owner = JobOwner::new(None);
        let id = manager
            .start_sandboxed_owned_with_origin(
                "printf before; sleep 0.08; printf after",
                job_cwd(&job_cwd_dir),
                false,
                Duration::from_millis(35),
                job_roots(&job_cwd_dir),
                false,
                crate::sandbox::SandboxMode::PolicyOnly,
                owner,
                JobOrigin::ModelTool,
            )
            .await
            .unwrap();
        let promote_deadline = Instant::now() + Duration::from_millis(30);
        loop {
            let snapshot = manager.get_owned(id, owner).await.unwrap();
            if snapshot.stdout.contains("before") {
                break;
            }
            if Instant::now() >= promote_deadline {
                panic!("foreground job did not print before promotion: {snapshot:?}");
            }
            tokio::task::yield_now().await;
        }
        let promoted = manager.promote_owned(id, owner).await.unwrap();
        assert!(promoted.background);
        assert!(matches!(
            manager.await_foreground_job_owned(id, owner).await.unwrap(),
            ForegroundJobOutcome::Promoted(_)
        ));
        let finished =
            tokio::time::timeout(Duration::from_secs(2), manager.await_job_owned(id, owner))
                .await
                .unwrap()
                .unwrap();
        assert_eq!(finished.status, JobStatus::Completed { exit_code: 0 });
        assert_eq!(finished.stdout, "beforeafter");
    }

    #[tokio::test]
    async fn internal_jobs_cannot_be_promoted() {
        let job_cwd_dir = isolated_job_cwd();
        let manager = JobManager::new();
        let owner = JobOwner::new(None);
        let id = manager
            .start_sandboxed_owned(
                "sleep 1",
                job_cwd(&job_cwd_dir),
                false,
                Duration::from_secs(2),
                job_roots(&job_cwd_dir),
                false,
                crate::sandbox::SandboxMode::PolicyOnly,
                owner,
            )
            .await
            .unwrap();
        assert!(manager.promote_owned(id, owner).await.is_err());
        manager.kill_owned(id, owner).await.unwrap();
    }

    #[tokio::test]
    async fn promotion_loses_safely_after_timeout_has_started() {
        let job_cwd_dir = isolated_job_cwd();
        let manager = JobManager::new();
        let owner = JobOwner::new(None);
        let id = manager
            .start_sandboxed_owned_with_origin(
                "sleep 10",
                job_cwd(&job_cwd_dir),
                false,
                Duration::from_millis(5),
                job_roots(&job_cwd_dir),
                false,
                crate::sandbox::SandboxMode::PolicyOnly,
                owner,
                JobOrigin::DirectShell,
            )
            .await
            .unwrap();
        let timeout_deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let snapshot = manager.get_owned(id, owner).await.unwrap();
            if snapshot.status == JobStatus::TimedOut {
                break;
            }
            if Instant::now() >= timeout_deadline {
                panic!("job did not time out before promotion check: {snapshot:?}");
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(manager.promote_owned(id, owner).await.is_err());
        let finished = manager.await_job_owned(id, owner).await.unwrap();
        assert_eq!(finished.status, JobStatus::TimedOut);
    }

    #[tokio::test]
    async fn automatic_completion_claims_only_model_background_jobs_once() {
        let job_cwd_dir = isolated_job_cwd();
        let manager = JobManager::new();
        let owner = JobOwner::new(None);
        let mut ids = Vec::new();
        for origin in [JobOrigin::ModelTool, JobOrigin::DirectShell] {
            ids.push(
                manager
                    .start_sandboxed_owned_with_origin(
                        "printf done",
                        job_cwd(&job_cwd_dir),
                        true,
                        Duration::from_secs(2),
                        job_roots(&job_cwd_dir),
                        false,
                        crate::sandbox::SandboxMode::PolicyOnly,
                        owner,
                        origin,
                    )
                    .await
                    .unwrap(),
            );
        }
        for id in &ids {
            manager.await_job_owned(*id, owner).await.unwrap();
        }
        let claimed = manager.claim_completed_model_jobs_owned(owner).await;
        assert_eq!(claimed.len(), 1);
        assert_eq!(claimed[0].id, ids[0]);
        assert!(manager
            .claim_completed_model_jobs_owned(owner)
            .await
            .is_empty());
    }

    #[tokio::test]
    async fn explicit_await_reservation_prevents_automatic_completion_claim() {
        let job_cwd_dir = isolated_job_cwd();
        let manager = JobManager::new();
        let owner = JobOwner::new(None);
        let id = manager
            .start_sandboxed_owned_with_origin(
                "sleep 0.03; printf done",
                job_cwd(&job_cwd_dir),
                true,
                Duration::from_secs(2),
                job_roots(&job_cwd_dir),
                false,
                crate::sandbox::SandboxMode::PolicyOnly,
                owner,
                JobOrigin::ModelTool,
            )
            .await
            .unwrap();
        manager
            .reserve_completion_await_owned(id, owner)
            .await
            .unwrap();
        manager.await_job_owned(id, owner).await.unwrap();
        assert!(manager
            .claim_completed_model_jobs_owned(owner)
            .await
            .is_empty());
        let delivered = manager
            .finish_completion_await_owned(id, owner, false)
            .await
            .unwrap();
        assert_eq!(delivered.stdout, "done");
        assert!(manager
            .claim_completed_model_jobs_owned(owner)
            .await
            .is_empty());
    }

    #[test]
    fn provider_filter_job_capture_defers_url_prefix_and_flushes_eof() {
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
    async fn output_buffers_keep_bounded_head_and_tail_with_exact_omission() {
        let job_cwd_dir = isolated_job_cwd();
        let manager = JobManager::with_buffer_bytes(8);
        let id = manager
            .start(
                "printf 1234567890",
                job_cwd(&job_cwd_dir),
                false,
                Duration::from_secs(2),
            )
            .await
            .unwrap();
        let job = manager.await_job(id).await.unwrap();
        assert_eq!(job.stdout, "1234\n[… stdout: 2 bytes omitted …]\n7890");
        assert_eq!(job.stdout_omitted_bytes, 2);
        assert_eq!(job.stderr_omitted_bytes, 0);
    }

    #[tokio::test]
    async fn stdout_and_stderr_have_independent_head_tail_bounds() {
        let job_cwd_dir = isolated_job_cwd();
        let manager = JobManager::with_buffer_bytes(8);
        let id = manager
            .start(
                "printf 1234567890; printf abcdefghij >&2",
                job_cwd(&job_cwd_dir),
                false,
                Duration::from_secs(2),
            )
            .await
            .unwrap();
        let job = manager.await_job(id).await.unwrap();
        assert!(job
            .stdout
            .starts_with("1234\n[… stdout: 2 bytes omitted …]"));
        assert!(job.stdout.ends_with("7890"));
        assert!(job
            .stderr
            .starts_with("abcd\n[… stderr: 2 bytes omitted …]"));
        assert!(job.stderr.ends_with("ghij"));
        assert_eq!(job.stdout_omitted_bytes, 2);
        assert_eq!(job.stderr_omitted_bytes, 2);
    }

    #[test]
    fn model_job_output_shares_budget_across_both_streams() {
        let info = JobInfo {
            id: JobId::new(),
            command: "large".into(),
            cwd: "/tmp".into(),
            protected_sources: false,
            status: JobStatus::Failed { exit_code: Some(1) },
            elapsed: Duration::ZERO,
            stdout: format!("OUT-HEAD{}OUT-TAIL", "o".repeat(8_000)),
            stderr: format!("ERR-HEAD{}ERR-TAIL", "e".repeat(8_000)),
            stdout_omitted_bytes: 0,
            stderr_omitted_bytes: 0,
            background: false,
            quiet_for: None,
            resumed_after: None,
            log_artifact: None,
        };
        let output = info.formatted_output();
        assert!(output.len() <= 4 * 1024);
        assert!(output.contains("stdout:"));
        assert!(output.contains("stderr:"));
        assert!(output.contains("OUT-HEAD"));
        assert!(output.contains("OUT-TAIL"));
        assert!(output.contains("ERR-HEAD"));
        assert!(output.contains("ERR-TAIL"));
        assert!(output.contains("stdout:") && output.contains("bytes omitted"));
    }

    #[tokio::test]
    async fn shutdown_cancels_all_active_jobs() {
        let job_cwd_dir = isolated_job_cwd();
        let manager = JobManager::new();
        let id = manager
            .start(
                "sleep 10",
                job_cwd(&job_cwd_dir),
                true,
                Duration::from_secs(20),
            )
            .await
            .unwrap();
        manager.shutdown().await;
        assert_eq!(manager.get(id).await.unwrap().status, JobStatus::Cancelled);
    }

    #[tokio::test]
    async fn starting_a_foreground_job_does_not_block_event_progress() {
        let workspace = tempfile::tempdir().unwrap();
        let manager = JobManager::new();
        let mut events = manager.subscribe();
        // The child cannot finish until this test releases its stdin gate.
        // Dispatch includes blocking-pool admission and workspace ownership,
        // so wall-clock startup latency does not establish event-loop progress.
        let (id, heartbeat) = tokio::time::timeout(Duration::from_secs(2), async {
            tokio::join!(
                manager.start(
                    "printf READY; IFS= read -r gate",
                    workspace.path().to_string_lossy(),
                    false,
                    Duration::from_secs(2),
                ),
                async {
                    tokio::task::yield_now().await;
                    true
                },
            )
        })
        .await
        .expect("event work and foreground dispatch must progress before releasing the child");
        assert!(heartbeat);
        let id = id.unwrap();
        assert_eq!(manager.get(id).await.unwrap().status, JobStatus::Running);
        tokio::time::timeout(Duration::from_secs(2), async {
            let mut ready = String::new();
            loop {
                if let JobEvent::Output { stream, text, .. } = events.recv().await.unwrap() {
                    if stream == JobStream::Stdout {
                        ready.push_str(&text);
                        if ready.contains("READY") {
                            break;
                        }
                    }
                }
            }
        })
        .await
        .expect("foreground output should arrive while the stdin gate is closed");
        assert_eq!(manager.get(id).await.unwrap().status, JobStatus::Running);
        manager.write_stdin(id, "release\n").await.unwrap();
        let completed = manager.await_job(id).await.unwrap();
        assert_eq!(completed.status, JobStatus::Completed { exit_code: 0 });
    }

    #[tokio::test]
    async fn job_control_is_scoped_to_run_and_session_owner() {
        let job_cwd_dir = isolated_job_cwd();
        let manager = JobManager::new();
        let owner = JobOwner::new(Some(Uuid::new_v4()));
        let other = JobOwner::new(owner.session_id);
        let id = manager
            .start_sandboxed_owned(
                "sleep 10",
                job_cwd(&job_cwd_dir),
                true,
                Duration::from_secs(20),
                job_roots(&job_cwd_dir),
                false,
                crate::sandbox::SandboxMode::PolicyOnly,
                owner,
            )
            .await
            .unwrap();
        assert!(manager.await_job_owned(id, other).await.is_err());
        assert!(manager.kill_owned(id, other).await.is_err());
        manager.kill_owned(id, owner).await.unwrap();
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn macos_sandbox_allows_workspace_write_and_denies_outside_write() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let root_path = std::fs::canonicalize(root.path()).unwrap();
        let outside_target = outside.path().join("blocked.txt");
        let command = format!(
            "printf allowed > '{}'; printf blocked > '{}'",
            root.path().join("allowed.txt").display(),
            outside_target.display()
        );
        let manager = JobManager::new();
        let id = manager
            .start_sandboxed(
                command,
                root.path().to_string_lossy(),
                false,
                Duration::from_secs(3),
                vec![root_path],
                false,
                crate::sandbox::SandboxMode::Required,
            )
            .await
            .unwrap();
        let job = manager.await_job(id).await.unwrap();
        assert!(root.path().join("allowed.txt").is_file(), "{job:?}");
        assert!(!outside_target.exists(), "{job:?}");
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn macos_sandbox_denies_loopback_unless_network_is_granted() {
        let root = tempfile::tempdir().unwrap();
        let root_path = std::fs::canonicalize(root.path()).unwrap();
        let manager = JobManager::new();

        let denied_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let denied_port = denied_listener.local_addr().unwrap().port();
        let denied_id = manager
            .start_sandboxed(
                format!("printf ping | /usr/bin/nc -w 1 127.0.0.1 {denied_port}"),
                root.path().to_string_lossy(),
                false,
                Duration::from_secs(3),
                vec![root_path.clone()],
                false,
                crate::sandbox::SandboxMode::Required,
            )
            .await
            .unwrap();
        let denied = manager.await_job(denied_id).await.unwrap();
        assert!(!matches!(
            denied.status,
            JobStatus::Completed { exit_code: 0 }
        ));
        assert!(
            tokio::time::timeout(Duration::from_millis(100), denied_listener.accept())
                .await
                .is_err()
        );

        let allowed_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let allowed_port = allowed_listener.local_addr().unwrap().port();
        let allowed_id = manager
            .start_sandboxed(
                format!("printf ping | /usr/bin/nc -w 1 127.0.0.1 {allowed_port}"),
                root.path().to_string_lossy(),
                false,
                Duration::from_secs(3),
                vec![root_path],
                true,
                crate::sandbox::SandboxMode::Required,
            )
            .await
            .unwrap();
        let accepted = tokio::time::timeout(Duration::from_secs(2), allowed_listener.accept())
            .await
            .expect("network grant should reach loopback")
            .unwrap();
        drop(accepted);
        let allowed = manager.await_job(allowed_id).await.unwrap();
        assert!(matches!(
            allowed.status,
            JobStatus::Completed { exit_code: 0 }
        ));
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn experiment_sandbox_denies_parent_process_environment_inspection() {
        let root = tempfile::tempdir().unwrap();
        let root_path = std::fs::canonicalize(root.path()).unwrap();
        let mut secret_parent = tokio::process::Command::new("/bin/sleep")
            .arg("10")
            .env_clear()
            .env("RND_FAKE_SECRET", "parent-only-sentinel")
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let secret_pid = secret_parent.id().unwrap();
        let manager = JobManager::new();
        let owner = JobOwner::new(None);
        let id = manager
            .start_sandboxed_owned_with_policy(
                format!("/bin/ps e -p {secret_pid}"),
                root.path().to_string_lossy(),
                false,
                Duration::from_secs(3),
                vec![root_path],
                false,
                crate::sandbox::SandboxMode::Required,
                owner,
                experiment_policy(root.path()),
            )
            .await
            .unwrap();
        let job = manager.await_job_owned(id, owner).await.unwrap();
        assert!(!job.stdout.contains("parent-only-sentinel"), "{job:?}");
        assert!(!job.stderr.contains("parent-only-sentinel"), "{job:?}");
        assert!(!matches!(job.status, JobStatus::Completed { exit_code: 0 }));
        let _ = secret_parent.start_kill();
        let _ = secret_parent.wait().await;
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn experiment_sandbox_denies_host_home_read() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let sentinel = outside.path().join("host-home-sentinel.txt");
        std::fs::write(&sentinel, "host-home-only-sentinel").unwrap();
        let root_path = std::fs::canonicalize(root.path()).unwrap();
        let manager = JobManager::new();
        let owner = JobOwner::new(None);
        let id = manager
            .start_sandboxed_owned_with_policy(
                format!("/bin/cat '{}'", sentinel.display()),
                root.path().to_string_lossy(),
                false,
                Duration::from_secs(3),
                vec![root_path],
                false,
                crate::sandbox::SandboxMode::Required,
                owner,
                experiment_policy(root.path()),
            )
            .await
            .unwrap();
        let job = manager.await_job_owned(id, owner).await.unwrap();
        assert!(!job.stdout.contains("host-home-only-sentinel"), "{job:?}");
        assert!(!job.stderr.contains("host-home-only-sentinel"), "{job:?}");
        assert!(!matches!(job.status, JobStatus::Completed { exit_code: 0 }));
        manager.shutdown().await;
    }

    #[derive(Debug)]
    struct ManualJobClock {
        origin: Instant,
        offset: std::sync::Mutex<Duration>,
    }

    impl ManualJobClock {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                origin: Instant::now(),
                offset: std::sync::Mutex::new(Duration::ZERO),
            })
        }

        fn advance(&self, duration: Duration) {
            let mut offset = self.offset.lock().unwrap();
            *offset += duration;
        }
    }

    impl JobClock for ManualJobClock {
        fn now(&self) -> Instant {
            self.origin + *self.offset.lock().unwrap()
        }
    }

    async fn wait_for_stdout(manager: &JobManager, id: JobId, needle: &str) {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(2) {
            if manager
                .get(id)
                .await
                .is_some_and(|job| job.stdout.contains(needle))
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("job output did not contain {needle:?}");
    }

    #[test]
    fn model_job_output_includes_quiet_and_resume_notes() {
        let mut info = JobInfo {
            id: JobId::new(),
            command: "sleep 30".into(),
            cwd: "/tmp".into(),
            protected_sources: false,
            status: JobStatus::Running,
            elapsed: Duration::from_secs(42),
            stdout: String::new(),
            stderr: String::new(),
            stdout_omitted_bytes: 0,
            stderr_omitted_bytes: 0,
            background: true,
            quiet_for: Some(Duration::from_secs(42)),
            resumed_after: None,
            log_artifact: None,
        };
        let stalled = info.formatted_output();
        assert!(stalled.contains("status: running"), "{stalled}");
        assert!(stalled.contains("no output for 42s"), "{stalled}");
        info.quiet_for = None;
        info.resumed_after = Some(Duration::from_secs(42));
        let resumed = info.formatted_output();
        assert!(resumed.contains("resumed after 42s"), "{resumed}");
        assert!(!resumed.contains("no output for"), "{resumed}");
    }

    #[tokio::test]
    async fn quiet_job_status_stays_clear_below_the_threshold() {
        let job_cwd_dir = isolated_job_cwd();
        let clock = ManualJobClock::new();
        let manager = JobManager::with_clock(clock.clone());
        let id = manager
            .start(
                "printf READY; IFS= read -r gate",
                job_cwd(&job_cwd_dir),
                true,
                Duration::from_secs(5),
            )
            .await
            .unwrap();
        wait_for_stdout(&manager, id, "READY").await;
        clock.advance(QUIET_OUTPUT_THRESHOLD - Duration::from_secs(1));
        let job = manager.get(id).await.unwrap();
        assert_eq!(job.status, JobStatus::Running);
        assert_eq!(job.quiet_for, None);
        assert_eq!(job.resumed_after, None);
        assert!(!job.formatted_output().contains("no output for"));
        manager.kill(id).await.unwrap();
    }

    #[tokio::test]
    async fn quiet_job_status_reports_stall_and_resume_without_stopping() {
        let job_cwd_dir = isolated_job_cwd();
        let clock = ManualJobClock::new();
        let manager = JobManager::with_clock(clock.clone());
        let id = manager
            .start(
                "printf READY; IFS= read -r gate; printf AFTER; sleep 30",
                job_cwd(&job_cwd_dir),
                true,
                Duration::from_secs(40),
            )
            .await
            .unwrap();
        wait_for_stdout(&manager, id, "READY").await;
        clock.advance(Duration::from_secs(42));
        let stalled = manager.get(id).await.unwrap();
        assert_eq!(stalled.status, JobStatus::Running);
        assert_eq!(stalled.quiet_for, Some(Duration::from_secs(42)));
        assert_eq!(stalled.resumed_after, None);
        assert!(
            stalled.formatted_output().contains("no output for 42s"),
            "{}",
            stalled.formatted_output()
        );
        manager.write_stdin(id, "go\n").await.unwrap();
        wait_for_stdout(&manager, id, "AFTER").await;
        let resumed = manager.get(id).await.unwrap();
        assert_eq!(resumed.status, JobStatus::Running);
        assert_eq!(resumed.quiet_for, None);
        assert_eq!(resumed.resumed_after, Some(Duration::from_secs(42)));
        assert!(
            resumed.formatted_output().contains("resumed after 42s"),
            "{}",
            resumed.formatted_output()
        );
        manager.kill(id).await.unwrap();
        let finished = tokio::time::timeout(Duration::from_secs(2), manager.await_job(id))
            .await
            .unwrap()
            .unwrap();
        assert!(finished.status.is_terminal());
        assert_eq!(finished.quiet_for, None);
        assert_eq!(finished.resumed_after, None);
    }

    fn timing_history_guard() -> std::sync::MutexGuard<'static, ()> {
        TIMING_HISTORY_TEST_LOCK
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    fn write_fake_cargo(dir: &std::path::Path, body: &str) {
        let bin = dir.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let path = bin.join("cargo");
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    #[test]
    fn timing_history_kind_covers_test_and_build_jobs() {
        assert_eq!(
            timing_kind_label("cargo test --offline"),
            Some("cargo test")
        );
        assert_eq!(
            timing_kind_label("cargo build --offline"),
            Some("cargo build")
        );
        assert_eq!(timing_kind_label("cargo check"), Some("cargo check"));
        assert_eq!(
            timing_kind_label("PATH=/tmp/bin cargo test --offline"),
            Some("cargo test")
        );
        assert_eq!(timing_kind_label("printf ordinary"), None);
        assert_eq!(timing_kind_label("git status"), None);
    }

    #[test]
    fn timing_history_flag_defaults_off_and_parses_on() {
        assert!(!crate::config::CaConfig::default().jobs.timing_history);
        let enabled: crate::config::CaConfig =
            toml::from_str("[jobs]\ntiming_history = true\n").expect("parse enabled flag");
        assert!(enabled.jobs.timing_history);
        let disabled: crate::config::CaConfig =
            toml::from_str("[jobs]\ntiming_history = false\n").expect("parse disabled flag");
        assert!(!disabled.jobs.timing_history);
    }

    #[test]
    fn timing_history_comparison_uses_median_and_percent() {
        let line = format_timing_comparison(
            "cargo test",
            192_000,
            &[160_000, 160_000, 160_000, 160_000, 160_000],
        )
        .expect("comparison");
        assert_eq!(line, "cargo test: 3m12s (median 2m40s over 5 runs, +20%)");
        assert!(format_timing_comparison("cargo test", 192_000, &[]).is_none());
    }

    #[test]
    fn jobs_history_cli_parses_clear_and_profile() {
        let parsed = parse_jobs_cli(["ca jobs", "history", "--clear", "--profile", "work"])
            .expect("jobs history parses");
        assert!(parsed.clear);
        assert_eq!(
            parsed.profile,
            crate::runtime::ActiveProfile::Named("work".into())
        );
        assert!(parse_jobs_cli(["ca jobs"]).is_err());
        assert!(parse_jobs_cli(["ca jobs", "history", "unexpected"]).is_err());
    }

    #[tokio::test]
    async fn timing_history_disabled_writes_nothing() {
        let _guard = timing_history_guard();
        reset_timing_history_for_test();
        let job_cwd_dir = isolated_job_cwd();
        let history_dir = tempfile::tempdir().unwrap();
        write_fake_cargo(
            job_cwd_dir.path(),
            "printf '%s\\n' 'test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out'",
        );
        arm_timing_history(false, history_dir.path().to_path_buf());
        let manager = JobManager::new();
        let command = format!(
            "PATH={}/bin cargo test --offline --secret-token",
            job_cwd_dir.path().display()
        );
        let id = manager
            .start_sandboxed(
                command,
                job_cwd(&job_cwd_dir),
                false,
                Duration::from_secs(5),
                job_roots(&job_cwd_dir),
                false,
                crate::sandbox::SandboxMode::Off,
            )
            .await
            .unwrap();
        let job = manager.await_job(id).await.unwrap();
        assert_eq!(job.status, JobStatus::Completed { exit_code: 0 });
        assert!(!history_dir.path().join("timing-history.json").exists());
        assert!(timing_comparison_for_job(id).is_none());
        assert!(!job.formatted_output().contains("median"));
        reset_timing_history_for_test();
    }

    #[tokio::test]
    async fn timing_history_stores_hash_duration_exit_and_counts_without_command_text() {
        let _guard = timing_history_guard();
        reset_timing_history_for_test();
        let job_cwd_dir = isolated_job_cwd();
        let history_dir = tempfile::tempdir().unwrap();
        write_fake_cargo(
            job_cwd_dir.path(),
            "printf '%s\\n' 'CANARY_OUTPUT_SHOULD_NOT_BE_STORED'\nprintf '%s\\n' 'test result: FAILED. 3 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out'\nexit 101",
        );
        arm_timing_history(true, history_dir.path().to_path_buf());
        let manager = JobManager::new();
        let command = format!(
            "PATH={}/bin cargo test --offline --secret-token",
            job_cwd_dir.path().display()
        );
        let id = manager
            .start_sandboxed(
                command.clone(),
                job_cwd(&job_cwd_dir),
                false,
                Duration::from_secs(5),
                job_roots(&job_cwd_dir),
                false,
                crate::sandbox::SandboxMode::Off,
            )
            .await
            .unwrap();
        let job = manager.await_job(id).await.unwrap();
        assert_eq!(
            job.status,
            JobStatus::Failed {
                exit_code: Some(101)
            }
        );
        let stored =
            std::fs::read_to_string(history_dir.path().join("timing-history.json")).unwrap();
        assert!(!stored.contains("secret-token"), "{stored}");
        assert!(
            !stored.contains("CANARY_OUTPUT_SHOULD_NOT_BE_STORED"),
            "{stored}"
        );
        assert!(!stored.contains(&command), "{stored}");
        assert!(!stored.contains("PATH="), "{stored}");
        let parsed: TimingHistoryFile = serde_json::from_str(&stored).unwrap();
        assert_eq!(parsed.schema, TIMING_HISTORY_SCHEMA);
        assert_eq!(parsed.records.len(), 1);
        assert_eq!(parsed.records[0].kind, "cargo test");
        assert_eq!(parsed.records[0].exit_code, Some(101));
        assert_eq!(parsed.records[0].tests_passed, Some(3));
        assert_eq!(parsed.records[0].tests_failed, Some(1));
        assert_eq!(parsed.records[0].command_hash.len(), 64);
        reset_timing_history_for_test();
    }

    #[tokio::test]
    async fn timing_history_records_comparison_on_repeated_runs() {
        let _guard = timing_history_guard();
        reset_timing_history_for_test();
        let job_cwd_dir = isolated_job_cwd();
        let history_dir = tempfile::tempdir().unwrap();
        write_fake_cargo(
            job_cwd_dir.path(),
            "printf '%s\\n' 'test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out'",
        );
        arm_timing_history(true, history_dir.path().to_path_buf());
        let manager = JobManager::new();
        let command = format!(
            "PATH={}/bin cargo test --offline repeated",
            job_cwd_dir.path().display()
        );
        let first = manager
            .start_sandboxed(
                command.clone(),
                job_cwd(&job_cwd_dir),
                false,
                Duration::from_secs(5),
                job_roots(&job_cwd_dir),
                false,
                crate::sandbox::SandboxMode::Off,
            )
            .await
            .unwrap();
        let first_job = manager.await_job(first).await.unwrap();
        assert!(timing_comparison_for_job(first).is_none());
        assert!(!first_job.formatted_output().contains("median"));
        let second = manager
            .start_sandboxed(
                command,
                job_cwd(&job_cwd_dir),
                false,
                Duration::from_secs(5),
                job_roots(&job_cwd_dir),
                false,
                crate::sandbox::SandboxMode::Off,
            )
            .await
            .unwrap();
        let second_job = manager.await_job(second).await.unwrap();
        let comparison = timing_comparison_for_job(second).expect("second run comparison");
        assert!(comparison.starts_with("cargo test: "), "{comparison}");
        assert!(comparison.contains("median "), "{comparison}");
        assert!(comparison.contains("over 1 run"), "{comparison}");
        assert!(
            second_job.formatted_output().contains(&comparison),
            "{}",
            second_job.formatted_output()
        );
        reset_timing_history_for_test();
    }

    #[test]
    fn timing_history_prunes_to_the_cap() {
        let mut records = Vec::new();
        for index in 0..(TIMING_HISTORY_PER_COMMAND + 5) {
            records.push(TimingRecord {
                command_hash: "abc".into(),
                kind: "cargo test".into(),
                duration_ms: index as u64,
                exit_code: Some(0),
                tests_passed: Some(1),
                tests_failed: Some(0),
            });
        }
        prune_timing_records(&mut records);
        assert_eq!(records.len(), TIMING_HISTORY_PER_COMMAND);
        assert_eq!(records[0].duration_ms, 5);
        let mut many = Vec::new();
        for index in 0..(TIMING_HISTORY_TOTAL + 3) {
            many.push(TimingRecord {
                command_hash: format!("hash-{index}"),
                kind: "cargo test".into(),
                duration_ms: 1,
                exit_code: Some(0),
                tests_passed: None,
                tests_failed: None,
            });
        }
        prune_timing_records(&mut many);
        assert_eq!(many.len(), TIMING_HISTORY_TOTAL);
        assert_eq!(many[0].command_hash, "hash-3");
    }

    #[test]
    fn timing_history_clear_removes_the_store() {
        let _guard = timing_history_guard();
        reset_timing_history_for_test();
        let history_dir = tempfile::tempdir().unwrap();
        arm_timing_history(true, history_dir.path().to_path_buf());
        record_finished_job_timing(
            JobId::new(),
            "cargo test --offline",
            "/tmp/project",
            Duration::from_millis(1200),
            JobStatus::Completed { exit_code: 0 },
            "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out",
            "",
        );
        assert!(history_dir.path().join("timing-history.json").exists());
        clear_timing_history(history_dir.path()).unwrap();
        assert!(!history_dir.path().join("timing-history.json").exists());
        reset_timing_history_for_test();
    }

    #[tokio::test]
    async fn timing_history_ignores_non_test_jobs() {
        let _guard = timing_history_guard();
        reset_timing_history_for_test();
        let job_cwd_dir = isolated_job_cwd();
        let history_dir = tempfile::tempdir().unwrap();
        arm_timing_history(true, history_dir.path().to_path_buf());
        let manager = JobManager::new();
        let id = manager
            .start(
                "printf ordinary",
                job_cwd(&job_cwd_dir),
                false,
                Duration::from_secs(5),
            )
            .await
            .unwrap();
        let job = manager.await_job(id).await.unwrap();
        assert_eq!(job.status, JobStatus::Completed { exit_code: 0 });
        assert!(!history_dir.path().join("timing-history.json").exists());
        reset_timing_history_for_test();
    }

    #[tokio::test]
    async fn unmarked_model_jobs_are_not_steer_run_commands() {
        let job_cwd_dir = isolated_job_cwd();
        let manager = JobManager::new();
        let owner = JobOwner::new(None);
        let id = manager
            .start_sandboxed_owned_with_origin(
                "sleep 2",
                job_cwd(&job_cwd_dir),
                false,
                Duration::from_secs(4),
                job_roots(&job_cwd_dir),
                false,
                crate::sandbox::SandboxMode::PolicyOnly,
                owner,
                JobOrigin::ModelTool,
            )
            .await
            .unwrap();
        assert!(manager.running_run_commands_owned(owner).await.is_empty());
        manager.mark_run_command_owned(id, owner).await.unwrap();
        assert_eq!(manager.running_run_commands_owned(owner).await, vec![id]);
        manager.kill_owned(id, owner).await.unwrap();
        manager.await_job_owned(id, owner).await.unwrap();
    }
}
