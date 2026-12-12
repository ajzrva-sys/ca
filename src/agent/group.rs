//! Append-only shared log for agents that share one spawn-tree group.
//!
//! Authorship is provenance. Readers resolve contradictions themselves.
//! This module stays free of the agent manager so session persistence can
//! load the log without a cycle through the runtime.

use crate::agent::subagent::AgentId;
use crate::context::MIN_COMPACTION_SUMMARY_CHARS;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::VecDeque;
use uuid::Uuid;

/// Persisted schema for one group log.
pub const AGENT_GROUP_SCHEMA: &str = "ca.agent-group.v1";
/// Newest entries kept on one group. Older entries increment `dropped_oldest`.
pub const MAX_GROUP_LOG_ENTRIES: usize = 128;
/// Groups retained on one session.
pub const MAX_AGENT_GROUPS: usize = 16;
/// Logged body cap. The delivered peer steer keeps the existing steer cap.
pub const MAX_GROUP_ENTRY_CHARS: usize = 4096;
/// Rows considered for the live feed card.
pub const MAX_GROUP_FEED_ROWS: usize = 64;
/// Page size cap for `read_group_log`.
pub const MAX_GROUP_READ_LIMIT: usize = 64;
const TRUNCATION_MARKER: &str = "…[truncated]";

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(transparent)]
pub struct AgentGroupId(pub Uuid);

impl std::fmt::Display for AgentGroupId {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(formatter)
    }
}

impl std::str::FromStr for AgentGroupId {
    type Err = uuid::Error;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Uuid::parse_str(value).map(Self)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GroupEntryKind {
    Message,
    Claim,
    Finding,
    Decision,
}

impl GroupEntryKind {
    /// Parses the tool argument. Unknown spellings fail closed.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "message" => Some(Self::Message),
            "claim" => Some(Self::Claim),
            "finding" => Some(Self::Finding),
            "decision" => Some(Self::Decision),
            _ => None,
        }
    }

    /// Single-letter marker used by the feed card.
    pub fn letter(self) -> char {
        match self {
            Self::Message => 'M',
            Self::Claim => 'C',
            Self::Finding => 'F',
            Self::Decision => 'D',
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Message => "message",
            Self::Claim => "claim",
            Self::Finding => "finding",
            Self::Decision => "decision",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupEntryAuthor {
    /// None means the host. Never derived from model text.
    pub agent_id: Option<AgentId>,
    /// Role label snapshotted at authorship. It may be stale later.
    pub role: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupLogEntry {
    pub id: Uuid,
    /// Monotonic per group. Trim never resets it. Readers prefer a higher seq.
    pub seq: u64,
    pub at: DateTime<Utc>,
    pub author: GroupEntryAuthor,
    pub kind: GroupEntryKind,
    /// Some names the single peer this entry was also delivered to.
    pub audience: Option<AgentId>,
    pub reply_to: Option<Uuid>,
    /// Host-style receipt label, not a model-asserted fact.
    pub source: Option<String>,
    pub body: String,
}

/// Fields a caller supplies. The group assigns `id` when nil, and always assigns `seq`.
#[derive(Debug, Clone)]
pub struct GroupEntryDraft {
    pub id: Uuid,
    pub at: DateTime<Utc>,
    pub author: GroupEntryAuthor,
    pub kind: GroupEntryKind,
    pub audience: Option<AgentId>,
    pub reply_to: Option<Uuid>,
    pub source: Option<String>,
    pub body: String,
}

#[derive(Debug, Clone)]
pub struct AgentGroup {
    pub id: AgentGroupId,
    pub label: String,
    pub created_at: DateTime<Utc>,
    pub created_by: Option<AgentId>,
    pub next_seq: u64,
    pub dropped_oldest: u32,
    pub entries: VecDeque<GroupLogEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentGroupWire {
    pub schema: String,
    pub id: AgentGroupId,
    pub label: String,
    pub created_at: DateTime<Utc>,
    pub created_by: Option<AgentId>,
    pub dropped_oldest: u32,
    pub entries_sha256: String,
    #[serde(default)]
    pub integrity_mismatch: bool,
    pub entries: Vec<GroupLogEntry>,
}

impl AgentGroup {
    pub fn new(id: AgentGroupId, label: String, created_by: Option<AgentId>) -> Self {
        Self {
            id,
            label,
            created_at: Utc::now(),
            created_by,
            next_seq: 1,
            dropped_oldest: 0,
            entries: VecDeque::new(),
        }
    }

    /// Appends one entry, assigns the next seq, and trims the oldest past the cap.
    pub fn append(&mut self, draft: GroupEntryDraft) -> GroupLogEntry {
        let entry = GroupLogEntry {
            id: if draft.id.is_nil() {
                Uuid::new_v4()
            } else {
                draft.id
            },
            seq: self.next_seq,
            at: draft.at,
            author: draft.author,
            kind: draft.kind,
            audience: draft.audience,
            reply_to: draft.reply_to,
            source: draft.source,
            body: draft.body,
        };
        self.next_seq = self.next_seq.saturating_add(1);
        self.entries.push_back(entry.clone());
        while self.entries.len() > MAX_GROUP_LOG_ENTRIES {
            self.entries.pop_front();
            self.dropped_oldest = self.dropped_oldest.saturating_add(1);
        }
        entry
    }

    pub fn wire(&self) -> AgentGroupWire {
        let entries: Vec<GroupLogEntry> = self.entries.iter().cloned().collect();
        AgentGroupWire {
            schema: AGENT_GROUP_SCHEMA.to_string(),
            id: self.id,
            label: self.label.clone(),
            created_at: self.created_at,
            created_by: self.created_by,
            dropped_oldest: self.dropped_oldest,
            entries_sha256: entries_sha256(&entries),
            integrity_mismatch: false,
            entries,
        }
    }
}

impl AgentGroupWire {
    /// Accepts only the v1 schema. Oversized logs keep the newest entries.
    /// A digest mismatch is flagged and the entries stay readable.
    pub fn sanitize_loaded(value: serde_json::Value) -> Result<Option<Self>, String> {
        let schema = value.get("schema").and_then(serde_json::Value::as_str);
        if schema != Some(AGENT_GROUP_SCHEMA) {
            return Ok(None);
        }
        let mut wire: Self = serde_json::from_value(value).map_err(|error| error.to_string())?;
        let mut overflow = 0u32;
        while wire.entries.len() > MAX_GROUP_LOG_ENTRIES {
            wire.entries.remove(0);
            overflow = overflow.saturating_add(1);
        }
        wire.dropped_oldest = wire.dropped_oldest.saturating_add(overflow);
        for entry in &mut wire.entries {
            entry.body = truncate_group_body(&entry.body);
        }
        let digest = entries_sha256(&wire.entries);
        if digest != wire.entries_sha256 {
            wire.integrity_mismatch = true;
        }
        Ok(Some(wire))
    }
}

/// Label used the first time a group record is created.
pub fn group_label(explicit: Option<&str>, task: &str) -> String {
    let raw = explicit
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            task.lines()
                .map(str::trim)
                .find(|line| !line.is_empty())
                .unwrap_or("group")
                .to_string()
        });
    truncate_chars(&raw, 80)
}

/// Claim, finding, and decision bodies must stay substantive after trim.
/// Message bodies only have to be non-empty. Over-long bodies truncate.
pub fn prepare_group_body(kind: GroupEntryKind, body: &str) -> Result<String, String> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return Err("group entry body must not be empty".into());
    }
    if matches!(
        kind,
        GroupEntryKind::Claim | GroupEntryKind::Finding | GroupEntryKind::Decision
    ) && trimmed.chars().count() < MIN_COMPACTION_SUMMARY_CHARS
    {
        return Err(format!(
            "group entry body must be at least {MIN_COMPACTION_SUMMARY_CHARS} characters"
        ));
    }
    Ok(truncate_group_body(trimmed))
}

pub fn truncate_group_body(body: &str) -> String {
    if body.chars().count() <= MAX_GROUP_ENTRY_CHARS {
        return body.to_string();
    }
    let marker_chars = TRUNCATION_MARKER.chars().count();
    let keep = MAX_GROUP_ENTRY_CHARS.saturating_sub(marker_chars);
    let mut truncated: String = body.chars().take(keep).collect();
    truncated.push_str(TRUNCATION_MARKER);
    truncated
}

fn truncate_chars(value: &str, max_chars: usize) -> String {
    if value.chars().count() <= max_chars {
        return value.to_string();
    }
    let keep = max_chars.saturating_sub(1);
    let mut truncated: String = value.chars().take(keep).collect();
    truncated.push('…');
    truncated
}

pub fn entries_sha256(entries: &[GroupLogEntry]) -> String {
    let projection: Vec<EntryProjection<'_>> = entries
        .iter()
        .map(|entry| EntryProjection {
            seq: entry.seq,
            author: &entry.author,
            kind: entry.kind,
            audience: entry.audience,
            reply_to: entry.reply_to,
            source: entry.source.as_deref(),
            body: &entry.body,
        })
        .collect();
    let bytes = serde_json::to_vec(&projection).unwrap_or_default();
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

#[derive(Serialize)]
struct EntryProjection<'a> {
    seq: u64,
    author: &'a GroupEntryAuthor,
    kind: GroupEntryKind,
    audience: Option<AgentId>,
    reply_to: Option<Uuid>,
    source: Option<&'a str>,
    body: &'a str,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft(kind: GroupEntryKind, body: &str) -> GroupEntryDraft {
        GroupEntryDraft {
            id: Uuid::nil(),
            at: DateTime::from_timestamp(1_700_000_000, 0).unwrap(),
            author: GroupEntryAuthor {
                agent_id: Some(AgentId(Uuid::from_u128(7))),
                role: Some("Worker".into()),
            },
            kind,
            audience: None,
            reply_to: None,
            source: None,
            body: body.to_string(),
        }
    }

    #[test]
    fn group_log_roundtrip_cap_and_seq() {
        let mut group = AgentGroup::new(
            AgentGroupId(Uuid::from_u128(1)),
            "shared".into(),
            Some(AgentId(Uuid::from_u128(7))),
        );
        for index in 0..129 {
            group.append(draft(GroupEntryKind::Message, &format!("entry {index:04}")));
        }
        assert_eq!(group.entries.len(), MAX_GROUP_LOG_ENTRIES);
        assert_eq!(group.dropped_oldest, 1);
        let seqs: Vec<u64> = group.entries.iter().map(|entry| entry.seq).collect();
        assert_eq!(seqs.first().copied(), Some(2));
        assert_eq!(seqs.last().copied(), Some(129));
        assert!(seqs.windows(2).all(|pair| pair[0] < pair[1]));
        let wire = group.wire();
        assert!(!wire.integrity_mismatch);
        assert_eq!(wire.entries_sha256, entries_sha256(&wire.entries));
        let encoded = serde_json::to_string(&wire).unwrap();
        let decoded: AgentGroupWire = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, wire);
        let reloaded = AgentGroupWire::sanitize_loaded(serde_json::from_str(&encoded).unwrap())
            .unwrap()
            .unwrap();
        assert!(!reloaded.integrity_mismatch);
        assert_eq!(reloaded.entries.len(), MAX_GROUP_LOG_ENTRIES);
    }

    #[test]
    fn group_entry_body_validation_matches_degenerate_rule() {
        assert!(prepare_group_body(GroupEntryKind::Claim, "too short").is_err());
        assert!(prepare_group_body(GroupEntryKind::Finding, "x".repeat(15).as_str()).is_err());
        assert!(prepare_group_body(GroupEntryKind::Decision, "x".repeat(16).as_str()).is_ok());
        assert_eq!(
            prepare_group_body(GroupEntryKind::Message, "  ok  ").unwrap(),
            "ok"
        );
        assert!(prepare_group_body(GroupEntryKind::Message, "   ").is_err());
        let long = "y".repeat(5000);
        let truncated = prepare_group_body(GroupEntryKind::Message, &long).unwrap();
        assert!(truncated.ends_with(TRUNCATION_MARKER));
        assert_eq!(truncated.chars().count(), MAX_GROUP_ENTRY_CHARS);
        assert!(!truncated.contains(&"y".repeat(5000)));
    }
}
