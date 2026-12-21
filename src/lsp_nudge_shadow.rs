//! Append-only shadow log of repeated symbol lookups while a language server is running.
//!
//! Lines store a digest of the identifier. They do not store the query, the
//! command, a path, or file contents. Recording never edits model messages,
//! tool results, approvals, or tool availability.

use crate::lsp::{LspManager, LspServerPhase};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

const DEFAULT_MAX_BYTES: u64 = 64 * 1024;
const MAX_SETTLED_FILE_NAME: usize = 80;
pub const THRESHOLD: u32 = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerView {
    pub id: String,
    pub language_id: String,
    pub extensions: Vec<String>,
    pub phase: LspServerPhase,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lookup {
    pub identifier: String,
    pub path: Option<String>,
    pub glob: Option<String>,
    pub language: Option<String>,
}

#[derive(Debug)]
pub struct Log {
    enabled: bool,
    directory: Option<PathBuf>,
    max_bytes: u64,
    turn_id: Option<u64>,
    session_key: String,
    counts: HashMap<String, u32>,
    recorded_turn: Option<u64>,
}

impl Default for Log {
    fn default() -> Self {
        Self {
            enabled: false,
            directory: None,
            max_bytes: DEFAULT_MAX_BYTES,
            turn_id: None,
            session_key: String::new(),
            counts: HashMap::new(),
            recorded_turn: None,
        }
    }
}

impl Log {
    #[cfg(test)]
    pub fn with_limit(max_bytes: u64) -> Self {
        Self {
            max_bytes: max_bytes.max(1),
            ..Self::default()
        }
    }

    pub fn arm(&mut self, enabled: bool, directory: PathBuf) {
        self.enabled = enabled;
        self.directory = Some(directory);
    }

    pub fn adopt_settings(&mut self, other: &Self) {
        self.enabled = other.enabled;
        self.directory = other.directory.clone();
        self.max_bytes = other.max_bytes;
    }

    pub fn observe_execution(
        &mut self,
        session_key: &str,
        turn_id: u64,
        tool_name: &str,
        tool_arguments: &str,
        result: &crate::agent::registry::ToolExecutionResult,
        servers: Option<&[ServerView]>,
    ) {
        if matches!(
            result,
            crate::agent::registry::ToolExecutionResult::Denied(_)
                | crate::agent::registry::ToolExecutionResult::Cancelled(_)
        ) {
            return;
        }
        let Some(lookup) = extract_lookup(tool_name, tool_arguments) else {
            return;
        };
        self.observe_lookup(session_key, turn_id, &lookup, servers);
    }

    pub fn observe_lookup(
        &mut self,
        session_key: &str,
        turn_id: u64,
        lookup: &Lookup,
        servers: Option<&[ServerView]>,
    ) {
        if !self.enabled {
            return;
        }
        self.begin_turn(session_key, turn_id);
        let digest = identifier_digest(&lookup.identifier);
        let count = {
            let entry = self.counts.entry(digest.clone()).or_insert(0);
            *entry = entry.saturating_add(1);
            *entry
        };
        if count < THRESHOLD || self.recorded_turn == Some(turn_id) {
            return;
        }
        let Some(servers) = servers else {
            return;
        };
        let Some(server) = running_server_for_lookup(lookup, servers) else {
            return;
        };
        if self
            .append(session_key, turn_id, &digest, count, server)
            .is_ok()
        {
            self.recorded_turn = Some(turn_id);
        }
    }

    fn begin_turn(&mut self, session_key: &str, turn_id: u64) {
        if self.turn_id == Some(turn_id) && self.session_key == session_key {
            return;
        }
        self.turn_id = Some(turn_id);
        self.session_key = session_key.to_string();
        self.counts.clear();
        if self.recorded_turn != Some(turn_id) {
            self.recorded_turn = None;
        }
    }

    fn append(
        &self,
        session_key: &str,
        turn_id: u64,
        identifier_digest: &str,
        count: u32,
        server: &ServerView,
    ) -> io::Result<()> {
        let Some(directory) = self.directory.as_deref() else {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "lsp nudge shadow directory is unset",
            ));
        };
        let Some(file_name) = shadow_file_name(session_key) else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "lsp nudge shadow session key is not a file name",
            ));
        };
        ensure_dir(directory)?;
        let path = directory.join(file_name);
        let line = serde_json::to_string(&ShadowLine {
            v: 1,
            record: "symbol_lookup",
            session_id: session_key,
            turn_id,
            identifier_digest,
            count,
            server_id: &server.id,
            phase: phase_name(&server.phase),
            at: &chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        })
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?;
        append_line(&path, &line, self.max_bytes)
    }
}

pub fn views_from_manager(manager: &LspManager) -> Vec<ServerView> {
    manager
        .language_status_snapshot()
        .into_iter()
        .map(|server| ServerView {
            id: server.id,
            language_id: server.language_id,
            extensions: server.extensions,
            phase: server.phase,
        })
        .collect()
}

pub fn classify_pattern(pattern: &str) -> Option<String> {
    let pattern = pattern.trim();
    if is_bare_identifier(pattern) {
        return Some(pattern.to_string());
    }
    let mut parts = pattern.split_whitespace();
    let keyword = parts.next()?;
    if !matches!(keyword, "fn" | "def" | "class" | "struct" | "impl") {
        return None;
    }
    let identifier = parts.next()?;
    if parts.next().is_some() || !is_bare_identifier(identifier) {
        return None;
    }
    Some(identifier.to_string())
}

pub fn extract_lookup(tool_name: &str, tool_arguments: &str) -> Option<Lookup> {
    let arguments: serde_json::Value = serde_json::from_str(tool_arguments).ok()?;
    match tool_name {
        "search_files" => {
            let pattern = arguments.get("pattern")?.as_str()?;
            let identifier = classify_pattern(pattern)?;
            Some(Lookup {
                identifier,
                path: arguments
                    .get("path")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string),
                glob: None,
                language: None,
            })
        }
        "run_command" => {
            let command = arguments.get("command")?.as_str()?;
            parse_shell_lookup(command)
        }
        _ => None,
    }
}

pub fn identifier_digest(identifier: &str) -> String {
    format!("{:x}", Sha256::digest(identifier.as_bytes()))
}

fn is_bare_identifier(value: &str) -> bool {
    let mut chars = value.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|character| character.is_ascii_alphanumeric() || character == '_')
}

fn running_server_for_lookup<'a>(
    lookup: &Lookup,
    servers: &'a [ServerView],
) -> Option<&'a ServerView> {
    matching_servers(lookup, servers)
        .into_iter()
        .find(|server| matches!(server.phase, LspServerPhase::Running))
}

fn matching_servers<'a>(lookup: &Lookup, servers: &'a [ServerView]) -> Vec<&'a ServerView> {
    if let Some(language) = lookup.language.as_deref() {
        return servers
            .iter()
            .filter(|server| server.language_id == language)
            .collect();
    }
    if let Some(extension) = lookup_extension(lookup) {
        return servers
            .iter()
            .filter(|server| server_accepts_extension(server, &extension))
            .collect();
    }
    if servers.len() == 1 {
        return servers.iter().collect();
    }
    Vec::new()
}

fn lookup_extension(lookup: &Lookup) -> Option<String> {
    lookup
        .path
        .as_deref()
        .and_then(path_extension)
        .or_else(|| lookup.glob.as_deref().and_then(glob_extension))
}

fn path_extension(path: &str) -> Option<String> {
    let name = Path::new(path).file_name()?.to_str()?;
    let extension = Path::new(name).extension()?.to_str()?;
    if extension.is_empty() {
        None
    } else {
        Some(extension.to_string())
    }
}

fn glob_extension(glob: &str) -> Option<String> {
    let trimmed = glob.trim().trim_start_matches('*').trim_start_matches('.');
    if trimmed.is_empty() || trimmed.contains(['*', '?', '[', '/']) {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn server_accepts_extension(server: &ServerView, extension: &str) -> bool {
    server.extensions.is_empty()
        || server
            .extensions
            .iter()
            .any(|candidate| candidate == extension)
}

fn parse_shell_lookup(command: &str) -> Option<Lookup> {
    for segment in split_shell_segments(command) {
        if let Some(lookup) = parse_search_segment(&segment) {
            return Some(lookup);
        }
    }
    None
}

fn split_shell_segments(command: &str) -> Vec<String> {
    let mut segments = Vec::new();
    let mut current = String::new();
    let mut chars = command.chars().peekable();
    let mut quote = None;
    while let Some(character) = chars.next() {
        if let Some(active) = quote {
            current.push(character);
            if character == active {
                quote = None;
            }
            continue;
        }
        match character {
            '\'' | '"' => {
                quote = Some(character);
                current.push(character);
            }
            '|' | ';' => {
                if !current.trim().is_empty() {
                    segments.push(current.trim().to_string());
                }
                current.clear();
                if character == '|' && chars.peek() == Some(&'|') {
                    chars.next();
                }
            }
            '&' if chars.peek() == Some(&'&') => {
                chars.next();
                if !current.trim().is_empty() {
                    segments.push(current.trim().to_string());
                }
                current.clear();
            }
            _ => current.push(character),
        }
    }
    if !current.trim().is_empty() {
        segments.push(current.trim().to_string());
    }
    segments
}

fn parse_search_segment(segment: &str) -> Option<Lookup> {
    let tokens = tokenize_shell(segment)?;
    let mut index = 0;
    while index < tokens.len() && tokens[index].contains('=') && !tokens[index].starts_with('-') {
        index += 1;
    }
    let command = tokens.get(index)?.as_str();
    let rest = if command == "git" {
        if tokens.get(index + 1).map(String::as_str) != Some("grep") {
            return None;
        }
        &tokens[index + 2..]
    } else if matches!(command, "rg" | "grep" | "egrep" | "fgrep") {
        &tokens[index + 1..]
    } else {
        return None;
    };
    parse_search_args(command == "rg", rest)
}

fn parse_search_args(rg: bool, tokens: &[String]) -> Option<Lookup> {
    let mut pattern = None;
    let mut path = None;
    let mut glob = None;
    let mut language = None;
    let mut index = 0;
    let mut positional = Vec::new();
    while index < tokens.len() {
        let token = tokens[index].as_str();
        if token == "--" {
            positional.extend(tokens[index + 1..].iter().cloned());
            break;
        }
        if let Some(value) = long_option_value(token, "--regexp") {
            pattern = Some(value.to_string());
            index += 1;
            continue;
        }
        if let Some(value) = long_option_value(token, "--glob") {
            glob = Some(value.to_string());
            index += 1;
            continue;
        }
        if let Some(value) = long_option_value(token, "--type") {
            language = Some(value.to_string());
            index += 1;
            continue;
        }
        if token.starts_with("--") {
            if long_option_takes_value(token) {
                index += 2;
            } else {
                index += 1;
            }
            continue;
        }
        if token.starts_with('-') && token.len() > 1 {
            let flags = &token[1..];
            if let Some(consumed) = short_option(
                flags,
                rg,
                tokens.get(index + 1),
                &mut pattern,
                &mut glob,
                &mut language,
            ) {
                index += consumed;
                continue;
            }
            index += 1;
            continue;
        }
        positional.push(tokens[index].clone());
        index += 1;
    }
    if pattern.is_none() {
        pattern = positional.first().cloned();
        if positional.len() > 1 {
            path = positional.last().cloned();
        }
    } else if !positional.is_empty() {
        path = positional.last().cloned();
    }
    let identifier = classify_pattern(pattern.as_deref()?)?;
    Some(Lookup {
        identifier,
        path,
        glob,
        language,
    })
}

fn long_option_value<'a>(token: &'a str, name: &str) -> Option<&'a str> {
    token
        .strip_prefix(name)
        .and_then(|rest| rest.strip_prefix('='))
}

fn long_option_takes_value(token: &str) -> bool {
    matches!(
        token,
        "--file"
            | "--max-count"
            | "--after-context"
            | "--before-context"
            | "--context"
            | "--max-depth"
            | "--type-not"
            | "--iglob"
            | "--replace"
            | "--encoding"
            | "--engine"
    )
}

fn short_option(
    flags: &str,
    rg: bool,
    next: Option<&String>,
    pattern: &mut Option<String>,
    glob: &mut Option<String>,
    language: &mut Option<String>,
) -> Option<usize> {
    let mut chars = flags.chars();
    let first = chars.next()?;
    let attached = chars.as_str();
    match first {
        'e' => {
            let value = if attached.is_empty() {
                next?.clone()
            } else {
                attached.to_string()
            };
            *pattern = Some(value);
            Some(if attached.is_empty() { 2 } else { 1 })
        }
        'g' if rg => {
            let value = if attached.is_empty() {
                next?.clone()
            } else {
                attached.to_string()
            };
            *glob = Some(value);
            Some(if attached.is_empty() { 2 } else { 1 })
        }
        't' if rg => {
            let value = if attached.is_empty() {
                next?.clone()
            } else {
                attached.to_string()
            };
            *language = Some(value);
            Some(if attached.is_empty() { 2 } else { 1 })
        }
        'f' | 'm' | 'A' | 'B' | 'C' | 'd' => Some(if attached.is_empty() { 2 } else { 1 }),
        _ => None,
    }
}

fn tokenize_shell(segment: &str) -> Option<Vec<String>> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut chars = segment.chars().peekable();
    let mut quote = None;
    let mut saw_token = false;
    while let Some(character) = chars.next() {
        if let Some(active) = quote {
            if character == active {
                quote = None;
            } else if character == '\\' && active == '"' {
                current.push(chars.next()?);
            } else {
                current.push(character);
            }
            saw_token = true;
            continue;
        }
        match character {
            '\'' | '"' => {
                quote = Some(character);
                saw_token = true;
            }
            '\\' => {
                current.push(chars.next()?);
                saw_token = true;
            }
            character if character.is_whitespace() => {
                if saw_token {
                    tokens.push(std::mem::take(&mut current));
                    saw_token = false;
                }
            }
            _ => {
                current.push(character);
                saw_token = true;
            }
        }
    }
    if quote.is_some() {
        return None;
    }
    if saw_token {
        tokens.push(current);
    }
    Some(tokens)
}

fn phase_name(phase: &LspServerPhase) -> &'static str {
    match phase {
        LspServerPhase::Lazy => "lazy",
        LspServerPhase::Busy => "busy",
        LspServerPhase::Running => "running",
        LspServerPhase::Failed(_) => "failed",
    }
}

fn shadow_file_name(session_key: &str) -> Option<String> {
    if session_key.is_empty()
        || session_key.len() > MAX_SETTLED_FILE_NAME
        || !session_key.chars().all(|character| {
            character.is_ascii_alphanumeric() || character == '-' || character == '_'
        })
    {
        return None;
    }
    Some(format!("{session_key}.jsonl"))
}

fn ensure_dir(directory: &Path) -> io::Result<()> {
    if let Ok(metadata) = fs::symlink_metadata(directory) {
        if metadata.file_type().is_symlink() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "lsp nudge shadow directory is a symlink",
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

fn append_line(path: &Path, line: &str, max_bytes: u64) -> io::Result<()> {
    if let Ok(metadata) = fs::symlink_metadata(path) {
        if metadata.file_type().is_symlink() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "lsp nudge shadow log is a symlink",
            ));
        }
    }
    let incoming = u64::try_from(line.len().saturating_add(1)).unwrap_or(u64::MAX);
    let current = fs::metadata(path)
        .map(|metadata| metadata.len())
        .unwrap_or(0);
    if current > 0 && current.saturating_add(incoming) > max_bytes {
        rotate(path)?;
    }
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = file.set_permissions(fs::Permissions::from_mode(0o600));
    }
    writeln!(file, "{line}")?;
    file.sync_all()?;
    Ok(())
}

fn rotate(path: &Path) -> io::Result<()> {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "lsp nudge shadow log has no file name",
        ));
    };
    let Some(parent) = path.parent() else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "lsp nudge shadow log has no directory",
        ));
    };
    let rotated = parent.join(format!("{name}.1"));
    if let Ok(metadata) = fs::symlink_metadata(&rotated) {
        if metadata.file_type().is_symlink() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "lsp nudge shadow rotation is a symlink",
            ));
        }
        fs::remove_file(&rotated)?;
    }
    fs::rename(path, rotated)
}

#[derive(Serialize)]
struct ShadowLine<'a> {
    v: u8,
    record: &'a str,
    session_id: &'a str,
    turn_id: u64,
    identifier_digest: &'a str,
    count: u32,
    server_id: &'a str,
    phase: &'a str,
    at: &'a str,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rust_running() -> ServerView {
        ServerView {
            id: "rust-analyzer".into(),
            language_id: "rust".into(),
            extensions: vec!["rs".into()],
            phase: LspServerPhase::Running,
        }
    }

    fn sample_lookup(identifier: &str, path: Option<&str>) -> Lookup {
        Lookup {
            identifier: identifier.into(),
            path: path.map(str::to_string),
            glob: None,
            language: None,
        }
    }

    fn armed(root: &Path) -> Log {
        let mut log = Log::default();
        log.arm(true, root.to_path_buf());
        log
    }

    #[test]
    fn lsp_nudge_shadow_classifies_identifiers_and_rejects_regex_or_plain_text() {
        assert_eq!(
            classify_pattern("parse_config").as_deref(),
            Some("parse_config")
        );
        assert_eq!(
            classify_pattern("fn parse_config").as_deref(),
            Some("parse_config")
        );
        assert_eq!(
            classify_pattern("def parse_config").as_deref(),
            Some("parse_config")
        );
        assert_eq!(classify_pattern("class Parser").as_deref(), Some("Parser"));
        assert_eq!(classify_pattern("struct Parser").as_deref(), Some("Parser"));
        assert_eq!(classify_pattern("impl Parser").as_deref(), Some("Parser"));
        assert_eq!(classify_pattern("parse.*config"), None);
        assert_eq!(classify_pattern("foo|bar"), None);
        assert_eq!(classify_pattern("hello world"), None);
        assert_eq!(classify_pattern("TODO: fix parser"), None);
        assert_eq!(classify_pattern("fn parse_config("), None);
        assert_eq!(
            extract_lookup(
                "search_files",
                r#"{"pattern":"parse_config","path":"src/lib.rs"}"#
            )
            .unwrap()
            .identifier,
            "parse_config"
        );
        assert!(extract_lookup("search_files", r#"{"pattern":"parse.*config"}"#).is_none());
        assert_eq!(
            extract_lookup(
                "run_command",
                r#"{"command":"rg -n parse_config src/lib.rs"}"#
            )
            .unwrap()
            .identifier,
            "parse_config"
        );
        assert_eq!(
            extract_lookup(
                "run_command",
                r#"{"command":"git grep -n \"fn parse_config\" -- src"}"#
            )
            .unwrap()
            .identifier,
            "parse_config"
        );
        assert!(extract_lookup("run_command", r#"{"command":"rg parse.*config"}"#).is_none());
        assert!(extract_lookup("run_command", r#"{"command":"echo parse_config"}"#).is_none());
    }

    #[test]
    fn lsp_nudge_shadow_flag_defaults_off_and_parses_on() {
        assert!(!crate::config::CaConfig::default().agent.lsp_nudge_shadow);
        let enabled: crate::config::CaConfig =
            toml::from_str("[agent]\nlsp_nudge_shadow = true\n").expect("parse enabled flag");
        assert!(enabled.agent.lsp_nudge_shadow);
    }

    #[test]
    fn lsp_nudge_shadow_writes_nothing_below_the_threshold() {
        let root = tempfile::tempdir().unwrap();
        let mut log = armed(root.path());
        let servers = [rust_running()];
        log.observe_lookup(
            "pending",
            4,
            &sample_lookup("parse_config", Some("src/lib.rs")),
            Some(&servers),
        );
        log.observe_lookup(
            "pending",
            4,
            &sample_lookup("parse_config", Some("src/lib.rs")),
            Some(&servers),
        );
        assert!(!root.path().join("pending.jsonl").exists());
    }

    #[test]
    fn lsp_nudge_shadow_records_once_at_the_threshold_without_raw_query() {
        let root = tempfile::tempdir().unwrap();
        let mut log = armed(root.path());
        let servers = [rust_running()];
        for _ in 0..3 {
            log.observe_lookup(
                "pending",
                7,
                &sample_lookup("SECRET_SYMBOL_CANARY", Some("src/lib.rs")),
                Some(&servers),
            );
        }
        let path = root.path().join("pending.jsonl");
        let text = fs::read_to_string(&path).unwrap();
        assert_eq!(text.lines().count(), 1);
        assert!(text.contains("\"record\":\"symbol_lookup\""));
        assert!(text.contains("\"session_id\":\"pending\""));
        assert!(text.contains("\"turn_id\":7"));
        assert!(text.contains("\"count\":3"));
        assert!(text.contains("\"server_id\":\"rust-analyzer\""));
        assert!(text.contains("\"phase\":\"running\""));
        assert!(text.contains(&identifier_digest("SECRET_SYMBOL_CANARY")));
        assert!(!text.contains("SECRET_SYMBOL_CANARY"));
        log.observe_lookup(
            "pending",
            7,
            &sample_lookup("SECRET_SYMBOL_CANARY", Some("src/lib.rs")),
            Some(&servers),
        );
        let again = fs::read_to_string(&path).unwrap();
        assert_eq!(again.lines().count(), 1);
    }

    #[test]
    fn lsp_nudge_shadow_skips_disabled_failed_and_unconfigured_language() {
        let root = tempfile::tempdir().unwrap();
        let lookup = sample_lookup("parse_config", Some("src/lib.rs"));
        let mut disabled = Log::default();
        disabled.arm(false, root.path().to_path_buf());
        for _ in 0..3 {
            disabled.observe_lookup("pending", 1, &lookup, Some(&[rust_running()]));
        }
        assert!(!root.path().join("pending.jsonl").exists());

        let mut missing = armed(root.path());
        for _ in 0..3 {
            missing.observe_lookup("pending", 2, &lookup, None);
        }
        assert!(!root.path().join("pending.jsonl").exists());

        let mut failed = armed(root.path());
        let failed_server = ServerView {
            phase: LspServerPhase::Failed("unavailable".into()),
            ..rust_running()
        };
        for _ in 0..3 {
            failed.observe_lookup("pending", 3, &lookup, Some(&[failed_server.clone()]));
        }
        assert!(!root.path().join("pending.jsonl").exists());

        let mut other_language = armed(root.path());
        let python = sample_lookup("parse_config", Some("app.py"));
        for _ in 0..3 {
            other_language.observe_lookup("pending", 4, &python, Some(&[rust_running()]));
        }
        assert!(!root.path().join("pending.jsonl").exists());
    }

    #[test]
    fn lsp_nudge_shadow_rotates_when_the_active_log_reaches_its_cap() {
        let root = tempfile::tempdir().unwrap();
        let mut log = Log::with_limit(420);
        log.arm(true, root.path().to_path_buf());
        let servers = [rust_running()];
        for turn in 0..12 {
            for _ in 0..3 {
                log.observe_lookup(
                    "pending",
                    turn,
                    &sample_lookup("parse_config", Some("src/lib.rs")),
                    Some(&servers),
                );
            }
        }
        let active = root.path().join("pending.jsonl");
        let rotated = root.path().join("pending.jsonl.1");
        let active_text = fs::read_to_string(&active).unwrap();
        let rotated_text = fs::read_to_string(&rotated).unwrap();
        assert!(fs::metadata(&active).unwrap().len() <= 420);
        assert!(fs::metadata(&rotated).unwrap().len() <= 420);
        assert!(!active_text.is_empty());
        assert!(!rotated_text.is_empty());
        assert!(!active_text.contains("parse_config"));
        assert!(!rotated_text.contains("parse_config"));
        assert!(active_text.lines().count() + rotated_text.lines().count() < 12);
    }
}
