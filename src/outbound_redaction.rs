//! Opt-in outbound secret redaction. Off unless `[privacy] outbound_redaction`
//! is true, `--outbound-redaction` is set, or `/privacy on` is used.
//!
//! Detection is best-effort. The vault stays in memory and is never written to
//! transcripts, traces, or disk. The session HMAC key is stored under the
//! private data directory, not in the workspace or the session transcript.

use aho_corasick::{AhoCorasick, MatchKind};
use hmac::{Hmac, Mac};
use regex::Regex;
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::Sha256;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{OnceLock, RwLock};

type HmacSha256 = Hmac<Sha256>;

const PLACEHOLDER_PREFIX: &str = "__CA_SECRET_";
const DEFAULT_MIN_LENGTH: usize = 8;
const HMAC_CHARS: usize = 8;
const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PrivacyConfig {
    #[serde(default)]
    pub outbound_redaction: bool,
    #[serde(default = "default_true")]
    pub secrets: bool,
    #[serde(default = "default_true")]
    pub env_files: bool,
    #[serde(default)]
    pub pii: bool,
    #[serde(default)]
    pub home_paths: bool,
    #[serde(default)]
    pub entropy: bool,
    #[serde(default = "default_min_length")]
    pub min_length: usize,
    #[serde(default)]
    pub literals: Vec<String>,
    #[serde(default)]
    pub regexes: Vec<String>,
    #[serde(default)]
    pub allowlist: Vec<String>,
    #[serde(default)]
    pub extra_values_file: Option<PathBuf>,
}

fn default_true() -> bool {
    true
}

fn default_min_length() -> usize {
    DEFAULT_MIN_LENGTH
}

impl Default for PrivacyConfig {
    fn default() -> Self {
        Self {
            outbound_redaction: false,
            secrets: true,
            env_files: true,
            pii: false,
            home_paths: false,
            entropy: false,
            min_length: DEFAULT_MIN_LENGTH,
            literals: Vec::new(),
            regexes: Vec::new(),
            allowlist: Vec::new(),
            extra_values_file: None,
        }
    }
}

impl PrivacyConfig {
    pub fn is_default(&self) -> bool {
        self == &Self::default()
    }
}

#[derive(Clone)]
struct Session {
    enabled: bool,
    config: PrivacyConfig,
    key: [u8; 32],
    vault: BTreeMap<String, String>,
    reverse: BTreeMap<String, String>,
    known: Vec<(String, String)>,
    last_counts: BTreeMap<String, usize>,
    workspace: Option<PathBuf>,
}

impl Session {
    fn fresh(config: PrivacyConfig) -> Self {
        let mut key = [0u8; 32];
        let _ = SystemRandom::new().fill(&mut key);
        Self {
            enabled: config.outbound_redaction,
            config,
            key,
            vault: BTreeMap::new(),
            reverse: BTreeMap::new(),
            known: Vec::new(),
            last_counts: BTreeMap::new(),
            workspace: None,
        }
    }
}

fn slot() -> &'static RwLock<Session> {
    static SLOT: OnceLock<RwLock<Session>> = OnceLock::new();
    SLOT.get_or_init(|| RwLock::new(Session::fresh(PrivacyConfig::default())))
}

fn read_session() -> std::sync::RwLockReadGuard<'static, Session> {
    slot().read().unwrap_or_else(|poison| poison.into_inner())
}

fn write_session() -> std::sync::RwLockWriteGuard<'static, Session> {
    slot().write().unwrap_or_else(|poison| poison.into_inner())
}

pub fn install(config: &crate::config::CaConfig) {
    let mut session = write_session();
    let enabled = config.privacy.outbound_redaction || session.enabled;
    let key = session.key;
    let vault = session.vault.clone();
    let reverse = session.reverse.clone();
    let workspace = session.workspace.clone();
    let last_counts = session.last_counts.clone();
    *session = Session {
        enabled,
        config: config.privacy.clone(),
        key,
        vault,
        reverse,
        known: Vec::new(),
        last_counts,
        workspace,
    };
    session.enabled = enabled;
    refresh_known_locked(&mut session, config);
    crate::keyword_filter::install(&config.provider_filter);
}

pub fn enable_from_cli() {
    write_session().enabled = true;
}

pub fn set_enabled(enabled: bool) {
    write_session().enabled = enabled;
}

pub fn set_workspace(path: impl AsRef<Path>) {
    let mut session = write_session();
    session.workspace = Some(path.as_ref().to_path_buf());
    if session.enabled && session.config.env_files {
        learn_env_files_locked(&mut session);
    }
}

pub fn enabled() -> bool {
    read_session().enabled
}

pub fn status_line() -> Option<String> {
    let session = read_session();
    let keyword = crate::keyword_filter::status_line();
    if !session.enabled {
        return keyword;
    }
    let mut line = String::from("redaction on");
    if let Some(keyword) = keyword {
        line.push_str(" · ");
        line.push_str(&keyword);
    }
    if !session.last_counts.is_empty() {
        let counts = session
            .last_counts
            .iter()
            .map(|(kind, count)| format!("{kind} {count}"))
            .collect::<Vec<_>>()
            .join(", ");
        line.push_str(" · ");
        line.push_str(&counts);
    }
    Some(line)
}

pub fn command_status(args: &str) -> String {
    match args.trim() {
        "" | "status" => {
            let keyword =
                crate::keyword_filter::status_line().unwrap_or_else(|| "keyword filter off".into());
            if enabled() {
                format!(
                    "{} · {keyword}",
                    status_line().unwrap_or_else(|| "redaction on".into())
                )
            } else {
                format!(
                    "Outbound redaction is off. {keyword}. Detection is best-effort and does not replace keeping secrets out of the workspace."
                )
            }
        }
        "on" => {
            set_enabled(true);
            "Outbound redaction is on for this process. Secrets are replaced with placeholders before a provider request. Detection is best-effort.".into()
        }
        "off" => {
            set_enabled(false);
            "Outbound redaction is off.".into()
        }
        _ => "Usage: /privacy [on|off|status]".into(),
    }
}

pub fn redact_prepared_request(
    request: &mut crate::request::PreparedModelRequest,
) -> Result<(), String> {
    if enabled() {
        let mut session = write_session();
        redact_prepared_request_locked(&mut session, request)?;
    }
    Ok(())
}

fn redact_prepared_request_locked(
    session: &mut Session,
    request: &mut crate::request::PreparedModelRequest,
) -> Result<(), String> {
    if session.config.env_files {
        learn_env_files_locked(session);
    }
    let mut counts = BTreeMap::new();
    for message in &mut request.messages {
        message.content = message
            .content
            .map_text_blocks(|text| redact_text_locked(session, text, &mut counts));
        if let Some(calls) = message.tool_calls.as_mut() {
            for call in calls {
                call.function.arguments =
                    redact_text_locked(session, &call.function.arguments, &mut counts);
            }
        }
        redact_response_items_locked(session, &mut message.response_items, &mut counts)?;
    }
    for tool in &mut request.tools {
        tool.function.description =
            redact_text_locked(session, &tool.function.description, &mut counts);
        redact_json_locked(session, &mut tool.function.parameters, &mut counts);
    }
    if let Some(history) = &request.imported_history {
        for chunk in history.text_chunks() {
            let redacted = redact_text_locked(session, chunk, &mut counts);
            if redacted != chunk {
                return Err(
                    "outbound redaction blocked the request: imported history contains a secret that cannot be rewritten"
                        .into(),
                );
            }
        }
    }
    session.last_counts = counts;
    Ok(())
}

pub fn scan_serialized_body(body: &[u8]) -> Result<(), String> {
    if enabled() {
        scan_serialized_body_locked(&read_session(), body)?;
    }
    Ok(())
}

fn scan_serialized_body_locked(session: &Session, body: &[u8]) -> Result<(), String> {
    let text = String::from_utf8_lossy(body);
    for original in session.vault.values() {
        if original.is_empty() {
            continue;
        }
        if contains_secret_form(&text, original) {
            return Err(
                "outbound redaction blocked the request: a vaulted secret remained in the serialized body"
                    .into(),
            );
        }
    }
    for (known, _) in &session.known {
        if usable_secret(session, known) && contains_secret_form(&text, known) {
            return Err(
                "outbound redaction blocked the request: a known secret remained in the serialized body"
                    .into(),
            );
        }
    }
    if session.config.secrets {
        for index in format_rule_set().matches(&text) {
            let (kind, regex) = &format_rules()[index];
            for found in regex.find_iter(&text) {
                let value = found.as_str();
                if *kind != "PEM" && !usable_secret(session, value) {
                    continue;
                }
                if value.contains(PLACEHOLDER_PREFIX) {
                    continue;
                }
                return Err(
                    "outbound redaction blocked the request: a secret-shaped value remained in the serialized body"
                        .into(),
                );
            }
        }
        let mut leftover = Vec::new();
        collect_assignment_matches(session, &text, &mut leftover);
        collect_encoded_matches(session, &text, &mut leftover);
        collect_split_matches(session, &text, &mut leftover);
        if leftover
            .iter()
            .any(|(_, _, _, value)| !value.contains(PLACEHOLDER_PREFIX))
        {
            return Err(
                "outbound redaction blocked the request: a secret assignment remained in the serialized body"
                    .into(),
            );
        }
    }
    Ok(())
}

pub fn restore_tool_arguments(name: &str, arguments: &Value) -> Result<Option<Value>, String> {
    if keeps_placeholder(name) || (!restores_content(name) && !restores_paths(name)) {
        return Ok(None);
    }
    let mut restored = if enabled() {
        match restore_tool_arguments_locked(&read_session(), name, arguments)? {
            Some(value) => value,
            None => arguments.clone(),
        }
    } else {
        arguments.clone()
    };
    restore_keyword_json(&mut restored, name)?;
    if &restored == arguments {
        Ok(None)
    } else {
        Ok(Some(restored))
    }
}

pub fn approval_preview(name: &str, arguments: &Value) -> Result<(Value, bool), String> {
    match restore_tool_arguments(name, arguments)? {
        Some(restored) => Ok((restored, true)),
        None => Ok((arguments.clone(), false)),
    }
}

pub fn approval_reason(name: &str, arguments: &Value, reason: &str) -> Result<String, String> {
    let (preview, restored) = approval_preview(name, arguments)?;
    if !restored {
        return Ok(reason.to_string());
    }
    Ok(format!(
        "{reason}. restored for local approval: {}",
        preview
    ))
}

pub fn display_text(text: &str) -> String {
    if !enabled() || !text.contains(PLACEHOLDER_PREFIX) {
        return text.to_string();
    }
    let session = read_session();
    let mut output = text.to_string();
    for (placeholder, original) in &session.vault {
        output = output.replace(placeholder, original);
    }
    output
}

pub fn persist_text(text: &str) -> String {
    if !enabled() {
        return text.to_string();
    }
    let mut output = {
        let mut session = write_session();
        let mut counts = BTreeMap::new();
        redact_text_locked(&mut session, text, &mut counts)
    };
    let session = read_session();
    for (placeholder, original) in &session.vault {
        if !original.is_empty() {
            output = output.replace(original, placeholder);
        }
    }
    output
}

pub fn session_key_hex() -> String {
    read_session()
        .key
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub fn bind_session_key(saved: Option<&str>) {
    let mut session = write_session();
    if let Some(saved) = saved.and_then(parse_key_hex) {
        if session.key != saved {
            session.key = saved;
            session.vault.clear();
            session.reverse.clear();
        }
    }
    if session.enabled {
        if session.config.env_files {
            learn_env_files_locked(&mut session);
        }
        learn_extra_values_locked(&mut session);
        re_vault_workspace_locked(&mut session);
    }
}

fn parse_key_hex(value: &str) -> Option<[u8; 32]> {
    if value.len() != 64 || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let mut key = [0u8; 32];
    for (index, chunk) in value.as_bytes().chunks(2).enumerate() {
        let text = std::str::from_utf8(chunk).ok()?;
        key[index] = u8::from_str_radix(text, 16).ok()?;
    }
    Some(key)
}

const SCAN_MAX_FILES: usize = 64;
const SCAN_MAX_FILE_BYTES: u64 = 64 * 1024;
const SCAN_MAX_TOTAL_BYTES: usize = 1_000_000;
const SCAN_MAX_MILLIS: u64 = 750;

fn re_vault_workspace_locked(session: &mut Session) {
    let Some(workspace) = session.workspace.clone() else {
        return;
    };
    let started = std::time::Instant::now();
    let mut seen = 0usize;
    let mut bytes = 0usize;
    let walker = ignore::WalkBuilder::new(&workspace)
        .hidden(false)
        .follow_links(false)
        .git_ignore(true)
        .git_exclude(true)
        .git_global(true)
        .ignore(true)
        .filter_entry(|entry| {
            let name = entry.file_name().to_string_lossy();
            !matches!(name.as_ref(), ".git" | "target" | "node_modules")
        })
        .build();
    for entry in walker.flatten() {
        if seen >= SCAN_MAX_FILES
            || bytes >= SCAN_MAX_TOTAL_BYTES
            || started.elapsed().as_millis() as u64 >= SCAN_MAX_MILLIS
        {
            break;
        }
        if !entry.file_type().is_some_and(|kind| kind.is_file()) {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.len() > SCAN_MAX_FILE_BYTES {
            continue;
        }
        let Ok(raw) = std::fs::read(path) else {
            continue;
        };
        if raw.contains(&0) {
            continue;
        }
        let Ok(text) = std::str::from_utf8(&raw) else {
            continue;
        };
        seen += 1;
        bytes += text.len();
        let mut counts = BTreeMap::new();
        let _ = redact_text_locked(session, text, &mut counts);
    }
}

pub fn persist_session_key(data_dir: &Path, session_id: &str) -> Result<PathBuf, String> {
    if !safe_session_id(session_id) {
        return Err("outbound redaction key path is invalid".into());
    }
    let dir = data_dir.join("outbound-redaction-keys");
    std::fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
    set_private_dir(&dir)?;
    let path = dir.join(session_id);
    let hex = session_key_hex();
    write_private_file(&path, hex.as_bytes())?;
    Ok(path)
}

pub fn bind_saved_session(data_dir: &Path, session_id: &str, legacy_key: Option<&str>) {
    let loaded = load_session_key(data_dir, session_id);
    let key = loaded.as_deref().or(legacy_key);
    bind_session_key(key);
    if loaded.is_none() && legacy_key.and_then(parse_key_hex).is_some() {
        let _ = persist_session_key(data_dir, session_id);
    }
}

fn load_session_key(data_dir: &Path, session_id: &str) -> Option<String> {
    if !safe_session_id(session_id) {
        return None;
    }
    let path = data_dir.join("outbound-redaction-keys").join(session_id);
    let text = std::fs::read_to_string(path).ok()?;
    let trimmed = text.trim();
    parse_key_hex(trimmed).map(|_| trimmed.to_string())
}

fn safe_session_id(session_id: &str) -> bool {
    !session_id.is_empty()
        && session_id.len() <= 64
        && session_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

fn write_private_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)
            .map_err(|error| error.to_string())?;
        file.write_all(bytes).map_err(|error| error.to_string())?;
        file.sync_all().map_err(|error| error.to_string())?;
    }
    #[cfg(not(unix))]
    {
        std::fs::write(path, bytes).map_err(|error| error.to_string())?;
    }
    set_private_file(path)
}

fn set_private_file(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
            .map_err(|error| error.to_string())?;
    }
    let _ = path;
    Ok(())
}

fn set_private_dir(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
            .map_err(|error| error.to_string())?;
    }
    let _ = path;
    Ok(())
}

fn restore_tool_arguments_locked(
    session: &Session,
    name: &str,
    arguments: &Value,
) -> Result<Option<Value>, String> {
    if !restores_content(name) && !restores_paths(name) {
        return Ok(None);
    }
    let mut restored = arguments.clone();
    if restores_content(name) {
        restore_json_locked(session, &mut restored)?;
        if contains_placeholder_shape(&restored.to_string()) {
            return Err(
                "outbound redaction blocked the write: a placeholder is unknown or was altered"
                    .into(),
            );
        }
    } else if restores_paths(name) {
        restore_path_fields_locked(session, name, &mut restored)?;
    }
    Ok(Some(restored))
}

pub fn restore_path_arguments(name: &str, arguments: &Value) -> Result<Option<Value>, String> {
    if !restores_paths(name) {
        return Ok(None);
    }
    if !enabled() && !crate::provider_filter::rewrites_outbound() {
        return Ok(None);
    }
    if !enabled() {
        let mut restored = arguments.clone();
        restore_keyword_paths(name, &mut restored);
        return if &restored == arguments {
            Ok(None)
        } else {
            Ok(Some(restored))
        };
    }
    let session = read_session();
    let mut restored = arguments.clone();
    restore_path_fields_locked(&session, name, &mut restored)?;
    restore_keyword_paths(name, &mut restored);
    Ok(Some(restored))
}

fn restore_keyword_json(value: &mut Value, name: &str) -> Result<(), String> {
    if !crate::provider_filter::rewrites_outbound() {
        return Ok(());
    }
    if restores_content(name) {
        restore_keyword_value(value);
    } else if restores_paths(name) {
        restore_keyword_paths(name, value);
    }
    Ok(())
}

fn restore_keyword_value(value: &mut Value) {
    match value {
        Value::String(text) => *text = crate::provider_filter::current().restore_text(text),
        Value::Array(items) => {
            for item in items {
                restore_keyword_value(item);
            }
        }
        Value::Object(map) => {
            for child in map.values_mut() {
                restore_keyword_value(child);
            }
        }
        _ => {}
    }
}

fn restore_keyword_paths(name: &str, arguments: &mut Value) {
    let fields: &[&str] = match name {
        "search_replace" => &["file_path", "path"],
        _ => &["path", "file_path", "target", "cwd"],
    };
    let Some(object) = arguments.as_object_mut() else {
        return;
    };
    for field in fields {
        if let Some(Value::String(text)) = object.get_mut(*field) {
            *text = crate::provider_filter::current().restore_text(text);
        }
    }
}

fn restores_content(name: &str) -> bool {
    matches!(
        name,
        "write_file"
            | "edit_file"
            | "search_replace"
            | "apply_patch"
            | "hashline_edit"
            | "delete_file"
    )
}

fn restores_paths(name: &str) -> bool {
    matches!(
        name,
        "read_file"
            | "read"
            | "write_file"
            | "edit_file"
            | "search_replace"
            | "apply_patch"
            | "hashline_edit"
            | "delete_file"
            | "list_dir"
            | "glob"
            | "search_files"
            | "grep"
            | "read_pdf"
            | "view_image"
            | "create_directory"
    )
}

fn refresh_known_locked(session: &mut Session, config: &crate::config::CaConfig) {
    session.known.clear();
    for provider in config.providers.values() {
        remember_known(session, "APIKEY", &provider.api_key);
    }
    for literal in session.config.literals.clone() {
        remember_known(session, "LITERAL", &literal);
    }
    learn_extra_values_locked(session);
    if session.config.env_files {
        learn_env_files_locked(session);
    }
}

fn learn_extra_values_locked(session: &mut Session) {
    let Some(path) = session.config.extra_values_file.clone() else {
        return;
    };
    let Ok(text) = std::fs::read_to_string(path) else {
        return;
    };
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        remember_known(session, "LITERAL", unquote(line));
    }
}

fn learn_env_files_locked(session: &mut Session) {
    let Some(workspace) = session.workspace.clone() else {
        return;
    };
    let Ok(entries) = std::fs::read_dir(&workspace) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !is_env_file_name(&name) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(entry.path()) else {
            continue;
        };
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let key = key.trim().trim_start_matches("export ").trim();
            if !secret_looking_name(key) {
                continue;
            }
            let value = unquote(value.trim());
            remember_known(session, "ENV", value);
        }
    }
}

fn is_env_file_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if lower == ".env.example" || lower == ".env.sample" || lower == ".env.template" {
        return false;
    }
    lower == ".env" || lower.starts_with(".env.")
}

fn remember_known(session: &mut Session, kind: &str, value: &str) {
    if !usable_secret(session, value) {
        return;
    }
    if session.known.iter().any(|(known, _)| known == value) {
        return;
    }
    session.known.push((value.to_string(), kind.to_string()));
    for encoded in encoded_forms(value) {
        if encoded != value && !session.known.iter().any(|(known, _)| known == &encoded) {
            session.known.push((encoded, kind.to_string()));
        }
    }
}

fn usable_assignment_secret(session: &Session, value: &str) -> bool {
    let trimmed = value.trim();
    if trimmed.len() < session.config.min_length.max(1) {
        return false;
    }
    if trimmed.starts_with("${") && trimmed.ends_with('}') {
        return false;
    }
    if is_lockfile_integrity(trimmed) {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    const BUILTIN: &[&str] = &[
        "default",
        "changeme",
        "example",
        "placeholder",
        "password",
        "secret",
        "token",
        "your_api_key",
        "your-api-key",
        "xxx",
        "xxxx",
        "todo",
        "none",
        "null",
        "undefined",
        "sample",
        "dummy",
        "redacted",
        "<token>",
        "********",
    ];
    if BUILTIN.iter().any(|item| lower == *item) {
        return false;
    }
    !session
        .config
        .allowlist
        .iter()
        .any(|item| item == trimmed || item.eq_ignore_ascii_case(trimmed))
}

fn usable_secret(session: &Session, value: &str) -> bool {
    let trimmed = value.trim();
    if trimmed.len() < session.config.min_length.max(1) {
        return false;
    }
    if trimmed.starts_with("${") && trimmed.ends_with('}') {
        return false;
    }
    !is_allowlisted(session, trimmed)
}

fn is_allowlisted(session: &Session, value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    const BUILTIN: &[&str] = &[
        "default",
        "changeme",
        "example",
        "placeholder",
        "password",
        "secret",
        "token",
        "your_api_key",
        "your-api-key",
        "xxx",
        "xxxx",
        "todo",
        "none",
        "null",
        "undefined",
        "sample",
        "dummy",
        "redacted",
        "<token>",
        "********",
    ];
    if BUILTIN.iter().any(|item| lower == *item) {
        return true;
    }
    if session
        .config
        .allowlist
        .iter()
        .any(|item| item == value || item.eq_ignore_ascii_case(value))
    {
        return true;
    }
    is_git_sha(value) || is_uuid(value) || is_lockfile_integrity(value)
}

fn is_git_sha(value: &str) -> bool {
    (value.len() == 40 || value.len() == 64) && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn is_uuid(value: &str) -> bool {
    uuid::Uuid::parse_str(value).is_ok()
}

fn is_lockfile_integrity(value: &str) -> bool {
    value.starts_with("sha512-") || value.starts_with("sha256-") || value.starts_with("sha1-")
}

fn is_obvious_placeholder(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    lower.contains("xxxx")
        || lower.contains("[redacted]")
        || lower.contains("put_your")
        || lower.contains("your_token")
}

fn unquote(value: &str) -> &str {
    let bytes = value.as_bytes();
    if bytes.len() >= 2
        && ((bytes[0] == b'"' && bytes[bytes.len() - 1] == b'"')
            || (bytes[0] == b'\'' && bytes[bytes.len() - 1] == b'\''))
    {
        &value[1..value.len() - 1]
    } else {
        value
    }
}

fn secret_looking_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [
        "key",
        "secret",
        "token",
        "password",
        "passwd",
        "auth",
        "credential",
        "private",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

fn encoded_forms(value: &str) -> Vec<String> {
    let mut forms = Vec::new();
    let json = serde_json::to_string(value).unwrap_or_default();
    if json.len() >= 2 {
        forms.push(json[1..json.len() - 1].to_string());
    }
    forms.push(urlencoding_encode(value));
    forms
}

fn urlencoding_encode(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn contains_secret_form(haystack: &str, original: &str) -> bool {
    if haystack.contains(original) {
        return true;
    }
    for form in encoded_forms(original) {
        if form != original && haystack.contains(&form) {
            return true;
        }
    }
    false
}

fn redact_response_items_locked(
    session: &mut Session,
    items: &mut [crate::agent::stream::ProviderResponseItem],
    counts: &mut BTreeMap<String, usize>,
) -> Result<(), String> {
    for item in items {
        match item {
            crate::agent::stream::ProviderResponseItem::ChatReasoning { content, .. } => {
                *content = redact_text_locked(session, content, counts);
            }
            crate::agent::stream::ProviderResponseItem::ResponsesOutput { item, .. } => {
                scan_or_redact_opaque_json(session, item, counts)?;
            }
            crate::agent::stream::ProviderResponseItem::NativeContent { content, .. } => {
                for part in content {
                    scan_or_redact_opaque_json(session, part, counts)?;
                }
            }
        }
    }
    Ok(())
}

fn scan_or_redact_opaque_json(
    session: &mut Session,
    value: &mut Value,
    counts: &mut BTreeMap<String, usize>,
) -> Result<(), String> {
    match value {
        Value::String(text) => {
            *text = redact_text_locked(session, text, counts);
        }
        Value::Array(items) => {
            for item in items {
                scan_or_redact_opaque_json(session, item, counts)?;
            }
        }
        Value::Object(map) => {
            let opaque =
                map.get("type").and_then(Value::as_str).is_some_and(|kind| {
                    matches!(kind, "thinking" | "redacted_thinking" | "reasoning")
                }) || map.contains_key("encrypted_content")
                    || map.contains_key("signature");
            if opaque {
                let blob = Value::Object(map.clone()).to_string();
                for original in session
                    .vault
                    .values()
                    .chain(session.known.iter().map(|(v, _)| v))
                {
                    if contains_secret_form(&blob, original) {
                        return Err(
                            "outbound redaction blocked the request: a secret sits in opaque provider state that cannot be rewritten"
                                .into(),
                        );
                    }
                }
                return Ok(());
            }
            for (key, child) in map.iter_mut() {
                if matches!(
                    key.as_str(),
                    "encrypted_content" | "signature" | "redacted_thinking"
                ) {
                    let blob = child.to_string();
                    for original in session.vault.values() {
                        if contains_secret_form(&blob, original) {
                            return Err(
                                "outbound redaction blocked the request: a secret sits in opaque provider state that cannot be rewritten"
                                    .into(),
                            );
                        }
                    }
                    continue;
                }
                scan_or_redact_opaque_json(session, child, counts)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn redact_json_locked(
    session: &mut Session,
    value: &mut Value,
    counts: &mut BTreeMap<String, usize>,
) {
    match value {
        Value::String(text) => {
            *text = redact_text_locked(session, text, counts);
        }
        Value::Array(items) => {
            for item in items {
                redact_json_locked(session, item, counts);
            }
        }
        Value::Object(map) => {
            for child in map.values_mut() {
                redact_json_locked(session, child, counts);
            }
        }
        _ => {}
    }
}

fn redact_text_locked(
    session: &mut Session,
    text: &str,
    counts: &mut BTreeMap<String, usize>,
) -> String {
    if text.is_empty() {
        return String::new();
    }
    let mut matches = Vec::new();
    collect_known_matches(session, text, &mut matches);
    if session.config.secrets {
        collect_format_matches(session, text, &mut matches);
        collect_assignment_matches(session, text, &mut matches);
        collect_repeated_assignment_values(text, &mut matches);
        collect_aws_pair_matches(session, text, &mut matches);
        collect_encoded_matches(session, text, &mut matches);
        collect_split_matches(session, text, &mut matches);
    }
    if session.config.pii {
        collect_pii_matches(session, text, &mut matches);
    }
    if session.config.home_paths {
        collect_home_matches(session, text, &mut matches);
    }
    if session.config.entropy {
        collect_entropy_matches(session, text, &mut matches);
    }
    collect_user_regex_matches(session, text, &mut matches);
    matches.sort_by(|left, right| left.0.cmp(&right.0).then(right.1.cmp(&left.1)));
    let mut chosen: Vec<(usize, usize, String, String)> = Vec::new();
    for candidate in matches {
        if chosen
            .iter()
            .any(|kept| candidate.0 < kept.1 && candidate.1 > kept.0)
        {
            continue;
        }
        chosen.push(candidate);
    }
    chosen.sort_by_key(|item| item.0);
    let mut output = String::new();
    let mut cursor = 0;
    for (start, end, kind, value) in chosen {
        if start < cursor
            || end > text.len()
            || !text.is_char_boundary(start)
            || !text.is_char_boundary(end)
        {
            continue;
        }
        output.push_str(&text[cursor..start]);
        let placeholder = placeholder_for(session, &kind, &value);
        *counts.entry(kind).or_insert(0) += 1;
        output.push_str(&placeholder);
        cursor = end;
    }
    output.push_str(&text[cursor..]);
    output
}

fn collect_known_matches(
    session: &Session,
    text: &str,
    matches: &mut Vec<(usize, usize, String, String)>,
) {
    if session.known.is_empty() {
        return;
    }
    let patterns: Vec<&str> = session
        .known
        .iter()
        .map(|(value, _)| value.as_str())
        .collect();
    let Ok(automaton) = AhoCorasick::builder()
        .match_kind(MatchKind::LeftmostLongest)
        .build(&patterns)
    else {
        return;
    };
    for found in automaton.find_iter(text) {
        let (value, kind) = &session.known[found.pattern().as_usize()];
        let original = session
            .known
            .iter()
            .find(|(candidate, _)| candidate == value)
            .map(|(candidate, _)| candidate.clone())
            .unwrap_or_else(|| value.clone());
        let vault_value = session
            .known
            .iter()
            .find(|(candidate, candidate_kind)| {
                candidate_kind == kind && text[found.start()..found.end()] == *candidate
            })
            .map(|(candidate, _)| candidate.clone())
            .unwrap_or(original);
        let stored = if session
            .known
            .iter()
            .any(|(candidate, _)| candidate == value)
        {
            decode_known_original(session, value)
        } else {
            vault_value
        };
        if is_allowlisted(session, &stored) {
            continue;
        }
        matches.push((found.start(), found.end(), kind.clone(), stored));
    }
}

fn decode_known_original(session: &Session, matched: &str) -> String {
    for (value, _) in &session.known {
        if value == matched {
            for (original, _) in &session.known {
                if original == matched {
                    return original.clone();
                }
                if encoded_forms(original).iter().any(|form| form == matched) {
                    return original.clone();
                }
            }
            return value.clone();
        }
    }
    matched.to_string()
}

fn format_rule_set() -> &'static regex::RegexSet {
    static SET: OnceLock<regex::RegexSet> = OnceLock::new();
    SET.get_or_init(|| {
        regex::RegexSet::new(format_rules().iter().map(|(_, regex)| regex.as_str()))
            .expect("format rule set")
    })
}

fn collect_format_matches(
    session: &Session,
    text: &str,
    matches: &mut Vec<(usize, usize, String, String)>,
) {
    for index in format_rule_set().matches(text) {
        let (kind, regex) = &format_rules()[index];
        for captures in regex.captures_iter(text) {
            let found = captures.get(1).or_else(|| captures.get(0)).unwrap();
            let value = found.as_str();
            if !usable_secret(session, value) && *kind != "PEM" {
                continue;
            }
            if *kind != "PEM" && value.len() < session.config.min_length {
                continue;
            }
            if is_obvious_placeholder(value) {
                continue;
            }
            matches.push((
                found.start(),
                found.end(),
                kind.to_string(),
                value.to_string(),
            ));
        }
    }
}

fn format_rules() -> &'static [(&'static str, Regex)] {
    static RULES: OnceLock<Vec<(&'static str, Regex)>> = OnceLock::new();
    RULES.get_or_init(|| {
        let raw: &[(&str, &str)] = &[
            (
                "PEM",
                r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY(?: BLOCK)?-----[\s\S]*?-----END [A-Z0-9 ]*PRIVATE KEY(?: BLOCK)?-----",
            ),
            (
                "JWT",
                r"\beyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}(?:\.[A-Za-z0-9_-]{8,})?\b",
            ),
            (
                "AUTH",
                r"(?i)\b(?:authorization:\s*)?(?:bearer|basic)\s+[A-Za-z0-9._\-+/=~]{8,}",
            ),
            ("URL", r#"[a-zA-Z][a-zA-Z0-9+.-]*://[^/\s:@]+:[^/\s:@]+@"#),
            (
                "AUTH",
                r"(?i)\bauthorization:\s*bearer\s+[A-Za-z0-9._\-+/=~]{8,}",
            ),
            ("APIKEY", r"\bsk-ant-[A-Za-z0-9_\-]{16,}\b"),
            ("APIKEY", r"\bsk-(?:proj-|svcacct-)?[A-Za-z0-9_\-]{20,}\b"),
            ("APIKEY", r"\bxai-[A-Za-z0-9]{16,}\b"),
            ("TOKEN", r"\b(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{20,}\b"),
            ("TOKEN", r"\bgithub_pat_[A-Za-z0-9_]{20,}\b"),
            ("TOKEN", r"\b(?:AKIA|ASIA|ABIA|ACCA|A3T[A-Z0-9])[0-9A-Z]{16}\b"),
            ("TOKEN", r"(\bAIza[0-9A-Za-z_\-]{35})(?:[^0-9A-Za-z_\-]|$)"),
            ("TOKEN", r"\bxox[baprso]-[A-Za-z0-9\-]{10,}\b"),
            ("TOKEN", r"\b(?:sk|rk)_(?:live|test|prod)_[A-Za-z0-9]{16,}\b"),
            ("TOKEN", r"\bnpm_[A-Za-z0-9]{20,}\b"),
            ("TOKEN", r"\bhf_[A-Za-z0-9]{20,}\b"),
            (
                "TOKEN",
                r"\b(?:glpat|gldt|glcbt|glft|glrt|glsoat|glimt|glptt|glagent|gloas|glffct)-[A-Za-z0-9_\-]{16,}\b",
            ),
            ("TOKEN", r"\bGR1348941[A-Za-z0-9_\-]{16,}\b"),
            ("TOKEN", r"\bops_eyJ[A-Za-z0-9_\-]{20,}"),
            ("TOKEN", r"\bAGE-SECRET-KEY-1[A-Z0-9]{20,}\b"),
            ("TOKEN", r"\bATATT[A-Za-z0-9_\-]{20,}"),
            ("TOKEN", r"\bpypi-AgE[A-Za-z0-9_\-]{20,}"),
            ("TOKEN", r"\b[0-9a-f]{32}-us[0-9]{1,2}\b"),
            ("TOKEN", r"\b[0-9]{8,10}:AA[A-Za-z0-9_-]{30,}\b"),
            (
                "TOKEN",
                r"\b[A-Za-z0-9_-]{23,28}\.[A-Za-z0-9_-]{6,7}\.[A-Za-z0-9_-]{27,}\b",
            ),
            ("TOKEN", r"\bntn_[0-9]{8,}[A-Za-z][A-Za-z0-9]{16,}\b"),
            ("TOKEN", r"\bpplx-[A-Za-z0-9]{20,}\b"),
            ("TOKEN", r"\bsntry[su]_[A-Za-z0-9_+\/=-]{20,}"),
            ("TOKEN", r"\b(?:sqp|sqa)_[A-Za-z0-9]{20,}\b"),
            ("TOKEN", r"\bsgp_(?:local_)?[A-Za-z0-9_]{20,}\b"),
            ("TOKEN", r"\bsq0csp-[A-Za-z0-9_\-]{20,}\b"),
            ("TOKEN", r"\bCLOJARS_[A-Za-z0-9]{20,}\b"),
            ("TOKEN", r"\bhv[sb]\.[A-Za-z0-9_\-]{20,}"),
            ("TOKEN", r"\bglc_[A-Za-z0-9+\/=_-]{20,}"),
            ("TOKEN", r"\bHRKU-[A-Za-z0-9_\-]{20,}"),
            ("TOKEN", r"\b(?:fo1_|fm1[a-z]?_|fm2_)[A-Za-z0-9+\/=_-]{20,}"),
            ("TOKEN", r"\bEAA[A-Za-z0-9]{20,}\b"),
            ("TOKEN", r"\bABSK[A-Za-z0-9+\/=]{16,}"),
            ("TOKEN", r"\bbedrock-api-key-[A-Za-z0-9+\/=_-]{16,}"),
            ("TOKEN", r"\bA3-[A-Z0-9]{4,}-[A-Z0-9-]{16,}\b"),
            ("TOKEN", r"\bs-s4t2(?:ud|af)-[a-f0-9]{40,}\b"),
            ("TOKEN", r"~?[A-Za-z0-9]{3,12}Q~[A-Za-z0-9._~-]{16,}"),
            ("TOKEN", r"\b[0-9]{10,}\|[A-Za-z0-9_-]{16,}\b"),
            (
                "AUTH",
                r#"(?i)(?:--user|-u)\s+['"]?[^'"\s:]+:['"]?([^'"\s]{8,})"#,
            ),
            ("AUTH", r"(?i)\bauthorization:\s*(?:api-)?token\s+[A-Za-z0-9._\-+/=~]{16,}"),
            ("TOKEN", r"\bSG\.[A-Za-z0-9_\-]{16,}\.[A-Za-z0-9_\-]{16,}\b"),
            ("TOKEN", r"\bxapp-[A-Za-z0-9\-]{10,}\b"),
            ("TOKEN", r"\bxoxe-[A-Za-z0-9\-]{10,}\b"),
            ("TOKEN", r"\bwhsec_[A-Za-z0-9]{16,}\b"),
            (
                "TOKEN",
                r"(?i)\b(?:aws_secret_access_key|secret_access_key)\s*[:=]\s*['\x22]?([A-Za-z0-9/+=]{40})",
            ),
            (
                "URL",
                r#"(?i)\b(?:postgres|postgresql|mysql|mariadb|mongodb|mongodb\+srv|redis|rediss|amqp|amqps)://[^/\s:@]+:[^/\s:@]+@"#,
            ),
        ];
        raw.iter()
            .filter_map(|(kind, pattern)| Regex::new(pattern).ok().map(|regex| (*kind, regex)))
            .collect()
    })
}

fn collect_encoded_matches(
    session: &Session,
    text: &str,
    matches: &mut Vec<(usize, usize, String, String)>,
) {
    if text.contains('\\') || text.contains('%') {
        if let Some((decoded, map)) = decode_escapes_with_map(text) {
            let mut decoded_matches = Vec::new();
            collect_format_matches(session, &decoded, &mut decoded_matches);
            collect_assignment_matches(session, &decoded, &mut decoded_matches);
            for (start, end, kind, _) in decoded_matches {
                if let Some((orig_start, orig_end)) = map_span(&map, start, end) {
                    if orig_end <= text.len()
                        && text.is_char_boundary(orig_start)
                        && text.is_char_boundary(orig_end)
                    {
                        matches.push((
                            orig_start,
                            orig_end,
                            kind,
                            text[orig_start..orig_end].to_string(),
                        ));
                    }
                }
            }
        }
    }
    collect_base64_matches(session, text, matches);
}

fn collect_base64_matches(
    session: &Session,
    text: &str,
    matches: &mut Vec<(usize, usize, String, String)>,
) {
    static RULE: OnceLock<Regex> = OnceLock::new();
    let regex =
        RULE.get_or_init(|| Regex::new(r"[A-Za-z0-9+/]{16,}={0,2}").expect("base64 detector"));
    for found in regex.find_iter(text) {
        let blob = found.as_str();
        if blob.len() > 8192 || blob.len() % 4 != 0 {
            continue;
        }
        if !blob.bytes().any(|byte| matches!(byte, b'+' | b'/' | b'='))
            && !(blob.bytes().any(|byte| byte.is_ascii_uppercase())
                && blob.bytes().any(|byte| byte.is_ascii_lowercase())
                && blob.bytes().any(|byte| byte.is_ascii_digit()))
        {
            continue;
        }
        let Ok(decoded) = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, blob)
        else {
            continue;
        };
        let Ok(decoded) = std::str::from_utf8(&decoded) else {
            continue;
        };
        if decoded.len() < session.config.min_length
            || !decoded
                .bytes()
                .all(|byte| byte.is_ascii_graphic() || byte == b' ')
        {
            continue;
        }
        let mut inner = Vec::new();
        collect_format_matches(session, decoded, &mut inner);
        collect_assignment_matches(session, decoded, &mut inner);
        let known = session
            .known
            .iter()
            .any(|(value, _)| decoded.contains(value));
        if inner.is_empty() && !known {
            continue;
        }
        matches.push((found.start(), found.end(), "TOKEN".into(), blob.to_string()));
    }
}

fn collect_split_matches(
    session: &Session,
    text: &str,
    matches: &mut Vec<(usize, usize, String, String)>,
) {
    if !text.contains('\n') || !text_may_hold_split_secret(text) {
        return;
    }
    let bytes = text.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] != b'\n' {
            index += 1;
            continue;
        }
        let left_end = index;
        let mut right_start = index + 1;
        if right_start < bytes.len() && bytes[right_start] == b'\r' {
            right_start += 1;
        }
        if left_end == 0 || right_start >= bytes.len() {
            index += 1;
            continue;
        }
        let left = text[..left_end].chars().next_back();
        let right = text[right_start..].chars().next();
        if !left.is_some_and(is_token_char) || !right.is_some_and(is_token_char) {
            index += 1;
            continue;
        }
        let window_start = text[..left_end]
            .char_indices()
            .rev()
            .take(96)
            .last()
            .map(|(at, _)| at)
            .unwrap_or(0);
        let window_end = text[right_start..]
            .char_indices()
            .nth(96)
            .map(|(at, _)| right_start + at)
            .unwrap_or(text.len());
        let left_piece = &text[window_start..left_end];
        if !incomplete_secret_prefix(left_piece) {
            index += 1;
            continue;
        }
        if format_rules()
            .iter()
            .any(|(_, regex)| regex.is_match(left_piece))
        {
            index += 1;
            continue;
        }
        let joined = format!(
            "{}{}",
            &text[window_start..left_end],
            &text[right_start..window_end]
        );
        let mut joined_matches = Vec::new();
        collect_format_matches(session, &joined, &mut joined_matches);
        for (start, end, kind, _) in joined_matches {
            let crosses = start < left_piece.len() && end > left_piece.len();
            if !crosses {
                continue;
            }
            let orig_start = window_start + start;
            let orig_end = if end <= left_piece.len() {
                window_start + end
            } else {
                right_start + (end - left_piece.len())
            };
            if orig_end <= text.len() {
                matches.push((
                    orig_start,
                    orig_end,
                    kind,
                    text[orig_start..orig_end].to_string(),
                ));
            }
        }
        index += 1;
    }
    collect_split_word_matches(session, text, matches);
}

fn collect_split_word_matches(
    session: &Session,
    text: &str,
    matches: &mut Vec<(usize, usize, String, String)>,
) {
    let mut offset = 0usize;
    let lines: Vec<(usize, &str)> = text
        .split_inclusive('\n')
        .map(|line| {
            let start = offset;
            offset += line.len();
            (start, line)
        })
        .collect();
    for pair in lines.windows(2) {
        let (left_start, left_line) = pair[0];
        let (right_start, right_line) = pair[1];
        let left_trim = left_line.trim_end_matches(['\n', '\r']);
        let left_token = left_trim
            .rsplit(|ch: char| !is_token_char(ch))
            .next()
            .unwrap_or("");
        if left_token.len() < 3 || !incomplete_secret_prefix(left_token) {
            continue;
        }
        if format_rules()
            .iter()
            .any(|(_, regex)| regex.is_match(left_token))
        {
            continue;
        }
        let right_trim = right_line.trim();
        let mut parts = right_trim.split_whitespace();
        let Some(word) = parts.next() else {
            continue;
        };
        let Some(right_token) = parts.next() else {
            continue;
        };
        if parts.next().is_some()
            || !word.chars().all(|ch| ch.is_ascii_alphabetic())
            || right_token.len() < 12
            || !right_token.chars().all(is_token_char)
        {
            continue;
        }
        let joined = format!("{left_token}{right_token}");
        let mut joined_matches = Vec::new();
        collect_format_matches(session, &joined, &mut joined_matches);
        let crosses = joined_matches
            .iter()
            .any(|(start, end, _, _)| *start < left_token.len() && *end > left_token.len());
        if !crosses {
            continue;
        }
        let Some(left_at) = left_line.rfind(left_token) else {
            continue;
        };
        let Some(right_at) = right_line.find(right_token) else {
            continue;
        };
        let orig_start = left_start + left_at;
        let orig_end = right_start + right_at + right_token.len();
        if orig_end <= text.len() {
            matches.push((
                orig_start,
                orig_end,
                "SPLIT".into(),
                text[orig_start..orig_end].to_string(),
            ));
        }
    }
}

fn decode_escapes_with_map(text: &str) -> Option<(String, Vec<(usize, usize)>)> {
    let bytes = text.as_bytes();
    let mut decoded = String::new();
    let mut map = Vec::new();
    let mut index = 0;
    let mut changed = false;
    while index < bytes.len() {
        if bytes[index] == b'\\' && index + 1 < bytes.len() {
            if bytes[index + 1] == b'u' && index + 6 <= bytes.len() {
                if let Ok(hex) = std::str::from_utf8(&bytes[index + 2..index + 6]) {
                    if let Ok(code) = u32::from_str_radix(hex, 16) {
                        if let Some(ch) = char::from_u32(code) {
                            let start = decoded.len();
                            decoded.push(ch);
                            for _ in start..decoded.len() {
                                map.push((index, index + 6));
                            }
                            index += 6;
                            changed = true;
                            continue;
                        }
                    }
                }
            }
            if matches!(bytes[index + 1], b'/' | b'\\' | b'"') {
                let start = decoded.len();
                decoded.push(bytes[index + 1] as char);
                for _ in start..decoded.len() {
                    map.push((index, index + 2));
                }
                index += 2;
                changed = true;
                continue;
            }
        }
        if bytes[index] == b'%' && index + 3 <= bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[index + 1..index + 3]) {
                if let Ok(value) = u8::from_str_radix(hex, 16) {
                    if value.is_ascii_graphic() || value == b' ' {
                        let start = decoded.len();
                        decoded.push(value as char);
                        for _ in start..decoded.len() {
                            map.push((index, index + 3));
                        }
                        index += 3;
                        changed = true;
                        continue;
                    }
                }
            }
        }
        let ch = text[index..].chars().next()?;
        let width = ch.len_utf8();
        let start = decoded.len();
        decoded.push(ch);
        for _ in start..decoded.len() {
            map.push((index, index + width));
        }
        index += width;
    }
    changed.then_some((decoded, map))
}

fn secret_prefixes() -> &'static [&'static str] {
    &[
        "sk-",
        "sk-ant-",
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "ghr_",
        "github_pat_",
        "glpat-",
        "gldt-",
        "glcbt-",
        "glsoat-",
        "AKIA",
        "ASIA",
        "ABIA",
        "ACCA",
        "AIza",
        "xox",
        "sk_live",
        "sk_test",
        "rk_live",
        "rk_test",
        "npm_",
        "hf_",
        "xapp-",
        "whsec_",
        "eyJ",
    ]
}

fn text_may_hold_split_secret(text: &str) -> bool {
    if secret_prefixes().iter().any(|prefix| text.contains(prefix)) {
        return true;
    }
    text.lines().any(|line| {
        let token = line
            .rsplit(|ch: char| !is_token_char(ch))
            .next()
            .unwrap_or("");
        token.len() >= 3
            && secret_prefixes()
                .iter()
                .any(|prefix| prefix.starts_with(token))
    })
}

fn incomplete_secret_prefix(left: &str) -> bool {
    let token = left
        .rsplit(|ch: char| !is_token_char(ch))
        .next()
        .unwrap_or("");
    secret_prefixes()
        .iter()
        .any(|prefix| token.starts_with(prefix) || prefix.starts_with(token) && token.len() >= 3)
}

fn is_token_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '/' | '+' | '=' | '.')
}

fn map_span(map: &[(usize, usize)], start: usize, end: usize) -> Option<(usize, usize)> {
    if start >= end || end > map.len() {
        return None;
    }
    Some((map[start].0, map[end - 1].1))
}

fn collect_aws_pair_matches(
    session: &Session,
    text: &str,
    matches: &mut Vec<(usize, usize, String, String)>,
) {
    static KEY: OnceLock<Regex> = OnceLock::new();
    static SECRET: OnceLock<Regex> = OnceLock::new();
    let key = KEY.get_or_init(|| {
        Regex::new(r"\b(?:AKIA|ASIA|ABIA|ACCA|A3T[A-Z0-9])[0-9A-Z]{16}\b").expect("aws key")
    });
    let secret = SECRET.get_or_init(|| Regex::new(r"\b[A-Za-z0-9/+=]{40}\b").expect("aws secret"));
    if !key.is_match(text) {
        return;
    }
    for found in secret.find_iter(text) {
        let value = found.as_str();
        if !usable_secret(session, value) || !enough_character_mix(value) {
            continue;
        }
        matches.push((
            found.start(),
            found.end(),
            "TOKEN".into(),
            value.to_string(),
        ));
    }
}

fn collect_assignment_matches(
    session: &Session,
    text: &str,
    matches: &mut Vec<(usize, usize, String, String)>,
) {
    static RULE: OnceLock<Regex> = OnceLock::new();
    let regex = RULE.get_or_init(|| {
        Regex::new(
            r#"(?i)(?:^|[^A-Za-z0-9_])["']?([A-Za-z0-9_]*(?:api[_-]?key|access[_-]?key|account[_-]?key|secret|token|password|passwd|auth|credential|private[_-]?key)[A-Za-z0-9_]*)["']?\s*[:=?]+>?\s*['"]?([^\s'"]{8,})"#,
        )
        .expect("assignment detector")
    });
    for captures in regex.captures_iter(text) {
        let Some(value) = captures.get(2) else {
            continue;
        };
        let name = captures.get(1).map(|item| item.as_str()).unwrap_or("");
        if !usable_assignment_secret(session, value.as_str())
            || !enough_assignment_mix(name, value.as_str())
            || value.as_str().contains('(')
            || value.as_str().starts_with('$')
            || value.as_str().starts_with('!')
        {
            continue;
        }
        matches.push((
            value.start(),
            value.end(),
            "ASSIGN".into(),
            value.as_str().to_string(),
        ));
    }
    collect_xml_secret_matches(session, text, matches);
    collect_next_line_secret_matches(session, text, matches);
    collect_same_line_extra_secrets(session, text, matches);
    collect_bare_key_matches(session, text, matches);
}

fn collect_bare_key_matches(
    session: &Session,
    text: &str,
    matches: &mut Vec<(usize, usize, String, String)>,
) {
    static RULE: OnceLock<Regex> = OnceLock::new();
    let regex = RULE.get_or_init(|| {
        Regex::new(r#"(?i)(?:^|[^A-Za-z0-9_])key\s*=\s*["']([A-Za-z0-9_\-]{24,})["']"#)
            .expect("bare key detector")
    });
    for captures in regex.captures_iter(text) {
        let Some(value) = captures.get(1) else {
            continue;
        };
        if !usable_assignment_secret(session, value.as_str())
            || !enough_character_mix(value.as_str())
        {
            continue;
        }
        matches.push((
            value.start(),
            value.end(),
            "ASSIGN".into(),
            value.as_str().to_string(),
        ));
    }
}

fn collect_same_line_extra_secrets(
    session: &Session,
    text: &str,
    matches: &mut Vec<(usize, usize, String, String)>,
) {
    static RULE: OnceLock<Regex> = OnceLock::new();
    let regex = RULE.get_or_init(|| {
        Regex::new(
            r#"(?i)(?:^|[^A-Za-z0-9_])[A-Za-z0-9_]*(?:secret|token|password|passwd|credential|api[_-]?key)[A-Za-z0-9_]*\s*[:=]+\s*['"][^'"]{8,}['"]\s*,\s*['"]([^'"]{8,})['"]"#,
        )
        .expect("extra secret detector")
    });
    for captures in regex.captures_iter(text) {
        let Some(value) = captures.get(1) else {
            continue;
        };
        if !usable_assignment_secret(session, value.as_str())
            || !enough_character_mix(value.as_str())
        {
            continue;
        }
        matches.push((
            value.start(),
            value.end(),
            "ASSIGN".into(),
            value.as_str().to_string(),
        ));
    }
}

fn enough_assignment_mix(name: &str, value: &str) -> bool {
    if enough_character_mix(value) {
        return true;
    }
    let lower = name.to_ascii_lowercase();
    (lower.contains("password") || lower.contains("passwd")) && value.len() >= 12
}

fn collect_repeated_assignment_values(
    text: &str,
    matches: &mut Vec<(usize, usize, String, String)>,
) {
    let values: Vec<String> = matches
        .iter()
        .filter(|item| item.2 == "ASSIGN" && item.3.len() >= 12)
        .map(|item| item.3.clone())
        .collect();
    for value in values {
        let mut from = 0;
        while let Some(at) = text[from..].find(&value) {
            let start = from + at;
            let end = start + value.len();
            matches.push((start, end, "ASSIGN".into(), value.clone()));
            from = end;
        }
    }
}

fn collect_xml_secret_matches(
    session: &Session,
    text: &str,
    matches: &mut Vec<(usize, usize, String, String)>,
) {
    static RULE: OnceLock<Regex> = OnceLock::new();
    let regex = RULE.get_or_init(|| {
        Regex::new(
            r#"(?i)\b(?:key|name)\s*=\s*["'][^"']*(?:password|passwd|secret|token|api[_-]?key)[^"']*["']\s+value\s*=\s*["']([^"']{8,})["']"#,
        )
        .expect("xml secret detector")
    });
    for captures in regex.captures_iter(text) {
        let Some(value) = captures.get(1) else {
            continue;
        };
        if !usable_assignment_secret(session, value.as_str())
            || !enough_character_mix(value.as_str())
        {
            continue;
        }
        matches.push((
            value.start(),
            value.end(),
            "ASSIGN".into(),
            value.as_str().to_string(),
        ));
    }
}

fn next_line_secret_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    ["secret", "password", "passwd", "token", "private"]
        .iter()
        .any(|needle| lower.contains(needle))
}

fn collect_next_line_secret_matches(
    session: &Session,
    text: &str,
    matches: &mut Vec<(usize, usize, String, String)>,
) {
    let mut offset = 0usize;
    let lines: Vec<(usize, &str)> = text
        .split_inclusive('\n')
        .map(|line| {
            let start = offset;
            offset += line.len();
            (start, line)
        })
        .collect();
    for (index, (_, line)) in lines.iter().enumerate() {
        let trimmed = line.trim();
        let named = trimmed.ends_with(':') || trimmed.ends_with('=');
        let header = trimmed.trim_end_matches([':', '=']).trim();
        if !named || !next_line_secret_name(header) {
            continue;
        }
        for (next_start, next) in lines.iter().skip(index + 1) {
            let raw = next.trim();
            if raw.is_empty() {
                continue;
            }
            let candidate = if let Some((_, value)) = raw.split_once(':') {
                value.trim()
            } else if let Some((_, value)) = raw.split_once('=') {
                value.trim()
            } else {
                raw
            };
            let value = candidate.trim_matches(['"', '\'', ',']);
            if value.is_empty() || value.contains(' ') {
                break;
            }
            if usable_assignment_secret(session, value) && enough_character_mix(value) {
                if let Some(at) = next.find(value) {
                    let start = next_start + at;
                    matches.push((
                        start,
                        start + value.len(),
                        "ASSIGN".into(),
                        value.to_string(),
                    ));
                }
            }
            if !next.starts_with(' ') && !next.starts_with('\t') && !raw.is_empty() {
                break;
            }
        }
    }
}

fn enough_character_mix(value: &str) -> bool {
    let mut classes = 0;
    if value.bytes().any(|b| b.is_ascii_lowercase()) {
        classes += 1;
    }
    if value.bytes().any(|b| b.is_ascii_uppercase()) {
        classes += 1;
    }
    if value.bytes().any(|b| b.is_ascii_digit()) {
        classes += 1;
    }
    if value.bytes().any(|b| !b.is_ascii_alphanumeric()) {
        classes += 1;
    }
    classes >= 2 || value.len() >= 16
}

fn collect_pii_matches(
    session: &Session,
    text: &str,
    matches: &mut Vec<(usize, usize, String, String)>,
) {
    static EMAIL: OnceLock<Regex> = OnceLock::new();
    static PHONE: OnceLock<Regex> = OnceLock::new();
    let email = EMAIL.get_or_init(|| {
        Regex::new(r"\b[A-Za-z0-9._%+\-]+@[A-Za-z0-9.\-]+\.[A-Za-z]{2,}\b").expect("email detector")
    });
    let phone = PHONE.get_or_init(|| {
        Regex::new(r"\b(?:\+?1[\s.\-]?)?(?:\(?\d{3}\)?[\s.\-]?)\d{3}[\s.\-]?\d{4}\b")
            .expect("phone detector")
    });
    for found in email.find_iter(text) {
        if usable_secret(session, found.as_str())
            || found.as_str().len() >= session.config.min_length
        {
            matches.push((
                found.start(),
                found.end(),
                "EMAIL".into(),
                found.as_str().to_string(),
            ));
        }
    }
    for found in phone.find_iter(text) {
        matches.push((
            found.start(),
            found.end(),
            "PHONE".into(),
            found.as_str().to_string(),
        ));
    }
}

fn collect_home_matches(
    session: &Session,
    text: &str,
    matches: &mut Vec<(usize, usize, String, String)>,
) {
    let home = std::env::var("HOME").unwrap_or_default();
    if home.len() >= 2 {
        let mut start = 0;
        while let Some(offset) = text[start..].find(&home) {
            let at = start + offset;
            matches.push((at, at + home.len(), "PATH".into(), home.clone()));
            start = at + home.len();
        }
    }
    let _ = session;
}

fn collect_entropy_matches(
    session: &Session,
    text: &str,
    matches: &mut Vec<(usize, usize, String, String)>,
) {
    static RULE: OnceLock<Regex> = OnceLock::new();
    let regex = RULE.get_or_init(|| {
        Regex::new(r"(?:[A-Fa-f0-9]{32,}|[A-Za-z0-9+/=_\-]{40,})").expect("entropy detector")
    });
    for found in regex.find_iter(text) {
        let value = found.as_str();
        if is_allowlisted(session, value) || shannon_entropy(value) < 4.5 {
            continue;
        }
        let hex = value.bytes().all(|byte| byte.is_ascii_hexdigit());
        let base64 = value.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/' | b'=' | b'_' | b'-')
        });
        if !hex && !base64 {
            continue;
        }
        matches.push((
            found.start(),
            found.end(),
            "ENTROPY".into(),
            value.to_string(),
        ));
    }
}

fn shannon_entropy(value: &str) -> f64 {
    if value.is_empty() {
        return 0.0;
    }
    let mut counts = [0usize; 256];
    for byte in value.bytes() {
        counts[byte as usize] += 1;
    }
    let len = value.len() as f64;
    counts
        .iter()
        .filter(|count| **count > 0)
        .map(|count| {
            let p = *count as f64 / len;
            -p * p.log2()
        })
        .sum()
}

fn collect_user_regex_matches(
    session: &Session,
    text: &str,
    matches: &mut Vec<(usize, usize, String, String)>,
) {
    for pattern in &session.config.regexes {
        let Ok(regex) = Regex::new(pattern) else {
            continue;
        };
        for found in regex.find_iter(text) {
            if usable_secret(session, found.as_str()) {
                matches.push((
                    found.start(),
                    found.end(),
                    "REGEX".into(),
                    found.as_str().to_string(),
                ));
            }
        }
    }
}

fn placeholder_for(session: &mut Session, kind: &str, value: &str) -> String {
    if let Some(existing) = session.reverse.get(value) {
        return existing.clone();
    }
    let id = hmac_id(&session.key, kind, value);
    let placeholder = format!("{PLACEHOLDER_PREFIX}{kind}_{id}__");
    session.vault.insert(placeholder.clone(), value.to_string());
    session
        .reverse
        .insert(value.to_string(), placeholder.clone());
    placeholder
}

fn hmac_id(key: &[u8; 32], kind: &str, value: &str) -> String {
    let mut mac = HmacSha256::new_from_slice(key).expect("HMAC key");
    mac.update(kind.as_bytes());
    mac.update(&[0]);
    mac.update(value.as_bytes());
    let bytes = mac.finalize().into_bytes();
    crockford32(&bytes[..5])
}

fn crockford32(bytes: &[u8]) -> String {
    let mut buffer = 0u64;
    let mut bits = 0;
    let mut out = String::new();
    for byte in bytes {
        buffer = (buffer << 8) | u64::from(*byte);
        bits += 8;
        while bits >= 5 && out.len() < HMAC_CHARS {
            bits -= 5;
            let index = ((buffer >> bits) & 0x1f) as usize;
            out.push(CROCKFORD[index] as char);
        }
    }
    while out.len() < HMAC_CHARS {
        out.push('0');
    }
    out
}

fn restore_json_locked(session: &Session, value: &mut Value) -> Result<(), String> {
    match value {
        Value::String(text) => {
            *text = restore_text_locked(session, text)?;
        }
        Value::Array(items) => {
            for item in items {
                restore_json_locked(session, item)?;
            }
        }
        Value::Object(map) => {
            for child in map.values_mut() {
                restore_json_locked(session, child)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn restore_path_fields_locked(
    session: &Session,
    name: &str,
    arguments: &mut Value,
) -> Result<(), String> {
    let fields: &[&str] = match name {
        "search_replace" => &["file_path", "path"],
        _ => &["path", "file_path", "target", "cwd"],
    };
    let Some(object) = arguments.as_object_mut() else {
        return Ok(());
    };
    for field in fields {
        if let Some(Value::String(text)) = object.get_mut(*field) {
            *text = restore_text_locked(session, text)?;
            if contains_placeholder_shape(text) {
                return Err(
                    "outbound redaction blocked the tool: a path placeholder is unknown or was altered"
                        .into(),
                );
            }
        }
    }
    Ok(())
}

fn restore_text_locked(session: &Session, text: &str) -> Result<String, String> {
    let mut output = text.to_string();
    if text.contains(PLACEHOLDER_PREFIX) {
        for (placeholder, original) in &session.vault {
            output = output.replace(placeholder, original);
        }
    }
    if contains_placeholder_shape(&output) {
        return Err(
            "outbound redaction blocked the write: a placeholder is unknown or was altered".into(),
        );
    }
    Ok(output)
}

fn contains_placeholder_shape(text: &str) -> bool {
    static RULE: OnceLock<Regex> = OnceLock::new();
    let regex = RULE.get_or_init(|| {
        Regex::new(r"__CA_SECRET_[A-Z]+_[0-9A-HJKMNP-TV-Z]{8}__").expect("placeholder shape")
    });
    regex.is_match(text) || mangled_placeholder(text)
}

fn mangled_placeholder(text: &str) -> bool {
    static RULE: OnceLock<Regex> = OnceLock::new();
    static SHAPE: OnceLock<Regex> = OnceLock::new();
    let regex =
        RULE.get_or_init(|| Regex::new(r"_?_?CA_SECRET_[A-Z0-9_]+").expect("mangled placeholder"));
    let shape = SHAPE.get_or_init(|| {
        Regex::new(r"^__CA_SECRET_[A-Z]+_[0-9A-HJKMNP-TV-Z]{8}__$").expect("placeholder shape")
    });
    regex.find_iter(text).any(|found| {
        let token = found.as_str();
        !token.ends_with("__") || !shape.is_match(token)
    })
}

pub fn keeps_placeholder(name: &str) -> bool {
    matches!(
        name,
        "run_command"
            | "web_fetch"
            | "web_search"
            | "browser"
            | "spawn_agent"
            | "spawn_agent_batch"
            | "ssh_operation"
            | "email_send"
            | "email_reply"
            | "use_tool"
    ) || name.contains("mcp")
}

#[cfg(test)]
pub fn lock_for_test() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: OnceLock<std::sync::Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| std::sync::Mutex::new(()))
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
}

#[cfg(test)]
pub fn begin_test(config: PrivacyConfig) {
    let mut session = write_session();
    session.enabled = config.outbound_redaction;
    session.config = config;
    session.vault.clear();
    session.reverse.clear();
    session.known.clear();
    session.last_counts.clear();
    for literal in session.config.literals.clone() {
        remember_known(&mut session, "LITERAL", &literal);
    }
    learn_extra_values_locked(&mut session);
}

#[cfg(test)]
pub fn end_test() {
    let mut session = write_session();
    *session = Session::fresh(PrivacyConfig::default());
}

#[cfg(test)]
pub fn with_test_redaction<T>(config: PrivacyConfig, body: impl FnOnce() -> T) -> T {
    let _guard = lock_for_test();
    let previous = {
        let session = read_session();
        (
            session.enabled,
            session.config.clone(),
            session.key,
            session.vault.clone(),
            session.reverse.clone(),
            session.known.clone(),
            session.workspace.clone(),
        )
    };
    {
        let mut session = write_session();
        session.enabled = config.outbound_redaction;
        session.config = config;
        session.vault.clear();
        session.reverse.clear();
        session.known.clear();
        session.last_counts.clear();
        for literal in session.config.literals.clone() {
            remember_known(&mut session, "LITERAL", &literal);
        }
        learn_extra_values_locked(&mut session);
    }
    let result = body();
    let mut session = write_session();
    session.enabled = previous.0;
    session.config = previous.1;
    session.key = previous.2;
    session.vault = previous.3;
    session.reverse = previous.4;
    session.known = previous.5;
    session.workspace = previous.6;
    result
}

#[cfg(test)]
pub fn redact_for_test(text: &str) -> String {
    let mut session = write_session();
    let mut counts = BTreeMap::new();
    redact_text_locked(&mut session, text, &mut counts)
}

#[cfg(test)]
fn test_session() -> Session {
    let mut config = PrivacyConfig::default();
    config.outbound_redaction = true;
    let mut session = Session::fresh(config);
    session.enabled = true;
    session
}

#[cfg(test)]
fn redact_text_for_test(session: &mut Session, text: &str) -> String {
    let mut counts = BTreeMap::new();
    redact_text_locked(session, text, &mut counts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::client::{ChatMessage, FunctionCall, ToolCallMsg, ToolDef, ToolFunction};
    use crate::image_content::ModelContent;
    use crate::request::{PreparedModelRequest, RequestKind};

    fn fixture_request(secret: &str) -> PreparedModelRequest {
        let messages = vec![
            ChatMessage {
                role: "system".into(),
                content: ModelContent::text(format!("system uses {secret}")),
                tool_calls: None,
                tool_call_id: None,
                response_items: Vec::new(),
            },
            ChatMessage {
                role: "user".into(),
                content: ModelContent::text(format!("please inspect {secret}")),
                tool_calls: None,
                tool_call_id: None,
                response_items: Vec::new(),
            },
            ChatMessage {
                role: "assistant".into(),
                content: ModelContent::text(""),
                tool_calls: Some(vec![ToolCallMsg {
                    id: "call_1".into(),
                    call_type: "function".into(),
                    function: FunctionCall {
                        name: "read_file".into(),
                        arguments: format!("{{\"path\":\"notes.txt\",\"note\":\"{secret}\"}}"),
                        arguments_retrieved_spans: Vec::new(),
                    },
                }]),
                tool_call_id: None,
                response_items: Vec::new(),
            },
            ChatMessage {
                role: "tool".into(),
                content: ModelContent::text(format!("file contents {secret}")),
                tool_calls: None,
                tool_call_id: Some("call_1".into()),
                response_items: Vec::new(),
            },
        ];
        let tools = vec![ToolDef {
            def_type: "function".into(),
            function: ToolFunction {
                name: "read_file".into(),
                description: format!("reads files; example {secret}"),
                parameters: serde_json::json!({"type":"object","properties":{"path":{"type":"string"}}}),
            },
        }];
        PreparedModelRequest::new(
            RequestKind::MainTurn,
            "test",
            "model",
            messages,
            tools,
            Default::default(),
        )
    }

    fn body_for(
        protocol: crate::agent::provider::ProviderProtocol,
        request: &PreparedModelRequest,
    ) -> Vec<u8> {
        let source = crate::agent::stream::ProviderStateSourceV1::for_test("test", protocol);
        protocol
            .adapter()
            .prepare(request, &source, None, None, None)
            .expect("protocol prepare")
            .body
    }

    #[test]
    fn outbound_redaction_off_by_default_changes_nothing() {
        let secret = "sk-abcdefghijklmnopqrstuvwxyz1234";
        let mut request = fixture_request(secret);
        let before = request.messages[1].content.as_str().unwrap().to_string();
        let mut session = Session::fresh(PrivacyConfig::default());
        if session.enabled {
            redact_prepared_request_locked(&mut session, &mut request).unwrap();
        }
        assert_eq!(request.messages[1].content.as_str().unwrap(), before);
        assert!(!session.enabled);
    }

    #[test]
    fn openai_key_is_detected_and_placeholder_is_stable() {
        let mut session = test_session();
        let secret = "sk-abcdefghijklmnopqrstuvwxyz123456";
        let first = redact_text_for_test(&mut session, &format!("token {secret} again {secret}"));
        let second = redact_text_for_test(&mut session, &format!("token {secret}"));
        assert!(!first.contains(secret), "{first}");
        assert!(first.contains("__CA_SECRET_APIKEY_"));
        let placeholder = first
            .split_whitespace()
            .find(|part| part.starts_with("__CA_SECRET_"))
            .unwrap();
        assert!(second.contains(placeholder), "{second}");
        assert_eq!(first.matches(placeholder).count(), 2);
    }

    #[test]
    fn detector_false_positives_are_left_alone() {
        let mut session = test_session();
        let samples = [
            "commit daa47b357552dec637aa44139fa589ec5054b5db",
            "id 550e8400-e29b-41d4-a716-446655440000",
            "integrity sha512-abcdefghijklmnopqrstuvwxyz0123456789ABCD",
            "YOUR_API_KEY",
            "<token>",
            "xxx",
            "AWS_ACCESS_KEY_ID=default",
            "password: default",
        ];
        for sample in samples {
            let redacted = redact_text_for_test(&mut session, sample);
            assert_eq!(redacted, sample, "{sample} -> {redacted}");
        }
    }

    #[test]
    fn format_detectors_cover_common_providers() {
        let mut session = test_session();
        let samples = [
            ("APIKEY", "sk-ant-abcdefghijklmnopqrstuvwxyz"),
            ("TOKEN", "ghp_abcdefghijklmnopqrstuvwx"),
            ("TOKEN", "github_pat_abcdefghijklmnopqrstuv"),
            ("TOKEN", "AKIAIOSFODNN7EXAMPLE"),
            ("TOKEN", "AIzaSyAabcdefghijklmnopqrstuvwxyz123456"),
            ("TOKEN", "xoxb-123456789012-abcdefghijkl"),
            ("TOKEN", "sk_live_abcdefghijklmnopqrstuv"),
            (
                "JWT",
                "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.abc12345",
            ),
            ("AUTH", "Authorization: Bearer abcdefghijk"),
            ("URL", "https://user:s3cretpass@example.com/path"),
        ];
        for (kind, sample) in samples {
            let redacted = redact_text_for_test(&mut session, sample);
            assert!(!redacted.contains(sample), "{sample} -> {redacted}");
            assert!(
                redacted.contains(&format!("__CA_SECRET_{kind}_")),
                "{sample} -> {redacted}"
            );
        }
        let pem = "-----BEGIN PRIVATE KEY-----\nMIIBVgIBADANBgkqhkiG9w0BAQEFAASCATAwggEs\n-----END PRIVATE KEY-----";
        let redacted = redact_text_for_test(&mut session, pem);
        assert!(!redacted.contains("BEGIN PRIVATE KEY"), "{redacted}");
    }

    #[test]
    fn assignment_and_known_env_values_are_redacted() {
        let mut session = test_session();
        remember_known(&mut session, "LITERAL", "super-secret-env-value");
        let text = "OPENAI_API_KEY=abcdEFGH1234ijkl and super-secret-env-value";
        let redacted = redact_text_for_test(&mut session, text);
        assert!(!redacted.contains("abcdEFGH1234ijkl"), "{redacted}");
        assert!(!redacted.contains("super-secret-env-value"), "{redacted}");
    }

    #[test]
    fn pii_detectors_stay_behind_config() {
        let mut session = test_session();
        let text = "mail me at owner@example.com or 415-555-0100";
        assert_eq!(redact_text_for_test(&mut session, text), text);
        session.config.pii = true;
        let redacted = redact_text_for_test(&mut session, text);
        assert!(!redacted.contains("owner@example.com"), "{redacted}");
        assert!(redacted.contains("__CA_SECRET_EMAIL_"));
    }

    #[test]
    fn golden_bodies_for_every_protocol_omit_the_secret() {
        let mut session = test_session();
        let secret = "sk-abcdefghijklmnopqrstuvwxyz123456";
        let mut request = fixture_request(secret);
        redact_prepared_request_locked(&mut session, &mut request).unwrap();
        for protocol in [
            crate::agent::provider::ProviderProtocol::ChatCompletions,
            crate::agent::provider::ProviderProtocol::OpenAiResponses,
            crate::agent::provider::ProviderProtocol::AnthropicMessages,
            crate::agent::provider::ProviderProtocol::GoogleGenerateContent,
        ] {
            let body = body_for(protocol, &request);
            let text = String::from_utf8_lossy(&body);
            assert!(!text.contains(secret), "{protocol:?} leaked {text}");
            scan_serialized_body_locked(&session, &body).unwrap();
        }
    }

    #[test]
    fn fail_closed_blocks_a_remaining_vault_original() {
        let mut session = test_session();
        let secret = "sk-abcdefghijklmnopqrstuvwxyz123456";
        let _ = redact_text_for_test(&mut session, secret);
        let body = format!("{{\"note\":\"{secret}\"}}");
        let error = scan_serialized_body_locked(&session, body.as_bytes()).unwrap_err();
        assert!(error.contains("blocked"), "{error}");
    }

    #[test]
    fn round_trip_edit_writes_the_real_secret_back() {
        let mut session = test_session();
        let secret = "sk-abcdefghijklmnopqrstuvwxyz123456";
        let file = format!("keep {secret} here\n");
        let redacted = redact_text_for_test(&mut session, &file);
        let placeholder = redacted
            .split_whitespace()
            .find(|part| part.starts_with("__CA_SECRET_"))
            .unwrap()
            .to_string();
        let args = serde_json::json!({
            "path": "notes.txt",
            "old_string": format!("keep {placeholder} here"),
            "new_string": format!("keep {placeholder} there"),
        });
        let restored = restore_tool_arguments_locked(&session, "edit_file", &args)
            .unwrap()
            .unwrap();
        let applied = crate::precise_edit::apply(
            &file,
            restored["old_string"].as_str().unwrap(),
            restored["new_string"].as_str().unwrap(),
            false,
        )
        .unwrap();
        assert!(applied.content.contains(secret), "{}", applied.content);
        assert!(!applied.content.contains(&placeholder));
    }

    #[test]
    fn mangled_placeholder_blocks_the_write() {
        let mut session = test_session();
        let secret = "sk-abcdefghijklmnopqrstuvwxyz123456";
        let redacted = redact_text_for_test(&mut session, secret);
        let mangled = redacted.replace("__", "_");
        let args = serde_json::json!({"path":"notes.txt","content": mangled});
        let error = restore_tool_arguments_locked(&session, "write_file", &args).unwrap_err();
        assert!(error.contains("blocked"), "{error}");
    }

    #[test]
    fn shell_web_and_mcp_never_receive_the_real_value() {
        let mut session = test_session();
        let secret = "sk-abcdefghijklmnopqrstuvwxyz123456";
        let redacted = redact_text_for_test(&mut session, secret);
        for name in ["run_command", "web_fetch", "use_tool", "spawn_agent"] {
            let args = serde_json::json!({"command": redacted, "url": redacted, "task": redacted});
            assert!(restore_tool_arguments_locked(&session, name, &args)
                .unwrap()
                .is_none());
            assert!(keeps_placeholder(name));
            assert!(!args.to_string().contains(secret));
        }
    }

    #[test]
    fn user_regex_and_min_length_are_honored() {
        let mut session = test_session();
        session.config.regexes.push("customsecret-[0-9]{6}".into());
        session.config.min_length = 8;
        let redacted = redact_text_for_test(&mut session, "value customsecret-123456");
        assert!(!redacted.contains("customsecret-123456"), "{redacted}");
        remember_known(&mut session, "LITERAL", "short");
        assert_eq!(redact_text_for_test(&mut session, "short"), "short");
    }

    #[test]
    fn redacted_prefixes_stay_stable_across_turns() {
        let mut session = test_session();
        let secret = "sk-abcdefghijklmnopqrstuvwxyz123456";
        let mut first = fixture_request(secret);
        redact_prepared_request_locked(&mut session, &mut first).unwrap();
        let first_body = body_for(
            crate::agent::provider::ProviderProtocol::ChatCompletions,
            &first,
        );
        let mut second = fixture_request(secret);
        second.messages.push(ChatMessage {
            role: "user".into(),
            content: ModelContent::text("continue"),
            tool_calls: None,
            tool_call_id: None,
            response_items: Vec::new(),
        });
        redact_prepared_request_locked(&mut session, &mut second).unwrap();
        let second_body = body_for(
            crate::agent::provider::ProviderProtocol::ChatCompletions,
            &second,
        );
        let first_text = String::from_utf8_lossy(&first_body);
        let second_text = String::from_utf8_lossy(&second_body);
        let placeholder = first.messages[0]
            .content
            .as_str()
            .unwrap()
            .split_whitespace()
            .find(|part| part.starts_with("__CA_SECRET_"))
            .unwrap();
        assert!(second_text.contains(placeholder), "{second_text}");
        assert_eq!(
            first.messages[1].content.as_str(),
            second.messages[1].content.as_str()
        );
        assert!(!first_text.contains(secret));
        let replay = body_for(
            crate::agent::provider::ProviderProtocol::ChatCompletions,
            &first,
        );
        assert_eq!(first_body, replay);
    }

    #[test]
    fn env_file_values_are_learned_locally() {
        let mut session = test_session();
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(".env"),
            "OPENAI_API_KEY=envfile-secret-value-99\nSAFE=ok\n",
        )
        .unwrap();
        session.workspace = Some(dir.path().to_path_buf());
        learn_env_files_locked(&mut session);
        let redacted = redact_text_for_test(&mut session, "found envfile-secret-value-99");
        assert!(!redacted.contains("envfile-secret-value-99"), "{redacted}");
    }

    const FIXTURE_ENCODING_HEADER: &str = "ca-fixture-encoding: xor-b64\n";
    const FIXTURE_XOR_KEY: &[u8] = b"ca-outbound-fixture";

    fn decode_fixture_text(raw: &str) -> String {
        let payload = raw
            .strip_prefix(FIXTURE_ENCODING_HEADER)
            .expect("fixture must be stored xor-b64-encoded");
        use base64::Engine as _;
        let compact: String = payload.chars().filter(|ch| !ch.is_whitespace()).collect();
        let mut bytes = base64::engine::general_purpose::STANDARD
            .decode(compact)
            .expect("fixture base64");
        for (index, byte) in bytes.iter_mut().enumerate() {
            *byte ^= FIXTURE_XOR_KEY[index % FIXTURE_XOR_KEY.len()];
        }
        String::from_utf8(bytes).expect("fixture utf-8")
    }

    fn read_encoded_fixture(path: &std::path::Path) -> String {
        decode_fixture_text(&std::fs::read_to_string(path).unwrap())
    }

    fn score_corpus(entropy: bool) -> String {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/outbound_redaction");
        let corpus = read_encoded_fixture(&root.join("corpus.jsonl"));
        let documents = read_encoded_fixture(&root.join("documents.jsonl"));
        let mut session = test_session();
        session.config.entropy = entropy;
        let mut hits = BTreeMap::<String, usize>::new();
        let mut misses = BTreeMap::<String, usize>::new();
        let mut false_positives = BTreeMap::<String, usize>::new();
        let mut benign = BTreeMap::<String, usize>::new();
        let mut rows = 0usize;
        for line in corpus.lines().filter(|line| !line.is_empty()) {
            let row: serde_json::Value = serde_json::from_str(line).unwrap();
            rows += 1;
            let kind = row["kind"].as_str().unwrap().to_string();
            let sample = row["text"].as_str().unwrap();
            let needle = row["needle"].as_str().unwrap();
            let expect = row["expect"].as_str().unwrap();
            let redacted = redact_text_for_test(&mut session, sample);
            if expect == "hit" {
                if redacted.contains(needle) {
                    *misses.entry(kind).or_insert(0) += 1;
                } else {
                    *hits.entry(kind).or_insert(0) += 1;
                }
            } else {
                *benign.entry(kind.clone()).or_insert(0) += 1;
                if row["context"].as_str() == Some("split-word") {
                    if redacted.contains(needle) {
                        *false_positives.entry(kind).or_insert(0) += 1;
                    }
                    continue;
                }
                if redacted.contains(needle) && redacted == sample {
                    continue;
                }
                if !redacted.contains(needle) || redacted != sample {
                    *false_positives.entry(kind).or_insert(0) += 1;
                }
            }
        }
        let mut leaked_docs = 0usize;
        let mut doc_count = 0usize;
        let mut split_word_detected = 0usize;
        for line in corpus.lines().filter(|line| !line.is_empty()) {
            let row: serde_json::Value = serde_json::from_str(line).unwrap();
            if row["context"].as_str() != Some("split-word") {
                continue;
            }
            let sample = row["text"].as_str().unwrap();
            let needle = row["needle"].as_str().unwrap();
            let redacted = redact_text_for_test(&mut session, sample);
            if !redacted.contains(needle) {
                split_word_detected += 1;
            }
        }
        for line in documents.lines().filter(|line| !line.is_empty()) {
            let row: serde_json::Value = serde_json::from_str(line).unwrap();
            doc_count += 1;
            let sample = row["text"].as_str().unwrap();
            let redacted = redact_text_for_test(&mut session, sample);
            let leaked = row["needles"]
                .as_array()
                .unwrap()
                .iter()
                .any(|needle| redacted.contains(needle.as_str().unwrap()));
            if leaked {
                leaked_docs += 1;
            }
        }
        let mut kinds: Vec<String> = hits
            .keys()
            .chain(misses.keys())
            .chain(false_positives.keys())
            .chain(benign.keys())
            .cloned()
            .collect();
        kinds.sort();
        kinds.dedup();
        let mut report = format!(
            "entropy={} rows={} docs={} leaked_docs={} leak_rate={:.3} split_word_detected={}\n",
            entropy,
            rows,
            doc_count,
            leaked_docs,
            leaked_docs as f64 / doc_count.max(1) as f64,
            split_word_detected
        );
        for kind in kinds {
            let hit = *hits.get(&kind).unwrap_or(&0);
            let miss = *misses.get(&kind).unwrap_or(&0);
            let fp = *false_positives.get(&kind).unwrap_or(&0);
            let neg = *benign.get(&kind).unwrap_or(&0);
            let recall = if hit + miss == 0 {
                0.0
            } else {
                hit as f64 / (hit + miss) as f64
            };
            let fp_rate = if neg == 0 {
                0.0
            } else {
                fp as f64 / neg as f64
            };
            report.push_str(&format!(
                "{kind} hits={hit} misses={miss} recall={recall:.3} fp={fp} negatives={neg} fp_rate={fp_rate:.3}\n"
            ));
        }
        report
    }

    #[test]
    fn labeled_corpus_reports_recall_and_false_positives() {
        let off = score_corpus(false);
        let on = score_corpus(true);
        eprintln!("{off}{on}");
        let corpus_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/outbound_redaction/corpus.jsonl");
        let stored_corpus = std::fs::read_to_string(&corpus_path).unwrap();
        let decoded_corpus = decode_fixture_text(&stored_corpus);
        assert_stored_fixture_omits_raw_needles(&stored_corpus, &decoded_corpus, "corpus.jsonl");
        let documents_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/outbound_redaction/documents.jsonl");
        let stored_documents = std::fs::read_to_string(&documents_path).unwrap();
        let decoded_documents = decode_fixture_text(&stored_documents);
        assert_stored_fixture_omits_raw_needles(
            &stored_documents,
            &decoded_documents,
            "documents.jsonl",
        );
        let rows = decoded_corpus
            .lines()
            .filter(|line| !line.is_empty())
            .count();
        assert!(rows >= 300, "corpus rows {rows}");
        assert!(off.contains("leak_rate=0.000"), "{off}");
        assert!(off.contains("split_word_detected=4"), "{off}");
        for report in [&off, &on] {
            for line in report.lines() {
                if line.starts_with("BENIGN")
                    || line.starts_with("MISS")
                    || line.starts_with("entropy=")
                {
                    if line.starts_with("BENIGN") || line.starts_with("MISS") {
                        assert!(line.contains("fp=0"), "{line}");
                    }
                    continue;
                }
                assert!(line.contains("misses=0"), "{line}");
                assert!(line.contains("fp=0"), "{line}");
            }
        }
    }

    fn score_heldout(entropy: bool) -> String {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/outbound_redaction/heldout");
        let cases = read_encoded_fixture(&root.join("cases.jsonl"));
        let documents = read_encoded_fixture(&root.join("documents.jsonl"));
        let mut session = test_session();
        session.config.entropy = entropy;
        let mut hits = BTreeMap::<String, usize>::new();
        let mut misses = BTreeMap::<String, usize>::new();
        let mut false_positives = BTreeMap::<String, usize>::new();
        let mut benign = BTreeMap::<String, usize>::new();
        let mut rows = 0usize;
        for line in cases.lines().filter(|line| !line.is_empty()) {
            let row: serde_json::Value = serde_json::from_str(line).unwrap();
            rows += 1;
            let kind = row["kind"].as_str().unwrap().to_string();
            let sample = row["text"].as_str().unwrap();
            let needle = row["needle"].as_str().unwrap();
            let expect = row["expect"].as_str().unwrap();
            let redacted = redact_text_for_test(&mut session, sample);
            if expect == "hit" {
                if redacted.contains(needle) {
                    *misses.entry(kind.clone()).or_insert(0) += 1;
                } else {
                    *hits.entry(kind).or_insert(0) += 1;
                }
            } else {
                *benign.entry(kind.clone()).or_insert(0) += 1;
                if redacted != sample {
                    *false_positives.entry(kind.clone()).or_insert(0) += 1;
                }
            }
        }
        let mut leaked_docs = 0usize;
        let mut secret_docs = 0usize;
        let mut benign_doc_fp = 0usize;
        let mut doc_count = 0usize;
        for line in documents.lines().filter(|line| !line.is_empty()) {
            let row: serde_json::Value = serde_json::from_str(line).unwrap();
            doc_count += 1;
            let sample = row["text"].as_str().unwrap();
            let redacted = redact_text_for_test(&mut session, sample);
            let needles = row["needles"].as_array().unwrap();
            if needles.is_empty() {
                if redacted != sample {
                    benign_doc_fp += 1;
                }
                continue;
            }
            secret_docs += 1;
            let leaked = needles
                .iter()
                .any(|needle| redacted.contains(needle.as_str().unwrap()));
            if leaked {
                leaked_docs += 1;
            }
        }
        let mut kinds: Vec<String> = hits
            .keys()
            .chain(misses.keys())
            .chain(false_positives.keys())
            .chain(benign.keys())
            .cloned()
            .collect();
        kinds.sort();
        kinds.dedup();
        let mut report = format!(
            "heldout entropy={} rows={} docs={} secret_docs={} leaked_docs={} leak_rate={:.3} benign_doc_fp={}\n",
            entropy,
            rows,
            doc_count,
            secret_docs,
            leaked_docs,
            leaked_docs as f64 / secret_docs.max(1) as f64,
            benign_doc_fp
        );
        for kind in kinds {
            let hit = *hits.get(&kind).unwrap_or(&0);
            let miss = *misses.get(&kind).unwrap_or(&0);
            let fp = *false_positives.get(&kind).unwrap_or(&0);
            let neg = *benign.get(&kind).unwrap_or(&0);
            let recall = if hit + miss == 0 {
                0.0
            } else {
                hit as f64 / (hit + miss) as f64
            };
            let fp_rate = if neg == 0 {
                0.0
            } else {
                fp as f64 / neg as f64
            };
            report.push_str(&format!(
                "{kind} hits={hit} misses={miss} recall={recall:.3} fp={fp} negatives={neg} fp_rate={fp_rate:.3}\n"
            ));
        }
        report
    }

    #[test]
    fn heldout_fixtures_stay_frozen_and_report_recall() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/outbound_redaction/heldout");
        let frozen = std::fs::read_to_string(root.join("FROZEN.sha256")).unwrap();
        for line in frozen.lines().filter(|line| !line.is_empty()) {
            let (expect, name) = line.split_once("  ").unwrap();
            let stored = std::fs::read_to_string(root.join(name)).unwrap();
            assert!(
                stored.starts_with(FIXTURE_ENCODING_HEADER),
                "{name} is not stored encoded"
            );
            let decoded = decode_fixture_text(&stored);
            assert_stored_fixture_omits_raw_needles(&stored, &decoded, name);
            let digest = sha256_hex(decoded.as_bytes());
            assert_eq!(digest, expect, "{name}");
        }
        let off = score_heldout(false);
        let on = score_heldout(true);
        eprintln!("{off}{on}");
        assert!(off.contains("leak_rate="), "{off}");
        assert!(off.contains("hits="), "{off}");
    }

    fn sha256_hex(bytes: &[u8]) -> String {
        use sha2::{Digest, Sha256};
        let digest = Sha256::digest(bytes);
        digest.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    fn assert_stored_fixture_omits_raw_needles(stored: &str, decoded: &str, name: &str) {
        for line in decoded.lines().filter(|line| !line.is_empty()) {
            let row: serde_json::Value = serde_json::from_str(line).unwrap();
            let mut values = Vec::new();
            if let Some(needle) = row.get("needle").and_then(|value| value.as_str()) {
                values.push(needle);
            }
            if let Some(secret) = row.get("secret").and_then(|value| value.as_str()) {
                values.push(secret);
            }
            if let Some(needles) = row.get("needles").and_then(|value| value.as_array()) {
                for needle in needles {
                    if let Some(text) = needle.as_str() {
                        values.push(text);
                    }
                }
            }
            for value in values {
                if value.len() >= 16 && !value.contains(' ') {
                    assert!(
                        !stored.contains(value),
                        "{name} still stores a raw fixture needle"
                    );
                }
            }
        }
    }

    #[test]
    fn extra_values_file_literals_are_redacted() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("secrets.txt");
        std::fs::write(&path, "declared-literal-secret-99\n").unwrap();
        let mut config = PrivacyConfig::default();
        config.outbound_redaction = true;
        config.extra_values_file = Some(path);
        with_test_redaction(config, || {
            let redacted = redact_for_test("keep declared-literal-secret-99 here");
            assert!(
                !redacted.contains("declared-literal-secret-99"),
                "{redacted}"
            );
        });
    }

    #[test]
    fn entropy_stays_off_until_enabled() {
        let sample = "blob dGhpc0lzQVZlcnlMb25nQmFzZTY0U2VjcmV0VmFsdWUxMjM0NTY3ODkw";
        let mut session = test_session();
        assert_eq!(redact_text_for_test(&mut session, sample), sample);
        session.config.entropy = true;
        let redacted = redact_text_for_test(&mut session, sample);
        assert!(!redacted.contains("dGhpc0lzQVZlcnlMb25nQmFzZTY0U2VjcmV0VmFsdWUxMjM0NTY3ODkw"));
    }

    #[test]
    fn approval_preview_restores_and_blocks_unknown_placeholders() {
        let mut config = PrivacyConfig::default();
        config.outbound_redaction = true;
        with_test_redaction(config, || {
            let secret = "sk-abcdefghijklmnopqrstuvwxyz123456";
            let placeholder = redact_for_test(secret);
            let args =
                serde_json::json!({"path":"notes.txt","content": format!("keep {placeholder}")});
            let (preview, restored) = approval_preview("write_file", &args).unwrap();
            assert!(restored);
            assert!(preview["content"].as_str().unwrap().contains(secret));
            let unknown = serde_json::json!({
                "path":"notes.txt",
                "content":"keep __CA_SECRET_APIKEY_01234567__"
            });
            let error = approval_preview("write_file", &unknown).unwrap_err();
            assert!(error.contains("blocked"), "{error}");
        });
    }

    #[test]
    fn approval_preview_restores_keyword_stand_ins() {
        let config: crate::provider_filter::ProviderFilterConfig =
            toml::from_str("enabled = true\nobfuscate = true\nphrases = [\"secret-word\"]\n")
                .unwrap();
        crate::provider_filter::with_test_filter(&config, || {
            let args = serde_json::json!({"path":"notes.txt","content":"keep ca-kw-01 here"});
            let (preview, restored) = approval_preview("write_file", &args).unwrap();
            assert!(restored);
            assert!(
                preview["content"].as_str().unwrap().contains("secret-word"),
                "{preview}"
            );
        });
    }

    #[test]
    fn display_restores_locally_and_persist_keeps_placeholders() {
        let mut config = PrivacyConfig::default();
        config.outbound_redaction = true;
        with_test_redaction(config, || {
            let secret = "sk-abcdefghijklmnopqrstuvwxyz123456";
            let placeholder = redact_for_test(secret);
            let shown = display_text(&format!("model said {placeholder}"));
            assert!(shown.contains(secret), "{shown}");
            let stored = persist_text(&shown);
            assert!(stored.contains(&placeholder), "{stored}");
            assert!(!stored.contains(secret), "{stored}");
        });
    }

    #[test]
    fn redaction_and_keyword_scan_overhead_is_reported() {
        let secret = "sk-abcdefghijklmnopqrstuvwxyz123456";
        let config: crate::provider_filter::ProviderFilterConfig =
            toml::from_str("enabled = true\nobfuscate = true\nphrases = [\"blocked-phrase\"]\n")
                .unwrap();
        crate::provider_filter::with_test_filter(&config, || {
            let mut warm = test_session();
            let _ = redact_text_for_test(&mut warm, "warmup sk-abcdefghijklmnopqrstuvwxyz123456");
            for size in [10 * 1024, 200 * 1024, 2 * 1024 * 1024] {
                let mut body = String::with_capacity(size + 64);
                while body.len() < size {
                    body.push_str("ordinary source line with no credential material\n");
                }
                body.truncate(size.saturating_sub(secret.len() + 8));
                body.push_str(" token ");
                body.push_str(secret);
                let mut session = test_session();
                let started = std::time::Instant::now();
                let redacted = redact_text_for_test(&mut session, &body);
                let redact_ms = started.elapsed().as_secs_f64() * 1000.0;
                let started = std::time::Instant::now();
                scan_serialized_body_locked(&session, redacted.as_bytes()).unwrap();
                let scan_ms = started.elapsed().as_secs_f64() * 1000.0;
                let started = std::time::Instant::now();
                crate::provider_filter::current()
                    .prepare_request(redacted.as_bytes())
                    .unwrap();
                let keyword_ms = started.elapsed().as_secs_f64() * 1000.0;
                eprintln!(
                    "overhead bytes={} redact_ms={:.3} scan_ms={:.3} keyword_ms={:.3} total_ms={:.3}",
                    body.len(),
                    redact_ms,
                    scan_ms,
                    keyword_ms,
                    redact_ms + scan_ms + keyword_ms
                );
                assert!(!redacted.contains(secret));
            }
        });
    }

    #[test]
    fn resume_reuses_the_session_key_and_placeholder() {
        let mut config = PrivacyConfig::default();
        config.outbound_redaction = true;
        config.literals.push("resume-secret-value-42".into());
        with_test_redaction(config.clone(), || {
            let first = redact_for_test("resume-secret-value-42");
            let key = session_key_hex();
            {
                let mut session = write_session();
                session.key = [7u8; 32];
                session.vault.clear();
                session.reverse.clear();
            }
            bind_session_key(Some(&key));
            let second = redact_for_test("resume-secret-value-42");
            assert_eq!(first, second);
            let restored = display_text(&first);
            assert!(restored.contains("resume-secret-value-42"), "{restored}");
        });
    }

    fn walk_files(root: &std::path::Path, files: &mut Vec<std::path::PathBuf>) {
        let Ok(entries) = std::fs::read_dir(root) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk_files(&path, files);
            } else {
                files.push(path);
            }
        }
    }

    #[test]
    fn session_key_is_private_and_absent_from_workspace_and_transcript() {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        let data = root.path().join("data");
        let sessions = data.join("sessions");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::create_dir_all(&sessions).unwrap();
        let mut config = PrivacyConfig::default();
        config.outbound_redaction = true;
        with_test_redaction(config, || {
            set_workspace(&workspace);
            let secret = "sk-abcdefghijklmnopqrstuvwxyz123456";
            let placeholder = redact_for_test(secret);
            let key = session_key_hex();
            let mut saved = crate::session::SessionV4::new(
                "redacted",
                workspace.display().to_string(),
                "test",
                "model",
                vec![crate::app::Message {
                    retrieved_spans: None,
                    role: crate::app::Role::User,
                    content: persist_text(&format!("keep {secret}")),
                    tool_calls: None,
                    thinking: Some(persist_text(&format!("thought {secret}"))),
                    timestamp: chrono::Utc::now(),
                    response_items: Vec::new(),
                }],
            );
            saved.outbound_redaction_key = None;
            let store = crate::session::SessionStore::new(&sessions);
            store.save(&mut saved).unwrap();
            let key_path = data
                .join("outbound-redaction-keys")
                .join(saved.id.to_string());
            assert!(key_path.is_file(), "{}", key_path.display());
            assert_eq!(std::fs::read_to_string(&key_path).unwrap().trim(), key);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = std::fs::metadata(&key_path).unwrap().permissions().mode() & 0o777;
                assert_eq!(mode, 0o600);
            }
            let mut files = Vec::new();
            walk_files(root.path(), &mut files);
            for path in files {
                let bytes = std::fs::read(&path).unwrap();
                let text = String::from_utf8_lossy(&bytes);
                assert!(!text.contains(secret), "{} leaked secret", path.display());
                if path != key_path {
                    assert!(!text.contains(&key), "{} leaked key", path.display());
                }
                assert!(!path.starts_with(&workspace) || !text.contains(&key));
            }
            assert!(placeholder.contains("__CA_SECRET_"));
        });
    }

    #[test]
    fn redacted_session_files_omit_vault_originals() {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        let data = root.path().join("data");
        let sessions = data.join("sessions");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::create_dir_all(&sessions).unwrap();
        let secret = "sk-abcdefghijklmnopqrstuvwxyz123456";
        let mut config = PrivacyConfig::default();
        config.outbound_redaction = true;
        with_test_redaction(config, || {
            set_workspace(&workspace);
            let mut request = fixture_request(secret);
            redact_prepared_request(&mut request).unwrap();
            let body = body_for(
                crate::agent::provider::ProviderProtocol::ChatCompletions,
                &request,
            );
            assert!(!String::from_utf8_lossy(&body).contains(secret));
            let mut saved = crate::session::SessionV4::new(
                format!("redacted {secret}"),
                workspace.display().to_string(),
                "test",
                "model",
                vec![crate::app::Message {
                    retrieved_spans: None,
                    role: crate::app::Role::Assistant,
                    content: format!("saw {secret}"),
                    tool_calls: Some(vec![crate::app::ToolCall {
                        observation: None,
                        output_source: None,
                        arguments_retrieved_spans: Vec::new(),
                        id: "call_1".into(),
                        name: "read_file".into(),
                        arguments: format!("{{\"path\":\"notes.txt\",\"note\":\"{secret}\"}}"),
                        status: crate::app::ToolStatus::Done,
                        output: Some(format!("file holds {secret}")),
                        started_at: None,
                    }]),
                    thinking: Some(secret.to_string()),
                    timestamp: chrono::Utc::now(),
                    response_items: Vec::new(),
                }],
            );
            saved
                .queued_inputs
                .push(crate::queue::PendingInput::new(format!("queued {secret}")));
            saved.context_checkpoint = Some(crate::context::ContextCheckpoint {
                format_version: 1,
                through_message_count: 1,
                summary: format!("summary quoted {secret}"),
                created_at: chrono::Utc::now(),
                source_tokens: 1,
                source_sha256: None,
                anchors: vec![secret.to_string()],
                user_quotes: vec![format!("please keep {secret}")],
                user_quotes_authored: true,
                recall_pointer: Some(secret.to_string()),
            });
            crate::session::SessionStore::new(&sessions)
                .save(&mut saved)
                .unwrap();
            let hub = crate::provider_trace::ProviderTraceHub::new(data.join("traces"), true);
            let started = hub.start().unwrap();
            let trace = hub
                .begin_request_with_session(&request, "chat_completions", &[], Some(saved.id))
                .expect("trace request");
            trace.attempt_started(
                1,
                "POST",
                "https://example.invalid/chat/completions",
                &reqwest::header::HeaderMap::new(),
                &body,
            );
            trace.outcome(1, "completed", None);
            hub.stop_and_flush(std::time::Duration::from_secs(2));
            let replay = data.join("replay.json");
            std::fs::write(&replay, &body).unwrap();
            let runtime =
                crate::runtime_diagnostics::RuntimeLogHub::new(data.join("runtime-logs"), true);
            runtime.start().unwrap();
            runtime.finish(true, 0);
            let mut files = Vec::new();
            walk_files(root.path(), &mut files);
            assert!(!files.is_empty());
            for path in &files {
                let bytes = std::fs::read(path).unwrap();
                let text = String::from_utf8_lossy(&bytes);
                assert!(
                    !text.contains(secret),
                    "{} leaked the vault original",
                    path.display()
                );
            }
            let _ = started;
        });
    }

    #[test]
    fn resume_scan_skips_ignored_binary_and_dependency_trees() {
        let workspace = tempfile::tempdir().unwrap();
        std::fs::write(workspace.path().join(".gitignore"), "ignored.txt\n").unwrap();
        std::fs::create_dir(workspace.path().join(".git")).unwrap();
        std::fs::create_dir(workspace.path().join("target")).unwrap();
        std::fs::create_dir(workspace.path().join("node_modules")).unwrap();
        let hidden = "sk-hiddenfileabcdefghijklmnopqrstuv";
        let visible = "sk-visiblefileabcdefghijklmnopqrstuv";
        std::fs::write(workspace.path().join(".git").join("config"), hidden).unwrap();
        std::fs::write(workspace.path().join("target").join("out.txt"), hidden).unwrap();
        std::fs::write(workspace.path().join("node_modules").join("pkg.js"), hidden).unwrap();
        std::fs::write(workspace.path().join("ignored.txt"), hidden).unwrap();
        std::fs::write(workspace.path().join("blob.bin"), [0, 1, 2, 3]).unwrap();
        std::fs::write(workspace.path().join("notes.txt"), visible).unwrap();
        let mut config = PrivacyConfig::default();
        config.outbound_redaction = true;
        with_test_redaction(config, || {
            let visible_placeholder = redact_for_test(visible);
            let hidden_placeholder = redact_for_test(hidden);
            {
                let mut session = write_session();
                session.vault.clear();
                session.reverse.clear();
            }
            set_workspace(workspace.path());
            bind_session_key(None);
            let visible_args =
                serde_json::json!({"path":"notes.txt","content": visible_placeholder});
            let restored = restore_tool_arguments("write_file", &visible_args)
                .unwrap()
                .unwrap();
            assert!(
                restored["content"].as_str().unwrap().contains(visible),
                "{restored}"
            );
            let hidden_args = serde_json::json!({"path":"notes.txt","content": hidden_placeholder});
            let error = restore_tool_arguments("write_file", &hidden_args).unwrap_err();
            assert!(error.contains("blocked"), "{error}");
        });
    }
}
