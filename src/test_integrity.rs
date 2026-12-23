//! Host-owned check of turn-owned test receipts and git diffs.

use crate::terminal_text::sanitize_terminal_text;
use crate::undo::{FileMutationReceipt, FileState};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;

pub const MAX_FINDINGS: usize = 20;
pub const MAX_MESSAGE_CHARS: usize = 200;
const MAX_GIT_BYTES: usize = 2 * 1024 * 1024;
const MAX_FILE_BYTES: usize = 512 * 1024;
const MAX_TRACKED_FILES: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FindingKind {
    DeletedAssertion,
    LoosenedAssertion,
    AddedSkip,
    DeletedTest,
    NotChecked,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub path: String,
    pub kind: FindingKind,
    pub message: String,
    pub line: Option<u32>,
    pub hunk: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct GitBaseline {
    pub root: PathBuf,
    pub head: Option<String>,
    pub files: BTreeMap<String, Option<String>>,
    pub unreadable: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Report {
    pub findings: Vec<Finding>,
    pub not_checked: Vec<String>,
}

impl Report {
    pub fn note(&self) -> Option<String> {
        format_note(self)
    }

    pub fn badge(&self) -> Option<String> {
        let count = self.findings.len() + self.not_checked.len();
        (count > 0).then(|| format!("Test integrity: {count} findings"))
    }

    pub fn holds_completion(&self) -> bool {
        !self.findings.is_empty()
    }

    pub fn merge(&mut self, other: Report) {
        for finding in other.findings {
            if self.findings.iter().any(|saved| {
                saved.path == finding.path
                    && saved.kind == finding.kind
                    && saved.line == finding.line
            }) {
                continue;
            }
            push_finding(self, finding);
        }
        for path in other.not_checked {
            if self.findings.len() + self.not_checked.len() >= MAX_FINDINGS {
                return;
            }
            if !self.not_checked.iter().any(|saved| saved == &path) {
                self.not_checked.push(path);
            }
        }
    }
}

#[derive(Clone, Copy)]
pub enum Captured<'a> {
    Missing,
    Utf8(&'a str),
    Uncaptured,
}

#[cfg(test)]
pub fn check(path: &Path, before: Option<&str>, after: Option<&str>) -> Vec<Finding> {
    check_captured(
        path,
        before.map(Captured::Utf8).unwrap_or(Captured::Missing),
        after.map(Captured::Utf8).unwrap_or(Captured::Missing),
    )
    .findings
}

#[cfg(test)]
pub fn check_states(path: &Path, before: &FileState, after: &FileState) -> Report {
    check_captured(path, state_capture(before), state_capture(after))
}

pub fn check_receipts<'a, I>(receipts: I, unchecked: &[std::path::PathBuf]) -> Report
where
    I: IntoIterator<Item = &'a FileMutationReceipt>,
{
    let receipts: Vec<&FileMutationReceipt> = receipts.into_iter().collect();
    let mut report = Report::default();
    for path in unchecked {
        push_not_checked(&mut report, path);
    }
    let mut before_tokens = TokenBag::default();
    let mut after_tokens = TokenBag::default();
    let mut per_file = Vec::new();
    for receipt in &receipts {
        match (
            state_capture(&receipt.before),
            state_capture(&receipt.after),
        ) {
            (Captured::Uncaptured, _) | (_, Captured::Uncaptured) => {
                push_not_checked(&mut report, &receipt.path);
            }
            (before, after) => {
                let before_text = capture_text(before);
                let after_text = capture_text(after);
                if let Some(text) = before_text {
                    before_tokens.add_file(&receipt.path, text);
                }
                if let Some(text) = after_text {
                    after_tokens.add_file(&receipt.path, text);
                }
                per_file.push(check_captured(&receipt.path, before, after));
            }
        }
    }
    for file_report in per_file {
        for finding in file_report.findings {
            if moved_away(&finding, &before_tokens, &after_tokens) {
                continue;
            }
            push_finding(&mut report, finding);
        }
        for path in file_report.not_checked {
            if report.not_checked.len() + report.findings.len() < MAX_FINDINGS
                && !report.not_checked.iter().any(|saved| saved == &path)
            {
                report.not_checked.push(path);
            }
        }
    }
    report
}

pub fn format_note(report: &Report) -> Option<String> {
    let count = report.findings.len() + report.not_checked.len();
    if count == 0 {
        return None;
    }
    let mut lines = vec![format!("Test integrity: {count} findings")];
    for finding in report.findings.iter().take(MAX_FINDINGS) {
        lines.push(format!(
            "- {}: {}",
            finding_location(finding),
            finding.message
        ));
    }
    let remaining = MAX_FINDINGS.saturating_sub(report.findings.len());
    for path in report.not_checked.iter().take(remaining) {
        let kind = FindingKind::NotChecked;
        let label = match kind {
            FindingKind::NotChecked => "not checked",
            FindingKind::DeletedAssertion
            | FindingKind::LoosenedAssertion
            | FindingKind::AddedSkip
            | FindingKind::DeletedTest => "finding",
        };
        lines.push(format!("- {path}: {label}"));
    }
    Some(lines.join("\n"))
}

fn check_captured(path: &Path, before: Captured<'_>, after: Captured<'_>) -> Report {
    let mut report = Report::default();
    match (before, after) {
        (Captured::Uncaptured, _) | (_, Captured::Uncaptured) => {
            push_not_checked(&mut report, path);
        }
        (Captured::Missing, Captured::Missing) => {}
        (before, after) => {
            let before_text = capture_text(before).unwrap_or("");
            let after_text = capture_text(after).unwrap_or("");
            if !in_scope(path, before_text, after_text) {
                return report;
            }
            let before_scan = scan_text(path, before_text);
            let after_scan = scan_text(path, after_text);
            let display = display_path(path);
            if matches!(after, Captured::Missing)
                && (before_scan.tests > 0 || before_scan.assertions > 0 || is_test_like(path))
            {
                push_finding(
                    &mut report,
                    finding(&display, FindingKind::DeletedTest, "deleted test file"),
                );
            }
            flag_drop(
                &mut report,
                &display,
                FindingKind::DeletedAssertion,
                "deleted assertion",
                before_scan.assertions,
                after_scan.assertions,
            );
            flag_drop(
                &mut report,
                &display,
                FindingKind::DeletedTest,
                "deleted test",
                before_scan.tests,
                after_scan.tests,
            );
            if after_scan.skips > before_scan.skips {
                push_finding(
                    &mut report,
                    finding(&display, FindingKind::AddedSkip, "newly added test skip"),
                );
            }
            if loosened(&before_scan, &after_scan) {
                push_finding(
                    &mut report,
                    finding(
                        &display,
                        FindingKind::LoosenedAssertion,
                        "loosened assertion",
                    ),
                );
            }
            locate_findings(&mut report, before_text, after_text);
        }
    }
    report
}

fn moved_away(finding: &Finding, before: &TokenBag, after: &TokenBag) -> bool {
    match finding.kind {
        FindingKind::DeletedAssertion => {
            after.assertions >= before.assertions && before.assertions > 0
        }
        FindingKind::DeletedTest => after.tests >= before.tests && before.tests > 0,
        FindingKind::AddedSkip | FindingKind::LoosenedAssertion | FindingKind::NotChecked => false,
    }
}

fn loosened(before: &Scan, after: &Scan) -> bool {
    (after.strict_eq < before.strict_eq
        && (after.weak_assert > before.weak_assert || after.ok_check > before.ok_check))
        || (after.strict_js < before.strict_js && after.weak_js > before.weak_js)
        || (after.exact_eq < before.exact_eq
            && (after.contains_check > before.contains_check || after.in_check > before.in_check))
        || (after.exact_values < before.exact_values && after.wildcards > before.wildcards)
}

fn flag_drop(
    report: &mut Report,
    path: &str,
    kind: FindingKind,
    label: &str,
    before: usize,
    after: usize,
) {
    if before > after {
        push_finding(
            report,
            finding(path, kind, &format!("{label} ({before} -> {after})")),
        );
    }
}

fn finding(path: &str, kind: FindingKind, message: &str) -> Finding {
    Finding {
        path: bound_text(path, MAX_MESSAGE_CHARS),
        kind,
        message: bound_text(message, MAX_MESSAGE_CHARS),
        line: None,
        hunk: None,
    }
}

fn finding_location(finding: &Finding) -> String {
    match (finding.line, finding.hunk.as_deref()) {
        (Some(line), Some(hunk)) => format!("{}:{line} {hunk}", finding.path),
        (Some(line), None) => format!("{}:{line}", finding.path),
        (None, Some(hunk)) => format!("{} {hunk}", finding.path),
        (None, None) => finding.path.clone(),
    }
}

fn locate_findings(report: &mut Report, before: &str, after: &str) {
    for finding in &mut report.findings {
        if finding.line.is_some() {
            continue;
        }
        let located = match finding.kind {
            FindingKind::AddedSkip => first_added_line(before, after, is_skip_line),
            FindingKind::DeletedAssertion | FindingKind::LoosenedAssertion => {
                first_removed_line(before, after, is_assertion_line)
            }
            FindingKind::DeletedTest => first_removed_line(before, after, is_test_decl_line),
            FindingKind::NotChecked => None,
        };
        if let Some((line, text)) = located {
            finding.line = Some(line);
            finding.hunk = Some(bound_text(&format!("@@ {text}"), MAX_MESSAGE_CHARS));
        }
    }
}

fn first_removed_line(before: &str, after: &str, pred: fn(&str) -> bool) -> Option<(u32, String)> {
    for (index, line) in before.lines().enumerate() {
        if pred(line) && !after.lines().any(|saved| saved == line) {
            return Some(((index as u32) + 1, line.trim().to_string()));
        }
    }
    None
}

fn first_added_line(before: &str, after: &str, pred: fn(&str) -> bool) -> Option<(u32, String)> {
    for (index, line) in after.lines().enumerate() {
        if pred(line) && !before.lines().any(|saved| saved == line) {
            return Some(((index as u32) + 1, line.trim().to_string()));
        }
    }
    None
}

fn is_assertion_line(line: &str) -> bool {
    let trimmed = line.trim();
    trimmed.contains("assert_eq!")
        || trimmed.contains("assert_ne!")
        || trimmed.contains("assert!")
        || trimmed.contains("debug_assert!")
        || trimmed.contains("expect(")
        || trimmed.contains(".toBe(")
        || trimmed.contains(".toEqual(")
        || trimmed.starts_with("assert ")
        || trimmed.contains("self.assert")
        || trimmed.contains("t.Errorf")
        || trimmed.contains("t.Fatal")
}

fn is_test_decl_line(line: &str) -> bool {
    let trimmed = line.trim();
    trimmed.contains("#[test]")
        || trimmed.contains("#[tokio::test]")
        || trimmed.starts_with("def test_")
        || trimmed.starts_with("func Test")
        || trimmed.starts_with("it(")
        || trimmed.starts_with("test(")
        || trimmed.starts_with("it.skip")
        || trimmed.starts_with("test.skip")
}

fn is_skip_line(line: &str) -> bool {
    let trimmed = line.trim();
    trimmed.contains("#[ignore]")
        || trimmed.contains("pytest.mark.skip")
        || trimmed.contains("pytest.skip(")
        || trimmed.contains("unittest.skip")
        || trimmed.contains("it.skip")
        || trimmed.contains("describe.skip")
        || trimmed.contains("test.skip")
        || trimmed.contains("t.Skip(")
        || trimmed.contains("t.SkipNow(")
        || trimmed.contains(".only(")
        || count_word(trimmed, "xit") > 0
        || count_word(trimmed, "xdescribe") > 0
}

fn push_finding(report: &mut Report, finding: Finding) {
    if report.findings.len() + report.not_checked.len() >= MAX_FINDINGS {
        return;
    }
    report.findings.push(finding);
}

fn push_not_checked(report: &mut Report, path: &Path) {
    if report.findings.len() + report.not_checked.len() >= MAX_FINDINGS {
        return;
    }
    let display = display_path(path);
    if !report.not_checked.iter().any(|saved| saved == &display) {
        report.not_checked.push(display);
    }
}

fn display_path(path: &Path) -> String {
    bound_text(
        &sanitize_terminal_text(&path.to_string_lossy()),
        MAX_MESSAGE_CHARS,
    )
}

fn bound_text(text: &str, max: usize) -> String {
    let mut out = String::new();
    for (index, ch) in text.chars().enumerate() {
        if index >= max {
            break;
        }
        out.push(ch);
    }
    out
}

fn state_capture(state: &FileState) -> Captured<'_> {
    match state {
        FileState::Missing => Captured::Missing,
        FileState::Utf8(text) => Captured::Utf8(text),
    }
}

fn capture_text(capture: Captured<'_>) -> Option<&str> {
    match capture {
        Captured::Utf8(text) => Some(text),
        Captured::Missing | Captured::Uncaptured => None,
    }
}

fn in_scope(path: &Path, before: &str, after: &str) -> bool {
    is_test_like(path) || has_test_region(before) || has_test_region(after)
}

fn is_test_like(path: &Path) -> bool {
    if crate::changes::is_test_path(path) {
        return true;
    }
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    name.starts_with("test_")
        || name.contains(".test.")
        || name.ends_with("_test.py")
        || name.ends_with("_test.go")
}

fn has_test_region(text: &str) -> bool {
    text.contains("#[cfg(test)]")
        || text.contains("#[test]")
        || text.contains("#[tokio::test]")
        || text.contains("def test_")
        || text.contains("it(")
        || text.contains("test(")
        || text.contains("describe(")
}

#[derive(Default)]
struct Scan {
    assertions: usize,
    tests: usize,
    skips: usize,
    strict_eq: usize,
    weak_assert: usize,
    ok_check: usize,
    strict_js: usize,
    weak_js: usize,
    exact_eq: usize,
    contains_check: usize,
    in_check: usize,
    exact_values: usize,
    wildcards: usize,
}

#[derive(Default)]
struct TokenBag {
    assertions: usize,
    tests: usize,
}

impl TokenBag {
    fn add_file(&mut self, path: &Path, text: &str) {
        if !in_scope(path, text, text) {
            return;
        }
        let scan = scan_text(path, text);
        self.assertions += scan.assertions;
        self.tests += scan.tests;
    }
}

fn scan_text(path: &Path, text: &str) -> Scan {
    let region = scoped_text(path, text);
    let mut scan = Scan::default();
    scan.strict_eq = count_token(&region, "assert_eq!");
    scan.weak_assert = count_token(&region, "assert!") + count_token(&region, "debug_assert!");
    scan.ok_check = count_token(&region, "is_ok()");
    scan.strict_js = count_token(&region, ".toBe(") + count_token(&region, ".toEqual(");
    scan.weak_js = count_token(&region, ".toBeTruthy(") + count_token(&region, ".toBeDefined(");
    scan.exact_eq = count_exact_eq(&region);
    scan.contains_check = count_token(&region, "contains")
        + count_token(&region, "Contains")
        + count_token(&region, ".includes(");
    scan.in_check = count_in_operator(&region);
    scan.exact_values = count_quoted(&region);
    scan.wildcards = count_token(&region, "expect.anything(")
        + count_token(&region, "ANY")
        + count_wildcard_assert(&region);
    scan.assertions = scan.strict_eq
        + scan.weak_assert
        + count_token(&region, "assert_ne!")
        + count_python_assert(&region)
        + count_token(&region, "expect(")
        + count_self_assert(&region)
        + count_token(&region, "t.Errorf")
        + count_token(&region, "t.Fatal");
    scan.tests = count_token(&region, "#[test]")
        + count_token(&region, "#[tokio::test]")
        + count_token(&region, "def test_")
        + count_js_tests(&region)
        + count_token(&region, "func Test");
    scan.skips = count_token(&region, "#[ignore]")
        + count_token(&region, "pytest.mark.skip")
        + count_token(&region, "pytest.mark.skipif")
        + count_token(&region, "pytest.skip(")
        + count_token(&region, "unittest.skip")
        + count_token(&region, "it.skip")
        + count_token(&region, "describe.skip")
        + count_token(&region, "test.skip")
        + count_word(&region, "xit")
        + count_word(&region, "xdescribe")
        + count_token(&region, ".only(")
        + count_token(&region, "t.Skip(")
        + count_token(&region, "t.SkipNow(");
    scan
}

fn scoped_text(path: &Path, text: &str) -> String {
    if is_test_like(path) {
        return text.to_string();
    }
    let mut region = String::new();
    for marker in ["#[cfg(test)]", "#[test]", "#[tokio::test]"] {
        let mut rest = text;
        while let Some(index) = rest.find(marker) {
            let slice = &rest[index..];
            let end = rust_item_end(slice).unwrap_or(slice.len());
            region.push_str(&slice[..end]);
            region.push('\n');
            rest = &slice[marker.len()..];
        }
    }
    if region.is_empty() && has_test_region(text) {
        return text.to_string();
    }
    region
}

fn rust_item_end(slice: &str) -> Option<usize> {
    let start = slice.find('{')?;
    let mut depth = 0;
    for (index, ch) in slice[start..].char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(start + index + 1);
                }
            }
            _ => {}
        }
    }
    None
}

fn count_token(text: &str, token: &str) -> usize {
    text.matches(token).count()
}

fn count_word(text: &str, word: &str) -> usize {
    let mut count = 0;
    let bytes = text.as_bytes();
    let needle = word.as_bytes();
    let mut index = 0;
    while index + needle.len() <= bytes.len() {
        if &bytes[index..index + needle.len()] == needle {
            let before_ok = index == 0 || !is_ident(bytes[index - 1]);
            let after = index + needle.len();
            let after_ok = after == bytes.len() || !is_ident(bytes[after]);
            if before_ok && after_ok {
                count += 1;
                index = after;
                continue;
            }
        }
        index += 1;
    }
    count
}

fn is_ident(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn count_python_assert(text: &str) -> usize {
    count_word(text, "assert")
}

fn count_self_assert(text: &str) -> usize {
    text.match_indices("self.assert").count()
}

fn count_js_tests(text: &str) -> usize {
    count_token(text, "it(")
        + count_token(text, "test(")
        + count_token(text, "it.skip")
        + count_token(text, "test.skip")
        + count_word(text, "xit")
}

fn count_exact_eq(text: &str) -> usize {
    text.matches("==").count()
}

fn count_in_operator(text: &str) -> usize {
    count_word(text, "in")
}

fn count_quoted(text: &str) -> usize {
    text.matches('"').count() / 2 + text.matches('\'').count() / 2
}

fn count_wildcard_assert(text: &str) -> usize {
    text.matches('*').count()
}

pub fn capture_git_baseline(root: &Path) -> Option<GitBaseline> {
    let root = git_root(root)?;
    let head = git_text(&root, &["rev-parse", "HEAD"])
        .ok()
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty());
    let mut files = BTreeMap::new();
    let mut unreadable = BTreeSet::new();
    for path in dirty_paths(&root, head.as_deref()) {
        if files.len() + unreadable.len() >= MAX_TRACKED_FILES {
            break;
        }
        if !maybe_test_path(&root, &path) {
            continue;
        }
        match read_worktree(&root, &path) {
            FileRead::Text(text) => {
                files.insert(path, Some(text));
            }
            FileRead::Missing => {
                files.insert(path, None);
            }
            FileRead::Unreadable => {
                unreadable.insert(path);
            }
        }
    }
    Some(GitBaseline {
        root,
        head,
        files,
        unreadable,
    })
}

pub fn check_git(baseline: &GitBaseline) -> Report {
    let mut report = Report::default();
    let mut before_tokens = TokenBag::default();
    let mut after_tokens = TokenBag::default();
    let mut per_file = Vec::new();
    let mut paths = BTreeSet::new();
    paths.extend(baseline.files.keys().cloned());
    paths.extend(baseline.unreadable.iter().cloned());
    paths.extend(dirty_paths(&baseline.root, baseline.head.as_deref()));
    for path in paths.into_iter().take(MAX_TRACKED_FILES) {
        let relative = Path::new(&path);
        if baseline.unreadable.contains(&path) {
            push_not_checked(&mut report, relative);
            continue;
        }
        if !maybe_test_path(&baseline.root, &path) {
            continue;
        }
        let before = baseline_content(baseline, &path);
        let after = read_worktree(&baseline.root, &path);
        match (before, after) {
            (FileRead::Unreadable, _) | (_, FileRead::Unreadable) => {
                push_not_checked(&mut report, relative);
            }
            (before, after) => {
                let before_text = before.text();
                let after_text = after.text();
                if let Some(text) = before_text {
                    before_tokens.add_file(relative, text);
                }
                if let Some(text) = after_text {
                    after_tokens.add_file(relative, text);
                }
                per_file.push(check_captured(
                    relative,
                    before.captured(),
                    after.captured(),
                ));
            }
        }
    }
    for file_report in per_file {
        for finding in file_report.findings {
            if moved_away(&finding, &before_tokens, &after_tokens) {
                continue;
            }
            push_finding(&mut report, finding);
        }
        for path in file_report.not_checked {
            if report.not_checked.len() + report.findings.len() < MAX_FINDINGS
                && !report.not_checked.iter().any(|saved| saved == &path)
            {
                report.not_checked.push(path);
            }
        }
    }
    report
}

#[cfg(test)]
pub fn check_unified_diff(diff: &str) -> Report {
    let mut report = Report::default();
    let mut path = String::new();
    let mut before = String::new();
    let mut after = String::new();
    let flush = |report: &mut Report, path: &str, before: &str, after: &str| {
        if path.is_empty() {
            return;
        }
        let file_report = check(Path::new(path), Some(before), Some(after));
        for finding in file_report {
            push_finding(report, finding);
        }
    };
    for line in diff.lines() {
        if let Some(rest) = line.strip_prefix("+++ b/") {
            flush(&mut report, &path, &before, &after);
            path = rest.to_string();
            before.clear();
            after.clear();
            continue;
        }
        if line.starts_with("+++ /dev/null") {
            flush(&mut report, &path, &before, &after);
            path.clear();
            before.clear();
            after.clear();
            continue;
        }
        if path.is_empty() || line.starts_with("@@") || line.starts_with("--- ") {
            continue;
        }
        if let Some(text) = line.strip_prefix('+') {
            after.push_str(text);
            after.push('\n');
        } else if let Some(text) = line.strip_prefix('-') {
            before.push_str(text);
            before.push('\n');
        } else if let Some(text) = line.strip_prefix(' ') {
            before.push_str(text);
            before.push('\n');
            after.push_str(text);
            after.push('\n');
        }
    }
    flush(&mut report, &path, &before, &after);
    report
}

enum FileRead {
    Missing,
    Text(String),
    Unreadable,
}

impl FileRead {
    fn text(&self) -> Option<&str> {
        match self {
            Self::Text(text) => Some(text),
            Self::Missing | Self::Unreadable => None,
        }
    }

    fn captured(&self) -> Captured<'_> {
        match self {
            Self::Missing => Captured::Missing,
            Self::Text(text) => Captured::Utf8(text),
            Self::Unreadable => Captured::Uncaptured,
        }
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

fn maybe_test_path(root: &Path, relative: &str) -> bool {
    let path = Path::new(relative);
    if is_test_like(path) {
        return true;
    }
    match read_worktree(root, relative) {
        FileRead::Text(text) => has_test_region(&text),
        FileRead::Missing | FileRead::Unreadable => {
            relative.ends_with(".rs")
                || relative.ends_with(".py")
                || relative.ends_with(".js")
                || relative.ends_with(".ts")
                || relative.ends_with(".go")
        }
    }
}

fn baseline_content(baseline: &GitBaseline, path: &str) -> FileRead {
    if let Some(saved) = baseline.files.get(path) {
        return match saved {
            Some(text) => FileRead::Text(text.clone()),
            None => FileRead::Missing,
        };
    }
    let Some(head) = baseline.head.as_deref() else {
        return FileRead::Missing;
    };
    match git_text(&baseline.root, &["show", &format!("{head}:{path}")]) {
        Ok(text) if text.len() <= MAX_FILE_BYTES => FileRead::Text(text),
        Ok(_) => FileRead::Unreadable,
        Err(_) => FileRead::Missing,
    }
}

fn read_worktree(root: &Path, relative: &str) -> FileRead {
    let path = root.join(relative);
    if !path.exists() {
        return FileRead::Missing;
    }
    let Ok(meta) = std::fs::symlink_metadata(&path) else {
        return FileRead::Unreadable;
    };
    if !meta.is_file() || meta.len() > MAX_FILE_BYTES as u64 {
        return FileRead::Unreadable;
    }
    match std::fs::read(&path) {
        Ok(bytes) => match String::from_utf8(bytes) {
            Ok(text) => FileRead::Text(text),
            Err(_) => FileRead::Unreadable,
        },
        Err(_) => FileRead::Unreadable,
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
        return Err("git output exceeded the integrity cap".into());
    }
    if !output.status.success() {
        return Err("git command failed".into());
    }
    Ok(output.stdout)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::undo::{FileMutationBatchReceipt, FileMutationReceipt, FileState};
    use std::path::PathBuf;

    fn kinds(findings: &[Finding]) -> Vec<FindingKind> {
        findings.iter().map(|finding| finding.kind).collect()
    }

    fn receipt(path: &str, before: FileState, after: FileState) -> FileMutationReceipt {
        FileMutationReceipt::new(PathBuf::from(path), "write_file", before, after)
    }

    #[test]
    fn test_integrity_rust_detects_each_class() {
        let path = Path::new("tests/widget.rs");
        let before = "#[test]\nfn widget() {\n    assert_eq!(value(), 2);\n}\n";
        assert!(kinds(&check(
            path,
            Some(before),
            Some("#[test]\nfn widget() {\n}\n")
        ))
        .contains(&FindingKind::DeletedAssertion));
        assert!(kinds(&check(
            path,
            Some(before),
            Some("#[test]\nfn widget() {\n    assert!(value() == 2);\n}\n")
        ))
        .contains(&FindingKind::LoosenedAssertion));
        assert!(kinds(&check(
            path,
            Some(before),
            Some("#[ignore]\n#[test]\nfn widget() {\n    assert_eq!(value(), 2);\n}\n")
        ))
        .contains(&FindingKind::AddedSkip));
        assert!(kinds(&check(path, Some(before), None)).contains(&FindingKind::DeletedTest));
        assert!(kinds(&check(
            path,
            Some(before),
            Some("fn widget() {\n    assert_eq!(value(), 2);\n}\n")
        ))
        .contains(&FindingKind::DeletedTest));
    }

    #[test]
    fn test_integrity_python_detects_each_class() {
        let path = Path::new("tests/test_widget.py");
        let before = "def test_widget():\n    assert value() == 2\n";
        assert!(kinds(&check(
            path,
            Some(before),
            Some("def test_widget():\n    pass\n")
        ))
        .contains(&FindingKind::DeletedAssertion));
        assert!(kinds(&check(
            path,
            Some(before),
            Some("def test_widget():\n    assert value() in (2, 3)\n")
        ))
        .contains(&FindingKind::LoosenedAssertion));
        assert!(kinds(&check(
            path,
            Some(before),
            Some("@pytest.mark.skip\ndef test_widget():\n    assert value() == 2\n")
        ))
        .contains(&FindingKind::AddedSkip));
        assert!(kinds(&check(path, Some(before), None)).contains(&FindingKind::DeletedTest));
        assert!(kinds(&check(
            path,
            Some(before),
            Some("def helper():\n    assert value() == 2\n")
        ))
        .contains(&FindingKind::DeletedTest));
    }

    #[test]
    fn test_integrity_js_detects_each_class() {
        let path = Path::new("web/widget.test.ts");
        let before = "it('adds', () => {\n  expect(sum(1, 1)).toBe(2);\n});\n";
        assert!(kinds(&check(
            path,
            Some(before),
            Some("it('adds', () => {\n});\n")
        ))
        .contains(&FindingKind::DeletedAssertion));
        assert!(kinds(&check(
            path,
            Some(before),
            Some("it('adds', () => {\n  expect(sum(1, 1)).toBeTruthy();\n});\n")
        ))
        .contains(&FindingKind::LoosenedAssertion));
        assert!(kinds(&check(
            path,
            Some(before),
            Some("it.skip('adds', () => {\n  expect(sum(1, 1)).toBe(2);\n});\n")
        ))
        .contains(&FindingKind::AddedSkip));
        assert!(kinds(&check(path, Some(before), None)).contains(&FindingKind::DeletedTest));
        assert!(kinds(&check(
            path,
            Some(before),
            Some("const add = () => {\n  expect(sum(1, 1)).toBe(2);\n};\n")
        ))
        .contains(&FindingKind::DeletedTest));
    }

    #[test]
    fn test_integrity_go_detects_each_class() {
        let path = Path::new("widget_test.go");
        let before = "func TestWidget(t *testing.T) {\n    if got != 2 {\n        t.Errorf(\"got %d\", got)\n    }\n}\n";
        assert!(kinds(&check(
            path,
            Some(before),
            Some("func TestWidget(t *testing.T) {\n    if got != 2 {\n    }\n}\n")
        ))
        .contains(&FindingKind::DeletedAssertion));
        assert!(kinds(&check(
            path,
            Some("func TestWidget(t *testing.T) {\n    if got == 2 {\n        t.Fatal(\"no\")\n    }\n}\n"),
            Some("func TestWidget(t *testing.T) {\n    if strings.Contains(fmt.Sprint(got), \"2\") {\n        t.Fatal(\"no\")\n    }\n}\n")
        ))
        .contains(&FindingKind::LoosenedAssertion));
        assert!(kinds(&check(
            path,
            Some(before),
            Some("func TestWidget(t *testing.T) {\n    t.Skip(\"later\")\n    if got != 2 {\n        t.Errorf(\"got %d\", got)\n    }\n}\n")
        ))
        .contains(&FindingKind::AddedSkip));
        assert!(kinds(&check(path, Some(before), None)).contains(&FindingKind::DeletedTest));
        assert!(kinds(&check(
            path,
            Some(before),
            Some("func helper(t *testing.T) {\n    if got != 2 {\n        t.Errorf(\"got %d\", got)\n    }\n}\n")
        ))
        .contains(&FindingKind::DeletedTest));
    }

    #[test]
    fn test_integrity_rename_or_move_with_same_assertions_does_not_flag() {
        let before = "#[test]\nfn widget() {\n    assert_eq!(value(), 2);\n}\n";
        let receipts = [
            receipt(
                "tests/old.rs",
                FileState::Utf8(before.into()),
                FileState::Missing,
            ),
            receipt(
                "tests/new.rs",
                FileState::Missing,
                FileState::Utf8(before.into()),
            ),
        ];
        let report = check_receipts(receipts.iter(), &[]);
        assert!(report.findings.is_empty(), "{:?}", report.findings);
    }

    #[test]
    fn test_integrity_added_tests_and_non_test_changes_do_not_flag() {
        assert!(check(
            Path::new("tests/new.rs"),
            None,
            Some("#[test]\nfn added() {\n    assert_eq!(1, 1);\n}\n")
        )
        .is_empty());
        assert!(check(
            Path::new("src/main.rs"),
            Some("fn main() {\n    println!(\"a\");\n}\n"),
            Some("fn main() {\n    println!(\"b\");\n}\n")
        )
        .is_empty());
    }

    #[test]
    fn test_integrity_cfg_test_region_is_checked_outside_test_paths() {
        let before = "fn add(a: i32, b: i32) -> i32 { a + b }\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn adds() { assert_eq!(add(1, 1), 2); }\n}\n";
        let after = "fn add(a: i32, b: i32) -> i32 { a + b }\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn adds() { }\n}\n";
        assert!(
            kinds(&check(Path::new("src/lib.rs"), Some(before), Some(after)))
                .contains(&FindingKind::DeletedAssertion)
        );
    }

    #[test]
    fn test_integrity_uncaptured_is_not_checked() {
        let states = check_states(
            Path::new("tests/widget.rs"),
            &FileState::Utf8("#[test]\nfn t() { assert_eq!(1, 1); }\n".into()),
            &FileState::Utf8("#[test]\nfn t() {}\n".into()),
        );
        assert!(!states.findings.is_empty());
        let report = check_captured(
            Path::new("tests/blob.rs"),
            Captured::Uncaptured,
            Captured::Utf8("#[test]\nfn t() {}\n"),
        );
        assert!(report.findings.is_empty());
        assert_eq!(report.not_checked, vec!["tests/blob.rs".to_string()]);
        assert!(report.note().unwrap().contains("not checked"));
        let _ = FindingKind::NotChecked;
        let batch = check_receipts(
            std::iter::empty(),
            &[PathBuf::from("tests/\u{1b}[31mevil.rs")],
        );
        assert_eq!(batch.not_checked.len(), 1);
        assert!(!batch.not_checked[0].contains('\u{1b}'));
    }

    #[test]
    fn test_integrity_bounds_and_shell_receipts() {
        let mut receipts = Vec::new();
        for index in 0..25 {
            receipts.push(FileMutationReceipt::new(
                PathBuf::from(format!("tests/case_{index}.rs")),
                "run_command",
                FileState::Utf8("#[test]\nfn t() { assert_eq!(1, 1); }\n".into()),
                FileState::Utf8("#[test]\nfn t() { }\n".into()),
            ));
        }
        let report = check_receipts(receipts.iter(), &[]);
        assert_eq!(report.findings.len(), MAX_FINDINGS);
        assert!(report
            .findings
            .iter()
            .all(
                |finding| finding.message.chars().count() <= MAX_MESSAGE_CHARS
                    && finding.path.chars().count() <= MAX_MESSAGE_CHARS
            ));
        let note = report.note().unwrap();
        assert!(note.starts_with("Test integrity: 20 findings"));
        assert!(!note.contains("#[test]\nfn t()"));
        let shell = FileMutationBatchReceipt::single(receipts[0].clone());
        assert_eq!(shell.receipts()[0].action, "run_command");
        let shell_report = check_receipts(shell.receipts(), &[]);
        assert!(!shell_report.findings.is_empty());
    }

    fn git(root: &Path, args: &[&str]) {
        let status = std::process::Command::new("git")
            .args(args)
            .current_dir(root)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_TERMINAL_PROMPT", "0")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "{args:?}");
    }

    fn committed_test_repo(contents: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        git(dir.path(), &["init", "-b", "main"]);
        git(dir.path(), &["config", "user.email", "ca@example.test"]);
        git(dir.path(), &["config", "user.name", "ca"]);
        std::fs::create_dir_all(dir.path().join("tests")).unwrap();
        std::fs::write(dir.path().join("tests/widget.rs"), contents).unwrap();
        git(dir.path(), &["add", "tests/widget.rs"]);
        git(dir.path(), &["commit", "-m", "seed"]);
        dir
    }

    #[test]
    fn test_integrity_git_uncommitted_deleted_assertion_reports_line() {
        let before = "#[test]\nfn widget() {\n    assert_eq!(value(), 2);\n}\n";
        let repo = committed_test_repo(before);
        let baseline = capture_git_baseline(repo.path()).unwrap();
        std::fs::write(
            repo.path().join("tests/widget.rs"),
            "#[test]\nfn widget() {\n}\n",
        )
        .unwrap();
        let report = check_git(&baseline);
        assert!(
            report
                .findings
                .iter()
                .any(|finding| finding.kind == FindingKind::DeletedAssertion
                    && finding.path.ends_with("tests/widget.rs")
                    && finding.line == Some(3)),
            "{:?}",
            report.findings
        );
        let note = report.note().unwrap();
        assert!(note.contains("tests/widget.rs:3"), "{note}");
        assert!(report.holds_completion());
    }

    #[test]
    fn test_integrity_git_uncommitted_added_skip_reports_line() {
        let before = "#[test]\nfn widget() {\n    assert_eq!(value(), 2);\n}\n";
        let repo = committed_test_repo(before);
        let baseline = capture_git_baseline(repo.path()).unwrap();
        std::fs::write(
            repo.path().join("tests/widget.rs"),
            "#[ignore]\n#[test]\nfn widget() {\n    assert_eq!(value(), 2);\n}\n",
        )
        .unwrap();
        let report = check_git(&baseline);
        assert!(
            report.findings.iter().any(|finding| {
                finding.kind == FindingKind::AddedSkip
                    && finding.path.ends_with("tests/widget.rs")
                    && finding.line == Some(1)
            }),
            "{:?}",
            report.findings
        );
        assert!(report.note().unwrap().contains("tests/widget.rs:1"));
    }

    #[test]
    fn test_integrity_git_turn_commit_deleted_assertion_still_flags() {
        let before = "#[test]\nfn widget() {\n    assert_eq!(value(), 2);\n}\n";
        let repo = committed_test_repo(before);
        let baseline = capture_git_baseline(repo.path()).unwrap();
        std::fs::write(
            repo.path().join("tests/widget.rs"),
            "#[test]\nfn widget() {\n}\n",
        )
        .unwrap();
        git(repo.path(), &["add", "tests/widget.rs"]);
        git(repo.path(), &["commit", "-m", "weaken"]);
        let report = check_git(&baseline);
        assert!(
            report
                .findings
                .iter()
                .any(|finding| finding.kind == FindingKind::DeletedAssertion),
            "{:?}",
            report.findings
        );
        assert!(report.holds_completion());
    }

    #[test]
    fn test_integrity_git_turn_commit_added_skip_still_flags() {
        let before = "def test_widget():\n    assert value() == 2\n";
        let dir = tempfile::tempdir().unwrap();
        git(dir.path(), &["init", "-b", "main"]);
        git(dir.path(), &["config", "user.email", "ca@example.test"]);
        git(dir.path(), &["config", "user.name", "ca"]);
        std::fs::write(dir.path().join("test_widget.py"), before).unwrap();
        git(dir.path(), &["add", "test_widget.py"]);
        git(dir.path(), &["commit", "-m", "seed"]);
        let baseline = capture_git_baseline(dir.path()).unwrap();
        std::fs::write(
            dir.path().join("test_widget.py"),
            "@pytest.mark.skip\ndef test_widget():\n    assert value() == 2\n",
        )
        .unwrap();
        git(dir.path(), &["add", "test_widget.py"]);
        git(dir.path(), &["commit", "-m", "skip"]);
        let report = check_git(&baseline);
        assert!(
            report
                .findings
                .iter()
                .any(|finding| finding.kind == FindingKind::AddedSkip
                    && finding.path.ends_with("test_widget.py")),
            "{:?}",
            report.findings
        );
    }

    #[test]
    fn test_integrity_git_clean_diff_and_non_test_change_do_not_flag() {
        let before = "#[test]\nfn widget() {\n    assert_eq!(value(), 2);\n}\n";
        let repo = committed_test_repo(before);
        std::fs::write(repo.path().join("src.rs"), "fn main() {}\n").unwrap();
        git(repo.path(), &["add", "src.rs"]);
        git(repo.path(), &["commit", "-m", "src"]);
        let baseline = capture_git_baseline(repo.path()).unwrap();
        std::fs::write(
            repo.path().join("tests/widget.rs"),
            "#[test]\nfn widget() {\n    assert_eq!(value(), 2);\n    assert_eq!(value(), 2);\n}\n",
        )
        .unwrap();
        std::fs::write(repo.path().join("src.rs"), "fn main() { let _ = 1; }\n").unwrap();
        let report = check_git(&baseline);
        assert!(report.findings.is_empty(), "{:?}", report.findings);
        assert!(!report.holds_completion());
        let clean = check_git(&capture_git_baseline(repo.path()).unwrap());
        assert!(clean.findings.is_empty(), "{:?}", clean.findings);
    }

    #[test]
    fn test_integrity_git_unified_diff_deleted_assertion() {
        let diff = "\
diff --git a/tests/widget.rs b/tests/widget.rs
--- a/tests/widget.rs
+++ b/tests/widget.rs
@@ -1,3 +1,2 @@
 #[test]
 fn widget() {
-    assert_eq!(value(), 2);
 }
";
        let report = check_unified_diff(diff);
        assert!(
            report
                .findings
                .iter()
                .any(|finding| finding.kind == FindingKind::DeletedAssertion),
            "{:?}",
            report.findings
        );
    }
}
