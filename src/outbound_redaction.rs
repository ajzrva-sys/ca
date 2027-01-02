//! Opt-in outbound secret redaction. Off unless `[privacy] outbound_redaction`
//! is true, `--outbound-redaction` is set, or `/privacy on` is used.
//!
//! Detection is best-effort. The vault stays in memory and is never written to
//! transcripts, traces, or disk.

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
        for (kind, regex) in format_rules() {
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
    let session = read_session();
    let mut output = text.to_string();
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

fn re_vault_workspace_locked(session: &mut Session) {
    let Some(workspace) = session.workspace.clone() else {
        return;
    };
    let mut seen = 0usize;
    let mut bytes = 0usize;
    let Ok(entries) = std::fs::read_dir(&workspace) else {
        return;
    };
    for entry in entries.flatten() {
        if seen >= 64 || bytes >= 1_000_000 {
            break;
        }
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.len() > 64 * 1024 {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        seen += 1;
        bytes += text.len();
        let mut counts = BTreeMap::new();
        let _ = redact_text_locked(session, &text, &mut counts);
    }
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
        collect_aws_pair_matches(session, text, &mut matches);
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

fn collect_format_matches(
    session: &Session,
    text: &str,
    matches: &mut Vec<(usize, usize, String, String)>,
) {
    for (kind, regex) in format_rules() {
        for captures in regex.captures_iter(text) {
            let found = captures.get(1).or_else(|| captures.get(0)).unwrap();
            let value = found.as_str();
            if !usable_secret(session, value) && *kind != "PEM" {
                continue;
            }
            if *kind != "PEM" && value.len() < session.config.min_length {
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
                r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----[\s\S]*?-----END [A-Z0-9 ]*PRIVATE KEY-----",
            ),
            (
                "JWT",
                r"\beyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\b",
            ),
            (
                "AUTH",
                r"(?i)\b(?:authorization:\s*)?(?:bearer|basic)\s+[A-Za-z0-9._\-+/=]{8,}",
            ),
            ("URL", r#"[a-zA-Z][a-zA-Z0-9+.-]*://[^/\s:@]+:[^/\s:@]+@"#),
            (
                "AUTH",
                r"(?i)\bauthorization:\s*bearer\s+[A-Za-z0-9._\-+/=]{8,}",
            ),
            ("APIKEY", r"\bsk-ant-[A-Za-z0-9_\-]{16,}\b"),
            ("APIKEY", r"\bsk-(?:proj-|svcacct-)?[A-Za-z0-9_\-]{20,}\b"),
            ("APIKEY", r"\bxai-[A-Za-z0-9]{16,}\b"),
            ("TOKEN", r"\b(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{20,}\b"),
            ("TOKEN", r"\bgithub_pat_[A-Za-z0-9_]{20,}\b"),
            ("TOKEN", r"\b(?:AKIA|ASIA)[0-9A-Z]{16}\b"),
            ("TOKEN", r"\bAIza[0-9A-Za-z_\-]{35}\b"),
            ("TOKEN", r"\bxox[baprs]-[A-Za-z0-9\-]{10,}\b"),
            ("TOKEN", r"\b(?:sk|rk)_(?:live|test)_[A-Za-z0-9]{16,}\b"),
            ("TOKEN", r"\bnpm_[A-Za-z0-9]{20,}\b"),
            ("TOKEN", r"\bhf_[A-Za-z0-9]{20,}\b"),
            ("TOKEN", r"\bglpat-[A-Za-z0-9_\-]{16,}\b"),
            ("TOKEN", r"\bgldt-[A-Za-z0-9_\-]{16,}\b"),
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

fn collect_aws_pair_matches(
    session: &Session,
    text: &str,
    matches: &mut Vec<(usize, usize, String, String)>,
) {
    static KEY: OnceLock<Regex> = OnceLock::new();
    static SECRET: OnceLock<Regex> = OnceLock::new();
    let key = KEY.get_or_init(|| Regex::new(r"\b(?:AKIA|ASIA)[0-9A-Z]{16}\b").expect("aws key"));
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
            r#"(?i)(?:^|[^A-Za-z0-9_])([A-Za-z0-9_]*(?:api[_-]?key|secret|token|password|passwd|auth|credential|private[_-]?key)[A-Za-z0-9_]*)\s*[:=]\s*['"]?([^\s'"]{8,})"#,
        )
        .expect("assignment detector")
    });
    for captures in regex.captures_iter(text) {
        let Some(value) = captures.get(2) else {
            continue;
        };
        if !usable_secret(session, value.as_str()) || !enough_character_mix(value.as_str()) {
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

    #[test]
    fn labeled_corpus_reports_recall_and_false_positives() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/outbound_redaction/corpus.jsonl");
        let text = std::fs::read_to_string(path).unwrap();
        let mut session = test_session();
        let mut hits = BTreeMap::<String, usize>::new();
        let mut misses = BTreeMap::<String, usize>::new();
        let mut false_positives = BTreeMap::<String, usize>::new();
        for line in text.lines().filter(|line| !line.is_empty()) {
            let row: serde_json::Value = serde_json::from_str(line).unwrap();
            let kind = row["kind"].as_str().unwrap().to_string();
            let sample = row["text"].as_str().unwrap();
            let secret = row["secret"].as_str().unwrap();
            let expect = row["expect"].as_str().unwrap();
            let redacted = redact_text_for_test(&mut session, sample);
            let caught = if expect == "hit" {
                !redacted.contains(secret)
            } else {
                redacted != sample
            };
            match expect {
                "hit" if caught => *hits.entry(kind).or_insert(0) += 1,
                "hit" => *misses.entry(kind).or_insert(0) += 1,
                _ if caught => *false_positives.entry(kind).or_insert(0) += 1,
                _ => {}
            }
        }
        assert!(misses.is_empty(), "misses {misses:?} hits {hits:?}");
        assert!(
            false_positives.is_empty(),
            "false positives {false_positives:?}"
        );
        assert!(hits.values().sum::<usize>() >= 16, "{hits:?}");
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
}
