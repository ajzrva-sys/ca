use std::collections::BTreeMap;

const MAX_SUMMARY_BYTES: usize = 16 * 1024;
const MAX_LISTED_PATHS: usize = 12;
const MAX_LISTED_DIAGNOSTICS: usize = 20;
const HUMAN_SUMMARY_MARKER: &str =
    "[semantic presentation; transformed/omitted detail remains in the bounded raw Ctrl+O expansion]";
const MODEL_SUMMARY_MARKER: &str =
    "[semantic command summary; transformed/omitted detail remains in the process-local bounded raw capture]";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandKind {
    GitStatus,
    GitDiff,
    CargoTest,
    CargoClippy,
    Pytest,
    Jest,
    Vitest,
    Tsc,
    GoTest,
    Gh,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandObservation {
    pub log_artifact: Option<Box<crate::inference_artifacts::JobLogArtifact>>,
    pub build_diagnosis: Option<Box<serde_json::Value>>,
    pub command: String,
    pub cwd: String,
    pub protected_sources: bool,
    pub network_requested: bool,
    pub status: crate::jobs::JobStatus,
    pub stdout: String,
    pub stderr: String,
    pub stdout_omitted_bytes: usize,
    pub stderr_omitted_bytes: usize,
    pub bounded_model_text: String,
}

impl CommandObservation {
    pub fn from_job(job: &crate::jobs::JobInfo, network_requested: bool) -> Self {
        Self {
            log_artifact: job.log_artifact.clone().map(Box::new),
            build_diagnosis: None,
            command: job.command.clone(),
            cwd: job.cwd.clone(),
            protected_sources: job.protected_sources,
            network_requested,
            status: job.status,
            stdout: job.stdout.clone(),
            stderr: job.stderr.clone(),
            stdout_omitted_bytes: job.stdout_omitted_bytes,
            stderr_omitted_bytes: job.stderr_omitted_bytes,
            bounded_model_text: job.formatted_output(),
        }
    }

    fn capture_incomplete(&self) -> bool {
        self.stdout_omitted_bytes > 0 || self.stderr_omitted_bytes > 0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FullOutputRerun {
    pub command: String,
    pub cwd: String,
    pub network_requested: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemanticPresentation {
    pub kind: CommandKind,
    pub collapsed: String,
    pub raw: String,
    pub rerun: FullOutputRerun,
}

pub fn recognized_test_counts(command: &str, stdout: &str, stderr: &str) -> Option<(u32, u32)> {
    let kind = classify_command(command)?;
    let combined = format!("{stdout}\n{stderr}");
    match kind {
        CommandKind::CargoTest => cargo_test_counts(&combined),
        CommandKind::Pytest => pytest_counts(&combined),
        CommandKind::Jest => jest_counts(&combined),
        CommandKind::Vitest => vitest_counts(&combined),
        CommandKind::GoTest => go_test_counts(&combined),
        CommandKind::CargoClippy
        | CommandKind::Tsc
        | CommandKind::Gh
        | CommandKind::GitStatus
        | CommandKind::GitDiff => None,
    }
}

fn cargo_test_counts(combined: &str) -> Option<(u32, u32)> {
    static RESULT: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"test result: (?:ok|FAILED)\. ([0-9]+) passed; ([0-9]+) failed; ([0-9]+) ignored; ([0-9]+) measured; ([0-9]+) filtered out",
        )
        .expect("fixed cargo test summary regex")
    });
    let mut passed = 0_u32;
    let mut failed = 0_u32;
    let mut suites = 0_u32;
    for captures in RESULT.captures_iter(combined) {
        suites = suites.saturating_add(1);
        passed = passed.saturating_add(captures[1].parse().ok()?);
        failed = failed.saturating_add(captures[2].parse().ok()?);
    }
    (suites > 0).then_some((passed, failed))
}

fn pytest_counts(combined: &str) -> Option<(u32, u32)> {
    static SUMMARY: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"(?:=+\s*)?(?:no tests ran|(?:\d+ (?:failed|passed|skipped|errors?|xfailed|xpassed|warnings?|deselected)(?:, )?)+) in \d+(?:\.\d+)?s(?:\s*=+)?",
        )
        .expect("fixed pytest summary regex")
    });
    static COUNT: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"(\d+) (failed|passed|skipped|errors?|xfailed|xpassed|warnings?|deselected)",
        )
        .expect("fixed pytest count regex")
    });
    let summary_line = combined
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| SUMMARY.is_match(line))?;
    let mut passed = 0_u32;
    let mut failed = 0_u32;
    for captures in COUNT.captures_iter(summary_line) {
        let count = captures[1].parse::<u32>().ok()?;
        match &captures[2] {
            "failed" => failed = count,
            "passed" => passed = count,
            _ => {}
        }
    }
    Some((passed, failed))
}

fn jest_counts(combined: &str) -> Option<(u32, u32)> {
    static TESTS: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"^Tests:\s+(.+)$").expect("fixed jest tests regex")
    });
    static COUNT: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(\d+) (failed|skipped|todo|passed|total)")
            .expect("fixed jest count regex")
    });
    let summary_line = combined.lines().rev().find_map(|line| {
        TESTS
            .captures(line.trim())
            .map(|captures| captures[1].to_string())
    })?;
    let mut passed = 0_u32;
    let mut failed = 0_u32;
    for captures in COUNT.captures_iter(&summary_line) {
        let count = captures[1].parse::<u32>().ok()?;
        match &captures[2] {
            "failed" => failed = count,
            "passed" => passed = count,
            _ => {}
        }
    }
    Some((passed, failed))
}

fn vitest_counts(combined: &str) -> Option<(u32, u32)> {
    static TESTS: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"^\s*Tests\s+(.+)$").expect("fixed vitest tests regex")
    });
    static COUNT: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(\d+) (failed|passed|skipped|todo)").expect("fixed vitest count regex")
    });
    let summary_line = combined.lines().rev().find_map(|line| {
        let trimmed = line.trim();
        if trimmed.starts_with("Test Files") {
            return None;
        }
        TESTS
            .captures(trimmed)
            .map(|captures| captures[1].to_string())
            .filter(|body| COUNT.is_match(body))
    })?;
    let mut passed = 0_u32;
    let mut failed = 0_u32;
    for captures in COUNT.captures_iter(&summary_line) {
        let count = captures[1].parse::<u32>().ok()?;
        match &captures[2] {
            "failed" => failed = count,
            "passed" => passed = count,
            _ => {}
        }
    }
    Some((passed, failed))
}

fn go_test_counts(combined: &str) -> Option<(u32, u32)> {
    let mut passed = 0_u32;
    let mut failed = 0_u32;
    let mut saw = false;
    for line in combined.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("--- PASS: ") {
            saw = true;
            passed = passed.saturating_add(1);
        } else if trimmed.starts_with("--- FAIL: ") {
            saw = true;
            failed = failed.saturating_add(1);
        }
    }
    saw.then_some((passed, failed))
}

pub fn classify_command(command: &str) -> Option<CommandKind> {
    let words = closed_shell_words(command)?;
    if words.iter().any(|argument| {
        matches!(argument.as_str(), "-h" | "--help" | "--version")
            || argument.starts_with("--message-format")
    }) {
        return None;
    }
    match words.as_slice() {
        [program, ..] if program == "pytest" => Some(CommandKind::Pytest),
        [python, flag, pytest, ..]
            if matches!(python.as_str(), "python" | "python3")
                && flag == "-m"
                && pytest == "pytest" =>
        {
            Some(CommandKind::Pytest)
        }
        [npx, tool, ..] if npx == "npx" && tool == "jest" => Some(CommandKind::Jest),
        [npx, tool, rest @ ..] if npx == "npx" && tool == "vitest" => {
            if rest.first().is_some_and(|argument| argument == "watch") {
                None
            } else {
                Some(CommandKind::Vitest)
            }
        }
        [npx, tool, ..] if npx == "npx" && tool == "tsc" => Some(CommandKind::Tsc),
        [go, test, ..] if go == "go" && test == "test" => Some(CommandKind::GoTest),
        [gh, group, action, ..]
            if gh == "gh"
                && ((group == "pr" && action == "checks")
                    || (group == "run" && action == "view")) =>
        {
            Some(CommandKind::Gh)
        }
        [program, subcommand, rest @ ..] => match (program.as_str(), subcommand.as_str()) {
            ("git", "status")
                if !rest
                    .iter()
                    .any(|argument| argument.starts_with("--porcelain=v2")) =>
            {
                Some(CommandKind::GitStatus)
            }
            ("git", "diff")
                if !rest.iter().any(|argument| {
                    matches!(
                        argument.as_str(),
                        "--no-index" | "--ext-diff" | "--textconv" | "--quiet"
                    ) || argument == "--output"
                        || argument.starts_with("--output=")
                }) =>
            {
                Some(CommandKind::GitDiff)
            }
            ("cargo", "test") => Some(CommandKind::CargoTest),
            ("cargo", "clippy") => Some(CommandKind::CargoClippy),
            _ => None,
        },
        _ => None,
    }
}

pub fn summarize(observation: &CommandObservation) -> Option<SemanticPresentation> {
    let kind = classify_command(&observation.command)?;
    let mut collapsed = match kind {
        CommandKind::GitStatus => summarize_git_status(observation)?,
        CommandKind::GitDiff => summarize_git_diff(observation)?,
        CommandKind::CargoTest => summarize_cargo_test(observation)?,
        CommandKind::CargoClippy => summarize_cargo_clippy(observation)?,
        CommandKind::Pytest => summarize_pytest(observation)?,
        CommandKind::Jest => summarize_jest(observation)?,
        CommandKind::Vitest => summarize_vitest(observation)?,
        CommandKind::Tsc => summarize_tsc(observation)?,
        CommandKind::GoTest => summarize_go_test(observation)?,
        CommandKind::Gh => summarize_gh(observation)?,
    };
    if observation.capture_incomplete() {
        collapsed.push_str(&format!(
            "\n[source capture incomplete: {} stdout bytes and {} stderr bytes omitted before semantic processing]",
            observation.stdout_omitted_bytes, observation.stderr_omitted_bytes
        ));
    }
    collapsed.push('\n');
    collapsed.push_str(HUMAN_SUMMARY_MARKER);
    let collapsed = bound_summary(collapsed);
    Some(SemanticPresentation {
        kind,
        collapsed,
        raw: observation.bounded_model_text.clone(),
        rerun: FullOutputRerun {
            command: observation.command.clone(),
            cwd: observation.cwd.clone(),
            network_requested: observation.network_requested,
        },
    })
}

pub fn model_text_for_policy(
    result: &crate::agent::registry::ToolExecutionResult,
    policy: crate::config::CommandOutputPolicy,
) -> String {
    if policy == crate::config::CommandOutputPolicy::Semantic {
        if let Some(mut summary) = result.command_observation().and_then(summarize) {
            summary.collapsed = summary
                .collapsed
                .replace(HUMAN_SUMMARY_MARKER, MODEL_SUMMARY_MARKER);
            if let Some(observation) = result.command_observation() {
                if let Some(artifact) = &observation.log_artifact {
                    summary.collapsed.push_str(&format!(
                        "\nStored log: {}",
                        serde_json::to_string(artifact).unwrap_or_default()
                    ));
                }
                if let Some(diagnosis) = &observation.build_diagnosis {
                    summary
                        .collapsed
                        .push_str(&format!("\nBuild-log diagnosis (inferred): {diagnosis}"));
                }
            }
            crate::context_observation::record_transformed_execution(
                result.model_text(),
                &summary.collapsed,
            );
            return with_timing_comparison(result.model_text(), summary.collapsed);
        }
    }
    if policy == crate::config::CommandOutputPolicy::Bounded {
        if let Some(condensed) = bounded_passing_verification_model_text(result) {
            return with_timing_comparison(result.model_text(), condensed);
        }
    }
    result.model_text().to_string()
}

fn with_timing_comparison(original: &str, mut text: String) -> String {
    if let Some(line) = crate::jobs::timing_comparison_line(original) {
        if !text.contains(line) {
            text.push('\n');
            text.push_str(line);
        }
    }
    text
}

fn bounded_passing_verification_model_text(
    result: &crate::agent::registry::ToolExecutionResult,
) -> Option<String> {
    let observation = result.command_observation()?;
    if !status_success(observation.status) {
        return None;
    }
    let kind = classify_command(&observation.command)?;
    if !is_bounded_verification_kind(kind) {
        return None;
    }
    let mut summary = summarize(observation)?;
    if !summary_reports_zero_failures(kind, &summary.collapsed) {
        return None;
    }
    if capture_warnings_dropped_by_summary(observation, &summary.collapsed) {
        return None;
    }
    summary.collapsed = summary
        .collapsed
        .replace(HUMAN_SUMMARY_MARKER, MODEL_SUMMARY_MARKER);
    if let Some(artifact) = &observation.log_artifact {
        summary.collapsed.push_str(&format!(
            "\nStored log: {}",
            serde_json::to_string(artifact).unwrap_or_default()
        ));
    }
    if let Some(diagnosis) = &observation.build_diagnosis {
        summary
            .collapsed
            .push_str(&format!("\nBuild-log diagnosis (inferred): {diagnosis}"));
    }
    if summary.collapsed.len() >= result.model_text().len() {
        return None;
    }
    crate::context_observation::record_transformed_execution(
        result.model_text(),
        &summary.collapsed,
    );
    Some(summary.collapsed)
}

fn is_bounded_verification_kind(kind: CommandKind) -> bool {
    matches!(
        kind,
        CommandKind::CargoTest
            | CommandKind::Pytest
            | CommandKind::Jest
            | CommandKind::Vitest
            | CommandKind::GoTest
            | CommandKind::CargoClippy
            | CommandKind::Tsc
    )
}

fn summary_reports_zero_failures(kind: CommandKind, collapsed: &str) -> bool {
    match kind {
        CommandKind::CargoTest | CommandKind::Jest | CommandKind::Vitest => {
            labeled_count(collapsed, &["failed"]) == Some(0)
        }
        CommandKind::Pytest => {
            labeled_count(collapsed, &["failed"]) == Some(0)
                && labeled_count(collapsed, &["errors", "error"]) == Some(0)
        }
        CommandKind::GoTest => match labeled_count(collapsed, &["failed"]) {
            Some(failed) => failed == 0,
            None => {
                !collapsed.contains("Failing tests:")
                    && !collapsed.lines().any(|line| {
                        let trimmed = line.trim();
                        trimmed == "FAIL"
                            || trimmed.starts_with("FAIL\t")
                            || trimmed.starts_with("--- FAIL:")
                    })
            }
        },
        CommandKind::CargoClippy | CommandKind::Tsc => {
            labeled_count(collapsed, &["errors", "error"]) == Some(0)
        }
        CommandKind::GitStatus | CommandKind::GitDiff | CommandKind::Gh => false,
    }
}

fn labeled_count(text: &str, labels: &[&str]) -> Option<usize> {
    for label in labels {
        let needle = format!(" {label}");
        let mut search = text;
        while let Some(index) = search.find(&needle) {
            let before = &search[..index];
            let digits = before
                .rsplit(|character: char| !character.is_ascii_digit())
                .next()
                .unwrap_or("");
            if !digits.is_empty() {
                if let Ok(count) = digits.parse::<usize>() {
                    let after = &search[index + needle.len()..];
                    if after.is_empty()
                        || after.starts_with(|character: char| {
                            !character.is_ascii_alphanumeric() && character != '_'
                        })
                    {
                        return Some(count);
                    }
                }
            }
            search = &search[index + needle.len()..];
        }
    }
    None
}

fn capture_warnings_dropped_by_summary(observation: &CommandObservation, collapsed: &str) -> bool {
    capture_contains_warnings(observation) && !summary_preserves_warnings(collapsed)
}

fn summary_preserves_warnings(collapsed: &str) -> bool {
    collapsed.to_ascii_lowercase().contains("warning")
}

fn capture_contains_warnings(observation: &CommandObservation) -> bool {
    let combined = format!("{}\n{}", observation.stdout, observation.stderr);
    combined.lines().any(line_contains_warning)
}

fn line_contains_warning(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    trimmed.starts_with("warning:")
        || trimmed.starts_with("warning[")
        || lower.contains("warnings summary")
        || lower.contains("warning ts")
        || pytest_warning_count(trimmed)
}

fn pytest_warning_count(line: &str) -> bool {
    labeled_count(line, &["warnings", "warning"]).is_some_and(|count| count > 0)
}

pub(crate) fn closed_shell_words(command: &str) -> Option<Vec<String>> {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Quote {
        None,
        Single,
        Double,
    }

    if command.is_empty()
        || command
            .chars()
            .any(|character| matches!(character, '\0' | '\n' | '\r'))
    {
        return None;
    }
    let mut words = Vec::new();
    let mut current = String::new();
    let mut started = false;
    let mut quote = Quote::None;
    let mut characters = command.chars();
    while let Some(character) = characters.next() {
        match quote {
            Quote::None if character.is_whitespace() => {
                if started {
                    words.push(std::mem::take(&mut current));
                    started = false;
                }
            }
            Quote::None if character == '\'' => {
                quote = Quote::Single;
                started = true;
            }
            Quote::None if character == '"' => {
                quote = Quote::Double;
                started = true;
            }
            Quote::None if character == '\\' => {
                let escaped = characters.next()?;
                if escaped.is_control() {
                    return None;
                }
                current.push(escaped);
                started = true;
            }
            Quote::None
                if matches!(
                    character,
                    ';' | '|'
                        | '&'
                        | '<'
                        | '>'
                        | '$'
                        | '`'
                        | '('
                        | ')'
                        | '{'
                        | '}'
                        | '['
                        | ']'
                        | '*'
                        | '?'
                        | '~'
                        | '#'
                ) =>
            {
                return None;
            }
            Quote::None => {
                if character.is_control() {
                    return None;
                }
                current.push(character);
                started = true;
            }
            Quote::Single if character == '\'' => quote = Quote::None,
            Quote::Single => {
                if character.is_control() {
                    return None;
                }
                current.push(character);
            }
            Quote::Double if character == '"' => quote = Quote::None,
            Quote::Double if matches!(character, '$' | '`') => return None,
            Quote::Double if character == '\\' => {
                let escaped = characters.next()?;
                if escaped.is_control() {
                    return None;
                }
                current.push(escaped);
            }
            Quote::Double => {
                if character.is_control() {
                    return None;
                }
                current.push(character);
            }
        }
    }
    if quote != Quote::None {
        return None;
    }
    if started {
        words.push(current);
    }
    (!words.is_empty()).then_some(words)
}

fn summarize_git_status(observation: &CommandObservation) -> Option<String> {
    let output = observation.stdout.trim_end_matches('\n');
    if output.is_empty() {
        return Some(format!(
            "Git status · clean · {}",
            terminal_status(observation.status)
        ));
    }
    let mut groups = BTreeMap::<&'static str, Vec<String>>::new();
    let mut long_section = None;
    let mut parsed = 0_usize;
    for line in output.lines() {
        if line.trim().is_empty() {
            continue;
        }
        if let (Some(code), Some(separator)) = (line.get(..2), line.as_bytes().get(2)) {
            if *separator == b' ' && is_short_status_code(code) {
                let label = short_status_label(code);
                groups
                    .entry(label)
                    .or_default()
                    .push(safe(line.get(3..).unwrap_or("").trim()));
                parsed += 1;
                continue;
            }
        }
        let trimmed = line.trim();
        if let Some((label, path)) = long_status_entry(trimmed) {
            groups.entry(label).or_default().push(safe(path));
            parsed += 1;
            continue;
        }
        if trimmed == "Untracked files:" {
            long_section = Some("untracked");
            continue;
        }
        if trimmed.ends_with(':')
            || trimmed.starts_with("On branch ")
            || trimmed.starts_with("Your branch ")
            || trimmed.starts_with("Your branch is ")
            || trimmed.starts_with("Changes ")
            || trimmed.starts_with("Unmerged paths")
            || trimmed.starts_with("no changes added")
            || trimmed == "nothing to commit, working tree clean"
            || trimmed.starts_with("(use ")
        {
            if trimmed != "Untracked files:" {
                long_section = None;
            }
            continue;
        }
        if line.starts_with('\t') {
            if let Some(label) = long_section {
                groups.entry(label).or_default().push(safe(trimmed));
                parsed += 1;
                continue;
            }
        }
        return None;
    }
    if parsed == 0 {
        return None;
    }
    let total = groups.values().map(Vec::len).sum::<usize>();
    let mut result = format!(
        "Git status · {total} {} · {}",
        if total == 1 { "path" } else { "paths" },
        terminal_status(observation.status)
    );
    let counts = groups
        .iter()
        .map(|(label, paths)| format!("{label} {}", paths.len()))
        .collect::<Vec<_>>();
    result.push('\n');
    result.push_str(&counts.join(" · "));
    for (label, paths) in groups {
        result.push_str(&format!("\n{label}:"));
        for path in paths.iter().take(MAX_LISTED_PATHS) {
            result.push_str(&format!("\n  {path}"));
        }
        if paths.len() > MAX_LISTED_PATHS {
            result.push_str(&format!(
                "\n  +{} paths omitted from semantic summary",
                paths.len() - MAX_LISTED_PATHS
            ));
        }
    }
    Some(result)
}

fn is_short_status_code(code: &str) -> bool {
    code == "??"
        || code == "!!"
        || code
            .bytes()
            .all(|byte| matches!(byte, b' ' | b'M' | b'T' | b'A' | b'D' | b'R' | b'C' | b'U'))
}

fn short_status_label(code: &str) -> &'static str {
    if code == "??" {
        "untracked"
    } else if code == "!!" {
        "ignored"
    } else if code.contains('U') || matches!(code, "AA" | "DD") {
        "conflicted"
    } else if code.contains('R') {
        "renamed"
    } else if code.contains('C') {
        "copied"
    } else if code.contains('D') {
        "deleted"
    } else if code.contains('A') {
        "added"
    } else if code.contains('T') {
        "type-changed"
    } else {
        "modified"
    }
}

fn long_status_entry(line: &str) -> Option<(&'static str, &str)> {
    for (prefix, label) in [
        ("modified:", "modified"),
        ("new file:", "added"),
        ("deleted:", "deleted"),
        ("renamed:", "renamed"),
        ("copied:", "copied"),
        ("both modified:", "conflicted"),
        ("both added:", "conflicted"),
    ] {
        if let Some(path) = line.strip_prefix(prefix).map(str::trim) {
            if !path.is_empty() {
                return Some((label, path));
            }
        }
    }
    None
}

#[derive(Default)]
struct DiffFile {
    path: String,
    added: usize,
    deleted: usize,
    binary: bool,
}

fn summarize_git_diff(observation: &CommandObservation) -> Option<String> {
    if observation.stdout.is_empty() {
        return Some(format!(
            "Git diff · no captured changes · {}",
            terminal_status(observation.status)
        ));
    }
    let mut files = Vec::<DiffFile>::new();
    let mut current = None;
    let mut patch_lines = 0_usize;
    for line in observation.stdout.lines() {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            if let Some(file) = current.take() {
                files.push(file);
            }
            let path = rest.split_once(" b/").map(|(_, path)| path).unwrap_or(rest);
            current = Some(DiffFile {
                path: safe(path.trim_matches('"')),
                ..DiffFile::default()
            });
            patch_lines += 1;
        } else if let Some(file) = current.as_mut() {
            patch_lines += 1;
            if let Some(path) = line.strip_prefix("+++ b/") {
                file.path = safe(path.trim_matches('"'));
            } else if line.starts_with("Binary files ") || line.starts_with("GIT binary patch") {
                file.binary = true;
            } else if line.starts_with('+') && !line.starts_with("+++") {
                file.added += 1;
            } else if line.starts_with('-') && !line.starts_with("---") {
                file.deleted += 1;
            }
        } else if !line.trim().is_empty() {
            return None;
        }
    }
    if let Some(file) = current {
        files.push(file);
    }
    if files.is_empty() {
        return None;
    }
    let added = files.iter().map(|file| file.added).sum::<usize>();
    let deleted = files.iter().map(|file| file.deleted).sum::<usize>();
    let mut result = format!(
        "Git diff · {} {} · +{added} -{deleted} · {}",
        files.len(),
        if files.len() == 1 { "file" } else { "files" },
        terminal_status(observation.status)
    );
    for file in files.iter().take(MAX_LISTED_PATHS) {
        let binary = if file.binary { " · binary" } else { "" };
        result.push_str(&format!(
            "\n{} · +{} -{}{}",
            file.path, file.added, file.deleted, binary
        ));
    }
    if files.len() > MAX_LISTED_PATHS {
        result.push_str(&format!(
            "\n+{} files omitted from semantic summary",
            files.len() - MAX_LISTED_PATHS
        ));
    }
    result.push_str(&format!(
        "\n{patch_lines} captured patch lines omitted from collapsed view"
    ));
    Some(result)
}

fn summarize_cargo_test(observation: &CommandObservation) -> Option<String> {
    static RESULT: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"test result: (?:ok|FAILED)\. ([0-9]+) passed; ([0-9]+) failed; ([0-9]+) ignored; ([0-9]+) measured; ([0-9]+) filtered out",
        )
        .expect("fixed cargo test summary regex")
    });
    let combined = format!("{}\n{}", observation.stdout, observation.stderr);
    let mut suites = 0_usize;
    let mut totals = [0_usize; 5];
    for captures in RESULT.captures_iter(&combined) {
        suites += 1;
        for (index, total) in totals.iter_mut().enumerate() {
            *total += captures[index + 1].parse::<usize>().ok()?;
        }
    }
    if suites == 0 {
        return None;
    }
    let mut failures = Vec::new();
    for line in combined.lines() {
        let trimmed = line.trim();
        if let Some(name) = trimmed
            .strip_prefix("test ")
            .and_then(|value| value.strip_suffix(" ... FAILED"))
        {
            if !failures.iter().any(|existing| existing == name) {
                failures.push(safe(name));
            }
        }
    }
    let mut result = format!(
        "Cargo test · {} · {} suites\n{} passed · {} failed · {} ignored · {} measured · {} filtered out",
        terminal_status(observation.status),
        suites,
        totals[0],
        totals[1],
        totals[2],
        totals[3],
        totals[4]
    );
    if !failures.is_empty() {
        result.push_str("\nFailing tests:");
        for failure in failures.iter().take(MAX_LISTED_DIAGNOSTICS) {
            result.push_str(&format!("\n  {failure}"));
        }
        if failures.len() > MAX_LISTED_DIAGNOSTICS {
            result.push_str(&format!(
                "\n  +{} failures omitted from semantic summary",
                failures.len() - MAX_LISTED_DIAGNOSTICS
            ));
        }
    }
    let detail_lines = cargo_failure_detail_lines(&combined);
    if !detail_lines.is_empty() {
        result.push_str("\nBounded failure detail:");
        for line in detail_lines {
            result.push_str(&format!("\n  {}", safe(&line)));
        }
    }
    Some(result)
}

fn cargo_failure_detail_lines(output: &str) -> Vec<String> {
    let mut detail = Vec::new();
    let mut remaining = 0_usize;
    for line in output.lines() {
        if line.starts_with("---- ") && line.ends_with(" stdout ----") {
            remaining = 6;
        }
        if remaining > 0 {
            detail.push(line.to_string());
            remaining -= 1;
            if detail.len() == 24 {
                break;
            }
        }
    }
    detail
}

fn summarize_cargo_clippy(observation: &CommandObservation) -> Option<String> {
    let combined = format!("{}\n{}", observation.stdout, observation.stderr);
    let mut diagnostics = Vec::<(&'static str, String, Option<String>)>::new();
    for line in combined.lines() {
        let trimmed = line.trim();
        let (severity, rest) = if let Some(rest) = trimmed.strip_prefix("error") {
            ("error", rest)
        } else if let Some(rest) = trimmed.strip_prefix("warning") {
            ("warning", rest)
        } else {
            continue;
        };
        let (code, message) = if let Some(rest) = rest.strip_prefix('[') {
            rest.split_once("]:")
                .map_or((None, rest), |(code, message)| {
                    (Some(safe(code)), message.trim())
                })
        } else {
            (None, rest.strip_prefix(':').unwrap_or(rest).trim())
        };
        if !message.is_empty() {
            diagnostics.push((severity, safe(message), code));
        }
    }
    if diagnostics.is_empty() && !status_success(observation.status) {
        return None;
    }
    let errors = diagnostics
        .iter()
        .filter(|(severity, _, _)| *severity == "error")
        .count();
    let warnings = diagnostics.len().saturating_sub(errors);
    let mut result = format!(
        "Cargo Clippy · {}\n{errors} {} · {warnings} {}",
        terminal_status(observation.status),
        if errors == 1 { "error" } else { "errors" },
        if warnings == 1 { "warning" } else { "warnings" }
    );
    for (severity, message, code) in diagnostics.iter().take(MAX_LISTED_DIAGNOSTICS) {
        let code = code
            .as_deref()
            .map_or_else(String::new, |code| format!(" [{code}]"));
        result.push_str(&format!("\n{severity}{code}: {message}"));
    }
    if diagnostics.len() > MAX_LISTED_DIAGNOSTICS {
        result.push_str(&format!(
            "\n+{} diagnostics omitted from semantic summary",
            diagnostics.len() - MAX_LISTED_DIAGNOSTICS
        ));
    }
    Some(result)
}

fn sanitized_combined(observation: &CommandObservation) -> String {
    safe(&format!("{}\n{}", observation.stdout, observation.stderr))
}

fn push_listed_items(result: &mut String, heading: &str, items: &[String], omitted_label: &str) {
    if items.is_empty() {
        return;
    }
    result.push_str(heading);
    for item in items.iter().take(MAX_LISTED_DIAGNOSTICS) {
        result.push_str(&format!("\n  {item}"));
    }
    if items.len() > MAX_LISTED_DIAGNOSTICS {
        result.push_str(&format!(
            "\n  +{} {omitted_label} omitted from semantic summary",
            items.len() - MAX_LISTED_DIAGNOSTICS
        ));
    }
}

fn push_bounded_detail(result: &mut String, lines: &[String]) {
    if lines.is_empty() {
        return;
    }
    result.push_str("\nBounded failure detail:");
    for line in lines {
        result.push_str(&format!("\n  {}", safe(line)));
    }
}

fn take_detail_window(
    output: &str,
    start: impl Fn(&str) -> bool,
    stop: impl Fn(&str) -> bool,
) -> Vec<String> {
    let mut detail = Vec::new();
    let mut remaining = 0_usize;
    for line in output.lines() {
        if start(line) {
            remaining = 6;
        } else if remaining > 0 && stop(line) {
            remaining = 0;
        }
        if remaining > 0 {
            detail.push(line.to_string());
            remaining -= 1;
            if detail.len() == 24 {
                break;
            }
        }
    }
    detail
}

fn counted_label(count: usize, singular: &str, plural: &str) -> String {
    format!("{count} {}", if count == 1 { singular } else { plural })
}

fn summarize_pytest(observation: &CommandObservation) -> Option<String> {
    static SUMMARY: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"(?:=+\s*)?(?:no tests ran|(?:\d+ (?:failed|passed|skipped|errors?|xfailed|xpassed|warnings?|deselected)(?:, )?)+) in \d+(?:\.\d+)?s(?:\s*=+)?",
        )
        .expect("fixed pytest summary regex")
    });
    static COUNT: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"(\d+) (failed|passed|skipped|errors?|xfailed|xpassed|warnings?|deselected)",
        )
        .expect("fixed pytest count regex")
    });
    let combined = sanitized_combined(observation);
    let summary_line = combined
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| SUMMARY.is_match(line))?;
    let mut failed = 0_usize;
    let mut passed = 0_usize;
    let mut skipped = 0_usize;
    let mut errors = 0_usize;
    for captures in COUNT.captures_iter(summary_line) {
        let count = captures[1].parse::<usize>().ok()?;
        match &captures[2] {
            "failed" => failed = count,
            "passed" => passed = count,
            "skipped" => skipped = count,
            "error" | "errors" => errors = count,
            _ => {}
        }
    }
    let mut failures = Vec::new();
    for line in combined.lines() {
        let trimmed = line.trim();
        if let Some(name) = trimmed
            .strip_prefix("FAILED ")
            .or_else(|| trimmed.strip_prefix("ERROR "))
        {
            let name = name.split(" - ").next().unwrap_or(name).trim();
            if !name.is_empty() && !failures.iter().any(|existing| existing == name) {
                failures.push(safe(name));
            }
        }
    }
    let mut result = format!(
        "pytest · {}\n{passed} passed · {failed} failed · {skipped} skipped · {errors} errors",
        terminal_status(observation.status)
    );
    push_listed_items(&mut result, "\nFailing tests:", &failures, "failures");
    let detail = take_detail_window(
        &combined,
        |line| line.contains("FAILURES") || line.contains("ERRORS"),
        |line| line.contains("short test summary info") || SUMMARY.is_match(line.trim()),
    );
    push_bounded_detail(&mut result, &detail);
    Some(result)
}

fn summarize_jest(observation: &CommandObservation) -> Option<String> {
    static TESTS: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"^Tests:\s+(.+)$").expect("fixed jest tests regex")
    });
    static COUNT: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(\d+) (failed|skipped|todo|passed|total)")
            .expect("fixed jest count regex")
    });
    let combined = sanitized_combined(observation);
    let summary_line = combined.lines().rev().find_map(|line| {
        TESTS
            .captures(line.trim())
            .map(|captures| captures[1].to_string())
    })?;
    let mut failed = 0_usize;
    let mut passed = 0_usize;
    let mut skipped = 0_usize;
    let mut total = None;
    for captures in COUNT.captures_iter(&summary_line) {
        let count = captures[1].parse::<usize>().ok()?;
        match &captures[2] {
            "failed" => failed = count,
            "passed" => passed = count,
            "skipped" => skipped = count,
            "total" => total = Some(count),
            _ => {}
        }
    }
    total?;
    let mut failures = Vec::new();
    for line in combined.lines() {
        let trimmed = line.trim();
        if let Some(name) = trimmed.strip_prefix("● ").map(str::trim) {
            if !name.is_empty()
                && !name.starts_with("●")
                && !failures.iter().any(|existing| existing == name)
            {
                failures.push(safe(name));
            }
        } else if let Some(path) = trimmed.strip_prefix("FAIL ").map(str::trim) {
            if !path.is_empty() && !failures.iter().any(|existing| existing == path) {
                failures.push(safe(path));
            }
        }
    }
    let mut result = format!(
        "Jest · {}\n{passed} passed · {failed} failed · {skipped} skipped",
        terminal_status(observation.status)
    );
    push_listed_items(&mut result, "\nFailing tests:", &failures, "failures");
    let detail = take_detail_window(
        &combined,
        |line| line.trim_start().starts_with("● "),
        |line| line.trim_start().starts_with("Test Suites:"),
    );
    push_bounded_detail(&mut result, &detail);
    Some(result)
}

fn summarize_vitest(observation: &CommandObservation) -> Option<String> {
    static TESTS: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"^\s*Tests\s+(.+)$").expect("fixed vitest tests regex")
    });
    static COUNT: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(\d+) (failed|passed|skipped|todo)").expect("fixed vitest count regex")
    });
    let combined = sanitized_combined(observation);
    let summary_line = combined.lines().rev().find_map(|line| {
        let trimmed = line.trim();
        if trimmed.starts_with("Test Files") {
            return None;
        }
        TESTS
            .captures(trimmed)
            .map(|captures| captures[1].to_string())
            .filter(|body| COUNT.is_match(body))
    })?;
    let mut failed = 0_usize;
    let mut passed = 0_usize;
    let mut skipped = 0_usize;
    for captures in COUNT.captures_iter(&summary_line) {
        let count = captures[1].parse::<usize>().ok()?;
        match &captures[2] {
            "failed" => failed = count,
            "passed" => passed = count,
            "skipped" => skipped = count,
            _ => {}
        }
    }
    let mut failures = Vec::new();
    for line in combined.lines() {
        let trimmed = line.trim();
        let name = trimmed
            .strip_prefix("FAIL ")
            .or_else(|| trimmed.strip_prefix("× "))
            .or_else(|| trimmed.strip_prefix("✗ "))
            .map(str::trim);
        if let Some(name) = name {
            let name = name
                .rsplit_once(' ')
                .filter(|(_, duration)| duration.ends_with("ms") || duration.ends_with('s'))
                .map(|(name, _)| name)
                .unwrap_or(name);
            if !name.is_empty() && !failures.iter().any(|existing| existing == name) {
                failures.push(safe(name));
            }
        }
    }
    let mut result = format!(
        "Vitest · {}\n{passed} passed · {failed} failed · {skipped} skipped",
        terminal_status(observation.status)
    );
    push_listed_items(&mut result, "\nFailing tests:", &failures, "failures");
    let detail = take_detail_window(
        &combined,
        |line| {
            let trimmed = line.trim();
            trimmed.starts_with("FAIL ")
                || trimmed.contains("Failed Tests")
                || trimmed.starts_with("× ")
        },
        |line| line.trim().starts_with("Test Files"),
    );
    push_bounded_detail(&mut result, &detail);
    Some(result)
}

fn summarize_tsc(observation: &CommandObservation) -> Option<String> {
    static PAREN: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"^(.+)\((\d+),(\d+)\): (error|warning) (TS\d+): (.+)$")
            .expect("fixed tsc paren diagnostic regex")
    });
    static PRETTY: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"^(.+):(\d+):(\d+) - (error|warning) (TS\d+): (.+)$")
            .expect("fixed tsc pretty diagnostic regex")
    });
    static BARE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"^(error|warning) (TS\d+): (.+)$")
            .expect("fixed tsc bare diagnostic regex")
    });
    let combined = sanitized_combined(observation);
    let mut diagnostics = Vec::new();
    for line in combined.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(captures) = PAREN.captures(trimmed).or_else(|| PRETTY.captures(trimmed)) {
            diagnostics.push((
                captures[4].to_string(),
                format!("{}:{}:{}", safe(&captures[1]), &captures[2], &captures[3]),
                captures[5].to_string(),
                safe(captures[6].trim()),
            ));
        } else if let Some(captures) = BARE.captures(trimmed) {
            diagnostics.push((
                captures[1].to_string(),
                String::new(),
                captures[2].to_string(),
                safe(captures[3].trim()),
            ));
        }
    }
    if diagnostics.is_empty() {
        if combined.trim().is_empty() && status_success(observation.status) {
            return Some(format!(
                "tsc · {}\n0 errors · 0 warnings",
                terminal_status(observation.status)
            ));
        }
        return None;
    }
    let errors = diagnostics
        .iter()
        .filter(|(severity, _, _, _)| severity == "error")
        .count();
    let warnings = diagnostics.len().saturating_sub(errors);
    let mut result = format!(
        "tsc · {}\n{} · {}",
        terminal_status(observation.status),
        counted_label(errors, "error", "errors"),
        counted_label(warnings, "warning", "warnings")
    );
    let listed = diagnostics
        .iter()
        .map(|(severity, location, code, message)| {
            if location.is_empty() {
                format!("{severity} {code}: {message}")
            } else {
                format!("{location} · {severity} {code}: {message}")
            }
        })
        .collect::<Vec<_>>();
    push_listed_items(&mut result, "\nDiagnostics:", &listed, "diagnostics");
    Some(result)
}

fn summarize_go_test(observation: &CommandObservation) -> Option<String> {
    let combined = sanitized_combined(observation);
    let mut recognized = false;
    let mut passed = 0_usize;
    let mut failed = 0_usize;
    let mut skipped = 0_usize;
    let mut saw_test_result = false;
    let mut failures = Vec::new();
    let mut packages = Vec::new();
    for line in combined.lines() {
        let trimmed = line.trim();
        if trimmed == "PASS" || trimmed == "FAIL" {
            recognized = true;
            continue;
        }
        if let Some(name) = trimmed
            .strip_prefix("--- FAIL: ")
            .and_then(|value| value.split_once(" (").map(|(name, _)| name))
        {
            recognized = true;
            saw_test_result = true;
            failed += 1;
            if !failures.iter().any(|existing| existing == name) {
                failures.push(safe(name));
            }
            continue;
        }
        if trimmed.starts_with("--- PASS: ") {
            recognized = true;
            saw_test_result = true;
            passed += 1;
            continue;
        }
        if trimmed.starts_with("--- SKIP: ") {
            recognized = true;
            saw_test_result = true;
            skipped += 1;
            continue;
        }
        if trimmed.starts_with("ok  \t")
            || trimmed.starts_with("ok\t")
            || trimmed.starts_with("FAIL\t")
            || trimmed.starts_with("?\t")
            || trimmed.starts_with("?  \t")
        {
            recognized = true;
            packages.push(safe(trimmed));
        }
    }
    if !recognized {
        return None;
    }
    let mut result = format!("go test · {}", terminal_status(observation.status));
    if saw_test_result {
        result.push_str(&format!(
            "\n{passed} passed · {failed} failed · {skipped} skipped"
        ));
    }
    if !packages.is_empty() {
        result.push('\n');
        result.push_str(&packages.join(" · "));
    }
    push_listed_items(&mut result, "\nFailing tests:", &failures, "failures");
    let detail = take_detail_window(
        &combined,
        |line| line.trim().starts_with("--- FAIL: "),
        |line| {
            let trimmed = line.trim();
            trimmed.starts_with("--- ")
                || trimmed == "FAIL"
                || trimmed == "PASS"
                || trimmed.starts_with("FAIL\t")
                || trimmed.starts_with("ok  \t")
        },
    );
    push_bounded_detail(&mut result, &detail);
    Some(result)
}

fn summarize_gh(observation: &CommandObservation) -> Option<String> {
    let combined = sanitized_combined(observation);
    if observation.command.split_whitespace().nth(1) == Some("pr") {
        summarize_gh_pr_checks(observation, &combined)
    } else {
        summarize_gh_run_view(observation, &combined)
    }
}

fn summarize_gh_pr_checks(observation: &CommandObservation, combined: &str) -> Option<String> {
    let mut passed = 0_usize;
    let mut failed = 0_usize;
    let mut skipped = 0_usize;
    let mut pending = 0_usize;
    let mut failures = Vec::new();
    let mut parsed = 0_usize;
    for line in combined.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some((name, state)) = gh_pr_check_row(trimmed) {
            parsed += 1;
            match state {
                "pass" | "success" => passed += 1,
                "fail" | "failure" | "failed" => {
                    failed += 1;
                    failures.push(safe(name));
                }
                "skipping" | "skipped" | "skip" => skipped += 1,
                "pending" | "queued" | "in_progress" => pending += 1,
                "cancel" | "cancelled" | "canceled" => {
                    failed += 1;
                    failures.push(safe(name));
                }
                _ => return None,
            }
            continue;
        }
        if trimmed.starts_with("All checks were successful")
            || trimmed.starts_with("Some checks were not successful")
            || trimmed.contains(" successful")
            || trimmed.contains(" failing")
        {
            continue;
        }
        if let Some((name, state)) = gh_pr_check_tty_row(trimmed) {
            parsed += 1;
            match state {
                "pass" => passed += 1,
                "fail" => {
                    failed += 1;
                    failures.push(safe(name));
                }
                "skipping" => skipped += 1,
                "pending" => pending += 1,
                _ => return None,
            }
            continue;
        }
        return None;
    }
    if parsed == 0 {
        return None;
    }
    let mut result = format!(
        "gh pr checks · {}\n{passed} passed · {failed} failed · {skipped} skipped · {pending} pending",
        terminal_status(observation.status)
    );
    push_listed_items(&mut result, "\nFailing checks:", &failures, "failures");
    Some(result)
}

fn gh_pr_check_tty_row(line: &str) -> Option<(&str, &'static str)> {
    let (state, rest) =
        if let Some(rest) = line.strip_prefix("✓ ").or_else(|| line.strip_prefix("✔ ")) {
            ("pass", rest)
        } else if let Some(rest) = line
            .strip_prefix("X ")
            .or_else(|| line.strip_prefix("✗ "))
            .or_else(|| line.strip_prefix("× "))
        {
            ("fail", rest)
        } else if let Some(rest) = line.strip_prefix("- ") {
            ("skipping", rest)
        } else {
            let rest = line.strip_prefix("* ")?;
            ("pending", rest)
        };
    let name = rest.trim();
    if name.is_empty() {
        None
    } else {
        Some((name, state))
    }
}

fn gh_pr_check_row(line: &str) -> Option<(&str, &str)> {
    let mut parts = line.split('\t');
    let name = parts.next()?.trim();
    let state = parts.next()?.trim();
    if name.is_empty() || state.is_empty() {
        return None;
    }
    if matches!(
        state,
        "pass" | "fail" | "pending" | "skipping" | "cancel" | "success" | "failure" | "queued"
    ) {
        Some((name, state))
    } else {
        None
    }
}

fn summarize_gh_run_view(observation: &CommandObservation, combined: &str) -> Option<String> {
    let mut passed = 0_usize;
    let mut failed = 0_usize;
    let mut skipped = 0_usize;
    let mut pending = 0_usize;
    let mut failures = Vec::new();
    let mut in_jobs = false;
    let mut saw_jobs = false;
    for line in combined.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed == "JOBS" {
            in_jobs = true;
            saw_jobs = true;
            continue;
        }
        if trimmed == "ANNOTATIONS" {
            in_jobs = false;
            continue;
        }
        if !in_jobs {
            continue;
        }
        if line.starts_with(' ') || line.starts_with('\t') {
            continue;
        }
        if trimmed.strip_prefix("✓ ").is_some() {
            passed += 1;
        } else if let Some(name) = trimmed
            .strip_prefix("X ")
            .or_else(|| trimmed.strip_prefix("✗ "))
        {
            failed += 1;
            failures.push(safe(name.split(" in ").next().unwrap_or(name).trim()));
        } else if trimmed.starts_with("- ") {
            skipped += 1;
        } else if trimmed.starts_with("* ") {
            pending += 1;
        } else {
            return None;
        }
    }
    if !saw_jobs {
        return None;
    }
    let mut result = format!(
        "gh run view · {}\n{passed} passed · {failed} failed · {skipped} skipped · {pending} pending",
        terminal_status(observation.status)
    );
    push_listed_items(&mut result, "\nFailing jobs:", &failures, "failures");
    let detail = take_detail_window(
        combined,
        |line| line.trim() == "ANNOTATIONS",
        |line| {
            line.trim().starts_with("To see what failed")
                || line.trim().starts_with("View this run")
        },
    );
    push_bounded_detail(&mut result, &detail);
    Some(result)
}

fn terminal_status(status: crate::jobs::JobStatus) -> String {
    match status {
        crate::jobs::JobStatus::Completed { exit_code: 0 } => "completed (0)".into(),
        crate::jobs::JobStatus::Completed { exit_code }
        | crate::jobs::JobStatus::Failed {
            exit_code: Some(exit_code),
        } => format!("failed ({exit_code})"),
        crate::jobs::JobStatus::Failed { exit_code: None } => "failed".into(),
        crate::jobs::JobStatus::Cancelled => "cancelled".into(),
        crate::jobs::JobStatus::TimedOut => "timed out".into(),
        crate::jobs::JobStatus::Running => "running".into(),
        crate::jobs::JobStatus::Cancelling => "cancelling".into(),
    }
}

fn status_success(status: crate::jobs::JobStatus) -> bool {
    matches!(status, crate::jobs::JobStatus::Completed { exit_code: 0 })
}

fn safe(value: &str) -> String {
    crate::terminal_text::sanitize_terminal_text(value)
}

fn bound_summary(mut value: String) -> String {
    if value.len() <= MAX_SUMMARY_BYTES {
        return value;
    }
    let marker = "\n[semantic summary truncated]";
    let mut end = MAX_SUMMARY_BYTES
        .saturating_sub(marker.len())
        .min(value.len());
    while end > 0 && !value.is_char_boundary(end) {
        end -= 1;
    }
    value.truncate(end);
    value.push_str(marker);
    value
}

pub async fn present_full_rerun(
    rerun: FullOutputRerun,
    timeout: std::time::Duration,
    roots: Vec<std::path::PathBuf>,
    sandbox_mode: crate::sandbox::SandboxMode,
    owner: crate::jobs::JobOwner,
) -> Result<crate::jobs::JobStatus, String> {
    use std::io::Write as _;

    let manager = crate::jobs::JobManager::process();
    let mut events = manager.subscribe();
    let id = manager
        .start_sandboxed_owned(
            rerun.command.clone(),
            rerun.cwd.clone(),
            false,
            timeout,
            roots,
            rerun.network_requested,
            sandbox_mode,
            owner,
        )
        .await?;
    let heading = format!(
        "ca full command output\ncommand: {}\nworking directory: {}\n{}\n\n",
        safe(&rerun.command),
        safe(&rerun.cwd),
        if rerun.network_requested {
            "network: allowed for this confirmed rerun"
        } else {
            "network: disabled"
        }
    );
    print!("{heading}");
    let _ = std::io::stdout().flush();
    let status = loop {
        match events.recv().await {
            Ok(crate::jobs::JobEvent::Output {
                id: event_id, text, ..
            }) if event_id == id => {
                print!("{}", safe(&text));
                let _ = std::io::stdout().flush();
            }
            Ok(crate::jobs::JobEvent::Status {
                id: event_id,
                status,
            }) if event_id == id => break status,
            Ok(_) => {}
            Err(tokio::sync::broadcast::error::RecvError::Lagged(count)) => {
                print!(
                    "\n[{} output events omitted because the display fell behind]\n",
                    count
                );
                let _ = std::io::stdout().flush();
            }
            Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                return Err("command output stream closed unexpectedly".into());
            }
        }
    };
    println!(
        "\n\nStatus: {}\n\nPress Enter to return to ca…",
        status.label()
    );
    let _ = std::io::stdout().flush();
    tokio::task::spawn_blocking(|| loop {
        if matches!(
            crossterm::event::read(),
            Ok(crossterm::event::Event::Key(crossterm::event::KeyEvent {
                code: crossterm::event::KeyCode::Enter,
                ..
            }))
        ) {
            break;
        }
    })
    .await
    .map_err(|error| format!("could not wait for terminal input: {error}"))?;
    Ok(status)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognized_test_counts_reads_cargo_and_pytest_summaries() {
        assert_eq!(
            recognized_test_counts(
                "cargo test",
                "test result: FAILED. 3 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out\n",
                "",
            ),
            Some((3, 1))
        );
        assert_eq!(
            recognized_test_counts(
                "pytest",
                "============================== 12 passed in 0.04s ==============================\n",
                "",
            ),
            Some((12, 0))
        );
        assert_eq!(
            recognized_test_counts("cargo clippy", "Finished\n", ""),
            None
        );
        assert_eq!(
            recognized_test_counts("cargo build", "Finished\n", ""),
            None
        );
    }

    #[test]
    fn semantic_policy_keeps_timing_comparison_line() {
        let line = "cargo test: 3m12s (median 2m40s over 5 runs, +20%)";
        let observation = observation(
            "cargo test",
            "test alpha ... ok\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out\n",
            "",
            crate::jobs::JobStatus::Completed { exit_code: 0 },
        );
        let long_bounded = format!(
            "exit code: 0\n{line}\nstdout:\n{}bounded raw sentinel\n",
            "test alpha ... ok\n".repeat(40)
        );
        let result = crate::agent::registry::ToolExecutionResult::Command {
            model_text: long_bounded,
            observation,
            success: true,
            mutation: None,
        };
        let semantic = model_text_for_policy(&result, crate::config::CommandOutputPolicy::Semantic);
        assert!(semantic.contains(line), "{semantic}");
        let bounded = model_text_for_policy(&result, crate::config::CommandOutputPolicy::Bounded);
        assert!(bounded.contains(line), "{bounded}");
    }

    #[test]
    fn command_output_classification_is_closed_and_rejects_shell_ambiguity() {
        assert_eq!(
            classify_command("git status --short"),
            Some(CommandKind::GitStatus)
        );
        assert_eq!(
            classify_command("git diff -- src/lib.rs"),
            Some(CommandKind::GitDiff)
        );
        assert_eq!(
            classify_command("cargo test --all-targets -- --nocapture"),
            Some(CommandKind::CargoTest)
        );
        assert_eq!(
            classify_command("cargo clippy --all-targets"),
            Some(CommandKind::CargoClippy)
        );
        for command in [
            "git status | cat",
            "git diff > patch",
            "cargo test && echo done",
            "cargo test $(touch nope)",
            "env cargo test",
            "cargo +nightly test",
            "git -C elsewhere status",
            "cargo build",
        ] {
            assert_eq!(classify_command(command), None, "{command}");
        }
    }

    #[test]
    fn command_output_classifies_pytest_jest_vitest_tsc_go_and_gh() {
        for (command, kind) in [
            ("pytest", CommandKind::Pytest),
            ("pytest -q tests/test_sample.py", CommandKind::Pytest),
            ("python -m pytest", CommandKind::Pytest),
            ("python3 -m pytest -q", CommandKind::Pytest),
            ("npx jest", CommandKind::Jest),
            ("npx jest fail.test.js", CommandKind::Jest),
            ("npx vitest", CommandKind::Vitest),
            ("npx vitest run", CommandKind::Vitest),
            ("npx vitest run fail.test.ts", CommandKind::Vitest),
            ("npx tsc", CommandKind::Tsc),
            ("npx tsc --noEmit", CommandKind::Tsc),
            ("go test", CommandKind::GoTest),
            ("go test ./...", CommandKind::GoTest),
            ("gh pr checks", CommandKind::Gh),
            ("gh pr checks 12", CommandKind::Gh),
            ("gh run view", CommandKind::Gh),
            ("gh run view 99", CommandKind::Gh),
        ] {
            assert_eq!(classify_command(command), Some(kind), "{command}");
        }
        for command in [
            "pytest | cat",
            "python -m pytest && echo done",
            "npx jest > out.txt",
            "npx vitest run | tee log",
            "npx tsc $(touch nope)",
            "go test && echo done",
            "gh pr checks; echo done",
            "gh run view | cat",
            "env pytest",
            "python pytest",
            "npx vitest watch",
            "jest",
            "vitest",
            "tsc",
            "gh pr view",
            "gh run list",
        ] {
            assert_eq!(classify_command(command), None, "{command}");
        }
    }

    #[test]
    fn command_output_summaries_are_typed_bounded_and_truthful() {
        let status = observation(
            "git status --short",
            " M src/main.rs\nA  src/new.rs\n?? notes.txt\n",
            "",
            crate::jobs::JobStatus::Completed { exit_code: 0 },
        );
        let summary = summarize(&status).unwrap();
        assert!(summary.collapsed.contains("Git status · 3 paths"));
        assert!(summary.collapsed.contains("modified 1"));
        assert!(summary.collapsed.contains("added 1"));
        assert!(summary.collapsed.contains("untracked 1"));

        let diff = observation(
            "git diff",
            "diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1 +1,2 @@\n-old\n+new\n+more\n",
            "",
            crate::jobs::JobStatus::Completed { exit_code: 0 },
        );
        let summary = summarize(&diff).unwrap();
        assert!(summary.collapsed.contains("src/lib.rs · +2 -1"));
        assert!(summary.collapsed.contains("patch lines omitted"));

        let tests = observation(
            "cargo test",
            "test alpha ... ok\ntest beta ... FAILED\n\ntest result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out\n",
            "",
            crate::jobs::JobStatus::Failed { exit_code: Some(101) },
        );
        let summary = summarize(&tests).unwrap();
        assert!(summary.collapsed.contains("Cargo test · failed (101)"));
        assert!(summary.collapsed.contains("1 passed · 1 failed"));
        assert!(summary.collapsed.contains("beta"));

        let clippy = observation(
            "cargo clippy",
            "",
            "warning: unused variable: `x`\n  --> src/lib.rs:2:9\nerror[E0308]: mismatched types\n  --> src/lib.rs:3:5\n",
            crate::jobs::JobStatus::Failed { exit_code: Some(101) },
        );
        let summary = summarize(&clippy).unwrap();
        assert!(summary.collapsed.contains("Cargo Clippy · failed (101)"));
        assert!(summary.collapsed.contains("1 error · 1 warning"));
        assert!(summary.collapsed.contains("E0308"));
    }

    #[test]
    fn incomplete_capture_is_labeled_and_malformed_supported_output_falls_back() {
        let mut status = observation(
            "git status --short",
            " M src/main.rs\n",
            "",
            crate::jobs::JobStatus::Completed { exit_code: 0 },
        );
        status.stdout_omitted_bytes = 20;
        let summary = summarize(&status).unwrap();
        assert!(summary.collapsed.contains("source capture incomplete"));

        let malformed = observation(
            "git diff",
            "this is not a patch",
            "",
            crate::jobs::JobStatus::Completed { exit_code: 0 },
        );
        assert!(summarize(&malformed).is_none());
    }

    #[test]
    fn git_status_summary_does_not_panic_on_utf8_lines() {
        let utf8_lead = observation(
            "git status --short",
            "“quoted.txt\n M src/main.rs\n",
            "",
            crate::jobs::JobStatus::Completed { exit_code: 0 },
        );
        assert!(summarize(&utf8_lead).is_none());
        let utf8_path = observation(
            "git status --short",
            " M “quoted.txt\n",
            "",
            crate::jobs::JobStatus::Completed { exit_code: 0 },
        );
        let summary = summarize(&utf8_path).unwrap();
        assert!(summary.collapsed.contains("quoted.txt"));
    }

    #[test]
    fn model_result_is_condensed_only_by_explicit_semantic_policy() {
        let observation = observation(
            "cargo test",
            "test alpha ... ok\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out\n",
            "",
            crate::jobs::JobStatus::Completed { exit_code: 0 },
        );
        let long_bounded = format!(
            "exit code: 0\nstdout:\n{}bounded raw sentinel\n",
            "test alpha ... ok\n".repeat(40)
        );
        let result = crate::agent::registry::ToolExecutionResult::Command {
            model_text: long_bounded.clone(),
            observation,
            success: true,
            mutation: None,
        };

        let bounded = model_text_for_policy(&result, crate::config::CommandOutputPolicy::Bounded);
        assert!(bounded.contains("Cargo test · completed (0)"));
        assert!(bounded.contains("1 passed · 0 failed"));
        assert!(bounded.len() < long_bounded.len());
        assert!(!bounded.contains("bounded raw sentinel"));
        let semantic = model_text_for_policy(&result, crate::config::CommandOutputPolicy::Semantic);
        assert!(semantic.contains("Cargo test · completed (0)"));
        assert!(semantic.contains("1 passed · 0 failed"));
        assert!(!semantic.contains("bounded raw sentinel"));
        assert!(semantic.contains("process-local bounded raw capture"));
    }

    #[test]
    fn command_output_policy_defaults_and_comment_preserving_save() {
        let parsed: crate::config::CaConfig =
            toml::from_str("[agent]\n# keep me\nmax_turns = 7\n").unwrap();
        assert_eq!(
            parsed.agent.command_output,
            crate::config::CommandOutputPolicy::Bounded
        );
        assert!(toml::from_str::<crate::config::CaConfig>(
            "[agent]\ncommand_output = \"mystery\"\n"
        )
        .is_err());

        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("config.toml");
        std::fs::write(&path, "[agent]\n# keep me\nmax_turns = 7\n").unwrap();
        let store = crate::config::ConfigStore::new(&path);
        store
            .update_command_output(crate::config::CommandOutputPolicy::Semantic)
            .unwrap();
        let raw = std::fs::read_to_string(path).unwrap();
        assert!(raw.contains("# keep me"));
        assert!(raw.contains("command_output = \"semantic\""));
        assert_eq!(
            store.load().unwrap().agent.command_output,
            crate::config::CommandOutputPolicy::Semantic
        );
    }

    #[test]
    fn hrs317_semantic_command_keeps_log_diagnosis_and_host_observation() {
        let arguments = r#"{"command":"cargo test"}"#;
        let native = "native command output";
        let issued = crate::context_observation::capture_host(
            "run_command",
            arguments,
            native,
            false,
            "/workspace",
            &[],
            None,
        )
        .unwrap();
        assert!(issued.live());
        let mut observed = observation(
            "cargo test",
            "test alpha ... ok\ntest beta ... FAILED\n\ntest result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out\n",
            "",
            crate::jobs::JobStatus::Failed {
                exit_code: Some(101),
            },
        );
        observed.log_artifact = Some(Box::new(crate::inference_artifacts::JobLogArtifact {
            artifact_id: "stored-log-identity".into(),
            stdout_bytes: 90000,
            stderr_bytes: 0,
            total_bytes: 90000,
            complete: true,
            error: None,
        }));
        observed.build_diagnosis = Some(Box::new(
            serde_json::json!({"cause":"missing_symbol", "status":"complete"}),
        ));
        let result = crate::agent::registry::ToolExecutionResult::Command {
            model_text: native.into(),
            observation: observed,
            success: false,
            mutation: None,
        };
        let rendered = model_text_for_policy(&result, crate::config::CommandOutputPolicy::Semantic);
        assert!(rendered.contains("stored-log-identity"));
        assert!(rendered.contains("missing_symbol"));
        let receipt =
            crate::context_observation::bind_native_result("run_command", arguments, &rendered)
                .unwrap();
        assert!(receipt.live());
        assert!(receipt.matches("run_command", arguments, &rendered));
    }

    #[test]
    fn command_output_summaries_cover_pytest_jest_vitest_tsc_go_and_gh() {
        let pytest_pass = observation(
            "python3 -m pytest",
            "============================= test session starts ==============================\ncollected 2 items\n\ntest_sample.py .s                                                        [100%]\n\n================== 1 passed, 1 skipped, 1 deselected in 0.01s ==================\n",
            "",
            crate::jobs::JobStatus::Completed { exit_code: 0 },
        );
        let summary = summarize(&pytest_pass).unwrap();
        assert!(summary.collapsed.contains("pytest · completed (0)"));
        assert!(summary
            .collapsed
            .contains("1 passed · 0 failed · 1 skipped"));

        let pytest_fail = observation(
            "pytest",
            "=================================== FAILURES ===================================\n__________________________________ test_fail ___________________________________\n\n    def test_fail():\n>       assert 1 == 2\nE       assert 1 == 2\n\ntest_sample.py:9: AssertionError\n=========================== short test summary info ============================\nFAILED test_sample.py::test_fail - assert 1 == 2\n==================== 1 failed, 1 passed, 1 skipped in 0.02s ====================\n",
            "",
            crate::jobs::JobStatus::Failed {
                exit_code: Some(1),
            },
        );
        let summary = summarize(&pytest_fail).unwrap();
        assert!(summary.collapsed.contains("pytest · failed (1)"));
        assert!(summary
            .collapsed
            .contains("1 passed · 1 failed · 1 skipped"));
        assert!(summary.collapsed.contains("test_sample.py::test_fail"));
        assert!(summary.collapsed.contains("assert 1 == 2"));

        let jest_pass = observation(
            "npx jest",
            "Test Suites: 1 passed, 1 total\nTests:       1 skipped, 1 passed, 2 total\nSnapshots:   0 total\nTime:        0.279 s\n",
            "",
            crate::jobs::JobStatus::Completed { exit_code: 0 },
        );
        let summary = summarize(&jest_pass).unwrap();
        assert!(summary.collapsed.contains("Jest · completed (0)"));
        assert!(summary
            .collapsed
            .contains("1 passed · 0 failed · 1 skipped"));

        let jest_fail = observation(
            "npx jest fail.test.js",
            "FAIL ./fail.test.js\n  ● fails\n\n    expect(received).toBe(expected)\n\n    Expected: 2\n    Received: 1\n\nTest Suites: 1 failed, 1 total\nTests:       1 failed, 1 skipped, 1 passed, 3 total\n",
            "",
            crate::jobs::JobStatus::Failed {
                exit_code: Some(1),
            },
        );
        let summary = summarize(&jest_fail).unwrap();
        assert!(summary.collapsed.contains("Jest · failed (1)"));
        assert!(summary
            .collapsed
            .contains("1 passed · 1 failed · 1 skipped"));
        assert!(summary.collapsed.contains("fails"));
        assert!(summary.collapsed.contains("Expected: 2"));

        let vitest_pass = observation(
            "npx vitest run",
            " Test Files  1 passed (1)\n      Tests  1 passed | 1 skipped (2)\n   Start at  13:14:36\n   Duration  145ms\n",
            "",
            crate::jobs::JobStatus::Completed { exit_code: 0 },
        );
        let summary = summarize(&vitest_pass).unwrap();
        assert!(summary.collapsed.contains("Vitest · completed (0)"));
        assert!(summary
            .collapsed
            .contains("1 passed · 0 failed · 1 skipped"));

        let vitest_fail = observation(
            "npx vitest run fail.test.ts",
            " ❯ fail.test.ts (3 tests | 1 failed | 1 skipped) 8ms\n   × fails 5ms\n\n⎯⎯⎯⎯⎯⎯⎯ Failed Tests 1 ⎯⎯⎯⎯⎯⎯⎯\n\n FAIL  fail.test.ts > fails\nAssertionError: expected 1 to be 2\n\n Test Files  1 failed (1)\n      Tests  1 failed | 1 passed | 1 skipped (3)\n",
            "",
            crate::jobs::JobStatus::Failed {
                exit_code: Some(1),
            },
        );
        let summary = summarize(&vitest_fail).unwrap();
        assert!(summary.collapsed.contains("Vitest · failed (1)"));
        assert!(summary
            .collapsed
            .contains("1 passed · 1 failed · 1 skipped"));
        assert!(summary.collapsed.contains("fail.test.ts > fails"));
        assert!(summary.collapsed.contains("expected 1 to be 2"));

        let tsc_pass = observation(
            "npx tsc --noEmit",
            "",
            "",
            crate::jobs::JobStatus::Completed { exit_code: 0 },
        );
        let summary = summarize(&tsc_pass).unwrap();
        assert!(summary.collapsed.contains("tsc · completed (0)"));
        assert!(summary.collapsed.contains("0 errors · 0 warnings"));

        let tsc_fail = observation(
            "npx tsc",
            "bad.ts(1,14): error TS2322: Type 'string' is not assignable to type 'number'.\nbad.ts(2,14): error TS2322: Type 'number' is not assignable to type 'string'.\n",
            "",
            crate::jobs::JobStatus::Failed {
                exit_code: Some(2),
            },
        );
        let summary = summarize(&tsc_fail).unwrap();
        assert!(summary.collapsed.contains("tsc · failed (2)"));
        assert!(summary.collapsed.contains("2 errors · 0 warnings"));
        assert!(summary.collapsed.contains("bad.ts:1:14"));
        assert!(summary.collapsed.contains("TS2322"));

        let go_pass = observation(
            "go test",
            "PASS\nok  \tdemo\t0.002s\n",
            "",
            crate::jobs::JobStatus::Completed { exit_code: 0 },
        );
        let summary = summarize(&go_pass).unwrap();
        assert!(summary.collapsed.contains("go test · completed (0)"));
        assert!(summary.collapsed.contains("ok"));

        let go_fail = observation(
            "go test ./...",
            "--- FAIL: TestFail (0.00s)\n    pass_test.go:5: boom\nFAIL\nFAIL\tdemo\t0.002s\n",
            "exit status 1\n",
            crate::jobs::JobStatus::Failed { exit_code: Some(1) },
        );
        let summary = summarize(&go_fail).unwrap();
        assert!(summary.collapsed.contains("go test · failed (1)"));
        assert!(summary
            .collapsed
            .contains("0 passed · 1 failed · 0 skipped"));
        assert!(summary.collapsed.contains("TestFail"));
        assert!(summary.collapsed.contains("boom"));

        let go_skip = observation(
            "go test",
            "=== RUN   TestPass\n--- PASS: TestPass (0.00s)\n=== RUN   TestSkip\n    pass_test.go:4: later\n--- SKIP: TestSkip (0.00s)\nPASS\nok  \tdemo\t0.001s\n",
            "",
            crate::jobs::JobStatus::Completed { exit_code: 0 },
        );
        let summary = summarize(&go_skip).unwrap();
        assert!(summary
            .collapsed
            .contains("1 passed · 0 failed · 1 skipped"));

        let gh_pass = observation(
            "gh pr checks 12",
            "Calculate job matrix\tpass\t41s\thttps://example.test/job/1\t\nPR - test-tidy\tpass\t4m41s\thttps://example.test/job/2\t\n",
            "",
            crate::jobs::JobStatus::Completed { exit_code: 0 },
        );
        let summary = summarize(&gh_pass).unwrap();
        assert!(summary.collapsed.contains("gh pr checks · completed (0)"));
        assert!(summary
            .collapsed
            .contains("2 passed · 0 failed · 0 skipped"));

        let gh_fail = observation(
            "gh pr checks",
            "PR - test-pr-check-2\tfail\t31m7s\thttps://example.test/job/3\t\nPR - test-tidy\tpass\t5m41s\thttps://example.test/job/4\t\npublish toolstate\tskipping\t0\thttps://example.test/job/5\t\n",
            "",
            crate::jobs::JobStatus::Failed {
                exit_code: Some(1),
            },
        );
        let summary = summarize(&gh_fail).unwrap();
        assert!(summary.collapsed.contains("gh pr checks · failed (1)"));
        assert!(summary
            .collapsed
            .contains("1 passed · 1 failed · 1 skipped"));
        assert!(summary.collapsed.contains("PR - test-pr-check-2"));

        let gh_run_pass = observation(
            "gh run view 99",
            "\n✓ trunk Triage Scheduled Tasks · 50808569406\nTriggered via schedule less than a minute ago\n\nJOBS\n✓ no-response / noResponse in 6s (ID 156800511996)\n- stale (ID 156800514301)\n",
            "",
            crate::jobs::JobStatus::Completed { exit_code: 0 },
        );
        let summary = summarize(&gh_run_pass).unwrap();
        assert!(summary.collapsed.contains("gh run view · completed (0)"));
        assert!(summary
            .collapsed
            .contains("1 passed · 0 failed · 1 skipped"));

        let gh_run_fail = observation(
            "gh run view",
            "\nX vec_try_from_fn CI rust-lang/rust#167977 · 50801899442\nTriggered via pull_request about 39 minutes ago\n\nJOBS\n✓ Calculate job matrix in 41s (ID 156778015471)\nX PR - test-pr-check-2 in 31m7s (ID 156778463127)\n  ✓ Set up job\n  X run the build\n- publish toolstate in 0s (ID 156796879904)\n\nANNOTATIONS\nX Process completed with exit code 1.\n",
            "",
            crate::jobs::JobStatus::Completed { exit_code: 0 },
        );
        let summary = summarize(&gh_run_fail).unwrap();
        assert!(summary.collapsed.contains("gh run view · completed (0)"));
        assert!(summary
            .collapsed
            .contains("1 passed · 1 failed · 1 skipped"));
        assert!(summary.collapsed.contains("PR - test-pr-check-2"));
        assert!(summary
            .collapsed
            .contains("Process completed with exit code 1"));
    }

    #[test]
    fn command_output_unrecognized_new_tool_output_falls_back_and_failures_stay_visible() {
        for (command, stdout, status) in [
            (
                "pytest",
                "this is not pytest output",
                crate::jobs::JobStatus::Failed { exit_code: Some(1) },
            ),
            (
                "npx jest",
                "No tests found, exiting with code 1",
                crate::jobs::JobStatus::Failed { exit_code: Some(1) },
            ),
            (
                "npx vitest run",
                "something unexpected",
                crate::jobs::JobStatus::Completed { exit_code: 0 },
            ),
            (
                "npx tsc",
                "totally unrelated compiler chatter",
                crate::jobs::JobStatus::Failed { exit_code: Some(2) },
            ),
            (
                "go test",
                "no Go files in /tmp/emptygo",
                crate::jobs::JobStatus::Failed { exit_code: Some(1) },
            ),
            (
                "gh pr checks",
                "no pull requests found for branch \"main\"",
                crate::jobs::JobStatus::Completed { exit_code: 0 },
            ),
            (
                "gh run view",
                "{\"status\":\"completed\"}",
                crate::jobs::JobStatus::Failed { exit_code: Some(1) },
            ),
        ] {
            let observed = observation(command, stdout, "", status);
            assert!(summarize(&observed).is_none(), "{command}");
            let result = crate::agent::registry::ToolExecutionResult::Command {
                model_text: format!("bounded raw {command} sentinel"),
                observation: observed,
                success: false,
                mutation: None,
            };
            assert_eq!(
                model_text_for_policy(&result, crate::config::CommandOutputPolicy::Semantic),
                format!("bounded raw {command} sentinel")
            );
            assert_eq!(
                model_text_for_policy(&result, crate::config::CommandOutputPolicy::Bounded),
                format!("bounded raw {command} sentinel")
            );
        }

        let failed = observation(
            "python -m pytest",
            "FAILED tests/test_foo.py::test_bar - assert False\n========================= 1 failed in 0.01s =========================\n",
            "",
            crate::jobs::JobStatus::Failed {
                exit_code: Some(1),
            },
        );
        let summary = summarize(&failed).unwrap();
        assert!(summary.collapsed.contains("failed (1)"));
        assert!(summary.collapsed.contains("1 failed"));
        assert!(summary.raw.contains("FAILED tests/test_foo.py::test_bar"));
    }

    #[test]
    fn command_output_bounded_policy_and_stored_log_stay_exact_for_new_tools() {
        let mut observed = observation(
            "npx jest",
            "Test Suites: 1 passed, 1 total\nTests:       1 skipped, 1 passed, 2 total\n",
            "",
            crate::jobs::JobStatus::Completed { exit_code: 0 },
        );
        observed.log_artifact = Some(Box::new(crate::inference_artifacts::JobLogArtifact {
            artifact_id: "stored-log-identity".into(),
            stdout_bytes: 90000,
            stderr_bytes: 0,
            total_bytes: 90000,
            complete: true,
            error: None,
        }));
        let long_bounded = format!(
            "exit code: 0\nstdout:\n{}bounded raw sentinel\n",
            "PASS suite\n".repeat(40)
        );
        let result = crate::agent::registry::ToolExecutionResult::Command {
            model_text: long_bounded.clone(),
            observation: observed,
            success: true,
            mutation: None,
        };
        let bounded = model_text_for_policy(&result, crate::config::CommandOutputPolicy::Bounded);
        assert!(bounded.contains("Jest · completed (0)"));
        assert!(bounded.contains("1 skipped"));
        assert!(bounded.contains("Stored log:"));
        assert!(bounded.contains("stored-log-identity"));
        assert!(bounded.len() < long_bounded.len());
        assert!(!bounded.contains("bounded raw sentinel"));
        let semantic = model_text_for_policy(&result, crate::config::CommandOutputPolicy::Semantic);
        assert!(semantic.contains("Jest · completed (0)"));
        assert!(semantic.contains("1 skipped"));
        assert!(semantic.contains("Stored log:"));
        assert!(semantic.contains("stored-log-identity"));
        assert!(!semantic.contains("bounded raw sentinel"));
    }

    #[test]
    fn bounded_policy_shortens_only_passing_recognized_verification() {
        let cargo_stdout = format!(
            "{}test result: ok. 40 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out\n",
            "test case ... ok\n".repeat(40)
        );
        let cargo = observation(
            "cargo test",
            &cargo_stdout,
            "",
            crate::jobs::JobStatus::Completed { exit_code: 0 },
        );
        let cargo_bounded = format!("exit code: 0\nstdout:\n{cargo_stdout}");
        let cargo_result = crate::agent::registry::ToolExecutionResult::Command {
            model_text: cargo_bounded.clone(),
            observation: cargo,
            success: true,
            mutation: None,
        };
        let cargo_text =
            model_text_for_policy(&cargo_result, crate::config::CommandOutputPolicy::Bounded);
        assert!(cargo_text.contains("Cargo test · completed (0)"));
        assert!(cargo_text.contains("40 passed · 0 failed"));
        assert!(cargo_text.len() < cargo_bounded.len());

        let pytest_stdout = format!(
            "{}============================== 12 passed in 0.04s ==============================\n",
            "tests/test_sample.py ............                                        [100%]\n"
                .repeat(20)
        );
        let mut pytest = observation(
            "python -m pytest",
            &pytest_stdout,
            "",
            crate::jobs::JobStatus::Completed { exit_code: 0 },
        );
        pytest.log_artifact = Some(Box::new(crate::inference_artifacts::JobLogArtifact {
            artifact_id: "pytest-stored-log".into(),
            stdout_bytes: 90000,
            stderr_bytes: 0,
            total_bytes: 90000,
            complete: true,
            error: None,
        }));
        let pytest_bounded = format!("exit code: 0\nstdout:\n{pytest_stdout}");
        let pytest_result = crate::agent::registry::ToolExecutionResult::Command {
            model_text: pytest_bounded.clone(),
            observation: pytest,
            success: true,
            mutation: None,
        };
        let pytest_text =
            model_text_for_policy(&pytest_result, crate::config::CommandOutputPolicy::Bounded);
        assert!(pytest_text.contains("pytest · completed (0)"));
        assert!(pytest_text.contains("12 passed · 0 failed"));
        assert!(pytest_text.contains("Stored log:"));
        assert!(pytest_text.contains("pytest-stored-log"));
        assert!(pytest_text.len() < pytest_bounded.len());

        let pytest_warned_stdout = format!(
            "{}======================= 12 passed, 2 warnings in 0.04s =======================\n",
            "tests/test_sample.py ............                                        [100%]\n"
                .repeat(20)
        );
        let pytest_warned = observation(
            "pytest",
            &pytest_warned_stdout,
            "",
            crate::jobs::JobStatus::Completed { exit_code: 0 },
        );
        let pytest_warned_bounded = format!("exit code: 0\nstdout:\n{pytest_warned_stdout}");
        let pytest_warned_result = crate::agent::registry::ToolExecutionResult::Command {
            model_text: pytest_warned_bounded.clone(),
            observation: pytest_warned,
            success: true,
            mutation: None,
        };
        assert_eq!(
            model_text_for_policy(
                &pytest_warned_result,
                crate::config::CommandOutputPolicy::Bounded
            ),
            pytest_warned_bounded
        );

        let failed = observation(
            "cargo test",
            "test alpha ... FAILED\ntest result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out\n",
            "",
            crate::jobs::JobStatus::Failed {
                exit_code: Some(101),
            },
        );
        let failed_bounded = "exit code: 101\nstdout:\ntest alpha ... FAILED\ntest result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out\n";
        let failed_result = crate::agent::registry::ToolExecutionResult::Command {
            model_text: failed_bounded.into(),
            observation: failed,
            success: false,
            mutation: None,
        };
        assert_eq!(
            model_text_for_policy(&failed_result, crate::config::CommandOutputPolicy::Bounded),
            failed_bounded
        );

        let unrecognized = observation(
            "echo hello",
            "hello\n",
            "",
            crate::jobs::JobStatus::Completed { exit_code: 0 },
        );
        let unrecognized_result = crate::agent::registry::ToolExecutionResult::Command {
            model_text: "bounded raw echo sentinel".into(),
            observation: unrecognized,
            success: true,
            mutation: None,
        };
        assert_eq!(
            model_text_for_policy(
                &unrecognized_result,
                crate::config::CommandOutputPolicy::Bounded
            ),
            "bounded raw echo sentinel"
        );

        let short = observation(
            "cargo test",
            "test alpha ... ok\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out\n",
            "",
            crate::jobs::JobStatus::Completed { exit_code: 0 },
        );
        let short_result = crate::agent::registry::ToolExecutionResult::Command {
            model_text: "short".into(),
            observation: short,
            success: true,
            mutation: None,
        };
        assert_eq!(
            model_text_for_policy(&short_result, crate::config::CommandOutputPolicy::Bounded),
            "short"
        );

        let git = observation(
            "git status --short",
            " M src/main.rs\n",
            "",
            crate::jobs::JobStatus::Completed { exit_code: 0 },
        );
        let git_bounded = format!("exit code: 0\nstdout:\n{}", " M src/main.rs\n".repeat(40));
        let git_result = crate::agent::registry::ToolExecutionResult::Command {
            model_text: git_bounded.clone(),
            observation: git,
            success: true,
            mutation: None,
        };
        assert_eq!(
            model_text_for_policy(&git_result, crate::config::CommandOutputPolicy::Bounded),
            git_bounded
        );

        let gh = observation(
            "gh pr checks 12",
            "Calculate job matrix\tpass\t41s\thttps://example.test/job/1\t\nPR - test-tidy\tpass\t4m41s\thttps://example.test/job/2\t\n",
            "",
            crate::jobs::JobStatus::Completed { exit_code: 0 },
        );
        let gh_bounded = format!(
            "exit code: 0\nstdout:\n{}",
            "Calculate job matrix\tpass\t41s\thttps://example.test/job/1\t\n".repeat(20)
        );
        let gh_result = crate::agent::registry::ToolExecutionResult::Command {
            model_text: gh_bounded.clone(),
            observation: gh,
            success: true,
            mutation: None,
        };
        assert_eq!(
            model_text_for_policy(&gh_result, crate::config::CommandOutputPolicy::Bounded),
            gh_bounded
        );

        let warned_stdout = format!(
            "warning: unused variable: `x`\n{}test result: ok. 40 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out\n",
            "test case ... ok\n".repeat(40)
        );
        let warned = observation(
            "cargo test",
            &warned_stdout,
            "",
            crate::jobs::JobStatus::Completed { exit_code: 0 },
        );
        let warned_bounded = format!("exit code: 0\nstdout:\n{warned_stdout}");
        let warned_result = crate::agent::registry::ToolExecutionResult::Command {
            model_text: warned_bounded.clone(),
            observation: warned,
            success: true,
            mutation: None,
        };
        assert_eq!(
            model_text_for_policy(&warned_result, crate::config::CommandOutputPolicy::Bounded),
            warned_bounded
        );

        let clippy = observation(
            "cargo clippy",
            "",
            &format!(
                "{}warning: unused variable: `x`\n  --> src/lib.rs:2:9\n",
                "    Checking demo v0.1.0\n".repeat(30)
            ),
            crate::jobs::JobStatus::Completed { exit_code: 0 },
        );
        let clippy_bounded = format!(
            "exit code: 0\nstderr:\n{}",
            "    Checking demo v0.1.0\n".repeat(30)
        );
        let clippy_result = crate::agent::registry::ToolExecutionResult::Command {
            model_text: clippy_bounded.clone(),
            observation: clippy,
            success: true,
            mutation: None,
        };
        let clippy_text =
            model_text_for_policy(&clippy_result, crate::config::CommandOutputPolicy::Bounded);
        assert!(clippy_text.contains("Cargo Clippy · completed (0)"));
        assert!(clippy_text.contains("0 errors · 1 warning"));
        assert!(clippy_text.contains("unused variable"));
        assert!(clippy_text.len() < clippy_bounded.len());

        let semantic =
            model_text_for_policy(&cargo_result, crate::config::CommandOutputPolicy::Semantic);
        assert!(semantic.contains("Cargo test · completed (0)"));
        assert!(!semantic.contains("exit code: 0"));

        let parsed: crate::config::CaConfig = toml::from_str("[agent]\nmax_turns = 7\n").unwrap();
        assert_eq!(
            parsed.agent.command_output,
            crate::config::CommandOutputPolicy::Bounded
        );
    }

    fn observation(
        command: &str,
        stdout: &str,
        stderr: &str,
        status: crate::jobs::JobStatus,
    ) -> CommandObservation {
        CommandObservation {
            log_artifact: None,
            build_diagnosis: None,
            command: command.into(),
            cwd: "/workspace".into(),
            protected_sources: false,
            network_requested: false,
            status,
            stdout: stdout.into(),
            stderr: stderr.into(),
            stdout_omitted_bytes: 0,
            stderr_omitted_bytes: 0,
            bounded_model_text: format!("{stdout}{stderr}"),
        }
    }
}
