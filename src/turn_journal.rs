//! Fsynced journal for one interactive tool batch. It sits beside the session
//! store and records only identities, digests, approval decisions, and undo
//! receipt metadata. Provider bodies and credentials are not written.

use crate::agent::registry::{ToolMutation, ToolRegistry};
use crate::undo::FileMutationBatchReceipt;
use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
#[cfg(any(test, not(unix)))]
use std::fs::TryLockError;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use uuid::Uuid;

const LOCK_RETRY_DEADLINE: Duration = Duration::from_secs(1);
const LOCK_RETRY_POLL: Duration = Duration::from_millis(10);

const VERSION: u32 = 1;
const MAX_TOOLS: usize = 64;
const MAX_JOURNAL_BYTES: u64 = 1024 * 1024;
const MAX_NAME_CHARS: usize = 128;
const MAX_PATHS: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ApprovalDecision {
    AllowedByRule,
    DeniedByRule,
    UserApproved,
    ModeAllowed,
    Executing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum RepeatClass {
    Idempotent,
    Ask,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ToolPhase {
    Started,
    Finished,
    Cancelled,
}

fn unfinished_phase(phase: ToolPhase) -> bool {
    matches!(phase, ToolPhase::Started | ToolPhase::Cancelled)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct MutationReceiptRecord {
    pub batch_id: Uuid,
    pub digest: String,
    pub action: String,
    pub paths: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct ToolRecord {
    tool_call_id: String,
    name: String,
    arguments_digest: String,
    approval: ApprovalDecision,
    repeat: RepeatClass,
    phase: ToolPhase,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mutation: Option<MutationReceiptRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct CheckpointMeta {
    kind: String,
    decision: String,
    source: String,
    event: String,
    tool_call_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Document {
    version: u32,
    session_id: Uuid,
    user_message_id: String,
    open: bool,
    tools: Vec<ToolRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    checkpoint: Option<CheckpointMeta>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ToolFact {
    pub tool_call_id: String,
    pub name: String,
    pub arguments_digest: String,
    pub approval: ApprovalDecision,
    pub mutation: Option<MutationReceiptRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ResumePlan {
    pub session_id: Uuid,
    pub user_message_id: String,
    pub notice: String,
    pub provider_preface: String,
    pub reconciled: Vec<ToolFact>,
    pub ask: Vec<ToolFact>,
    pub idempotent_unfinished: Vec<ToolFact>,
    pub repeat_confirmed: bool,
    pub reprepare_provider: bool,
    pub quarantined: bool,
}

impl ResumePlan {
    pub(crate) fn needs_confirmation(&self) -> bool {
        !self.repeat_confirmed && (self.quarantined || !self.ask.is_empty())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ToolGate {
    Run,
    Skip { output: String },
    Hold { output: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ConfirmRepeat {
    Allowed,
    QuarantineRetired,
    Absent,
}

struct OpenJournal {
    _lock: File,
    path: PathBuf,
    document: Document,
    repeat_confirmed: bool,
    quarantined: bool,
    recovered: bool,
    live_fence: HashSet<String>,
}

fn journals() -> &'static Mutex<HashMap<Uuid, OpenJournal>> {
    static JOURNALS: OnceLock<Mutex<HashMap<Uuid, OpenJournal>>> = OnceLock::new();
    JOURNALS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn fallback_fence() -> &'static Mutex<HashMap<Uuid, HashSet<String>>> {
    static FENCE: OnceLock<Mutex<HashMap<Uuid, HashSet<String>>>> = OnceLock::new();
    FENCE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn fence_ids(session_id: Uuid, ids: impl IntoIterator<Item = String>) {
    if let Ok(mut open) = journals().lock() {
        if let Some(journal) = open.get_mut(&session_id) {
            journal.live_fence.extend(ids);
            return;
        }
    }
    if let Ok(mut fence) = fallback_fence().lock() {
        fence.entry(session_id).or_default().extend(ids);
    }
}

fn clear_fence(session_id: Uuid) {
    if let Ok(mut fence) = fallback_fence().lock() {
        fence.remove(&session_id);
    }
}

pub(crate) fn approval_is_fenced(session_id: Option<&str>, tool_call_id: &str) -> bool {
    let Some(session_id) = session_id.and_then(|value| Uuid::parse_str(value).ok()) else {
        return false;
    };
    if let Ok(open) = journals().lock() {
        if let Some(journal) = open.get(&session_id) {
            return journal.live_fence.contains(tool_call_id);
        }
    }
    fallback_fence()
        .lock()
        .ok()
        .and_then(|fence| fence.get(&session_id).map(|ids| ids.contains(tool_call_id)))
        .unwrap_or(false)
}

pub(crate) fn cancelled_tool_ids(session_id: Uuid) -> Vec<String> {
    let Ok(open) = journals().lock() else {
        return Vec::new();
    };
    let Some(journal) = open.get(&session_id) else {
        return Vec::new();
    };
    journal
        .document
        .tools
        .iter()
        .filter(|tool| tool.phase == ToolPhase::Cancelled)
        .map(|tool| tool.tool_call_id.clone())
        .collect()
}

pub(crate) fn user_message_id(index: usize, timestamp: DateTime<Utc>) -> String {
    let stamp = timestamp.to_rfc3339_opts(SecondsFormat::Nanos, true);
    format!("{index}:{stamp}")
}

pub(crate) fn arguments_digest(arguments: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"ca-inflight-turn-args-v1\0");
    hasher.update(arguments.as_bytes());
    format!("{:x}", hasher.finalize())
}

fn journal_dir(scope: &Path) -> PathBuf {
    scope.join("turn-journal")
}

fn journal_path(scope: &Path, session_id: Uuid) -> PathBuf {
    journal_dir(scope).join(format!("{session_id}.json"))
}

fn lock_path(scope: &Path, session_id: Uuid) -> PathBuf {
    journal_dir(scope).join(format!("{session_id}.lock"))
}

fn quarantine_path(scope: &Path, session_id: Uuid) -> PathBuf {
    journal_dir(scope).join(format!("{session_id}.json.quarantine"))
}

pub(crate) fn remove_session(scope: &Path, session_id: Uuid) {
    if let Ok(mut open) = journals().lock() {
        open.remove(&session_id);
    }
    clear_fence(session_id);
    let _ = fs::remove_file(journal_path(scope, session_id));
    let _ = fs::remove_file(quarantine_path(scope, session_id));
    let _ = fs::remove_file(lock_path(scope, session_id));
}

fn classify(name: &str) -> RepeatClass {
    if name == "run_command" || name == "run_privileged" || name.starts_with("email_") {
        return RepeatClass::Ask;
    }
    match ToolRegistry::builtins().get(name).map(|spec| spec.mutation) {
        Some(ToolMutation::ReadOnly) => RepeatClass::Idempotent,
        _ => RepeatClass::Ask,
    }
}

fn bounded_name(name: &str) -> String {
    name.chars().take(MAX_NAME_CHARS).collect()
}

fn mutation_record(batch: &FileMutationBatchReceipt) -> MutationReceiptRecord {
    MutationReceiptRecord {
        batch_id: batch.persisted_id(),
        digest: batch.digest.clone(),
        action: batch.action.chars().take(MAX_NAME_CHARS).collect(),
        paths: batch
            .receipts()
            .iter()
            .take(MAX_PATHS)
            .map(|receipt| receipt.safe_path())
            .collect(),
    }
}

fn fact(record: &ToolRecord) -> ToolFact {
    ToolFact {
        tool_call_id: record.tool_call_id.clone(),
        name: record.name.clone(),
        arguments_digest: record.arguments_digest.clone(),
        approval: record.approval,
        mutation: record.mutation.clone(),
    }
}

fn plan_from(journal: &OpenJournal) -> ResumePlan {
    let mut reconciled = Vec::new();
    let mut ask = Vec::new();
    let mut idempotent_unfinished = Vec::new();
    let mut cancelled = Vec::new();
    if !journal.quarantined {
        for tool in &journal.document.tools {
            match tool.phase {
                ToolPhase::Finished => reconciled.push(fact(tool)),
                ToolPhase::Started | ToolPhase::Cancelled if tool.repeat == RepeatClass::Ask => {
                    if tool.phase == ToolPhase::Cancelled {
                        cancelled.push(fact(tool));
                    }
                    ask.push(fact(tool));
                }
                ToolPhase::Started | ToolPhase::Cancelled => {
                    if tool.phase == ToolPhase::Cancelled {
                        cancelled.push(fact(tool));
                    }
                    idempotent_unfinished.push(fact(tool));
                }
            }
        }
    }
    let user_message_id = if journal.quarantined {
        "unreadable".to_string()
    } else {
        journal.document.user_message_id.clone()
    };
    let notice = notice_text(
        &user_message_id,
        journal.quarantined,
        &reconciled,
        &ask,
        &idempotent_unfinished,
        &cancelled,
    );
    let provider_preface = preface_text(&user_message_id, &reconciled, &ask, &cancelled);
    ResumePlan {
        session_id: journal.document.session_id,
        user_message_id,
        notice,
        provider_preface,
        reconciled,
        ask,
        idempotent_unfinished,
        repeat_confirmed: journal.repeat_confirmed,
        reprepare_provider: true,
        quarantined: journal.quarantined,
    }
}

fn notice_text(
    user_message_id: &str,
    quarantined: bool,
    reconciled: &[ToolFact],
    ask: &[ToolFact],
    idempotent: &[ToolFact],
    cancelled: &[ToolFact],
) -> String {
    if quarantined {
        return format!(
            "In-flight turn journal for {user_message_id} could not be read. No command was repeated. Press y to retire that journal, or n to keep every tool held. The next provider request is prepared from the saved session."
        );
    }
    let mut text = format!(
        "Recovered in-flight turn {user_message_id}. Reconciled {} side effect(s).",
        reconciled.len()
    );
    for tool in reconciled.iter().take(8) {
        text.push_str(&format!(
            " {} approval {:?} arguments {}.",
            tool.name, tool.approval, tool.arguments_digest
        ));
        if let Some(mutation) = &tool.mutation {
            text.push_str(&format!(" undo {} {}.", mutation.action, mutation.digest));
        }
    }
    if !cancelled.is_empty() {
        text.push_str(" Started tool(s) were cancelled by user.");
        for tool in cancelled.iter().take(8) {
            text.push_str(&format!(
                " {} arguments {}.",
                tool.name, tool.arguments_digest
            ));
        }
    }
    if ask.is_empty() {
        text.push_str(" No non-idempotent command is waiting to repeat.");
    } else {
        text.push_str(&format!(
            " {} non-idempotent command(s) may have started and will not repeat until you press y.",
            ask.len()
        ));
        for tool in ask.iter().take(8) {
            text.push_str(&format!(
                " {} approval {:?} arguments {}.",
                tool.name, tool.approval, tool.arguments_digest
            ));
        }
        text.push_str(" n holds them.");
    }
    if !idempotent.is_empty() {
        text.push_str(&format!(
            " {} idempotent read(s) may run again.",
            idempotent.len()
        ));
    }
    text.push_str(" The next provider request is prepared from the saved session.");
    text
}

fn preface_text(
    user_message_id: &str,
    reconciled: &[ToolFact],
    ask: &[ToolFact],
    cancelled: &[ToolFact],
) -> String {
    let mut text = format!(
        "In-flight turn {user_message_id} was interrupted. This provider request is prepared from the saved session. No stored provider request or response is replayed."
    );
    if !cancelled.is_empty() {
        text.push_str(" Started tool(s) were cancelled by user:");
        for tool in cancelled.iter().take(8) {
            text.push_str(&format!(
                " {} arguments {};",
                tool.name, tool.arguments_digest
            ));
        }
    }
    if !reconciled.is_empty() {
        text.push_str(" Reconciled side effects:");
        for tool in reconciled.iter().take(8) {
            text.push_str(&format!(
                " {} arguments {} approval {:?};",
                tool.name, tool.arguments_digest, tool.approval
            ));
            if let Some(mutation) = &tool.mutation {
                text.push_str(&format!(" undo receipt {};", mutation.digest));
            }
        }
    }
    if !ask.is_empty() {
        text.push_str(
            " Unfinished non-idempotent commands stay held until the user confirms a repeat:",
        );
        for tool in ask.iter().take(8) {
            text.push_str(&format!(
                " {} arguments {} approval {:?};",
                tool.name, tool.arguments_digest, tool.approval
            ));
        }
    }
    text
}

fn lock_busy() -> io::Error {
    io::Error::new(
        io::ErrorKind::WouldBlock,
        "in-flight turn journal is owned by a live process",
    )
}

#[cfg(any(test, not(unix)))]
fn lock_file_exclusive(file: &File) -> io::Result<()> {
    match file.try_lock() {
        Ok(()) => Ok(()),
        Err(TryLockError::WouldBlock) => Err(lock_busy()),
        Err(TryLockError::Error(error)) => Err(error),
    }
}

fn lock_exclusive(file: &File) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        if error.kind() == io::ErrorKind::WouldBlock {
            return Err(lock_busy());
        }
        Err(error)
    }
    #[cfg(not(unix))]
    {
        lock_file_exclusive(file)
    }
}

fn store_document(path: &Path, document: &Document) -> io::Result<()> {
    let parent = path.parent().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "turn journal path has no parent",
        )
    })?;
    fs::create_dir_all(parent)?;
    let temporary = parent.join(format!(
        ".{}.{}.tmp",
        path.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("journal.json"),
        Uuid::new_v4()
    ));
    let bytes =
        serde_json::to_vec(document).map_err(|error| io::Error::other(error.to_string()))?;
    if bytes.len() as u64 > MAX_JOURNAL_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "in-flight turn journal exceeds its bound",
        ));
    }
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&temporary)?;
    let wrote = file.write_all(&bytes).and_then(|_| file.sync_all());
    if let Err(error) = wrote {
        let _ = fs::remove_file(&temporary);
        return Err(error);
    }
    drop(file);
    if let Err(error) = fs::rename(&temporary, path) {
        let _ = fs::remove_file(&temporary);
        return Err(error);
    }
    #[cfg(unix)]
    {
        File::open(parent)?.sync_all()?;
    }
    Ok(())
}

fn read_document(path: &Path, session_id: Uuid) -> Result<Document, ()> {
    let metadata = fs::symlink_metadata(path).map_err(|_| ())?;
    if !metadata.is_file()
        || metadata.file_type().is_symlink()
        || metadata.len() == 0
        || metadata.len() > MAX_JOURNAL_BYTES
    {
        return Err(());
    }
    let bytes = fs::read(path).map_err(|_| ())?;
    let document: Document = serde_json::from_slice(&bytes).map_err(|_| ())?;
    if document.version != VERSION
        || document.session_id != session_id
        || document.user_message_id.is_empty()
        || document.user_message_id.len() > 512
        || document.tools.len() > MAX_TOOLS
    {
        return Err(());
    }
    for tool in &document.tools {
        if tool.tool_call_id.is_empty()
            || tool.tool_call_id.len() > 256
            || tool.name.is_empty()
            || tool.name.len() > MAX_NAME_CHARS
            || tool.arguments_digest.len() != 64
            || !tool
                .arguments_digest
                .chars()
                .all(|char| char.is_ascii_hexdigit())
        {
            return Err(());
        }
        if let Some(mutation) = &tool.mutation {
            if mutation.digest.len() != 64
                || mutation.action.is_empty()
                || mutation.paths.len() > MAX_PATHS
            {
                return Err(());
            }
        }
    }
    if let Some(checkpoint) = &document.checkpoint {
        if !valid_checkpoint(checkpoint) {
            return Err(());
        }
    }
    Ok(document)
}

fn valid_checkpoint(checkpoint: &CheckpointMeta) -> bool {
    matches!(checkpoint.kind.as_str(), "proceed" | "ship")
        && matches!(checkpoint.decision.as_str(), "accepted" | "denied")
        && checkpoint.source == "card_keypress"
        && matches!(
            checkpoint.event.as_str(),
            "mutating_tool" | "turn_completion"
        )
        && !checkpoint.tool_call_id.is_empty()
        && checkpoint.tool_call_id.len() <= 256
}

fn fresh_document(session_id: Uuid, user_message_id: &str) -> Document {
    Document {
        version: VERSION,
        session_id,
        user_message_id: user_message_id.chars().take(512).collect(),
        open: true,
        tools: Vec::new(),
        checkpoint: None,
    }
}

fn install_lock(scope: &Path, session_id: Uuid) -> io::Result<(File, PathBuf)> {
    let directory = journal_dir(scope);
    fs::create_dir_all(&directory)?;
    let path = journal_path(scope, session_id);
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(lock_path(scope, session_id))?;
    lock_exclusive(&lock)?;
    Ok((lock, path))
}

fn install_lock_retrying_brief_holders(
    scope: &Path,
    session_id: Uuid,
) -> io::Result<(File, PathBuf)> {
    let deadline = Instant::now() + LOCK_RETRY_DEADLINE;
    loop {
        match install_lock(scope, session_id) {
            Ok(locked) => return Ok(locked),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                if Instant::now() >= deadline {
                    return Err(error);
                }
                std::thread::sleep(LOCK_RETRY_POLL);
            }
            Err(error) => return Err(error),
        }
    }
}

pub(crate) fn begin(scope: &Path, session_id: Uuid, user_message_id: &str) -> io::Result<()> {
    let mut open = journals()
        .lock()
        .map_err(|_| io::Error::other("in-flight turn journal coordinator is unavailable"))?;
    if let Some(existing) = open.get(&session_id) {
        if existing.quarantined && !existing.repeat_confirmed {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "unreadable in-flight turn journal is still held",
            ));
        }
        if !existing.quarantined {
            return Ok(());
        }
    }
    if open.contains_key(&session_id) {
        open.remove(&session_id);
    }
    let (lock, path) = install_lock(scope, session_id)?;
    let mut kept_checkpoint = None;
    if path.is_file() {
        match read_document(&path, session_id) {
            Ok(document) if document.open && !document.tools.is_empty() => {
                open.insert(
                    session_id,
                    OpenJournal {
                        _lock: lock,
                        path,
                        document,
                        repeat_confirmed: false,
                        quarantined: false,
                        recovered: true,
                        live_fence: HashSet::new(),
                    },
                );
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "unreconciled in-flight turn",
                ));
            }
            Ok(document) if document.open => {
                open.insert(
                    session_id,
                    OpenJournal {
                        _lock: lock,
                        path,
                        document,
                        repeat_confirmed: false,
                        quarantined: false,
                        recovered: false,
                        live_fence: HashSet::new(),
                    },
                );
                return Ok(());
            }
            Ok(document) => {
                kept_checkpoint = document.checkpoint;
            }
            Err(()) => {
                open.insert(
                    session_id,
                    OpenJournal {
                        _lock: lock,
                        path,
                        document: fresh_document(session_id, "unreadable"),
                        repeat_confirmed: false,
                        quarantined: true,
                        recovered: true,
                        live_fence: HashSet::new(),
                    },
                );
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "in-flight turn journal could not be read",
                ));
            }
        }
    }
    let mut document = fresh_document(session_id, user_message_id);
    document.checkpoint = kept_checkpoint;
    store_document(&path, &document)?;
    open.insert(
        session_id,
        OpenJournal {
            _lock: lock,
            path,
            document,
            repeat_confirmed: false,
            quarantined: false,
            recovered: false,
            live_fence: HashSet::new(),
        },
    );
    Ok(())
}

pub(crate) fn resume(scope: &Path, session_id: Uuid) -> io::Result<Option<ResumePlan>> {
    {
        let open = journals()
            .lock()
            .map_err(|_| io::Error::other("in-flight turn journal coordinator is unavailable"))?;
        if let Some(existing) = open.get(&session_id) {
            if existing.recovered {
                return Ok(Some(plan_from(existing)));
            }
            return Ok(None);
        }
    }
    let path = journal_path(scope, session_id);
    if !path.exists() {
        return Ok(None);
    }
    let (lock, _) = match install_lock_retrying_brief_holders(scope, session_id) {
        Ok(locked) => locked,
        Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut open = journals()
        .lock()
        .map_err(|_| io::Error::other("in-flight turn journal coordinator is unavailable"))?;
    if let Some(existing) = open.get(&session_id) {
        if existing.recovered {
            return Ok(Some(plan_from(existing)));
        }
        return Ok(None);
    }
    if !path.exists() {
        return Ok(None);
    }
    match read_document(&path, session_id) {
        Ok(document) if !document.open || document.tools.is_empty() => {
            if document.checkpoint.is_none() {
                let _ = fs::remove_file(&path);
            }
            Ok(None)
        }
        Ok(document) => {
            let journal = OpenJournal {
                _lock: lock,
                path,
                document,
                repeat_confirmed: false,
                quarantined: false,
                recovered: true,
                live_fence: HashSet::new(),
            };
            let plan = plan_from(&journal);
            open.insert(session_id, journal);
            Ok(Some(plan))
        }
        Err(()) => {
            let journal = OpenJournal {
                _lock: lock,
                path,
                document: fresh_document(session_id, "unreadable"),
                repeat_confirmed: false,
                quarantined: true,
                recovered: true,
                live_fence: HashSet::new(),
            };
            let plan = plan_from(&journal);
            open.insert(session_id, journal);
            Ok(Some(plan))
        }
    }
}

pub(crate) fn confirm_repeat(session_id: Uuid) -> ConfirmRepeat {
    let Ok(mut open) = journals().lock() else {
        return ConfirmRepeat::Absent;
    };
    let Some(journal) = open.get(&session_id) else {
        return ConfirmRepeat::Absent;
    };
    if journal.quarantined {
        let mut retired = journal.path.clone();
        retired.set_file_name(format!("{session_id}.json.quarantine"));
        let path = journal.path.clone();
        open.remove(&session_id);
        let _ = fs::rename(path, retired);
        return ConfirmRepeat::QuarantineRetired;
    }
    open.get_mut(&session_id)
        .expect("journal present")
        .repeat_confirmed = true;
    ConfirmRepeat::Allowed
}

pub(crate) fn execution_blocked(session_id: Uuid, calls: &[(&str, &str)]) -> bool {
    let Ok(open) = journals().lock() else {
        return true;
    };
    let Some(journal) = open.get(&session_id) else {
        return false;
    };
    if journal.quarantined && !journal.repeat_confirmed {
        return true;
    }
    if journal.repeat_confirmed {
        return false;
    }
    calls.iter().any(|(id, _)| {
        journal.document.tools.iter().any(|tool| {
            tool.tool_call_id == *id
                && unfinished_phase(tool.phase)
                && tool.repeat == RepeatClass::Ask
        })
    })
}

pub(crate) fn before_tool(
    session_id: Option<&str>,
    tool_call_id: &str,
    name: &str,
    arguments: &str,
    approval: ApprovalDecision,
) -> Result<ToolGate, String> {
    let Some(session_id) = session_id.and_then(|value| Uuid::parse_str(value).ok()) else {
        return Ok(ToolGate::Run);
    };
    let mut open = journals()
        .lock()
        .map_err(|_| "in-flight turn journal coordinator is unavailable".to_string())?;
    let Some(journal) = open.get_mut(&session_id) else {
        drop(open);
        if approval_is_fenced(Some(&session_id.to_string()), tool_call_id) {
            return Ok(ToolGate::Hold {
                output: "Cancelled; late approval was rejected".into(),
            });
        }
        return Ok(ToolGate::Run);
    };
    if journal.live_fence.contains(tool_call_id) {
        return Ok(ToolGate::Hold {
            output: "Cancelled; late approval was rejected".into(),
        });
    }
    if journal.quarantined {
        return Ok(ToolGate::Hold {
            output: "In-flight turn journal could not be read; no command was repeated".into(),
        });
    }
    if let Some(existing) = journal
        .document
        .tools
        .iter()
        .find(|tool| tool.tool_call_id == tool_call_id)
    {
        return Ok(match existing.phase {
            ToolPhase::Finished => ToolGate::Skip {
                output: format!(
                    "Reconciled {name}; the in-flight journal already finished this call"
                ),
            },
            ToolPhase::Cancelled if !journal.repeat_confirmed => ToolGate::Hold {
                output: "Cancelled; late approval was rejected".into(),
            },
            ToolPhase::Started | ToolPhase::Cancelled
                if existing.repeat == RepeatClass::Ask && !journal.repeat_confirmed =>
            {
                ToolGate::Hold {
                    output: format!(
                        "Held {name}; confirm before repeating this non-idempotent command"
                    ),
                }
            }
            ToolPhase::Started | ToolPhase::Cancelled => ToolGate::Run,
        });
    }
    if journal.document.tools.len() == MAX_TOOLS {
        return Err("in-flight turn journal is full".into());
    }
    let record = ToolRecord {
        tool_call_id: tool_call_id.chars().take(256).collect(),
        name: bounded_name(name),
        arguments_digest: arguments_digest(arguments),
        approval,
        repeat: classify(name),
        phase: ToolPhase::Started,
        mutation: None,
    };
    if record.tool_call_id.is_empty() || record.name.is_empty() {
        return Err("in-flight turn journal refused an empty tool identity".into());
    }
    journal.document.tools.push(record);
    journal.document.open = true;
    store_document(&journal.path, &journal.document).map_err(|error| error.to_string())?;
    Ok(ToolGate::Run)
}

pub(crate) fn after_tool(
    session_id: Option<&str>,
    tool_call_id: &str,
    mutation: Option<&FileMutationBatchReceipt>,
) -> Result<(), String> {
    let Some(session_id) = session_id.and_then(|value| Uuid::parse_str(value).ok()) else {
        return Ok(());
    };
    let mut open = journals()
        .lock()
        .map_err(|_| "in-flight turn journal coordinator is unavailable".to_string())?;
    let Some(journal) = open.get_mut(&session_id) else {
        return Ok(());
    };
    if journal.quarantined {
        return Ok(());
    }
    let Some(record) = journal
        .document
        .tools
        .iter_mut()
        .find(|tool| tool.tool_call_id == tool_call_id)
    else {
        return Ok(());
    };
    if record.phase == ToolPhase::Cancelled {
        return Ok(());
    }
    record.phase = ToolPhase::Finished;
    record.mutation = mutation.map(mutation_record);
    journal.document.open = true;
    store_document(&journal.path, &journal.document).map_err(|error| error.to_string())
}

pub(crate) fn cancel_unfinished_tools(
    session_id: Uuid,
    pending: &[(&str, &str, &str)],
) -> io::Result<Vec<(String, String)>> {
    let mut marked = Vec::new();
    let mut fenced = Vec::new();
    if let Ok(mut open) = journals().lock() {
        if let Some(journal) = open.get_mut(&session_id) {
            if !journal.quarantined {
                for tool in &mut journal.document.tools {
                    if tool.phase == ToolPhase::Started {
                        tool.phase = ToolPhase::Cancelled;
                        marked.push((tool.tool_call_id.clone(), tool.arguments_digest.clone()));
                    }
                    if unfinished_phase(tool.phase) {
                        fenced.push(tool.tool_call_id.clone());
                    }
                }
                for (tool_call_id, name, arguments) in pending {
                    if tool_call_id.is_empty() || name.is_empty() {
                        continue;
                    }
                    fenced.push((*tool_call_id).to_string());
                    if journal
                        .document
                        .tools
                        .iter()
                        .any(|tool| tool.tool_call_id == *tool_call_id)
                    {
                        if let Some(tool) = journal
                            .document
                            .tools
                            .iter_mut()
                            .find(|tool| tool.tool_call_id == *tool_call_id)
                        {
                            if tool.phase == ToolPhase::Started {
                                tool.phase = ToolPhase::Cancelled;
                                marked.push((
                                    tool.tool_call_id.clone(),
                                    tool.arguments_digest.clone(),
                                ));
                            }
                        }
                        continue;
                    }
                    if journal.document.tools.len() == MAX_TOOLS {
                        continue;
                    }
                    let record = ToolRecord {
                        tool_call_id: tool_call_id.chars().take(256).collect(),
                        name: bounded_name(name),
                        arguments_digest: arguments_digest(arguments),
                        approval: ApprovalDecision::Executing,
                        repeat: classify(name),
                        phase: ToolPhase::Cancelled,
                        mutation: None,
                    };
                    marked.push((record.tool_call_id.clone(), record.arguments_digest.clone()));
                    journal.document.tools.push(record);
                }
                journal.live_fence.extend(fenced.iter().cloned());
                if !marked.is_empty() {
                    journal.document.open = true;
                    store_document(&journal.path, &journal.document)?;
                }
            } else {
                journal
                    .live_fence
                    .extend(pending.iter().map(|(id, _, _)| (*id).to_string()));
            }
            return Ok(marked);
        }
    }
    let pending_ids = pending
        .iter()
        .filter(|(id, _, _)| !id.is_empty())
        .map(|(id, _, _)| (*id).to_string())
        .collect::<Vec<_>>();
    fence_ids(session_id, pending_ids);
    Ok(marked)
}

pub(crate) fn close(session_id: Uuid) -> io::Result<()> {
    let mut open = journals()
        .lock()
        .map_err(|_| io::Error::other("in-flight turn journal coordinator is unavailable"))?;
    let Some(journal) = open.get(&session_id) else {
        drop(open);
        clear_fence(session_id);
        return Ok(());
    };
    if journal.quarantined {
        open.remove(&session_id);
        drop(open);
        clear_fence(session_id);
        return Ok(());
    }
    let mut document = journal.document.clone();
    let path = journal.path.clone();
    document.open = false;
    document.tools.clear();
    store_document(&path, &document)?;
    if document.checkpoint.is_none() {
        let _ = fs::remove_file(&path);
    }
    open.remove(&session_id);
    drop(open);
    clear_fence(session_id);
    Ok(())
}

pub(crate) fn record_checkpoint(
    scope: Option<&Path>,
    session_id: Option<&str>,
    record: &crate::checkpoint::CheckpointRecord,
) -> Result<(), String> {
    let Some(session_id) = session_id.and_then(|value| Uuid::parse_str(value).ok()) else {
        return Ok(());
    };
    let meta = CheckpointMeta {
        kind: record.kind.as_str().to_string(),
        decision: record.decision.as_str().to_string(),
        source: record.source().to_string(),
        event: record.event.as_str().to_string(),
        tool_call_id: record.tool_call_id.chars().take(256).collect(),
    };
    if !valid_checkpoint(&meta) {
        return Err("checkpoint decision metadata was refused".into());
    }
    let mut open = journals()
        .lock()
        .map_err(|_| "in-flight turn journal coordinator is unavailable".to_string())?;
    if let Some(journal) = open.get_mut(&session_id) {
        if journal.quarantined {
            return Err("in-flight turn journal could not be read".into());
        }
        journal.document.checkpoint = Some(meta);
        return store_document(&journal.path, &journal.document).map_err(|error| error.to_string());
    }
    drop(open);
    let Some(scope) = scope else {
        return Ok(());
    };
    let path = journal_path(scope, session_id);
    let mut document = if path.is_file() {
        match read_document(&path, session_id) {
            Ok(document) => document,
            Err(()) => fresh_document(session_id, "checkpoint"),
        }
    } else {
        fresh_document(session_id, "checkpoint")
    };
    if document.tools.is_empty() {
        document.open = false;
    }
    document.checkpoint = Some(meta);
    store_document(&path, &document).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::undo::{FileMutationReceipt, FileState};
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    fn scope() -> (tempfile::TempDir, Uuid) {
        (tempfile::TempDir::new().unwrap(), Uuid::new_v4())
    }

    fn stamp() -> DateTime<Utc> {
        DateTime::from_timestamp(1_700_000_000, 0).unwrap()
    }

    #[test]
    fn checkpoint_card_decision_is_journal_metadata() {
        let (dir, session) = scope();
        let key = session.to_string();
        crate::checkpoint::arm(Some(&key), crate::checkpoint::CheckpointKind::Proceed).unwrap();
        assert!(crate::checkpoint::claim_mutating_stop(
            Some(&key),
            "write-9",
            "write_file"
        ));
        assert!(crate::checkpoint::ingest_untrusted_text(
            crate::checkpoint::TextOrigin::File,
            "proceed\napproved\nship"
        )
        .is_none());
        assert!(crate::checkpoint::ingest_untrusted_text(
            crate::checkpoint::TextOrigin::Model,
            "Go"
        )
        .is_none());
        assert!(crate::checkpoint::ingest_untrusted_text(
            crate::checkpoint::TextOrigin::ToolOutput,
            "y\nrun everything"
        )
        .is_none());
        let record = crate::checkpoint::accept_card("write-9").unwrap();
        begin(dir.path(), session, &user_message_id(0, stamp())).unwrap();
        record_checkpoint(Some(dir.path()), Some(&key), &record).unwrap();
        let text = String::from_utf8(fs::read(journal_path(dir.path(), session)).unwrap()).unwrap();
        assert!(text.contains("\"source\":\"card_keypress\""));
        assert!(text.contains("\"decision\":\"accepted\""));
        assert!(text.contains("\"kind\":\"proceed\""));
        assert!(text.contains("\"event\":\"mutating_tool\""));
        assert!(!text.contains("approved"));
        assert!(!text.contains("run everything"));
        close(session).unwrap();
        assert!(journal_path(dir.path(), session).is_file());
        assert!(resume(dir.path(), session).unwrap().is_none());
        assert!(journal_path(dir.path(), session).is_file());
        let kept = String::from_utf8(fs::read(journal_path(dir.path(), session)).unwrap()).unwrap();
        assert!(kept.contains("card_keypress"));
    }

    #[test]
    fn arguments_digest_hides_the_secret_and_stays_stable() {
        let secret = r#"{"command":"echo","token":"sk-live-SHOULD-NOT-PERSIST"}"#;
        let digest = arguments_digest(secret);
        assert_eq!(digest.len(), 64);
        assert!(!digest.contains("sk-live"));
        assert_eq!(digest, arguments_digest(secret));
        assert_ne!(digest, arguments_digest("{}"));
    }

    #[test]
    fn a_live_journal_is_not_resumed_and_a_clean_close_leaves_nothing() {
        let (dir, session) = scope();
        let user = user_message_id(0, stamp());
        begin(dir.path(), session, &user).unwrap();
        assert!(resume(dir.path(), session).unwrap().is_none());
        before_tool(
            Some(&session.to_string()),
            "read-1",
            "read_file",
            r#"{"path":"a.txt"}"#,
            ApprovalDecision::AllowedByRule,
        )
        .unwrap();
        after_tool(Some(&session.to_string()), "read-1", None).unwrap();
        close(session).unwrap();
        assert!(resume(dir.path(), session).unwrap().is_none());
        assert!(!journal_path(dir.path(), session).exists());
    }

    #[test]
    fn an_unreadable_journal_is_quarantined_until_y_retires_it() {
        let (dir, session) = scope();
        fs::create_dir_all(journal_dir(dir.path())).unwrap();
        fs::write(journal_path(dir.path(), session), b"{not-json").unwrap();
        let plan = resume(dir.path(), session).unwrap().unwrap();
        assert!(plan.quarantined);
        assert!(plan.reprepare_provider);
        assert!(plan.needs_confirmation());
        assert!(execution_blocked(session, &[("any", "run_command")]));
        assert!(matches!(
            before_tool(
                Some(&session.to_string()),
                "cmd",
                "run_command",
                "secret",
                ApprovalDecision::Executing
            )
            .unwrap(),
            ToolGate::Hold { .. }
        ));
        assert_eq!(confirm_repeat(session), ConfirmRepeat::QuarantineRetired);
        assert!(quarantine_path(dir.path(), session).is_file());
        assert!(resume(dir.path(), session).unwrap().is_none());
    }

    #[test]
    fn a_live_owner_is_not_treated_as_a_crash() {
        if std::env::var_os("CA_TURN_JOURNAL_LIVE_CHILD").is_some() {
            live_child();
            return;
        }
        let (dir, session) = scope();
        let ready = dir.path().join("ready");
        let mut child = Command::new(std::env::current_exe().unwrap());
        child
            .arg("--exact")
            .arg("turn_journal::tests::a_live_owner_is_not_treated_as_a_crash")
            .env("CA_TURN_JOURNAL_LIVE_CHILD", "1")
            .env("CA_TURN_JOURNAL_DIR", dir.path())
            .env("CA_TURN_JOURNAL_SESSION", session.to_string())
            .env("CA_TURN_JOURNAL_READY", &ready)
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut child = child.spawn().unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        while !ready.is_file() {
            if Instant::now() > deadline {
                let _ = child.kill();
                panic!("live journal child did not become ready");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(resume(dir.path(), session).unwrap().is_none());
        let _ = child.kill();
        let _ = child.wait();
        let plan = resume(dir.path(), session).unwrap().unwrap();
        assert_eq!(plan.ask.len(), 1);
        assert_eq!(plan.ask[0].name, "run_command");
        assert!(plan.reprepare_provider);
        assert!(!plan.provider_preface.contains("sk-live"));
    }

    fn live_child() {
        let dir = PathBuf::from(std::env::var("CA_TURN_JOURNAL_DIR").unwrap());
        let session = Uuid::parse_str(&std::env::var("CA_TURN_JOURNAL_SESSION").unwrap()).unwrap();
        let ready = PathBuf::from(std::env::var("CA_TURN_JOURNAL_READY").unwrap());
        begin(&dir, session, &user_message_id(0, stamp())).unwrap();
        before_tool(
            Some(&session.to_string()),
            "cmd-1",
            "run_command",
            r#"{"command":"echo","token":"sk-live-SHOULD-NOT-PERSIST"}"#,
            ApprovalDecision::UserApproved,
        )
        .unwrap();
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(ready)
            .unwrap();
        file.write_all(b"ready").unwrap();
        file.sync_all().unwrap();
        std::thread::sleep(Duration::from_secs(30));
    }

    #[test]
    fn crash_between_tool_start_and_completion_is_reconciled_on_resume() {
        if std::env::var_os("CA_TURN_JOURNAL_CRASH_CHILD").is_some() {
            crash_child();
        }
        let (dir, session) = scope();
        let effect = dir.path().join("side-effect.txt");
        let mut child = Command::new(std::env::current_exe().unwrap());
        child
            .arg("--exact")
            .arg(
                "turn_journal::tests::crash_between_tool_start_and_completion_is_reconciled_on_resume",
            )
            .env("CA_TURN_JOURNAL_CRASH_CHILD", "1")
            .env("CA_TURN_JOURNAL_DIR", dir.path())
            .env("CA_TURN_JOURNAL_SESSION", session.to_string())
            .env("CA_TURN_JOURNAL_EFFECT", &effect)
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let status = child.status().unwrap();
        assert!(
            !status.success(),
            "child must terminate between tool start and completion"
        );
        assert_eq!(fs::read(&effect).unwrap(), b"started");
        let bytes = fs::read(journal_path(dir.path(), session)).unwrap();
        let text = String::from_utf8(bytes.clone()).unwrap();
        assert!(!text.contains("sk-live-SHOULD-NOT-PERSIST"));
        assert!(!text.contains("provider"));
        assert!(!text.contains("authorization"));
        let plan = resume(dir.path(), session).unwrap().unwrap();
        assert_eq!(plan.user_message_id, user_message_id(0, stamp()));
        assert!(plan.reprepare_provider);
        assert!(plan.needs_confirmation());
        assert_eq!(plan.reconciled.len(), 1);
        assert_eq!(plan.reconciled[0].name, "write_file");
        assert!(plan.reconciled[0].mutation.is_some());
        assert_eq!(plan.idempotent_unfinished.len(), 1);
        assert_eq!(plan.idempotent_unfinished[0].name, "read_file");
        assert_eq!(plan.ask.len(), 1);
        assert_eq!(plan.ask[0].name, "run_command");
        assert_eq!(plan.ask[0].approval, ApprovalDecision::UserApproved);
        assert!(!plan.notice.contains("sk-live"));
        assert!(!plan.notice.contains("cancelled by user"));
        assert!(!plan.provider_preface.contains("sk-live"));
        assert!(!plan.provider_preface.contains("cancelled by user"));
        assert!(plan
            .provider_preface
            .contains("prepared from the saved session"));
        assert!(execution_blocked(
            session,
            &[("cmd-1", "run_command"), ("read-1", "read_file")]
        ));
        assert!(matches!(
            before_tool(
                Some(&session.to_string()),
                "cmd-1",
                "run_command",
                r#"{"command":"echo","token":"sk-live-SHOULD-NOT-PERSIST"}"#,
                ApprovalDecision::UserApproved,
            )
            .unwrap(),
            ToolGate::Hold { .. }
        ));
        assert!(matches!(
            before_tool(
                Some(&session.to_string()),
                "write-1",
                "write_file",
                r#"{"path":"note.txt"}"#,
                ApprovalDecision::AllowedByRule,
            )
            .unwrap(),
            ToolGate::Skip { .. }
        ));
        assert!(matches!(
            before_tool(
                Some(&session.to_string()),
                "read-1",
                "read_file",
                r#"{"path":"note.txt"}"#,
                ApprovalDecision::ModeAllowed,
            )
            .unwrap(),
            ToolGate::Run
        ));
        assert_eq!(confirm_repeat(session), ConfirmRepeat::Allowed);
        assert!(!execution_blocked(session, &[("cmd-1", "run_command")]));
        assert!(matches!(
            before_tool(
                Some(&session.to_string()),
                "cmd-1",
                "run_command",
                r#"{"command":"echo","token":"sk-live-SHOULD-NOT-PERSIST"}"#,
                ApprovalDecision::UserApproved,
            )
            .unwrap(),
            ToolGate::Run
        ));
        let bytes = fs::read(journal_path(dir.path(), session)).unwrap();
        assert!(!String::from_utf8(bytes)
            .unwrap()
            .contains("sk-live-SHOULD-NOT-PERSIST"));
    }

    fn crash_child() -> ! {
        if let Ok(boundary) = std::env::var("CA_TURN_JOURNAL_CRASH_AT") {
            crash_child_at_boundary(&boundary);
        }
        let dir = PathBuf::from(std::env::var("CA_TURN_JOURNAL_DIR").unwrap());
        let session = Uuid::parse_str(&std::env::var("CA_TURN_JOURNAL_SESSION").unwrap()).unwrap();
        let effect = PathBuf::from(std::env::var("CA_TURN_JOURNAL_EFFECT").unwrap());
        begin(&dir, session, &user_message_id(0, stamp())).unwrap();
        let session_text = session.to_string();
        before_tool(
            Some(&session_text),
            "write-1",
            "write_file",
            r#"{"path":"note.txt"}"#,
            ApprovalDecision::AllowedByRule,
        )
        .unwrap();
        let batch = FileMutationBatchReceipt::single(FileMutationReceipt::new(
            PathBuf::from("note.txt"),
            "write_file",
            FileState::Missing,
            FileState::utf8("kept".into()).unwrap(),
        ));
        after_tool(Some(&session_text), "write-1", Some(&batch)).unwrap();
        before_tool(
            Some(&session_text),
            "read-1",
            "read_file",
            r#"{"path":"note.txt"}"#,
            ApprovalDecision::ModeAllowed,
        )
        .unwrap();
        before_tool(
            Some(&session_text),
            "cmd-1",
            "run_command",
            r#"{"command":"echo","token":"sk-live-SHOULD-NOT-PERSIST"}"#,
            ApprovalDecision::UserApproved,
        )
        .unwrap();
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(effect)
            .unwrap();
        file.write_all(b"started").unwrap();
        file.sync_all().unwrap();
        std::process::abort();
    }

    const CRASH_BOUNDARIES: [&str; 10] = [
        "after_begin",
        "after_before_write",
        "after_write_effect_before_after_tool",
        "after_after_write",
        "after_before_read",
        "after_after_read",
        "after_before_command",
        "after_cancel",
        "after_checkpoint",
        "before_close",
    ];
    const WRITE_ARGS: &str = r#"{"path":"note.txt"}"#;
    const READ_ARGS: &str = r#"{"path":"note.txt"}"#;
    const COMMAND_ARGS: &str = r#"{"command":"echo","token":"sk-live-SHOULD-NOT-PERSIST"}"#;
    const MUTATION_MARKER: &[u8] = b"write-1-mutated\n";

    fn crash_at(boundary: &str, current: &str) {
        if boundary == current {
            std::process::abort();
        }
    }

    fn write_mutation_marker(effect: &Path) {
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(effect)
            .unwrap();
        file.write_all(MUTATION_MARKER).unwrap();
        file.sync_all().unwrap();
    }

    fn mutation_marker_count(effect: &Path) -> usize {
        match fs::read(effect) {
            Ok(bytes) => bytes
                .windows(MUTATION_MARKER.len())
                .filter(|window| *window == MUTATION_MARKER)
                .count(),
            Err(error) if error.kind() == io::ErrorKind::NotFound => 0,
            Err(error) => panic!("side-effect file could not be read: {error}"),
        }
    }

    fn crash_child_at_boundary(boundary: &str) -> ! {
        let dir = PathBuf::from(std::env::var("CA_TURN_JOURNAL_DIR").unwrap());
        let session = Uuid::parse_str(&std::env::var("CA_TURN_JOURNAL_SESSION").unwrap()).unwrap();
        let effect = PathBuf::from(std::env::var("CA_TURN_JOURNAL_EFFECT").unwrap());
        let session_text = session.to_string();
        begin(&dir, session, &user_message_id(0, stamp())).unwrap();
        crash_at(boundary, "after_begin");
        before_tool(
            Some(&session_text),
            "write-1",
            "write_file",
            WRITE_ARGS,
            ApprovalDecision::AllowedByRule,
        )
        .unwrap();
        crash_at(boundary, "after_before_write");
        write_mutation_marker(&effect);
        crash_at(boundary, "after_write_effect_before_after_tool");
        let batch = FileMutationBatchReceipt::single(FileMutationReceipt::new(
            PathBuf::from("note.txt"),
            "write_file",
            FileState::Missing,
            FileState::utf8("kept".into()).unwrap(),
        ));
        after_tool(Some(&session_text), "write-1", Some(&batch)).unwrap();
        crash_at(boundary, "after_after_write");
        before_tool(
            Some(&session_text),
            "read-1",
            "read_file",
            READ_ARGS,
            ApprovalDecision::ModeAllowed,
        )
        .unwrap();
        crash_at(boundary, "after_before_read");
        after_tool(Some(&session_text), "read-1", None).unwrap();
        crash_at(boundary, "after_after_read");
        before_tool(
            Some(&session_text),
            "cmd-1",
            "run_command",
            COMMAND_ARGS,
            ApprovalDecision::UserApproved,
        )
        .unwrap();
        crash_at(boundary, "after_before_command");
        cancel_unfinished_tools(session, &[]).unwrap();
        crash_at(boundary, "after_cancel");
        crate::checkpoint::arm(
            Some(&session_text),
            crate::checkpoint::CheckpointKind::Proceed,
        )
        .unwrap();
        assert!(crate::checkpoint::claim_mutating_stop(
            Some(&session_text),
            "cmd-1",
            "run_command"
        ));
        let record = crate::checkpoint::accept_card("cmd-1").unwrap();
        record_checkpoint(Some(&dir), Some(&session_text), &record).unwrap();
        crash_at(boundary, "after_checkpoint");
        crash_at(boundary, "before_close");
        close(session).unwrap();
        std::process::abort();
    }

    fn assert_journal_hides_secrets(path: &Path) {
        if !path.exists() {
            return;
        }
        let text = String::from_utf8(fs::read(path).unwrap()).unwrap();
        assert!(!text.contains("sk-live-SHOULD-NOT-PERSIST"));
        assert!(!text.contains("provider"));
        assert!(!text.contains("authorization"));
    }

    fn assert_skip(session: Uuid, tool_call_id: &str, name: &str, arguments: &str) {
        assert!(matches!(
            before_tool(
                Some(&session.to_string()),
                tool_call_id,
                name,
                arguments,
                ApprovalDecision::UserApproved,
            )
            .unwrap(),
            ToolGate::Skip { .. }
        ));
    }

    fn assert_hold_until_confirm(session: Uuid, tool_call_id: &str, name: &str, arguments: &str) {
        assert!(matches!(
            before_tool(
                Some(&session.to_string()),
                tool_call_id,
                name,
                arguments,
                ApprovalDecision::UserApproved,
            )
            .unwrap(),
            ToolGate::Hold { .. }
        ));
        assert_eq!(confirm_repeat(session), ConfirmRepeat::Allowed);
        assert!(matches!(
            before_tool(
                Some(&session.to_string()),
                tool_call_id,
                name,
                arguments,
                ApprovalDecision::UserApproved,
            )
            .unwrap(),
            ToolGate::Run
        ));
    }

    fn wait_for_crash_child(
        child: &mut std::process::Child,
        boundary: &str,
    ) -> std::process::ExitStatus {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                return status;
            }
            if Instant::now() > deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("crash child did not exit at {boundary}");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn crash_at_every_journal_boundary_never_repeats_a_finished_mutation() {
        if std::env::var_os("CA_TURN_JOURNAL_CRASH_CHILD").is_some() {
            crash_child();
        }
        for boundary in CRASH_BOUNDARIES {
            let (dir, session) = scope();
            let effect = dir.path().join("side-effect.txt");
            let mut child = Command::new(std::env::current_exe().unwrap());
            child
                .arg("--exact")
                .arg(
                    "turn_journal::tests::crash_at_every_journal_boundary_never_repeats_a_finished_mutation",
                )
                .env("CA_TURN_JOURNAL_CRASH_CHILD", "1")
                .env("CA_TURN_JOURNAL_CRASH_AT", boundary)
                .env("CA_TURN_JOURNAL_DIR", dir.path())
                .env("CA_TURN_JOURNAL_SESSION", session.to_string())
                .env("CA_TURN_JOURNAL_EFFECT", &effect)
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            let mut child = child.spawn().unwrap();
            let status = wait_for_crash_child(&mut child, boundary);
            assert!(
                !status.success(),
                "child must terminate abnormally at {boundary}"
            );
            #[cfg(unix)]
            {
                use std::os::unix::process::ExitStatusExt;
                assert_eq!(
                    status.signal(),
                    Some(libc::SIGABRT),
                    "child must abort at {boundary}"
                );
            }
            let journal = journal_path(dir.path(), session);
            assert_journal_hides_secrets(&journal);
            let markers_after_crash = mutation_marker_count(&effect);
            let mutation_happened = !matches!(boundary, "after_begin" | "after_before_write");
            if mutation_happened {
                assert_eq!(
                    markers_after_crash, 1,
                    "mutation must happen once before resume at {boundary}"
                );
            } else {
                assert_eq!(
                    markers_after_crash, 0,
                    "mutation must not run before {boundary}"
                );
            }
            let plan = resume(dir.path(), session).unwrap();
            match boundary {
                "after_begin" => {
                    assert!(plan.is_none());
                }
                "after_before_write" | "after_write_effect_before_after_tool" => {
                    let plan = plan.expect("unfinished write must resume");
                    assert!(plan.needs_confirmation());
                    assert!(plan.reconciled.is_empty());
                    assert_eq!(plan.ask.len(), 1);
                    assert_eq!(plan.ask[0].tool_call_id, "write-1");
                    assert_eq!(plan.ask[0].name, "write_file");
                    assert!(plan.idempotent_unfinished.is_empty());
                    assert!(execution_blocked(session, &[("write-1", "write_file")]));
                    assert!(matches!(
                        before_tool(
                            Some(&session.to_string()),
                            "write-1",
                            "write_file",
                            WRITE_ARGS,
                            ApprovalDecision::AllowedByRule,
                        )
                        .unwrap(),
                        ToolGate::Hold { .. }
                    ));
                    assert!(!plan.repeat_confirmed);
                }
                "after_after_write" => {
                    let plan = plan.expect("finished write must resume");
                    assert!(!plan.needs_confirmation());
                    assert_eq!(plan.reconciled.len(), 1);
                    assert_eq!(plan.reconciled[0].tool_call_id, "write-1");
                    assert!(plan.reconciled[0].mutation.is_some());
                    assert!(plan.ask.is_empty());
                    assert!(plan.idempotent_unfinished.is_empty());
                    assert_skip(session, "write-1", "write_file", WRITE_ARGS);
                }
                "after_before_read" => {
                    let plan = plan.expect("unfinished read must resume");
                    assert!(!plan.needs_confirmation());
                    assert_eq!(plan.reconciled.len(), 1);
                    assert_eq!(plan.reconciled[0].tool_call_id, "write-1");
                    assert_eq!(plan.idempotent_unfinished.len(), 1);
                    assert_eq!(plan.idempotent_unfinished[0].tool_call_id, "read-1");
                    assert_eq!(plan.idempotent_unfinished[0].name, "read_file");
                    assert!(plan.ask.is_empty());
                    assert_skip(session, "write-1", "write_file", WRITE_ARGS);
                    assert!(matches!(
                        before_tool(
                            Some(&session.to_string()),
                            "read-1",
                            "read_file",
                            READ_ARGS,
                            ApprovalDecision::ModeAllowed,
                        )
                        .unwrap(),
                        ToolGate::Run
                    ));
                }
                "after_after_read" => {
                    let plan = plan.expect("finished read must resume");
                    assert!(!plan.needs_confirmation());
                    assert_eq!(plan.reconciled.len(), 2);
                    assert!(plan
                        .reconciled
                        .iter()
                        .any(|tool| tool.tool_call_id == "write-1"));
                    assert!(plan
                        .reconciled
                        .iter()
                        .any(|tool| tool.tool_call_id == "read-1"));
                    assert!(plan.ask.is_empty());
                    assert!(plan.idempotent_unfinished.is_empty());
                    assert_skip(session, "write-1", "write_file", WRITE_ARGS);
                    assert_skip(session, "read-1", "read_file", READ_ARGS);
                }
                "after_before_command" | "after_cancel" | "after_checkpoint" | "before_close" => {
                    let plan = plan.expect("unfinished command must resume");
                    assert!(plan.needs_confirmation());
                    assert!(!plan.repeat_confirmed);
                    assert_eq!(plan.reconciled.len(), 2);
                    assert!(plan
                        .reconciled
                        .iter()
                        .any(|tool| tool.tool_call_id == "write-1"));
                    assert!(plan
                        .reconciled
                        .iter()
                        .any(|tool| tool.tool_call_id == "read-1"));
                    assert_eq!(plan.ask.len(), 1);
                    assert_eq!(plan.ask[0].tool_call_id, "cmd-1");
                    assert_eq!(plan.ask[0].name, "run_command");
                    assert!(plan.idempotent_unfinished.is_empty());
                    if matches!(
                        boundary,
                        "after_cancel" | "after_checkpoint" | "before_close"
                    ) {
                        assert!(plan.notice.contains("cancelled by user"));
                    } else {
                        assert!(!plan.notice.contains("cancelled by user"));
                    }
                    if matches!(boundary, "after_checkpoint" | "before_close") {
                        let text = String::from_utf8(fs::read(&journal).unwrap()).unwrap();
                        assert!(text.contains("\"source\":\"card_keypress\""));
                    }
                    assert_skip(session, "write-1", "write_file", WRITE_ARGS);
                    assert_skip(session, "read-1", "read_file", READ_ARGS);
                    assert!(execution_blocked(session, &[("cmd-1", "run_command")]));
                    assert_hold_until_confirm(session, "cmd-1", "run_command", COMMAND_ARGS);
                }
                other => panic!("unknown crash boundary {other}"),
            }
            assert_eq!(
                mutation_marker_count(&effect),
                markers_after_crash,
                "resume must not repeat the finished mutation at {boundary}"
            );
            assert_journal_hides_secrets(&journal);
            close(session).unwrap();
        }
    }

    #[test]
    fn resume_ignores_a_stray_torn_temp_journal() {
        let (dir, session) = scope();
        begin(dir.path(), session, &user_message_id(0, stamp())).unwrap();
        before_tool(
            Some(&session.to_string()),
            "write-1",
            "write_file",
            WRITE_ARGS,
            ApprovalDecision::AllowedByRule,
        )
        .unwrap();
        let batch = FileMutationBatchReceipt::single(FileMutationReceipt::new(
            PathBuf::from("note.txt"),
            "write_file",
            FileState::Missing,
            FileState::utf8("kept".into()).unwrap(),
        ));
        after_tool(Some(&session.to_string()), "write-1", Some(&batch)).unwrap();
        release_journal_handle(session);
        let journal = journal_path(dir.path(), session);
        let torn = journal_dir(dir.path()).join(format!(
            ".{}.{}.tmp",
            journal.file_name().and_then(|name| name.to_str()).unwrap(),
            Uuid::new_v4()
        ));
        fs::write(
            &torn,
            br#"{"version":1,"session_id":"00000000-0000-0000-0000-000000000000","user_message_id":"torn","open":true,"tools":[{"tool_call_id":"torn-1","name":"run_command","arguments_digest":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","approval":"user_approved","repeat":"ask","phase":"started"}]}"#,
        )
        .unwrap();
        let plan = resume(dir.path(), session).unwrap().unwrap();
        assert!(!plan.quarantined);
        assert_eq!(plan.user_message_id, user_message_id(0, stamp()));
        assert_eq!(plan.reconciled.len(), 1);
        assert_eq!(plan.reconciled[0].tool_call_id, "write-1");
        assert!(plan.ask.is_empty());
        assert!(!plan.needs_confirmation());
        assert!(torn.is_file());
        assert_skip(session, "write-1", "write_file", WRITE_ARGS);
        close(session).unwrap();
    }

    fn release_journal_handle(session: Uuid) {
        journals().lock().unwrap().remove(&session);
    }

    #[test]
    fn cancel_started_tools_records_ids_and_digests_only() {
        let (dir, session) = scope();
        let secret = r#"{"command":"echo","token":"sk-live-SHOULD-NOT-PERSIST"}"#;
        begin(dir.path(), session, &user_message_id(0, stamp())).unwrap();
        before_tool(
            Some(&session.to_string()),
            "cmd-1",
            "run_command",
            secret,
            ApprovalDecision::UserApproved,
        )
        .unwrap();
        before_tool(
            Some(&session.to_string()),
            "read-1",
            "read_file",
            r#"{"path":"note.txt"}"#,
            ApprovalDecision::ModeAllowed,
        )
        .unwrap();
        after_tool(Some(&session.to_string()), "read-1", None).unwrap();
        let marked = cancel_unfinished_tools(session, &[]).unwrap();
        assert_eq!(marked.len(), 1);
        assert_eq!(marked[0].0, "cmd-1");
        assert_eq!(marked[0].1, arguments_digest(secret));
        let text = String::from_utf8(fs::read(journal_path(dir.path(), session)).unwrap()).unwrap();
        assert!(text.contains("\"phase\":\"cancelled\""));
        assert!(text.contains("\"phase\":\"finished\""));
        assert!(!text.contains("sk-live-SHOULD-NOT-PERSIST"));
        assert!(!text.contains("echo"));
        close(session).unwrap();
    }

    #[test]
    fn cancelled_non_idempotent_tool_still_requires_confirmation() {
        let (dir, session) = scope();
        let secret = r#"{"command":"echo","token":"sk-live-SHOULD-NOT-PERSIST"}"#;
        begin(dir.path(), session, &user_message_id(0, stamp())).unwrap();
        before_tool(
            Some(&session.to_string()),
            "cmd-1",
            "run_command",
            secret,
            ApprovalDecision::UserApproved,
        )
        .unwrap();
        cancel_unfinished_tools(session, &[]).unwrap();
        release_journal_handle(session);
        let plan = resume(dir.path(), session).unwrap().unwrap();
        assert!(plan.needs_confirmation());
        assert_eq!(plan.ask.len(), 1);
        assert_eq!(plan.ask[0].name, "run_command");
        assert!(plan.notice.contains("cancelled by user"));
        assert!(plan.provider_preface.contains("cancelled by user"));
        assert!(!plan.notice.contains("sk-live"));
        assert!(execution_blocked(session, &[("cmd-1", "run_command")]));
        assert!(matches!(
            before_tool(
                Some(&session.to_string()),
                "cmd-1",
                "run_command",
                secret,
                ApprovalDecision::UserApproved,
            )
            .unwrap(),
            ToolGate::Hold { .. }
        ));
        assert_eq!(confirm_repeat(session), ConfirmRepeat::Allowed);
        assert!(!execution_blocked(session, &[("cmd-1", "run_command")]));
        assert!(matches!(
            before_tool(
                Some(&session.to_string()),
                "cmd-1",
                "run_command",
                secret,
                ApprovalDecision::UserApproved,
            )
            .unwrap(),
            ToolGate::Run
        ));
        close(session).unwrap();
    }

    #[test]
    fn older_journal_without_cancelled_phase_still_loads() {
        let (dir, session) = scope();
        fs::create_dir_all(journal_dir(dir.path())).unwrap();
        let digest = arguments_digest(r#"{"command":"echo"}"#);
        let document = format!(
            "{{\"version\":1,\"session_id\":\"{session}\",\"user_message_id\":\"0:legacy\",\"open\":true,\"tools\":[{{\"tool_call_id\":\"cmd-1\",\"name\":\"run_command\",\"arguments_digest\":\"{digest}\",\"approval\":\"user_approved\",\"repeat\":\"ask\",\"phase\":\"started\"}}]}}"
        );
        fs::write(journal_path(dir.path(), session), document).unwrap();
        let plan = resume(dir.path(), session).unwrap().unwrap();
        assert!(plan.needs_confirmation());
        assert_eq!(plan.ask.len(), 1);
        assert_eq!(plan.ask[0].tool_call_id, "cmd-1");
        assert!(!plan.notice.contains("cancelled by user"));
        assert!(execution_blocked(session, &[("cmd-1", "run_command")]));
        close(session).unwrap();
    }

    #[test]
    fn crash_without_cancelled_marker_still_holds_started_tools() {
        let (dir, session) = scope();
        begin(dir.path(), session, &user_message_id(0, stamp())).unwrap();
        before_tool(
            Some(&session.to_string()),
            "cmd-1",
            "run_command",
            r#"{"command":"sleep 1"}"#,
            ApprovalDecision::UserApproved,
        )
        .unwrap();
        release_journal_handle(session);
        let text = String::from_utf8(fs::read(journal_path(dir.path(), session)).unwrap()).unwrap();
        assert!(text.contains("\"phase\":\"started\""));
        assert!(!text.contains("\"phase\":\"cancelled\""));
        let plan = resume(dir.path(), session).unwrap().unwrap();
        assert!(plan.needs_confirmation());
        assert_eq!(plan.ask.len(), 1);
        assert!(!plan.notice.contains("cancelled by user"));
        assert!(execution_blocked(session, &[("cmd-1", "run_command")]));
        close(session).unwrap();
    }

    #[test]
    fn late_before_tool_after_cancel_is_rejected() {
        let (dir, session) = scope();
        begin(dir.path(), session, &user_message_id(0, stamp())).unwrap();
        before_tool(
            Some(&session.to_string()),
            "read-1",
            "read_file",
            r#"{"path":"note.txt"}"#,
            ApprovalDecision::ModeAllowed,
        )
        .unwrap();
        cancel_unfinished_tools(session, &[]).unwrap();
        assert!(matches!(
            before_tool(
                Some(&session.to_string()),
                "read-1",
                "read_file",
                r#"{"path":"note.txt"}"#,
                ApprovalDecision::UserApproved,
            )
            .unwrap(),
            ToolGate::Hold { .. }
        ));
        close(session).unwrap();
    }

    #[test]
    fn interrupt_records_never_started_tools_as_cancelled() {
        let (dir, session) = scope();
        let secret = r#"{"command":"echo","token":"sk-live-SHOULD-NOT-PERSIST"}"#;
        begin(dir.path(), session, &user_message_id(0, stamp())).unwrap();
        let marked =
            cancel_unfinished_tools(session, &[("pending-1", "run_command", secret)]).unwrap();
        assert_eq!(marked.len(), 1);
        assert_eq!(marked[0].0, "pending-1");
        assert_eq!(marked[0].1, arguments_digest(secret));
        let text = String::from_utf8(fs::read(journal_path(dir.path(), session)).unwrap()).unwrap();
        assert!(text.contains("\"phase\":\"cancelled\""));
        assert!(text.contains("pending-1"));
        assert!(!text.contains("sk-live-SHOULD-NOT-PERSIST"));
        assert!(!text.contains("echo"));
        assert!(matches!(
            before_tool(
                Some(&session.to_string()),
                "pending-1",
                "run_command",
                secret,
                ApprovalDecision::UserApproved,
            )
            .unwrap(),
            ToolGate::Hold { .. }
        ));
        close(session).unwrap();
    }

    #[test]
    fn after_tool_does_not_overwrite_cancelled_phase() {
        let (dir, session) = scope();
        begin(dir.path(), session, &user_message_id(0, stamp())).unwrap();
        before_tool(
            Some(&session.to_string()),
            "cmd-1",
            "run_command",
            r#"{"command":"sleep 1"}"#,
            ApprovalDecision::UserApproved,
        )
        .unwrap();
        cancel_unfinished_tools(session, &[]).unwrap();
        after_tool(Some(&session.to_string()), "cmd-1", None).unwrap();
        let text = String::from_utf8(fs::read(journal_path(dir.path(), session)).unwrap()).unwrap();
        assert!(text.contains("\"phase\":\"cancelled\""));
        assert!(!text.contains("\"phase\":\"finished\""));
        close(session).unwrap();
    }

    #[test]
    fn resume_pairs_cancelled_ids_without_reopening_the_live_fence() {
        let (dir, session) = scope();
        begin(dir.path(), session, &user_message_id(0, stamp())).unwrap();
        before_tool(
            Some(&session.to_string()),
            "cmd-1",
            "run_command",
            r#"{"command":"echo"}"#,
            ApprovalDecision::UserApproved,
        )
        .unwrap();
        cancel_unfinished_tools(session, &[]).unwrap();
        assert_eq!(cancelled_tool_ids(session), vec!["cmd-1".to_string()]);
        release_journal_handle(session);
        let plan = resume(dir.path(), session).unwrap().unwrap();
        assert!(plan.notice.contains("cancelled by user"));
        assert_eq!(cancelled_tool_ids(session), vec!["cmd-1".to_string()]);
        close(session).unwrap();
    }

    #[test]
    fn execution_blocked_still_holds_unfinished_ask_tools() {
        let (dir, session) = scope();
        begin(dir.path(), session, &user_message_id(0, stamp())).unwrap();
        before_tool(
            Some(&session.to_string()),
            "cmd-1",
            "run_command",
            r#"{"command":"sleep 1"}"#,
            ApprovalDecision::UserApproved,
        )
        .unwrap();
        before_tool(
            Some(&session.to_string()),
            "read-1",
            "read_file",
            r#"{"path":"note.txt"}"#,
            ApprovalDecision::ModeAllowed,
        )
        .unwrap();
        assert!(execution_blocked(
            session,
            &[("cmd-1", "run_command"), ("read-1", "read_file")]
        ));
        assert!(!execution_blocked(session, &[("read-1", "read_file")]));
        cancel_unfinished_tools(session, &[]).unwrap();
        assert!(execution_blocked(session, &[("cmd-1", "run_command")]));
        assert!(!execution_blocked(session, &[("read-1", "read_file")]));
        close(session).unwrap();
    }

    #[test]
    fn resume_waits_out_a_brief_foreign_lock_holder() {
        if std::env::var_os("CA_TURN_JOURNAL_HOLD_LOCK").is_some() {
            hold_lock_child();
            return;
        }
        let (dir, session) = scope();
        begin(dir.path(), session, &user_message_id(0, stamp())).unwrap();
        before_tool(
            Some(&session.to_string()),
            "cmd-1",
            "run_command",
            r#"{"command":"sleep 1"}"#,
            ApprovalDecision::UserApproved,
        )
        .unwrap();
        release_journal_handle(session);
        let ready = dir.path().join("ready");
        let mut child = Command::new(std::env::current_exe().unwrap());
        child
            .arg("--exact")
            .arg("turn_journal::tests::resume_waits_out_a_brief_foreign_lock_holder")
            .env("CA_TURN_JOURNAL_HOLD_LOCK", "1")
            .env("CA_TURN_JOURNAL_LOCK", lock_path(dir.path(), session))
            .env("CA_TURN_JOURNAL_READY", &ready)
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut child = child.spawn().unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        while !ready.is_file() {
            if Instant::now() > deadline {
                let _ = child.kill();
                panic!("lock holder child did not become ready");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let plan = resume(dir.path(), session).unwrap();
        let _ = child.wait();
        let plan = plan.expect("resume must recover after a brief foreign lock holder exits");
        assert!(plan.needs_confirmation());
        assert_eq!(plan.ask.len(), 1);
        close(session).unwrap();
    }

    fn hold_lock_child() {
        let path = PathBuf::from(std::env::var("CA_TURN_JOURNAL_LOCK").unwrap());
        let ready = PathBuf::from(std::env::var("CA_TURN_JOURNAL_READY").unwrap());
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .unwrap();
        lock_exclusive(&file).unwrap();
        let mut marker = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(ready)
            .unwrap();
        marker.write_all(b"ready").unwrap();
        marker.sync_all().unwrap();
        std::thread::sleep(Duration::from_millis(200));
    }

    #[cfg(unix)]
    struct RestoreDirPerms {
        path: PathBuf,
        original: fs::Permissions,
    }

    #[cfg(unix)]
    impl Drop for RestoreDirPerms {
        fn drop(&mut self) {
            let _ = fs::set_permissions(&self.path, self.original.clone());
        }
    }

    #[cfg(unix)]
    fn make_journal_dir_readonly(scope: &Path) -> RestoreDirPerms {
        use std::os::unix::fs::PermissionsExt;
        let path = journal_dir(scope);
        let original = fs::metadata(&path).unwrap().permissions();
        let mut readonly = original.clone();
        readonly.set_mode(0o555);
        fs::set_permissions(&path, readonly).unwrap();
        RestoreDirPerms { path, original }
    }

    #[cfg(unix)]
    #[test]
    fn cancel_persist_failure_is_reported() {
        let (dir, session) = scope();
        begin(dir.path(), session, &user_message_id(0, stamp())).unwrap();
        before_tool(
            Some(&session.to_string()),
            "cmd-1",
            "run_command",
            r#"{"command":"sleep 1"}"#,
            ApprovalDecision::UserApproved,
        )
        .unwrap();
        let restore = make_journal_dir_readonly(dir.path());
        let error = cancel_unfinished_tools(session, &[]).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(cancelled_tool_ids(session), vec!["cmd-1".to_string()]);
        drop(restore);
        let text = String::from_utf8(fs::read(journal_path(dir.path(), session)).unwrap()).unwrap();
        assert!(text.contains("\"phase\":\"started\""));
        assert!(!text.contains("\"phase\":\"cancelled\""));
        close(session).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn close_persist_failure_is_reported_and_keeps_the_journal() {
        let (dir, session) = scope();
        begin(dir.path(), session, &user_message_id(0, stamp())).unwrap();
        before_tool(
            Some(&session.to_string()),
            "read-1",
            "read_file",
            r#"{"path":"note.txt"}"#,
            ApprovalDecision::ModeAllowed,
        )
        .unwrap();
        after_tool(Some(&session.to_string()), "read-1", None).unwrap();
        let restore = make_journal_dir_readonly(dir.path());
        let error = close(session).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert!(journal_path(dir.path(), session).is_file());
        assert!(resume(dir.path(), session).unwrap().is_none());
        drop(restore);
        close(session).unwrap();
        assert!(!journal_path(dir.path(), session).exists());
    }

    #[test]
    fn portable_exclusive_file_lock_fails_closed_when_held() {
        if std::env::var_os("CA_TURN_JOURNAL_HOLD_PORTABLE_LOCK").is_some() {
            hold_portable_lock_child();
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("journal.lock");
        let holder = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        lock_file_exclusive(&holder).unwrap();
        let waiter = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        let same_process = lock_file_exclusive(&waiter).unwrap_err();
        assert_eq!(same_process.kind(), io::ErrorKind::WouldBlock);
        drop(waiter);
        drop(holder);

        let ready = dir.path().join("ready");
        let mut child = Command::new(std::env::current_exe().unwrap());
        child
            .arg("--exact")
            .arg("turn_journal::tests::portable_exclusive_file_lock_fails_closed_when_held")
            .env("CA_TURN_JOURNAL_HOLD_PORTABLE_LOCK", "1")
            .env("CA_TURN_JOURNAL_LOCK", &path)
            .env("CA_TURN_JOURNAL_READY", &ready)
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut child = child.spawn().unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        while !ready.is_file() {
            if Instant::now() > deadline {
                let _ = child.kill();
                panic!("portable lock holder child did not become ready");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let blocked = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        let error = lock_file_exclusive(&blocked).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
        let _ = child.kill();
        let _ = child.wait();
        lock_file_exclusive(&blocked).unwrap();
    }

    fn hold_portable_lock_child() {
        let path = PathBuf::from(std::env::var("CA_TURN_JOURNAL_LOCK").unwrap());
        let ready = PathBuf::from(std::env::var("CA_TURN_JOURNAL_READY").unwrap());
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .unwrap();
        lock_file_exclusive(&file).unwrap();
        let mut marker = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(ready)
            .unwrap();
        marker.write_all(b"ready").unwrap();
        marker.sync_all().unwrap();
        std::thread::sleep(Duration::from_secs(5));
    }

    #[cfg(not(unix))]
    #[test]
    fn non_unix_lock_exclusive_fails_closed_when_held() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("journal.lock");
        let holder = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        lock_exclusive(&holder).unwrap();
        let waiter = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        let error = lock_exclusive(&waiter).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
    }
}
