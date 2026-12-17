//! Append-only shadow log of loop-guard detections and the outcome that follows.
//!
//! Lines store a digest of the evidence. They do not store command output,
//! edit bodies, or secret text. Recording never approves, denies, cancels,
//! or chooses Replan, Continue, or Cancel.

use serde::Serialize;
use sha2::{Digest, Sha256};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

const DEFAULT_MAX_BYTES: u64 = 64 * 1024;
const MAX_SETTLED_FILE_NAME: usize = 80;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnEnd {
    Completed,
    Failed,
    UserIntervened,
}

impl TurnEnd {
    pub fn from_lifecycle(outcome: crate::activity::TurnOutcome) -> Option<Self> {
        match outcome {
            crate::activity::TurnOutcome::Completed => Some(Self::Completed),
            crate::activity::TurnOutcome::Failed => Some(Self::Failed),
            crate::activity::TurnOutcome::Cancelled => Some(Self::UserIntervened),
            crate::activity::TurnOutcome::None | crate::activity::TurnOutcome::InProgress => None,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::UserIntervened => "user_intervened",
        }
    }
}

#[derive(Debug, Clone)]
struct OpenIncident {
    session_key: String,
    id: String,
    kind: crate::loop_guard::LoopIncidentKind,
    evidence_digest: String,
    turn_id: u64,
    decision_written: bool,
}

#[derive(Debug)]
pub struct Log {
    enabled: bool,
    directory: Option<PathBuf>,
    open: Vec<OpenIncident>,
    hint: Option<String>,
    max_bytes: u64,
}

impl Default for Log {
    fn default() -> Self {
        Self {
            enabled: false,
            directory: None,
            open: Vec::new(),
            hint: None,
            max_bytes: DEFAULT_MAX_BYTES,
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

    pub fn hint(&self) -> Option<&str> {
        self.hint.as_deref()
    }

    pub fn clear_hint(&mut self) {
        self.hint = None;
    }

    pub fn note_incident(
        &mut self,
        session_key: &str,
        incident: &crate::loop_guard::LoopIncident,
        turn_id: u64,
    ) {
        if !self.enabled {
            return;
        }
        let evidence_digest = evidence_digest(&incident.evidence);
        let id = uuid::Uuid::new_v4().to_string();
        let open = OpenIncident {
            session_key: session_key.to_string(),
            id,
            kind: incident.kind,
            evidence_digest,
            turn_id,
            decision_written: false,
        };
        let _ = self.append(&open, None);
        if self.hint.is_none() {
            self.hint = Some(hint_text(incident.kind));
        }
        self.open.push(open);
    }

    pub fn note_decision(&mut self, decision: crate::loop_guard::LoopGuardDecision) {
        if self.open.is_empty() {
            return;
        }
        let outcome = match decision {
            crate::loop_guard::LoopGuardDecision::Replan => "loop_guard_replan",
            crate::loop_guard::LoopGuardDecision::Continue => "loop_guard_continue",
            crate::loop_guard::LoopGuardDecision::Cancel => "loop_guard_cancel",
        };
        let close = matches!(decision, crate::loop_guard::LoopGuardDecision::Cancel);
        let pending = if close {
            std::mem::take(&mut self.open)
        } else {
            self.open.clone()
        };
        let mut retained = Vec::new();
        for incident in pending {
            if !close && incident.decision_written {
                continue;
            }
            if self.append(&incident, Some(outcome)).is_err() {
                retained.push(incident);
            } else if !close {
                if let Some(stored) = self.open.iter_mut().find(|stored| stored.id == incident.id) {
                    stored.decision_written = true;
                }
            }
        }
        if close {
            self.open = retained;
        }
    }

    pub fn note_turn_end(&mut self, end: TurnEnd) {
        if self.open.is_empty() {
            return;
        }
        let pending = std::mem::take(&mut self.open);
        let mut failed = Vec::new();
        for incident in pending {
            if self.append(&incident, Some(end.as_str())).is_err() {
                failed.push(incident);
            }
        }
        self.open = failed;
    }

    fn append(&self, incident: &OpenIncident, outcome: Option<&str>) -> io::Result<()> {
        let Some(directory) = self.directory.as_deref() else {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "stuck shadow directory is unset",
            ));
        };
        let Some(file_name) = shadow_file_name(&incident.session_key) else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "stuck shadow session key is not a file name",
            ));
        };
        ensure_dir(directory)?;
        let path = directory.join(file_name);
        let line = serde_json::to_string(&ShadowLine {
            v: 1,
            record: if outcome.is_some() {
                "outcome"
            } else {
                "incident"
            },
            id: &incident.id,
            kind: kind_name(incident.kind),
            evidence_digest: &incident.evidence_digest,
            turn_id: incident.turn_id,
            at: &chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            outcome,
        })
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?;
        append_line(&path, &line, self.max_bytes)
    }
}

pub fn evidence_digest(evidence: &str) -> String {
    format!("{:x}", Sha256::digest(evidence.as_bytes()))
}

fn hint_text(kind: crate::loop_guard::LoopIncidentKind) -> String {
    format!("Loop pattern noted · {}", kind_label(kind))
}

fn kind_label(kind: crate::loop_guard::LoopIncidentKind) -> &'static str {
    match kind {
        crate::loop_guard::LoopIncidentKind::RepeatedEdit => "repeated edit",
        crate::loop_guard::LoopIncidentKind::RepeatedFailedCommand => "repeated failed command",
        crate::loop_guard::LoopIncidentKind::RepeatedFailedMutation => "repeated failed mutation",
        crate::loop_guard::LoopIncidentKind::NoProgressStreak => "no progress",
    }
}

fn kind_name(kind: crate::loop_guard::LoopIncidentKind) -> &'static str {
    match kind {
        crate::loop_guard::LoopIncidentKind::RepeatedEdit => "repeated_edit",
        crate::loop_guard::LoopIncidentKind::RepeatedFailedCommand => "repeated_failed_command",
        crate::loop_guard::LoopIncidentKind::RepeatedFailedMutation => "repeated_failed_mutation",
        crate::loop_guard::LoopIncidentKind::NoProgressStreak => "no_progress_streak",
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
                "stuck shadow directory is a symlink",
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
                "stuck shadow log is a symlink",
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
            "stuck shadow log has no file name",
        ));
    };
    let Some(parent) = path.parent() else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "stuck shadow log has no directory",
        ));
    };
    let rotated = parent.join(format!("{name}.1"));
    if let Ok(metadata) = fs::symlink_metadata(&rotated) {
        if metadata.file_type().is_symlink() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "stuck shadow rotation is a symlink",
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
    id: &'a str,
    kind: &'a str,
    evidence_digest: &'a str,
    turn_id: u64,
    at: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    outcome: Option<&'a str>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn incident(evidence: &str) -> crate::loop_guard::LoopIncident {
        crate::loop_guard::LoopIncident {
            kind: crate::loop_guard::LoopIncidentKind::RepeatedFailedCommand,
            evidence: evidence.to_string(),
            occurrences: 3,
        }
    }

    #[test]
    fn stuck_shadow_flag_defaults_off_and_parses_on() {
        assert!(!crate::config::CaConfig::default().agent.stuck_shadow);
        let enabled: crate::config::CaConfig =
            toml::from_str("[agent]\nstuck_shadow = true\n").expect("parse enabled flag");
        assert!(enabled.agent.stuck_shadow);
        let disabled: crate::config::CaConfig =
            toml::from_str("[agent]\nstuck_shadow = false\n").expect("parse disabled flag");
        assert!(!disabled.agent.stuck_shadow);
    }

    #[test]
    fn stuck_shadow_disabled_writes_nothing() {
        let root = tempfile::tempdir().unwrap();
        let mut log = Log::default();
        log.arm(false, root.path().to_path_buf());
        log.note_incident("pending", &incident("secret RAW_COMMAND_OUTPUT_CANARY"), 4);
        log.note_decision(crate::loop_guard::LoopGuardDecision::Continue);
        log.note_turn_end(TurnEnd::Completed);
        assert!(log.hint().is_none());
        assert!(!root.path().join("pending.jsonl").exists());
        assert!(!root.path().join("stuck-shadow").exists());
    }

    #[test]
    fn stuck_shadow_appends_incident_and_outcome_without_raw_evidence() {
        let root = tempfile::tempdir().unwrap();
        let mut log = Log::with_limit(DEFAULT_MAX_BYTES);
        log.arm(true, root.path().to_path_buf());
        let evidence = "Failing command `false sk-live-SECRETVALUE` returned unchanged output 3 times\nRAW_COMMAND_OUTPUT_CANARY";
        log.note_incident("pending", &incident(evidence), 7);
        let hint = log.hint().unwrap().to_string();
        assert_eq!(hint, "Loop pattern noted · repeated failed command");
        assert!(!hint.contains("SECRETVALUE"));
        assert!(!hint.contains("RAW_COMMAND_OUTPUT_CANARY"));
        log.clear_hint();
        let path = root.path().join("pending.jsonl");
        let after_incident = fs::read_to_string(&path).unwrap();
        log.note_decision(crate::loop_guard::LoopGuardDecision::Continue);
        log.note_turn_end(TurnEnd::Completed);
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.starts_with(&after_incident));
        assert!(after_incident.contains("\"record\":\"incident\""));
        assert!(after_incident.contains("\"kind\":\"repeated_failed_command\""));
        assert!(after_incident.contains("\"turn_id\":7"));
        assert!(text.contains("\"outcome\":\"loop_guard_continue\""));
        assert!(text.contains("\"outcome\":\"completed\""));
        assert!(text.contains(&evidence_digest(evidence)));
        assert!(!text.contains("SECRETVALUE"));
        assert!(!text.contains("RAW_COMMAND_OUTPUT_CANARY"));
        assert!(!text.contains("Failing command"));
        assert_eq!(text.lines().count(), 3);
    }

    #[test]
    fn stuck_shadow_rotates_when_the_active_log_reaches_its_cap() {
        let root = tempfile::tempdir().unwrap();
        let mut log = Log::with_limit(480);
        log.arm(true, root.path().to_path_buf());
        log.note_incident("pending", &incident("first evidence body"), 1);
        let first = fs::read_to_string(root.path().join("pending.jsonl")).unwrap();
        let first_id = first
            .split("\"id\":\"")
            .nth(1)
            .and_then(|rest| rest.split('"').next())
            .unwrap()
            .to_string();
        for index in 0..12 {
            log.note_turn_end(TurnEnd::Completed);
            log.note_incident(
                "pending",
                &incident(&format!("later evidence body {index}")),
                index,
            );
        }
        log.note_turn_end(TurnEnd::Failed);
        let active = root.path().join("pending.jsonl");
        let rotated = root.path().join("pending.jsonl.1");
        let active_text = fs::read_to_string(&active).unwrap();
        let rotated_text = fs::read_to_string(&rotated).unwrap();
        let active_len = fs::metadata(&active).unwrap().len();
        let rotated_len = fs::metadata(&rotated).unwrap().len();
        let retained = active_text.lines().count() + rotated_text.lines().count();
        assert!(active_len <= 480, "{active_len}");
        assert!(rotated_len <= 480, "{rotated_len}");
        assert!(!active_text.is_empty());
        assert!(!rotated_text.is_empty());
        assert!(!active_text.contains(&first_id));
        assert!(retained < 20, "{retained}");
        assert!(!active_text.contains("later evidence body"));
        assert!(!rotated_text.contains("later evidence body"));
        assert!(!active_text.contains("first evidence body"));
        assert!(!rotated_text.contains("first evidence body"));
    }
}
