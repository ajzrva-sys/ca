use crate::terminal_text::sanitize_terminal_text;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const MAX_GIT_BYTES: usize = 2 * 1024 * 1024;
const MAX_FILE_BYTES: usize = 512 * 1024;
const MAX_TRACKED_FILES: usize = 256;
const MAX_DETAIL_CHARS: usize = 200;
pub const DEFAULT_TIMEOUT_SECS: u64 = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Options {
    pub enabled: bool,
    pub timeout: Duration,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            enabled: true,
            timeout: Duration::from_secs(DEFAULT_TIMEOUT_SECS),
        }
    }
}

impl Options {
    pub fn from_config(enabled: bool, timeout_secs: u64) -> Self {
        Self {
            enabled,
            timeout: Duration::from_secs(timeout_secs.max(1)),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitBaseline {
    pub root: PathBuf,
    pub head: Option<String>,
    pub files: BTreeMap<String, Option<String>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Passed,
    Unproven,
    Skipped,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub status: Status,
    pub reason: String,
    pub source_files: Vec<String>,
    pub test_files: Vec<String>,
    pub command: Option<String>,
}

impl Default for Report {
    fn default() -> Self {
        Self::skipped("not run")
    }
}

impl Report {
    pub fn skipped(reason: impl Into<String>) -> Self {
        Self {
            status: Status::Skipped,
            reason: reason.into(),
            source_files: Vec::new(),
            test_files: Vec::new(),
            command: None,
        }
    }

    pub fn holds_completion(&self) -> bool {
        self.status == Status::Unproven
    }

    pub fn note(&self) -> Option<String> {
        match self.status {
            Status::Passed => Some(format!(
                "Mutation sensitivity: tests failed after reverting source ({})",
                detail_list(&self.test_files)
            )),
            Status::Unproven => {
                let mut lines = vec![
                    "Mutation sensitivity: 1 finding".into(),
                    format!(
                        "- tests still passed after reverting source: {}",
                        detail_list(&self.source_files)
                    ),
                    format!("- tests: {}", detail_list(&self.test_files)),
                ];
                if let Some(command) = &self.command {
                    lines.push(format!("- command: {command}"));
                }
                Some(lines.join("\n"))
            }
            Status::Skipped => Some(format!(
                "Mutation sensitivity: skipped ({})",
                sanitize_terminal_text(&self.reason)
            )),
        }
    }
}

pub fn capture_git_baseline(root: &Path) -> Option<GitBaseline> {
    let root = git_root(root)?;
    let head = git_text(&root, &["rev-parse", "HEAD"])
        .ok()
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty());
    let mut files = BTreeMap::new();
    for path in dirty_paths(&root, head.as_deref()) {
        if files.len() >= MAX_TRACKED_FILES {
            break;
        }
        files.insert(path.clone(), read_worktree(&root, &path));
    }
    Some(GitBaseline { root, head, files })
}

pub fn check(baseline: &GitBaseline, options: Options) -> Report {
    let snapshot = snapshot_tree(&baseline.root);
    let report = check_inner(baseline, options);
    if snapshot_tree(&baseline.root) != snapshot {
        return Report::skipped("working tree changed during the isolated check");
    }
    report
}

fn check_inner(baseline: &GitBaseline, options: Options) -> Report {
    if !options.enabled {
        return Report::skipped("disabled");
    }
    let changed = changed_paths(baseline);
    let mut source_files = Vec::new();
    let mut test_files = Vec::new();
    for path in &changed {
        if is_test_like(Path::new(path), baseline, path) {
            test_files.push(path.clone());
        } else if is_source_like(path) {
            source_files.push(path.clone());
        }
    }
    if test_files.is_empty() {
        return Report::skipped("no changed tests");
    }
    if source_files.is_empty() {
        return Report::skipped("no changed source");
    }
    let Some(command) = select_test_command(&baseline.root, &test_files) else {
        let mut report = Report::skipped("no runnable test command");
        report.source_files = source_files;
        report.test_files = test_files;
        return report;
    };
    match run_isolated(baseline, &source_files, &command, options.timeout) {
        IsolatedOutcome::Failed => Report {
            status: Status::Passed,
            reason: "tests failed after reverting source".into(),
            source_files,
            test_files,
            command: Some(command.display()),
        },
        IsolatedOutcome::Succeeded => Report {
            status: Status::Unproven,
            reason: "tests still passed after reverting source".into(),
            source_files,
            test_files,
            command: Some(command.display()),
        },
        IsolatedOutcome::Skipped(reason) => {
            let mut report = Report::skipped(reason);
            report.source_files = source_files;
            report.test_files = test_files;
            report.command = Some(command.display());
            report
        }
    }
}

enum IsolatedOutcome {
    Failed,
    Succeeded,
    Skipped(String),
}

struct IsolatedWorktree {
    repo: PathBuf,
    path: PathBuf,
}

impl Drop for IsolatedWorktree {
    fn drop(&mut self) {
        let _ = git_bytes(
            &self.repo,
            &[
                "worktree",
                "remove",
                "--force",
                self.path.to_str().unwrap_or(""),
            ],
        );
        let _ = std::fs::remove_dir_all(&self.path);
        let _ = git_bytes(&self.repo, &["worktree", "prune"]);
    }
}

fn run_isolated(
    baseline: &GitBaseline,
    source_files: &[String],
    command: &TestCommand,
    timeout: Duration,
) -> IsolatedOutcome {
    let parent = match tempfile::tempdir() {
        Ok(dir) => dir,
        Err(_) => return IsolatedOutcome::Skipped("isolated copy could not be created".into()),
    };
    let worktree_path = parent.path().join("tree");
    let Some(worktree_str) = worktree_path.to_str() else {
        return IsolatedOutcome::Skipped("isolated copy path is invalid".into());
    };
    if git_bytes(
        &baseline.root,
        &["worktree", "add", "--detach", worktree_str, "HEAD"],
    )
    .is_err()
    {
        return IsolatedOutcome::Skipped("isolated worktree could not be created".into());
    }
    let guard = IsolatedWorktree {
        repo: baseline.root.clone(),
        path: worktree_path.clone(),
    };
    if overlay_worktree(baseline, &worktree_path).is_err() {
        drop(guard);
        return IsolatedOutcome::Skipped("isolated worktree could not be updated".into());
    }
    if revert_source(baseline, &worktree_path, source_files).is_err() {
        drop(guard);
        return IsolatedOutcome::Skipped("source revert in the isolated copy failed".into());
    }
    let outcome = run_command(&worktree_path, command, timeout);
    drop(guard);
    outcome
}

fn overlay_worktree(baseline: &GitBaseline, worktree: &Path) -> Result<(), String> {
    for path in dirty_paths(&baseline.root, baseline.head.as_deref()) {
        copy_path(&baseline.root, worktree, &path)?;
    }
    for path in baseline.files.keys() {
        copy_path(&baseline.root, worktree, path)?;
    }
    Ok(())
}

fn revert_source(
    baseline: &GitBaseline,
    worktree: &Path,
    source_files: &[String],
) -> Result<(), String> {
    for path in source_files {
        match baseline_content(baseline, path) {
            Some(text) => {
                let dest = worktree.join(path);
                if let Some(parent) = dest.parent() {
                    std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
                }
                std::fs::write(dest, text).map_err(|error| error.to_string())?;
            }
            None => {
                let dest = worktree.join(path);
                if dest.exists() {
                    std::fs::remove_file(&dest).map_err(|error| error.to_string())?;
                }
            }
        }
    }
    Ok(())
}

fn copy_path(from_root: &Path, to_root: &Path, relative: &str) -> Result<(), String> {
    let source = from_root.join(relative);
    let dest = to_root.join(relative);
    if !source.exists() {
        if dest.exists() {
            std::fs::remove_file(&dest).map_err(|error| error.to_string())?;
        }
        return Ok(());
    }
    let meta = std::fs::symlink_metadata(&source).map_err(|error| error.to_string())?;
    if !meta.is_file() {
        return Ok(());
    }
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    std::fs::copy(&source, &dest).map_err(|error| error.to_string())?;
    Ok(())
}

struct TestCommand {
    program: String,
    args: Vec<String>,
}

impl TestCommand {
    fn display(&self) -> String {
        let mut parts = vec![self.program.clone()];
        parts.extend(self.args.iter().cloned());
        parts.join(" ")
    }
}

fn select_test_command(root: &Path, test_files: &[String]) -> Option<TestCommand> {
    if test_files.iter().any(|path| path.ends_with(".py")) {
        return python_command(test_files);
    }
    if root.join("Cargo.toml").is_file()
        && test_files
            .iter()
            .any(|path| path.ends_with(".rs") || path.contains("/tests/"))
    {
        return rust_command(root, test_files);
    }
    if root.join("go.mod").is_file() && test_files.iter().any(|path| path.ends_with("_test.go")) {
        return Some(TestCommand {
            program: "go".into(),
            args: vec!["test".into(), "./...".into()],
        });
    }
    if root.join("package.json").is_file()
        && test_files
            .iter()
            .any(|path| path.ends_with(".js") || path.ends_with(".ts") || path.contains(".test."))
    {
        return Some(TestCommand {
            program: "npm".into(),
            args: vec!["test".into(), "--silent".into()],
        });
    }
    None
}

fn python_command(test_files: &[String]) -> Option<TestCommand> {
    let program = if command_exists("python3") {
        "python3"
    } else if command_exists("python") {
        "python"
    } else {
        return None;
    };
    let mut args = vec!["-m".into(), "unittest".into()];
    for path in test_files.iter().filter(|path| path.ends_with(".py")) {
        args.push(python_module(path));
    }
    if args.len() == 2 {
        return None;
    }
    Some(TestCommand {
        program: program.into(),
        args,
    })
}

fn python_module(path: &str) -> String {
    path.trim_end_matches(".py").replace('/', ".")
}

fn rust_command(root: &Path, test_files: &[String]) -> Option<TestCommand> {
    if !command_exists("cargo") {
        return None;
    }
    let mut args = vec!["test".into(), "--offline".into()];
    if root.join("Cargo.lock").is_file() {
        args.push("--locked".into());
    }
    let integration: Vec<&String> = test_files
        .iter()
        .filter(|path| path.starts_with("tests/") && path.ends_with(".rs"))
        .collect();
    if integration.len() == 1 {
        let stem = Path::new(integration[0])
            .file_stem()
            .and_then(|stem| stem.to_str())?;
        args.push("--test".into());
        args.push(stem.into());
    }
    Some(TestCommand {
        program: "cargo".into(),
        args,
    })
}

fn command_exists(name: &str) -> bool {
    Command::new(name)
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

fn run_command(cwd: &Path, command: &TestCommand, timeout: Duration) -> IsolatedOutcome {
    let mut builder = Command::new(&command.program);
    builder
        .args(&command.args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0");
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        builder.process_group(0);
    }
    let mut child = match builder.spawn() {
        Ok(child) => child,
        Err(_) => {
            return IsolatedOutcome::Skipped("test command could not start".into());
        }
    };
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                return if status.success() {
                    IsolatedOutcome::Succeeded
                } else {
                    IsolatedOutcome::Failed
                };
            }
            Ok(None) if started.elapsed() >= timeout => {
                kill_child(&mut child);
                let _ = child.wait();
                return IsolatedOutcome::Skipped("timeout".into());
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(_) => {
                kill_child(&mut child);
                let _ = child.wait();
                return IsolatedOutcome::Skipped("test command wait failed".into());
            }
        }
    }
}

fn kill_child(child: &mut std::process::Child) {
    #[cfg(unix)]
    {
        let pid = child.id() as i32;
        unsafe {
            libc::kill(-pid, libc::SIGKILL);
        }
    }
    let _ = child.kill();
}

fn changed_paths(baseline: &GitBaseline) -> Vec<String> {
    let mut paths = BTreeSet::new();
    paths.extend(baseline.files.keys().cloned());
    paths.extend(dirty_paths(&baseline.root, baseline.head.as_deref()));
    paths
        .into_iter()
        .filter(|path| {
            let before = baseline_content(baseline, path);
            let after = read_worktree(&baseline.root, path);
            before != after
        })
        .take(MAX_TRACKED_FILES)
        .collect()
}

fn is_test_like(path: &Path, baseline: &GitBaseline, relative: &str) -> bool {
    if crate::changes::is_test_path(path) {
        return true;
    }
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    if name.starts_with("test_")
        || name.contains(".test.")
        || name.ends_with("_test.py")
        || name.ends_with("_test.go")
    {
        return true;
    }
    match read_worktree(&baseline.root, relative) {
        Some(text) => has_test_region(&text),
        None => false,
    }
}

fn is_source_like(path: &str) -> bool {
    let path = Path::new(path);
    if crate::direct_check::is_prose_path(path.to_str().unwrap_or("")) {
        return false;
    }
    matches!(
        path.extension().and_then(|ext| ext.to_str()),
        Some("rs" | "py" | "js" | "ts" | "tsx" | "go" | "c" | "cc" | "cpp" | "h" | "java")
    )
}

fn has_test_region(text: &str) -> bool {
    text.contains("#[cfg(test)]")
        || text.contains("#[test]")
        || text.contains("#[tokio::test]")
        || text.contains("def test_")
        || text.contains("unittest")
}

fn baseline_content(baseline: &GitBaseline, path: &str) -> Option<String> {
    if let Some(saved) = baseline.files.get(path) {
        return saved.clone();
    }
    let head = baseline.head.as_deref()?;
    git_text(&baseline.root, &["show", &format!("{head}:{path}")])
        .ok()
        .filter(|text| text.len() <= MAX_FILE_BYTES)
}

fn read_worktree(root: &Path, relative: &str) -> Option<String> {
    let path = root.join(relative);
    if !path.exists() {
        return None;
    }
    let meta = std::fs::symlink_metadata(&path).ok()?;
    if !meta.is_file() || meta.len() > MAX_FILE_BYTES as u64 {
        return None;
    }
    String::from_utf8(std::fs::read(path).ok()?).ok()
}

fn snapshot_tree(root: &Path) -> BTreeMap<String, [u8; 32]> {
    let mut snapshot = BTreeMap::new();
    let head = git_text(root, &["rev-parse", "HEAD"])
        .ok()
        .map(|text| text.trim().to_string());
    for path in dirty_paths(root, head.as_deref())
        .into_iter()
        .chain(tracked_paths(root))
    {
        if snapshot.len() >= MAX_TRACKED_FILES * 4 {
            break;
        }
        if let Ok(bytes) = std::fs::read(root.join(&path)) {
            snapshot.insert(path, Sha256::digest(bytes).into());
        } else {
            snapshot.insert(path, [0; 32]);
        }
    }
    snapshot
}

fn tracked_paths(root: &Path) -> Vec<String> {
    let mut paths = BTreeSet::new();
    collect_nul(&mut paths, git_bytes(root, &["ls-files", "-z"]));
    paths.into_iter().collect()
}

fn detail_list(items: &[String]) -> String {
    let shown = items
        .iter()
        .take(8)
        .map(|item| sanitize_terminal_text(item))
        .collect::<Vec<_>>()
        .join(", ");
    if shown.len() > MAX_DETAIL_CHARS {
        shown.chars().take(MAX_DETAIL_CHARS).collect()
    } else if shown.is_empty() {
        "none".into()
    } else {
        shown
    }
}

fn git_root(root: &Path) -> Option<PathBuf> {
    let text = git_text(root, &["rev-parse", "--show-toplevel"]).ok()?;
    let path = PathBuf::from(text.trim());
    path.is_dir().then_some(path)
}

fn dirty_paths(root: &Path, head: Option<&str>) -> Vec<String> {
    let mut paths = BTreeSet::new();
    if let Some(head) = head {
        collect_nul(
            &mut paths,
            git_bytes(root, &["diff", "--name-only", "-z", head]),
        );
        collect_nul(
            &mut paths,
            git_bytes(root, &["diff", "--name-only", "-z", "--cached", head]),
        );
    } else {
        collect_nul(
            &mut paths,
            git_bytes(root, &["diff", "--name-only", "-z", "--cached"]),
        );
        collect_nul(&mut paths, git_bytes(root, &["ls-files", "-z"]));
    }
    collect_nul(
        &mut paths,
        git_bytes(root, &["ls-files", "--others", "--exclude-standard", "-z"]),
    );
    paths.into_iter().collect()
}

fn collect_nul(paths: &mut BTreeSet<String>, output: Result<Vec<u8>, String>) {
    let Ok(bytes) = output else {
        return;
    };
    for raw in bytes.split(|byte| *byte == 0) {
        if raw.is_empty() {
            continue;
        }
        if let Ok(path) = std::str::from_utf8(raw) {
            paths.insert(path.replace('\\', "/"));
        }
    }
}

fn git_text(root: &Path, args: &[&str]) -> Result<String, String> {
    let bytes = git_bytes(root, args)?;
    String::from_utf8(bytes).map_err(|_| "git output was not utf-8".into())
}

fn git_bytes(root: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    let mut command = ca_automation::git_metadata::command(root);
    if args.first() == Some(&"diff") {
        command
            .arg("diff")
            .args(["--no-ext-diff", "--no-textconv"])
            .args(&args[1..]);
    } else {
        command.args(args);
    }
    let output = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|error| error.to_string())?;
    if output.stdout.len() > MAX_GIT_BYTES {
        return Err("git output exceeded the mutation-sensitivity cap".into());
    }
    if !output.status.success() {
        return Err("git command failed".into());
    }
    Ok(output.stdout)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(root: &Path, args: &[&str]) {
        let status = Command::new("git")
            .args(args)
            .current_dir(root)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_TERMINAL_PROMPT", "0")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "{args:?}");
    }

    fn seed_repo(source: &str, test: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        git(dir.path(), &["init", "-b", "main"]);
        git(dir.path(), &["config", "user.email", "ca@example.test"]);
        git(dir.path(), &["config", "user.name", "ca"]);
        std::fs::write(dir.path().join("add.py"), source).unwrap();
        std::fs::write(dir.path().join("test_add.py"), test).unwrap();
        git(dir.path(), &["add", "add.py", "test_add.py"]);
        git(dir.path(), &["commit", "-m", "seed"]);
        dir
    }

    fn tree_bytes(root: &Path) -> BTreeMap<String, Vec<u8>> {
        let mut files = BTreeMap::new();
        for name in ["add.py", "test_add.py", "notes.txt"] {
            let path = root.join(name);
            if path.exists() {
                files.insert(name.into(), std::fs::read(path).unwrap());
            }
        }
        files
    }

    const SOURCE_BEFORE: &str = "def add(a, b):\n    return a - b\n";
    const SOURCE_AFTER: &str = "def add(a, b):\n    return a + b\n";
    const TEST_STRICT: &str = "import unittest\nfrom add import add\n\nclass AddTest(unittest.TestCase):\n    def test_add(self):\n        self.assertEqual(add(1, 2), 3)\n";
    const TEST_WEAK: &str = "import unittest\nfrom add import add\n\nclass AddTest(unittest.TestCase):\n    def test_add(self):\n        self.assertTrue(True)\n";

    #[test]
    fn mutation_sensitivity_caught_revert_passes() {
        let repo = seed_repo(SOURCE_BEFORE, TEST_WEAK);
        let baseline = capture_git_baseline(repo.path()).unwrap();
        std::fs::write(repo.path().join("add.py"), SOURCE_AFTER).unwrap();
        std::fs::write(repo.path().join("test_add.py"), TEST_STRICT).unwrap();
        let before = tree_bytes(repo.path());
        let report = check(&baseline, Options::default());
        assert_eq!(report.status, Status::Passed, "{}", report.reason);
        assert!(!report.holds_completion());
        assert_eq!(tree_bytes(repo.path()), before);
    }

    #[test]
    fn mutation_sensitivity_missed_revert_is_unproven_and_holds() {
        let repo = seed_repo(SOURCE_BEFORE, TEST_WEAK);
        let baseline = capture_git_baseline(repo.path()).unwrap();
        std::fs::write(repo.path().join("add.py"), SOURCE_AFTER).unwrap();
        std::fs::write(
            repo.path().join("test_add.py"),
            "import unittest\nfrom add import add\n\nclass AddTest(unittest.TestCase):\n    def test_add(self):\n        add(1, 2)\n        self.assertTrue(True)\n",
        )
        .unwrap();
        let before = tree_bytes(repo.path());
        let report = check(&baseline, Options::default());
        assert_eq!(report.status, Status::Unproven, "{}", report.reason);
        assert_ne!(report.status, Status::Passed);
        assert!(report.holds_completion());
        let note = report.note().unwrap();
        assert!(note.contains("Mutation sensitivity: 1 finding"), "{note}");
        assert!(note.contains("add.py"), "{note}");
        assert!(note.contains("test_add.py"), "{note}");
        assert_eq!(tree_bytes(repo.path()), before);
    }

    #[test]
    fn mutation_sensitivity_skips_without_changed_tests() {
        let repo = seed_repo(SOURCE_BEFORE, TEST_STRICT);
        let baseline = capture_git_baseline(repo.path()).unwrap();
        std::fs::write(repo.path().join("add.py"), SOURCE_AFTER).unwrap();
        let report = check(&baseline, Options::default());
        assert_eq!(report.status, Status::Skipped);
        assert_eq!(report.reason, "no changed tests");
        assert_ne!(report.status, Status::Passed);
        assert!(!report.holds_completion());
        assert!(report
            .note()
            .unwrap()
            .contains("skipped (no changed tests)"));
    }

    #[test]
    fn mutation_sensitivity_skips_without_changed_source() {
        let repo = seed_repo(SOURCE_AFTER, TEST_WEAK);
        let baseline = capture_git_baseline(repo.path()).unwrap();
        std::fs::write(repo.path().join("test_add.py"), TEST_STRICT).unwrap();
        let report = check(&baseline, Options::default());
        assert_eq!(report.status, Status::Skipped);
        assert_eq!(report.reason, "no changed source");
        assert_ne!(report.status, Status::Passed);
    }

    #[test]
    fn mutation_sensitivity_skips_when_disabled() {
        let repo = seed_repo(SOURCE_BEFORE, TEST_WEAK);
        let baseline = capture_git_baseline(repo.path()).unwrap();
        std::fs::write(repo.path().join("add.py"), SOURCE_AFTER).unwrap();
        std::fs::write(repo.path().join("test_add.py"), TEST_STRICT).unwrap();
        let report = check(
            &baseline,
            Options {
                enabled: false,
                timeout: Duration::from_secs(5),
            },
        );
        assert_eq!(report.status, Status::Skipped);
        assert_eq!(report.reason, "disabled");
        assert_ne!(report.status, Status::Passed);
    }

    #[test]
    fn mutation_sensitivity_skips_without_runnable_command() {
        let dir = tempfile::tempdir().unwrap();
        git(dir.path(), &["init", "-b", "main"]);
        git(dir.path(), &["config", "user.email", "ca@example.test"]);
        git(dir.path(), &["config", "user.name", "ca"]);
        std::fs::write(
            dir.path().join("lib.rs"),
            "pub fn add(a: i32, b: i32) -> i32 { a - b }\n",
        )
        .unwrap();
        std::fs::create_dir_all(dir.path().join("tests")).unwrap();
        std::fs::write(
            dir.path().join("tests/add.rs"),
            "#[test]\nfn adds() { assert_eq!(1, 1); }\n",
        )
        .unwrap();
        git(dir.path(), &["add", "lib.rs", "tests/add.rs"]);
        git(dir.path(), &["commit", "-m", "seed"]);
        let baseline = capture_git_baseline(dir.path()).unwrap();
        std::fs::write(
            dir.path().join("lib.rs"),
            "pub fn add(a: i32, b: i32) -> i32 { a + b }\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("tests/add.rs"),
            "#[test]\nfn adds() { assert_eq!(1 + 1, 2); }\n",
        )
        .unwrap();
        let report = check(&baseline, Options::default());
        assert_eq!(report.status, Status::Skipped);
        assert_eq!(report.reason, "no runnable test command");
        assert_ne!(report.status, Status::Passed);
    }

    #[test]
    fn mutation_sensitivity_timeout_is_skipped_and_tree_restored() {
        let repo = seed_repo(SOURCE_BEFORE, TEST_WEAK);
        let baseline = capture_git_baseline(repo.path()).unwrap();
        std::fs::write(repo.path().join("add.py"), SOURCE_AFTER).unwrap();
        std::fs::write(
            repo.path().join("test_add.py"),
            "import time, unittest\nfrom add import add\n\nclass AddTest(unittest.TestCase):\n    def test_add(self):\n        time.sleep(5)\n        self.assertEqual(add(1, 2), 3)\n",
        )
        .unwrap();
        let before = tree_bytes(repo.path());
        let report = check(
            &baseline,
            Options {
                enabled: true,
                timeout: Duration::from_secs(1),
            },
        );
        assert_eq!(report.status, Status::Skipped, "{}", report.reason);
        assert_eq!(report.reason, "timeout");
        assert_ne!(report.status, Status::Passed);
        assert_eq!(tree_bytes(repo.path()), before);
    }

    #[test]
    fn mutation_sensitivity_failed_command_restores_the_working_tree() {
        let repo = seed_repo(SOURCE_BEFORE, TEST_WEAK);
        let baseline = capture_git_baseline(repo.path()).unwrap();
        std::fs::write(repo.path().join("add.py"), SOURCE_AFTER).unwrap();
        std::fs::write(
            repo.path().join("test_add.py"),
            "import unittest\nfrom add import add\n\nclass AddTest(unittest.TestCase):\n    def test_add(self):\n        raise RuntimeError('boom')\n",
        )
        .unwrap();
        let before = tree_bytes(repo.path());
        let report = check(&baseline, Options::default());
        assert_eq!(report.status, Status::Passed, "{}", report.reason);
        assert_eq!(tree_bytes(repo.path()), before);
        let leftover = std::fs::read_dir(repo.path())
            .unwrap()
            .filter_map(|entry| entry.ok())
            .any(|entry| entry.file_name().to_string_lossy().contains("tree"));
        assert!(!leftover);
    }
}
