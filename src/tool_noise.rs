use serde::{Deserialize, Serialize};

const MINIFIED_LINE_CHARS: usize = 400;
const BASE64_BLOB_CHARS: usize = 80;
const NOISE_DIRS: [&str; 6] = [
    "node_modules",
    "target",
    "dist",
    "vendor",
    ".venv",
    "__pycache__",
];

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct ContextConfig {
    pub tool_noise_reduction: bool,
}

impl ContextConfig {
    pub fn is_default(&self) -> bool {
        self.tool_noise_reduction
    }
}

impl Default for ContextConfig {
    fn default() -> Self {
        Self {
            tool_noise_reduction: true,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NoiseStats {
    pub omitted_lines: usize,
    pub omitted_bytes: usize,
    pub replacements: usize,
}

pub fn reduce_noise(tool_name: &str, text: &str) -> (String, NoiseStats) {
    let _ = tool_name;
    if text.is_empty() || withheld_or_secret_scan(text) {
        return (text.to_string(), NoiseStats::default());
    }
    if let Some(kind) = whole_lockfile_kind(text) {
        let lines = text.lines().count().max(1);
        let marker = format!("[noise omitted: {lines} lines of {kind}]");
        let stats = NoiseStats {
            omitted_lines: lines,
            omitted_bytes: text.len().saturating_sub(marker.len()),
            replacements: 1,
        };
        return (marker, stats);
    }

    let trailing_newline = text.ends_with('\n');
    let lines: Vec<&str> = text.lines().collect();
    let mut out = Vec::new();
    let mut stats = NoiseStats::default();
    let mut index = 0;
    while index < lines.len() {
        if let Some(dir) = noise_directory(lines[index]) {
            let start = index;
            index += 1;
            while index < lines.len() && noise_directory(lines[index]) == Some(dir) {
                index += 1;
            }
            let count = index - start;
            let omitted: usize = lines[start..index].iter().map(|line| line.len() + 1).sum();
            out.push(format!("[noise omitted: {count} lines under {dir}/]"));
            stats.omitted_lines += count;
            stats.omitted_bytes += omitted;
            stats.replacements += 1;
            continue;
        }
        if let Some(kind) = lockfile_line_kind(lines[index]) {
            let start = index;
            index += 1;
            while index < lines.len() && lockfile_line_kind(lines[index]) == Some(kind) {
                index += 1;
            }
            let count = index - start;
            if count >= 2 || kind == "go.sum" {
                let omitted: usize = lines[start..index].iter().map(|line| line.len() + 1).sum();
                out.push(format!("[noise omitted: {count} lines of {kind}]"));
                stats.omitted_lines += count;
                stats.omitted_bytes += omitted;
                stats.replacements += 1;
                continue;
            }
            index = start;
        }
        let reduced_line = reduce_line(lines[index], &mut stats);
        out.push(reduced_line);
        index += 1;
    }
    let mut reduced = out.join("\n");
    if trailing_newline {
        reduced.push('\n');
    }
    if stats.replacements == 0 {
        return (text.to_string(), NoiseStats::default());
    }
    (reduced, stats)
}

pub(crate) fn withheld_or_secret_scan(text: &str) -> bool {
    let trimmed = text.trim();
    trimmed
        == crate::provider_filter::withheld_message(&crate::agent::stream::ProviderError::Protocol(
            String::new(),
        ))
        || trimmed.contains("value withheld")
        || trimmed.contains("listing withheld")
        || trimmed.contains("[external content withheld]")
        || trimmed.contains("request withheld")
        || trimmed.contains("secret-shaped")
}

pub(crate) fn skill_protected(arguments: &str) -> bool {
    arguments.to_ascii_lowercase().contains("skill.md") || arguments.contains("skills/")
}

fn reduce_line(line: &str, stats: &mut NoiseStats) -> String {
    if is_minified_line(line) {
        stats.omitted_lines += 1;
        stats.omitted_bytes += line.len();
        stats.replacements += 1;
        return format!("[noise omitted: minified line of {} bytes]", line.len());
    }
    replace_base64_blobs(line, stats)
}

fn is_minified_line(line: &str) -> bool {
    if line.len() < MINIFIED_LINE_CHARS {
        return false;
    }
    let whitespace = line.chars().filter(|ch| ch.is_whitespace()).count();
    whitespace.saturating_mul(25) <= line.len()
}

fn replace_base64_blobs(line: &str, stats: &mut NoiseStats) -> String {
    let bytes = line.as_bytes();
    let mut out = String::new();
    let mut index = 0;
    let mut changed = false;
    while index < bytes.len() {
        if is_base64_byte(bytes[index]) {
            let start = index;
            while index < bytes.len() && is_base64_byte(bytes[index]) {
                index += 1;
            }
            let blob = &line[start..index];
            if blob.len() >= BASE64_BLOB_CHARS && looks_like_base64_blob(blob) {
                out.push_str(&format!(
                    "[noise omitted: base64 blob of {} bytes]",
                    blob.len()
                ));
                stats.omitted_bytes += blob.len();
                stats.replacements += 1;
                changed = true;
            } else {
                out.push_str(blob);
            }
            continue;
        }
        let ch = line[index..].chars().next().unwrap();
        out.push(ch);
        index += ch.len_utf8();
    }
    if changed {
        stats.omitted_lines += 1;
        out
    } else {
        line.to_string()
    }
}

fn is_base64_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/' | b'=' | b'-' | b'_')
}

fn looks_like_base64_blob(blob: &str) -> bool {
    let trimmed = blob.trim_end_matches('=');
    if trimmed.len() < BASE64_BLOB_CHARS {
        return false;
    }
    let has_digit = trimmed.bytes().any(|byte| byte.is_ascii_digit());
    let has_alpha = trimmed.bytes().any(|byte| byte.is_ascii_alphabetic());
    let has_base64_punct = blob.bytes().any(|byte| matches!(byte, b'+' | b'/' | b'='));
    has_digit && has_alpha && (has_base64_punct || trimmed.len() >= 120)
}

fn noise_directory(line: &str) -> Option<&'static str> {
    let normalized = line.replace('\\', "/");
    for token in normalized.split_whitespace() {
        let token = token.trim_matches(|ch: char| {
            matches!(
                ch,
                '"' | '\'' | '`' | ',' | ';' | ':' | '(' | ')' | '[' | ']' | '{' | '}'
            )
        });
        for dir in NOISE_DIRS {
            if token_under_dir(token, dir) {
                return Some(dir);
            }
        }
    }
    None
}

fn token_under_dir(token: &str, dir: &str) -> bool {
    token.starts_with(&format!("{dir}/"))
        || token.contains(&format!("/{dir}/"))
        || token.ends_with(&format!("/{dir}"))
        || token.starts_with(&format!("./{dir}/"))
}

fn whole_lockfile_kind(text: &str) -> Option<&'static str> {
    let trimmed = text.trim_start();
    if trimmed.starts_with("# This file is automatically @generated by Cargo.")
        || (trimmed.contains("[[package]]")
            && trimmed.contains("checksum = ")
            && !trimmed.contains("[dependencies]"))
    {
        return Some("Cargo.lock");
    }
    if trimmed.contains("\"lockfileVersion\"")
        && (trimmed.contains("\"packages\"") || trimmed.contains("\"dependencies\""))
    {
        return Some("package-lock.json");
    }
    if trimmed.starts_with("# yarn lockfile") || trimmed.contains("\n# yarn lockfile") {
        return Some("yarn.lock");
    }
    if trimmed.starts_with("lockfileVersion:")
        || trimmed.contains("\nlockfileVersion:")
        || trimmed.starts_with("pnpm-lock.yaml")
    {
        return Some("pnpm-lock.yaml");
    }
    let nonempty: Vec<&str> = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    if nonempty.len() >= 2 && nonempty.iter().all(|line| is_go_sum_line(line)) {
        return Some("go.sum");
    }
    None
}

fn lockfile_line_kind(line: &str) -> Option<&'static str> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    if is_go_sum_line(trimmed) {
        return Some("go.sum");
    }
    if trimmed == "[[package]]"
        || trimmed.starts_with("checksum = ")
        || trimmed.starts_with("# This file is automatically @generated by Cargo.")
        || trimmed == "# It is not intended for manual editing."
        || (trimmed.starts_with("version = ") && trimmed.contains('.'))
        || trimmed.starts_with("source = \"registry+")
        || trimmed.starts_with("source = \"git+")
    {
        return Some("Cargo.lock");
    }
    if trimmed.starts_with("# yarn lockfile")
        || (trimmed.starts_with('"') && trimmed.contains('@') && trimmed.ends_with(':'))
        || trimmed.starts_with("integrity ")
        || trimmed.starts_with("resolved ")
    {
        return Some("yarn.lock");
    }
    None
}

fn is_go_sum_line(line: &str) -> bool {
    let mut parts = line.split_whitespace();
    matches!(
        (parts.next(), parts.next(), parts.next(), parts.next()),
        (Some(module), Some(version), Some(hash), None)
            if !module.is_empty()
                && (version.starts_with('v') || version.contains("/go.mod"))
                && hash.starts_with("h1:")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_noise_omits_generated_path_runs() {
        let text = "src/main.rs\nnode_modules/foo/index.js\nnode_modules/bar/lib.js\nsrc/lib.rs\n";
        let (reduced, stats) = reduce_noise("search_files", text);
        assert!(reduced.contains("src/main.rs"));
        assert!(reduced.contains("src/lib.rs"));
        assert!(reduced.contains("[noise omitted: 2 lines under node_modules/]"));
        assert!(!reduced.contains("node_modules/foo"));
        assert_eq!(stats.omitted_lines, 2);
        for dir in ["target", "dist", "vendor", ".venv", "__pycache__"] {
            let sample = format!("keep.rs\n{dir}/pkg/file.txt\n{dir}/pkg/other.txt\n");
            let (reduced, _) = reduce_noise("glob", &sample);
            assert!(reduced.contains("keep.rs"), "{dir}");
            assert!(
                reduced.contains(&format!("[noise omitted: 2 lines under {dir}/]")),
                "{reduced}"
            );
        }
    }

    #[test]
    fn tool_noise_omits_lockfile_bodies() {
        let cargo = "# This file is automatically @generated by Cargo.\n# It is not intended for manual editing.\nversion = 3\n\n[[package]]\nname = \"demo\"\nversion = \"0.1.0\"\nchecksum = \"abc\"\n";
        let (reduced, stats) = reduce_noise("read_file", cargo);
        assert!(reduced.contains("[noise omitted:"));
        assert!(reduced.contains("Cargo.lock"));
        assert!(!reduced.contains("checksum"));
        assert!(stats.replacements >= 1);

        let package_lock =
            "{\n  \"name\": \"demo\",\n  \"lockfileVersion\": 3,\n  \"packages\": {}\n}\n";
        let (reduced, _) = reduce_noise("read_file", package_lock);
        assert!(reduced.contains("package-lock.json"));

        let yarn =
            "# yarn lockfile v1\n\nfoo@^1.0.0:\n  version \"1.0.0\"\n  integrity sha512-abc\n";
        let (reduced, _) = reduce_noise("mcp__fs__read", yarn);
        assert!(reduced.contains("yarn.lock"));

        let pnpm = "lockfileVersion: '9.0'\npackages:\n  foo@1.0.0:\n    resolution: {integrity: sha512-x}\n";
        let (reduced, _) = reduce_noise("read_file", pnpm);
        assert!(reduced.contains("pnpm-lock.yaml"));

        let gosum = "example.com/mod v1.2.3 h1:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa=\nexample.com/mod v1.2.3/go.mod h1:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb=\n";
        let (reduced, _) = reduce_noise("run_command", gosum);
        assert!(reduced.contains("go.sum"));
        assert!(!reduced.contains("h1:"));
    }

    #[test]
    fn tool_noise_omits_minified_lines_and_base64_blobs() {
        let minified = format!(
            "ok\n{}\nfn main() {{}}\n",
            "a".repeat(420) + &"b".repeat(20)
        );
        let (reduced, stats) = reduce_noise("read_file", &minified);
        assert!(reduced.contains("ok"));
        assert!(reduced.contains("fn main() {}"));
        assert!(reduced.contains("[noise omitted: minified line of "));
        assert!(stats.replacements >= 1);

        let blob =
            "QUJDREVGR0hJSktMTU5PUFFSU1RVVldYWVphYmNkZWZnaGlqa2xtbm9wcXJzdHV2d3h5ejAxMjM0NTY3ODk=";
        assert!(blob.len() >= 80);
        let text = format!("prefix {blob} suffix\n");
        let (reduced, _) = reduce_noise("mcp__blob__get", &text);
        assert!(reduced.contains("prefix "));
        assert!(reduced.contains(" suffix"));
        assert!(reduced.contains("[noise omitted: base64 blob of "));
        assert!(!reduced.contains(blob));
    }

    #[test]
    fn tool_noise_keeps_mixed_signal_lines() {
        let text = "error: src/main.rs failed\nnode_modules/pkg/index.js\nnode_modules/pkg/dep.js\nsee src/lib.rs for the fix\n";
        let (reduced, _) = reduce_noise("run_command", text);
        assert!(reduced.contains("error: src/main.rs failed"));
        assert!(reduced.contains("see src/lib.rs for the fix"));
        assert!(reduced.contains("[noise omitted: 2 lines under node_modules/]"));
        assert!(!reduced.contains("node_modules/pkg"));
    }

    #[test]
    fn tool_noise_is_deterministic_and_leaves_plain_text() {
        let text = "plain signal\nanother line\n";
        let first = reduce_noise("read_file", text);
        let second = reduce_noise("read_file", text);
        assert_eq!(first, second);
        assert_eq!(first.0, text);
        assert_eq!(first.1, NoiseStats::default());
        let noisy = "src/a.rs\nvendor/lib/a.go\nvendor/lib/b.go\n";
        assert_eq!(
            reduce_noise("list_dir", noisy),
            reduce_noise("list_dir", noisy)
        );
    }

    #[test]
    fn tool_noise_leaves_withheld_text_unchanged() {
        let withheld = crate::provider_filter::withheld_message(
            &crate::agent::stream::ProviderError::Protocol("scan".into()),
        );
        let (reduced, stats) = reduce_noise("mcp__secret__read", &withheld);
        assert_eq!(reduced, withheld);
        assert_eq!(stats, NoiseStats::default());
    }
}
