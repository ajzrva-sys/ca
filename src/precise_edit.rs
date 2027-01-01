//! Precise replacements for an exact-string edit.
//!
//! Order: exact, line-trimmed, whitespace, indentation, escape, trimmed
//! boundary, Unicode. A strategy that matches more than once fails unless
//! replace-all was requested. Similarity matching is intentionally absent.
//!
//! A proposed write that would delete more than the configured share of a
//! non-trivial existing file needs a fresh approval, even in auto modes.

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::{OnceLock, RwLock};

pub const DEFAULT_LOSS_PERCENT: u8 = 50;
pub const DEFAULT_MIN_LINES: usize = 20;
pub const MIN_NONEMPTY_BYTES: usize = 512;
pub const HEADLESS_DESTRUCTIVE_PREFIX: &str = "destructive edit requires approval:";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DestructiveEditPolicy {
    pub loss_percent: u8,
    pub min_lines: usize,
}

impl Default for DestructiveEditPolicy {
    fn default() -> Self {
        Self {
            loss_percent: DEFAULT_LOSS_PERCENT,
            min_lines: DEFAULT_MIN_LINES,
        }
    }
}

fn policy_lock() -> &'static RwLock<DestructiveEditPolicy> {
    static POLICY: OnceLock<RwLock<DestructiveEditPolicy>> = OnceLock::new();
    POLICY.get_or_init(|| RwLock::new(DestructiveEditPolicy::default()))
}

pub fn install(config: &crate::config::CaConfig) {
    *policy_lock()
        .write()
        .unwrap_or_else(|poison| poison.into_inner()) = DestructiveEditPolicy {
        loss_percent: config.agent.destructive_edit_loss_percent.min(100),
        min_lines: config.agent.destructive_edit_min_lines,
    };
}

fn current_policy() -> DestructiveEditPolicy {
    *policy_lock()
        .read()
        .unwrap_or_else(|poison| poison.into_inner())
}

pub fn is_file_edit_tool(name: &str) -> bool {
    matches!(
        name,
        "write_file"
            | "edit_file"
            | "search_replace"
            | "hashline_edit"
            | "apply_patch"
            | "delete_file"
    )
}

pub fn approval_reason(name: &str, arguments: &Value) -> Option<String> {
    approval_reason_from(None, name, arguments)
}

pub fn approval_reason_in(
    workspace: &crate::workspace::WorkspaceContext,
    name: &str,
    arguments: &Value,
) -> Option<String> {
    approval_reason_from(Some(workspace.cwd()), name, arguments)
}

pub fn headless_error(reason: &str) -> String {
    format!("{HEADLESS_DESTRUCTIVE_PREFIX} {reason}")
}

fn approval_reason_from(cwd: Option<&Path>, name: &str, arguments: &Value) -> Option<String> {
    if !is_file_edit_tool(name) {
        return None;
    }
    let path = edit_path(arguments, cwd)?;
    let before = match crate::undo::read_file_state(&path) {
        Ok(crate::undo::FileState::Utf8(content)) => content,
        _ => return None,
    };
    let after = proposed_content(name, arguments, &before)?;
    destructive_loss_reason(&before, &after, current_policy())
}

pub fn card_contents(name: &str, arguments: &Value) -> Option<(String, String, String)> {
    if !is_file_edit_tool(name) {
        return None;
    }
    let path = edit_path(arguments, None)?;
    let before = match crate::undo::read_file_state(&path) {
        Ok(crate::undo::FileState::Utf8(content)) => content,
        Ok(crate::undo::FileState::Missing) => String::new(),
        _ => return None,
    };
    let after = if let Some(preview) = formatted_preview(name, arguments) {
        preview
    } else {
        match name {
            "write_file" => arguments
                .get("content")
                .and_then(Value::as_str)?
                .to_string(),
            "delete_file" => String::new(),
            _ => proposed_content(name, arguments, &before)?,
        }
    };
    Some((path.to_string_lossy().into_owned(), before, after))
}

fn edit_path(arguments: &Value, cwd: Option<&Path>) -> Option<PathBuf> {
    let raw = arguments
        .get("path")
        .or_else(|| arguments.get("file_path"))
        .and_then(Value::as_str)?
        .trim();
    if raw.is_empty() {
        return None;
    }
    let path = PathBuf::from(raw);
    if path.is_absolute() {
        Some(path)
    } else if let Some(cwd) = cwd {
        Some(cwd.join(path))
    } else {
        std::env::current_dir().ok().map(|cwd| cwd.join(path))
    }
}

fn proposed_content(name: &str, arguments: &Value, before: &str) -> Option<String> {
    if let Some(preview) = formatted_preview(name, arguments) {
        return Some(preview);
    }
    match name {
        "write_file" => Some(
            arguments
                .get("content")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
        ),
        "edit_file" | "search_replace" => {
            let old = arguments.get("old_string").and_then(Value::as_str)?;
            let new = arguments
                .get("new_string")
                .and_then(Value::as_str)
                .unwrap_or("");
            let replace_all = arguments
                .get("replace_all")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            apply(before, old, new, replace_all)
                .ok()
                .map(|edit| edit.content)
        }
        "hashline_edit" => crate::agent::tools::apply_hashline_edit(
            before,
            arguments
                .get("start_anchor")
                .and_then(Value::as_str)
                .unwrap_or(""),
            arguments
                .get("end_anchor")
                .and_then(Value::as_str)
                .unwrap_or(""),
            arguments
                .get("replacement")
                .and_then(Value::as_str)
                .unwrap_or(""),
        )
        .ok()
        .map(|edited| edited.content),
        "apply_patch" => crate::agent::tools::apply_unified_patch(
            before,
            arguments.get("patch").and_then(Value::as_str).unwrap_or(""),
        )
        .ok(),
        "delete_file" => Some(String::new()),
        _ => None,
    }
}

fn formatted_preview(name: &str, arguments: &Value) -> Option<String> {
    let preview = crate::formatting::trusted_preview(name, arguments)?;
    if preview.starts_with("Formatter warning:") {
        return None;
    }
    Some(preview)
}

pub fn destructive_loss_reason(
    before: &str,
    after: &str,
    policy: DestructiveEditPolicy,
) -> Option<String> {
    let before_lines = before.lines().count();
    let after_lines = after.lines().count();
    let before_bytes = before.len();
    let after_bytes = after.len();
    if before_bytes == 0 {
        return None;
    }
    if before_lines < policy.min_lines && before_bytes < MIN_NONEMPTY_BYTES {
        return None;
    }
    let line_trip = loss_exceeds(before_lines, after_lines, policy.loss_percent);
    let byte_trip = loss_exceeds(before_bytes, after_bytes, policy.loss_percent);
    if line_trip {
        Some(format!(
            "removes {} of {} lines",
            before_lines.saturating_sub(after_lines),
            before_lines
        ))
    } else if byte_trip {
        Some(format!(
            "removes {} of {} bytes",
            before_bytes.saturating_sub(after_bytes),
            before_bytes
        ))
    } else {
        None
    }
}

fn loss_exceeds(before: usize, after: usize, percent: u8) -> bool {
    if before == 0 || after >= before {
        return false;
    }
    let lost = before - after;
    lost.saturating_mul(100) > before.saturating_mul(usize::from(percent))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppliedEdit {
    pub content: String,
    pub strategy: &'static str,
    pub already_applied: bool,
}

pub fn apply(
    content: &str,
    old_string: &str,
    new_string: &str,
    replace_all: bool,
) -> Result<AppliedEdit, String> {
    if old_string.is_empty() {
        return Err("old_string is empty".into());
    }
    if old_string == new_string {
        return Err("No edit was applied because old_string and new_string are identical.".into());
    }
    if already_applied(content, old_string, new_string) {
        return Ok(AppliedEdit {
            content: content.to_string(),
            strategy: "already_applied",
            already_applied: true,
        });
    }
    type Strategy = (&'static str, fn(&str, &str) -> Vec<(usize, usize)>);
    let strategies: &[Strategy] = &[
        ("exact", exact_spans),
        ("line_trimmed", line_trimmed_spans),
        ("whitespace", whitespace_spans),
        ("indentation", indentation_spans),
        ("escape", escape_spans),
        ("trimmed_boundary", trimmed_boundary_spans),
        ("unicode", unicode_spans),
    ];
    for (name, strategy) in strategies {
        let spans = strategy(content, old_string);
        if spans.is_empty() {
            continue;
        }
        if spans.len() > 1 && !replace_all {
            return Err(format!(
                "search string found {} times (strategy: {name})",
                spans.len()
            ));
        }
        return Ok(AppliedEdit {
            content: replace_spans(content, &spans, new_string),
            strategy: name,
            already_applied: false,
        });
    }
    Err(format!("'{old_string}' not found"))
}

fn already_applied(content: &str, old_string: &str, new_string: &str) -> bool {
    let trimmed = new_string.trim();
    trimmed.chars().count() >= 8 && content.contains(new_string) && !content.contains(old_string)
}

fn replace_spans(content: &str, spans: &[(usize, usize)], new_string: &str) -> String {
    let mut ordered = spans.to_vec();
    ordered.sort_by_key(|span| span.0);
    let mut out = String::with_capacity(content.len());
    let mut cursor = 0;
    for (start, end) in ordered {
        if start < cursor || end < start || end > content.len() {
            continue;
        }
        out.push_str(&content[cursor..start]);
        out.push_str(new_string);
        cursor = end;
    }
    out.push_str(&content[cursor..]);
    out
}

fn exact_spans(content: &str, pattern: &str) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    let mut from = 0;
    while let Some(offset) = content[from..].find(pattern) {
        let start = from + offset;
        let end = start + pattern.len();
        spans.push((start, end));
        from = end;
    }
    spans
}

fn line_windows(
    content: &str,
    pattern: &str,
    transform: fn(&str) -> String,
) -> Vec<(usize, usize)> {
    let content_lines: Vec<&str> = split_lines(content);
    let pattern_lines: Vec<String> = split_lines(pattern).into_iter().map(transform).collect();
    let count = pattern_lines.len();
    if count == 0 || content_lines.len() < count {
        return Vec::new();
    }
    let mut spans = Vec::new();
    for start_line in 0..=content_lines.len() - count {
        let matched = content_lines[start_line..start_line + count]
            .iter()
            .map(|line| transform(line))
            .eq(pattern_lines.iter().cloned());
        if matched {
            spans.push(line_span(
                content,
                &content_lines,
                start_line,
                start_line + count,
            ));
        }
    }
    spans
}

fn split_lines(text: &str) -> Vec<&str> {
    text.split('\n').collect()
}

fn line_span(content: &str, lines: &[&str], start_line: usize, end_line: usize) -> (usize, usize) {
    let start = lines[..start_line]
        .iter()
        .map(|line| line.len() + 1)
        .sum::<usize>();
    let end = lines[..end_line]
        .iter()
        .map(|line| line.len() + 1)
        .sum::<usize>()
        .saturating_sub(1);
    (start, end.min(content.len()))
}

fn line_trimmed_spans(content: &str, pattern: &str) -> Vec<(usize, usize)> {
    line_windows(content, pattern, |line| line.trim().to_string())
}

fn indentation_spans(content: &str, pattern: &str) -> Vec<(usize, usize)> {
    line_windows(content, pattern, |line| line.trim_start().to_string())
}

fn trimmed_boundary_spans(content: &str, pattern: &str) -> Vec<(usize, usize)> {
    boundary_windows(content, pattern)
}

fn boundary_windows(content: &str, pattern: &str) -> Vec<(usize, usize)> {
    let content_lines = split_lines(content);
    let pattern_lines = split_lines(pattern);
    let count = pattern_lines.len();
    if count == 0 || content_lines.len() < count {
        return Vec::new();
    }
    let expected = strip_boundary(&pattern_lines);
    let mut spans = Vec::new();
    for start_line in 0..=content_lines.len() - count {
        let window: Vec<&str> = content_lines[start_line..start_line + count].to_vec();
        if strip_boundary(&window) == expected {
            spans.push(line_span(
                content,
                &content_lines,
                start_line,
                start_line + count,
            ));
        }
    }
    spans
}

fn strip_boundary(lines: &[&str]) -> Vec<String> {
    let mut out: Vec<String> = lines.iter().map(|line| (*line).to_string()).collect();
    if let Some(first) = out.first_mut() {
        *first = first.trim().to_string();
    }
    if out.len() > 1 {
        if let Some(last) = out.last_mut() {
            *last = last.trim().to_string();
        }
    }
    out
}

fn whitespace_spans(content: &str, pattern: &str) -> Vec<(usize, usize)> {
    let (normalized_content, map) = collapse_whitespace(content);
    let (normalized_pattern, _) = collapse_whitespace(pattern);
    if normalized_pattern.is_empty() {
        return Vec::new();
    }
    exact_spans(&normalized_content, &normalized_pattern)
        .into_iter()
        .filter_map(|(start, end)| {
            map_collapsed_span(content, &normalized_content, &map, start, end)
        })
        .collect()
}

fn collapse_whitespace(text: &str) -> (String, Vec<usize>) {
    let mut out = String::new();
    let mut map = Vec::new();
    let mut chars = text.char_indices().peekable();
    while let Some((index, ch)) = chars.next() {
        if ch == ' ' || ch == '\t' {
            map.push(index);
            out.push(' ');
            while let Some((_, next)) = chars.peek().copied() {
                if next == ' ' || next == '\t' {
                    chars.next();
                } else {
                    break;
                }
            }
        } else {
            map.push(index);
            out.push(ch);
        }
    }
    (out, map)
}

fn map_collapsed_span(
    original: &str,
    collapsed: &str,
    map: &[usize],
    start: usize,
    end: usize,
) -> Option<(usize, usize)> {
    if start >= map.len() || end == 0 || end > map.len() {
        return None;
    }
    let orig_start = map[start];
    let last = map[end - 1];
    let last_char = original[last..].chars().next()?;
    let mut orig_end = last + last_char.len_utf8();
    if collapsed.as_bytes().get(end - 1) == Some(&b' ') {
        while orig_end < original.len() {
            let next = original[orig_end..].chars().next()?;
            if next == ' ' || next == '\t' {
                orig_end += next.len_utf8();
            } else {
                break;
            }
        }
    }
    Some((orig_start, orig_end.min(original.len())))
}

fn escape_spans(content: &str, pattern: &str) -> Vec<(usize, usize)> {
    let unescaped = unescape_controls(pattern);
    if unescaped == pattern {
        return Vec::new();
    }
    exact_spans(content, &unescaped)
}

fn unescape_controls(pattern: &str) -> String {
    let mut out = String::with_capacity(pattern.len());
    let mut chars = pattern.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.peek().copied() {
                Some('n') => {
                    chars.next();
                    out.push('\n');
                }
                Some('t') => {
                    chars.next();
                    out.push('\t');
                }
                Some('r') => {
                    chars.next();
                    out.push('\r');
                }
                _ => out.push(ch),
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn unicode_spans(content: &str, pattern: &str) -> Vec<(usize, usize)> {
    let folded_content = fold_unicode(content);
    let folded_pattern = fold_unicode(pattern);
    if folded_content == content && folded_pattern == pattern {
        return Vec::new();
    }
    let folded_spans = if !exact_spans(&folded_content, &folded_pattern).is_empty() {
        exact_spans(&folded_content, &folded_pattern)
    } else {
        line_trimmed_spans(&folded_content, &folded_pattern)
    };
    if folded_spans.is_empty() {
        return Vec::new();
    }
    map_folded_spans(content, &folded_spans)
}

fn fold_unicode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '\u{201c}' | '\u{201d}' => out.push('"'),
            '\u{2018}' | '\u{2019}' => out.push('\''),
            '\u{2014}' => out.push_str("--"),
            '\u{2013}' | '\u{2212}' => out.push('-'),
            '\u{2026}' => out.push_str("..."),
            '\u{00a0}' | '\u{2000}' | '\u{2001}' | '\u{2002}' | '\u{2003}' | '\u{2004}'
            | '\u{2005}' | '\u{2006}' | '\u{2007}' | '\u{2008}' | '\u{2009}' | '\u{200a}'
            | '\u{202f}' | '\u{205f}' | '\u{3000}' => out.push(' '),
            other => out.push(other),
        }
    }
    out
}

fn map_folded_spans(original: &str, spans: &[(usize, usize)]) -> Vec<(usize, usize)> {
    let mut origins = Vec::new();
    let mut folded_pos = 0;
    for (index, ch) in original.char_indices() {
        origins.push((folded_pos, index));
        folded_pos += fold_unicode(&ch.to_string()).len();
    }
    origins.push((folded_pos, original.len()));
    spans
        .iter()
        .filter_map(|(start, end)| {
            let orig_start = origins.iter().find(|(folded, _)| folded == start)?.1;
            let orig_end = origins
                .iter()
                .find(|(folded, _)| *folded >= *end)
                .map(|(_, index)| *index)
                .unwrap_or(original.len());
            Some((orig_start, orig_end))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whitespace_and_unicode_match_and_name_the_strategy() {
        let spaced = apply(
            "let  value = 1;\n",
            "let value = 1;",
            "let value = 2;",
            false,
        )
        .unwrap();
        assert_eq!(spaced.strategy, "whitespace");
        assert_eq!(spaced.content, "let value = 2;\n");

        let quoted = apply(
            "let name = \u{201c}ca\u{201d};\n",
            "let name = \"ca\";",
            "let name = \"agent\";",
            false,
        )
        .unwrap();
        assert_eq!(quoted.strategy, "unicode");
        assert_eq!(quoted.content, "let name = \"agent\";\n");
    }

    #[test]
    fn multiple_matches_fail_unless_replace_all_was_requested() {
        let source = "alpha\nalpha\n";
        let error = apply(source, "alpha", "beta", false).unwrap_err();
        assert!(error.contains("found 2 times"), "{error}");
        assert!(error.contains("exact"), "{error}");
        let replaced = apply(source, "alpha", "beta", true).unwrap();
        assert_eq!(replaced.strategy, "exact");
        assert_eq!(replaced.content, "beta\nbeta\n");
    }

    #[test]
    fn an_already_applied_edit_is_a_no_op() {
        let source = "fn ready() {}\n";
        let edit = apply(source, "fn missing() {}", "fn ready() {}", false).unwrap();
        assert!(edit.already_applied);
        assert_eq!(edit.strategy, "already_applied");
        assert_eq!(edit.content, source);
        assert!(apply(source, "nope", "short", false).is_err());
    }

    fn numbered_lines(count: usize) -> String {
        (1..=count)
            .map(|index| format!("line {index:04}"))
            .collect::<Vec<_>>()
            .join("\n")
            + "\n"
    }

    #[test]
    fn destructive_edit_threshold_edges_use_strictly_more_than_half() {
        let policy = DestructiveEditPolicy::default();
        let before = numbered_lines(20);
        let half = numbered_lines(10);
        assert_eq!(destructive_loss_reason(&before, &half, policy), None);
        let over = numbered_lines(9);
        assert_eq!(
            destructive_loss_reason(&before, &over, policy).as_deref(),
            Some("removes 11 of 20 lines")
        );
        let example_before = numbered_lines(530);
        let example_after = numbered_lines(118);
        assert_eq!(
            destructive_loss_reason(&example_before, &example_after, policy).as_deref(),
            Some("removes 412 of 530 lines")
        );
    }

    #[test]
    fn destructive_edit_small_files_are_exempt() {
        let policy = DestructiveEditPolicy::default();
        let before = numbered_lines(8);
        assert!(before.len() < MIN_NONEMPTY_BYTES);
        assert_eq!(destructive_loss_reason(&before, "kept\n", policy), None);
        let grown = numbered_lines(20);
        assert_eq!(destructive_loss_reason(&before, &grown, policy), None);
    }

    #[test]
    fn destructive_edit_byte_loss_trips_when_lines_stay() {
        let policy = DestructiveEditPolicy::default();
        let before = "x".repeat(800);
        let after = "x".repeat(200);
        assert_eq!(
            destructive_loss_reason(&before, &after, policy).as_deref(),
            Some("removes 600 of 800 bytes")
        );
        let modest = "x".repeat(400);
        assert_eq!(destructive_loss_reason(&before, &modest, policy), None);
    }

    #[test]
    fn destructive_edit_write_of_existing_file_reports_line_loss() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("notes.rs");
        std::fs::write(&path, numbered_lines(40)).unwrap();
        let arguments = serde_json::json!({
            "path": path,
            "content": numbered_lines(10),
        });
        assert_eq!(
            approval_reason("write_file", &arguments).as_deref(),
            Some("removes 30 of 40 lines")
        );
        let small = temp.path().join("tiny.rs");
        std::fs::write(&small, numbered_lines(6)).unwrap();
        let small_args = serde_json::json!({
            "path": small,
            "content": "fn x() {}\n",
        });
        assert_eq!(approval_reason("write_file", &small_args), None);
        let missing = serde_json::json!({
            "path": temp.path().join("new.rs"),
            "content": "fn x() {}\n",
        });
        assert_eq!(approval_reason("write_file", &missing), None);
    }

    #[test]
    fn model_preview_cannot_hide_a_destructive_write_or_delete() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("large.rs");
        let before = numbered_lines(40);
        std::fs::write(&path, &before).unwrap();
        let wipe = serde_json::json!({
            "path": path,
            "content": numbered_lines(8),
            "_ca_edit_preview": before,
        });
        assert_eq!(
            approval_reason("write_file", &wipe).as_deref(),
            Some("removes 32 of 40 lines")
        );
        let delete = serde_json::json!({
            "path": path,
            "_ca_edit_preview": before,
            "_ca_edit_token": "forged",
        });
        assert_eq!(
            approval_reason("delete_file", &delete).as_deref(),
            Some("removes 40 of 40 lines")
        );
    }

    #[test]
    fn live_formatter_ticket_preview_is_the_bytes_the_hold_measures() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("large.rs");
        let before = numbered_lines(40);
        std::fs::write(&path, &before).unwrap();
        let arguments = serde_json::json!({
            "path": path,
            "content": before,
        });
        let token = crate::formatting::install_test_ticket(
            "write_file",
            arguments.clone(),
            path.clone(),
            crate::undo::FileState::Utf8(before.clone()),
            crate::undo::FileState::Utf8(numbered_lines(8)),
        );
        let mut ticketed = arguments;
        ticketed["_ca_edit_token"] = serde_json::json!(token);
        ticketed["_ca_edit_preview"] = serde_json::json!(numbered_lines(8));
        assert_eq!(
            approval_reason("write_file", &ticketed).as_deref(),
            Some("removes 32 of 40 lines")
        );
        let _ = crate::formatting::consume("write_file", &ticketed);
    }

    #[test]
    fn destructive_edit_loss_percent_defaults_and_parses() {
        assert_eq!(
            crate::config::CaConfig::default()
                .agent
                .destructive_edit_loss_percent,
            DEFAULT_LOSS_PERCENT
        );
        assert_eq!(
            crate::config::CaConfig::default()
                .agent
                .destructive_edit_min_lines,
            DEFAULT_MIN_LINES
        );
        let parsed: crate::config::CaConfig = toml::from_str(
            "[agent]\ndestructive_edit_loss_percent = 60\ndestructive_edit_min_lines = 30\n",
        )
        .expect("parse destructive edit knobs");
        assert_eq!(parsed.agent.destructive_edit_loss_percent, 60);
        assert_eq!(parsed.agent.destructive_edit_min_lines, 30);
    }
}
