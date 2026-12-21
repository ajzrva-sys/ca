//! Host-owned advisory check of turn-owned test receipts.
//!
//! Findings never approve, refuse, edit, revert, or rerun a candidate.

use crate::terminal_text::sanitize_terminal_text;
use crate::undo::{FileMutationReceipt, FileState};
use std::path::Path;

pub const MAX_FINDINGS: usize = 20;
pub const MAX_MESSAGE_CHARS: usize = 200;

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
}

#[derive(Clone, Copy)]
pub enum Captured<'a> {
    Missing,
    Utf8(&'a str),
    Uncaptured,
}

pub fn check(path: &Path, before: Option<&str>, after: Option<&str>) -> Vec<Finding> {
    check_captured(
        path,
        before.map(Captured::Utf8).unwrap_or(Captured::Missing),
        after.map(Captured::Utf8).unwrap_or(Captured::Missing),
    )
    .findings
}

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
        lines.push(format!("- {}: {}", finding.path, finding.message));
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
    }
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
        assert!(!note.contains("assert_eq!(1, 1)"));
        let shell = FileMutationBatchReceipt::single(receipts[0].clone());
        assert_eq!(shell.receipts()[0].action, "run_command");
        let shell_report = check_receipts(shell.receipts(), &[]);
        assert!(!shell_report.findings.is_empty());
    }
}
