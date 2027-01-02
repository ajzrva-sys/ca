//! Parse compiler and linter locations from transcript text.
//!
//! Locations are ordinary `path:line` spans. There is no index: a match is a
//! jump target only after the path stays inside the current workspace.

use crate::markdown::MarkdownLink;
use crate::workspace::WorkspaceContext;
use regex::Regex;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

const MAX_LOCATION_MATCHES: usize = 64;
const MAX_PATH_BYTES: usize = 512;
const MAX_LINE: usize = 10_000_000;

static PYTHON_FILE_LINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"File ["']([^"']+)["'], line (\d+)"#).expect("python traceback pattern")
});
static RUSTC_ARROW: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"-->\s+([^\s:]+):(\d+)(?::(\d+))?"#).expect("rustc arrow pattern")
});
static TSC_PAREN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"([^\s()]+)\((\d+),(\d+)\)"#).expect("tsc paren pattern"));
static PATH_LINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?P<path>(?:[A-Za-z]:)?/?(?:\./)?(?:[^\s:()"'<>]+/)*[^\s:()"'<>]+\.[A-Za-z0-9_+-]+):(?P<line>\d+)(?::(?P<col>\d+))?"#,
    )
    .expect("path:line pattern")
});
static ESLINT_STYLISH_PATH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"^(?P<path>(?:[A-Za-z]:)?/?(?:\./)?(?:[^\s:()"'<>]+/)*[^\s:()"'<>]+\.[A-Za-z0-9_+-]+)\s*$"#)
        .expect("eslint stylish path")
});
static ESLINT_STYLISH_POS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"^\s+(\d+):(\d+)\b"#).expect("eslint stylish position"));

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DiagnosticLocation {
    pub label: String,
    pub path: String,
    pub line: usize,
    pub column: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OpenedLocation {
    pub path: PathBuf,
    pub line: usize,
    pub column: Option<usize>,
}

pub(crate) fn parse_diagnostic_locations(text: &str) -> Vec<DiagnosticLocation> {
    let mut matches = Vec::new();
    collect_regex_matches(
        text,
        &PYTHON_FILE_LINE,
        |caps| {
            let path = caps.get(1)?.as_str();
            let line = parse_positive(caps.get(2)?.as_str())?;
            Some(RawMatch {
                start: caps.get(0)?.start(),
                end: caps.get(0)?.end(),
                label: caps.get(0)?.as_str().to_string(),
                path: path.to_string(),
                line,
                column: None,
            })
        },
        &mut matches,
    );
    collect_regex_matches(
        text,
        &RUSTC_ARROW,
        |caps| {
            let path = caps.get(1)?.as_str();
            let line = parse_positive(caps.get(2)?.as_str())?;
            let column = caps.get(3).and_then(|value| parse_positive(value.as_str()));
            let label = match column {
                Some(column) => format!("{path}:{line}:{column}"),
                None => format!("{path}:{line}"),
            };
            Some(RawMatch {
                start: caps.get(0)?.start(),
                end: caps.get(0)?.end(),
                label,
                path: path.to_string(),
                line,
                column,
            })
        },
        &mut matches,
    );
    collect_regex_matches(
        text,
        &TSC_PAREN,
        |caps| {
            let path = caps.get(1)?.as_str();
            let line = parse_positive(caps.get(2)?.as_str())?;
            let column = parse_positive(caps.get(3)?.as_str());
            Some(RawMatch {
                start: caps.get(0)?.start(),
                end: caps.get(0)?.end(),
                label: caps.get(0)?.as_str().to_string(),
                path: path.to_string(),
                line,
                column,
            })
        },
        &mut matches,
    );
    collect_regex_matches(
        text,
        &PATH_LINE,
        |caps| {
            let whole = caps.get(0)?;
            if preceded_by_url_scheme(text, whole.start()) {
                return None;
            }
            let path = caps.name("path")?.as_str();
            let line = parse_positive(caps.name("line")?.as_str())?;
            let column = caps
                .name("col")
                .and_then(|value| parse_positive(value.as_str()));
            Some(RawMatch {
                start: whole.start(),
                end: whole.end(),
                label: whole.as_str().to_string(),
                path: path.to_string(),
                line,
                column,
            })
        },
        &mut matches,
    );
    collect_eslint_stylish(text, &mut matches);

    matches.sort_by(|left, right| left.start.cmp(&right.start).then(right.end.cmp(&left.end)));
    let mut kept = Vec::new();
    let mut occupied_until = 0usize;
    for item in matches {
        if item.start < occupied_until {
            continue;
        }
        if !plausible_path(&item.path) {
            continue;
        }
        occupied_until = item.end;
        kept.push(DiagnosticLocation {
            label: item.label,
            path: item.path,
            line: item.line,
            column: item.column,
        });
        if kept.len() == MAX_LOCATION_MATCHES {
            break;
        }
    }
    kept
}

pub(crate) fn transcript_links(text: &str, workspace: &WorkspaceContext) -> Vec<MarkdownLink> {
    parse_diagnostic_locations(text)
        .into_iter()
        .filter_map(|location| {
            let resolved = resolve_workspace_path(&location.path, workspace)?;
            let destination = destination_for(&resolved, location.line, location.column)?;
            Some(MarkdownLink {
                label: location.label,
                destination,
            })
        })
        .collect()
}

pub(crate) fn opened_location_from_destination(
    destination: &str,
    workspace: &WorkspaceContext,
) -> Option<OpenedLocation> {
    let url = url::Url::parse(destination).ok()?;
    if url.scheme() != "file" {
        return None;
    }
    let fragment = url.fragment()?;
    let (line, column) = parse_location_fragment(fragment)?;
    let path = url.to_file_path().ok()?;
    let resolved = resolve_existing_or_parent(&path)?;
    workspace.root_relative(&resolved)?;
    refuse_unreadable(&resolved)?;
    Some(OpenedLocation {
        path: resolved,
        line,
        column,
    })
}

pub(crate) fn destination_for(path: &Path, line: usize, column: Option<usize>) -> Option<String> {
    let mut url = url::Url::from_file_path(path).ok()?;
    let fragment = match column {
        Some(column) => format!("L{line}C{column}"),
        None => format!("L{line}"),
    };
    url.set_fragment(Some(&fragment));
    Some(url.to_string())
}

pub(crate) fn parse_location_fragment(fragment: &str) -> Option<(usize, Option<usize>)> {
    let rest = fragment.strip_prefix('L')?;
    if let Some((line, column)) = rest.split_once('C') {
        Some((parse_positive(line)?, Some(parse_positive(column)?)))
    } else {
        Some((parse_positive(rest)?, None))
    }
}

struct RawMatch {
    start: usize,
    end: usize,
    label: String,
    path: String,
    line: usize,
    column: Option<usize>,
}

fn collect_regex_matches(
    text: &str,
    regex: &Regex,
    mut convert: impl FnMut(&regex::Captures<'_>) -> Option<RawMatch>,
    out: &mut Vec<RawMatch>,
) {
    for caps in regex.captures_iter(text) {
        if let Some(item) = convert(&caps) {
            out.push(item);
        }
    }
}

fn collect_eslint_stylish(text: &str, out: &mut Vec<RawMatch>) {
    let mut offset = 0usize;
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let mut index = 0usize;
    while index < lines.len() {
        let line = lines[index];
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if let Some(caps) = ESLINT_STYLISH_PATH.captures(trimmed) {
            let path = caps.name("path").map(|value| value.as_str()).unwrap_or("");
            if plausible_path(path) {
                let mut look = index + 1;
                while look < lines.len() && lines[look].trim().is_empty() {
                    look += 1;
                }
                if look < lines.len() {
                    if let Some(pos) = ESLINT_STYLISH_POS.captures(lines[look]) {
                        if let (Some(line_no), Some(column)) = (
                            pos.get(1).and_then(|value| parse_positive(value.as_str())),
                            pos.get(2).and_then(|value| parse_positive(value.as_str())),
                        ) {
                            let start = offset + (trimmed.len() - trimmed.trim_start().len());
                            out.push(RawMatch {
                                start,
                                end: start + path.len(),
                                label: path.to_string(),
                                path: path.to_string(),
                                line: line_no,
                                column: Some(column),
                            });
                        }
                    }
                }
            }
        }
        offset += line.len();
        index += 1;
    }
}

fn parse_positive(value: &str) -> Option<usize> {
    let parsed = value.parse::<usize>().ok()?;
    (1..=MAX_LINE).contains(&parsed).then_some(parsed)
}

fn plausible_path(path: &str) -> bool {
    if path.is_empty() || path.len() > MAX_PATH_BYTES {
        return false;
    }
    if path.contains("://") || path.chars().any(char::is_control) {
        return false;
    }
    if path.split(['/', '\\']).any(|part| part == "..") {
        return false;
    }
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    name.contains('.') && !name.chars().all(|ch| ch.is_ascii_digit() || ch == '.')
}

fn preceded_by_url_scheme(text: &str, start: usize) -> bool {
    text.get(..start)
        .is_some_and(|prefix| prefix.ends_with("://") || prefix.ends_with("://["))
}

fn resolve_workspace_path(raw: &str, workspace: &WorkspaceContext) -> Option<PathBuf> {
    if raw.starts_with('~') {
        return None;
    }
    let candidate = {
        let path = Path::new(raw);
        if path.is_absolute() {
            path.to_path_buf()
        } else {
            workspace.cwd().join(path)
        }
    };
    let resolved = resolve_existing_or_parent(&candidate)?;
    workspace.root_relative(&resolved)?;
    refuse_unreadable(&resolved)?;
    Some(resolved)
}

fn resolve_existing_or_parent(path: &Path) -> Option<PathBuf> {
    if path.exists() {
        return path.canonicalize().ok();
    }
    let parent = path.parent()?.canonicalize().ok()?;
    Some(parent.join(path.file_name()?))
}

fn refuse_unreadable(path: &Path) -> Option<()> {
    if crate::credential_paths::refusal(path).is_some() {
        return None;
    }
    if crate::device_paths::refusal(path).is_some() {
        return None;
    }
    Some(())
}

pub(crate) const FILE_VIEW_MAX_BYTES: u64 = 1024 * 1024;

pub(crate) fn read_location_view(path: &Path, line: usize) -> Result<(String, u16), String> {
    let metadata = std::fs::metadata(path).map_err(|error| error.to_string())?;
    if !metadata.is_file() {
        return Err("Location is not a file".into());
    }
    if metadata.len() > FILE_VIEW_MAX_BYTES {
        return Err("File is too large to preview".into());
    }
    let bytes = std::fs::read(path).map_err(|error| error.to_string())?;
    let text = String::from_utf8(bytes).map_err(|_| "File is not UTF-8".to_string())?;
    let total = text.lines().count().max(1);
    let target = line.min(total);
    let scroll = target.saturating_sub(1).min(u16::MAX as usize) as u16;
    Ok((text, scroll))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(text: &str) -> Vec<(String, usize, Option<usize>)> {
        parse_diagnostic_locations(text)
            .into_iter()
            .map(|location| (location.path, location.line, location.column))
            .collect()
    }

    #[test]
    fn diagnostic_location_parser_reads_compiler_formats() {
        assert_eq!(
            labels("src/main.rs:12:3"),
            vec![("src/main.rs".into(), 12, Some(3))]
        );
        assert_eq!(
            labels("src/main.rs:12"),
            vec![("src/main.rs".into(), 12, None)]
        );
        assert_eq!(
            labels("error[E0425]: cannot find value\n  --> src/lib.rs:4:9\n"),
            vec![("src/lib.rs".into(), 4, Some(9))]
        );
        assert_eq!(
            labels("src/app.ts(18,2): error TS2304: Cannot find name 'x'."),
            vec![("src/app.ts".into(), 18, Some(2))]
        );
        assert_eq!(
            labels("/tmp/proj/main.go:7:2: undefined: foo"),
            vec![("/tmp/proj/main.go".into(), 7, Some(2))]
        );
        assert_eq!(
            labels("app.js:3:1: error  Unexpected var  no-var"),
            vec![("app.js".into(), 3, Some(1))]
        );
        assert_eq!(
            labels("Traceback (most recent call last):\n  File \"pkg/mod.py\", line 21, in <module>\n    boom()\n"),
            vec![("pkg/mod.py".into(), 21, None)]
        );
        assert_eq!(
            labels("src/ui.tsx\n  9:4  error  Missing key  react/jsx-key\n"),
            vec![("src/ui.tsx".into(), 9, Some(4))]
        );
    }

    #[test]
    fn diagnostic_location_parser_rejects_urls_versions_and_parent_paths() {
        assert!(labels("see https://example.test:443/path").is_empty());
        assert!(labels("released 1.2.3:4 yesterday").is_empty());
        assert!(labels("clock 12:34:56").is_empty());
        assert!(labels("../secret.rs:1:1").is_empty());
        assert!(labels("error:12").is_empty());
    }

    #[test]
    fn diagnostic_location_fragment_round_trips() {
        assert_eq!(parse_location_fragment("L12C3"), Some((12, Some(3))));
        assert_eq!(parse_location_fragment("L12"), Some((12, None)));
        assert_eq!(parse_location_fragment("section"), None);
        assert_eq!(parse_location_fragment("L0"), None);
    }

    #[test]
    fn diagnostic_location_links_stay_inside_the_workspace() {
        let root = tempfile::tempdir().unwrap();
        let workspace = WorkspaceContext::from_roots(root.path(), &[]).unwrap();
        let inside = root.path().join("src");
        std::fs::create_dir(&inside).unwrap();
        std::fs::write(inside.join("main.rs"), "fn main() {}\n").unwrap();
        let links = transcript_links("error at src/main.rs:1:4", &workspace);
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].label, "src/main.rs:1:4");
        assert!(
            links[0].destination.contains("#L1C4"),
            "{}",
            links[0].destination
        );
        let opened =
            opened_location_from_destination(&links[0].destination, &workspace).expect("open");
        assert_eq!(opened.line, 1);
        assert_eq!(opened.column, Some(4));
        assert!(opened.path.ends_with("src/main.rs"));

        let outside = transcript_links("leak /etc/passwd:1:1", &workspace);
        assert!(outside.is_empty(), "{outside:?}");
    }

    #[test]
    fn diagnostic_location_view_scrolls_to_the_requested_line() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("notes.rs");
        std::fs::write(&path, "one\ntwo\nthree\nfour\n").unwrap();
        let (text, scroll) = read_location_view(&path, 3).unwrap();
        assert!(text.contains("three"));
        assert_eq!(scroll, 2);
    }
}
