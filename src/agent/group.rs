use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::VecDeque;
use uuid::Uuid;

use super::subagent::AgentId;
use crate::context::MIN_COMPACTION_SUMMARY_CHARS;

pub const MAX_GROUP_LOG_ENTRIES: usize = 128;
pub const MAX_AGENT_GROUPS: usize = 16;
pub const MAX_GROUP_ENTRY_CHARS: usize = 4096;
pub const MAX_GROUP_FEED_ROWS: usize = 64;
pub const MAX_GROUP_READ_LIMIT: usize = 64;
const SCHEMA: &str = "ca.agent-group.v1";
const TRUNCATION_MARKER: &str = "…[truncated]";

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(transparent)]
pub struct AgentGroupId(pub Uuid);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GroupEntryKind {
    Message,
    Claim,
    Finding,
    Decision,
}

impl GroupEntryKind {
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "message" => Some(Self::Message),
            "claim" => Some(Self::Claim),
            "finding" => Some(Self::Finding),
            "decision" => Some(Self::Decision),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupEntryAuthor {
    pub agent_id: Option<AgentId>,
    pub role: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupLogEntry {
    pub id: Uuid,
    pub seq: u64,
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
    #[serde(default)]
    pub integrity_mismatch: bool,
    #[serde(default)]
    pub entries_sha256: String,
    pub entries: Vec<GroupLogEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupEntryInput {
    pub author: GroupEntryAuthor,
    pub kind: GroupEntryKind,
    pub audience: Option<AgentId>,
    pub reply_to: Option<Uuid>,
    pub source: Option<String>,
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GroupBodyError {
    Empty,
    Degenerate,
}

impl AgentGroup {
    pub fn new(id: AgentGroupId, label: impl Into<String>, created_by: Option<AgentId>) -> Self {
        Self {
            id,
            label: label.into(),
            created_at: Utc::now(),
            created_by,
            next_seq: 1,
            dropped_oldest: 0,
            entries: VecDeque::new(),
        }
    }

    pub fn append(&mut self, input: GroupEntryInput) -> Result<GroupLogEntry, GroupBodyError> {
        let body = bounded_body(input.kind, &input.body)?;
        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);
        let entry = GroupLogEntry {
            id: Uuid::new_v4(),
            seq,
            at: Utc::now(),
            author: input.author,
            kind: input.kind,
            audience: input.audience,
            reply_to: input.reply_to,
            source: input.source,
            body,
        };
        self.entries.push_back(entry.clone());
        while self.entries.len() > MAX_GROUP_LOG_ENTRIES {
            self.entries.pop_front();
            self.dropped_oldest = self.dropped_oldest.saturating_add(1);
        }
        Ok(entry)
    }

    pub fn wire(&self) -> AgentGroupWire {
        let entries = self.entries.iter().cloned().collect::<Vec<_>>();
        AgentGroupWire {
            schema: SCHEMA.into(),
            id: self.id,
            label: self.label.clone(),
            created_at: self.created_at,
            created_by: self.created_by,
            dropped_oldest: self.dropped_oldest,
            integrity_mismatch: false,
            entries_sha256: entries_digest(&entries),
            entries,
        }
    }
}

pub fn bounded_body(kind: GroupEntryKind, body: &str) -> Result<String, GroupBodyError> {
    let trimmed = body.trim();
    match kind {
        GroupEntryKind::Message => {
            if trimmed.is_empty() {
                return Err(GroupBodyError::Empty);
            }
        }
        GroupEntryKind::Claim | GroupEntryKind::Finding | GroupEntryKind::Decision => {
            if trimmed.chars().count() < MIN_COMPACTION_SUMMARY_CHARS {
                return Err(GroupBodyError::Degenerate);
            }
        }
    }
    Ok(truncate_body(trimmed))
}

pub fn normalize_loaded_groups(values: Vec<serde_json::Value>) -> Vec<AgentGroupWire> {
    let mut groups = Vec::new();
    for value in values {
        let Ok(mut wire) = serde_json::from_value::<AgentGroupWire>(value) else {
            continue;
        };
        if wire.schema != SCHEMA {
            continue;
        }
        if wire.entries.len() > MAX_GROUP_LOG_ENTRIES {
            let overflow = wire.entries.len() - MAX_GROUP_LOG_ENTRIES;
            wire.entries.drain(0..overflow);
            wire.dropped_oldest = wire
                .dropped_oldest
                .saturating_add(u32::try_from(overflow).unwrap_or(u32::MAX));
        }
        for entry in &mut wire.entries {
            entry.body = truncate_body(&entry.body);
        }
        wire.integrity_mismatch = wire.entries_sha256 != entries_digest(&wire.entries);
        groups.push(wire);
        if groups.len() >= MAX_AGENT_GROUPS {
            break;
        }
    }
    groups
}

pub fn entries_digest(entries: &[GroupLogEntry]) -> String {
    let projection = entries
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
        .collect::<Vec<_>>();
    let bytes = serde_json::to_vec(&projection).unwrap_or_default();
    let mut hasher = Sha256::new();
    hasher.update(SCHEMA.as_bytes());
    hasher.update(bytes);
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn truncate_body(text: &str) -> String {
    if text.chars().count() <= MAX_GROUP_ENTRY_CHARS {
        return text.to_string();
    }
    let keep = MAX_GROUP_ENTRY_CHARS.saturating_sub(TRUNCATION_MARKER.chars().count());
    let mut out = text.chars().take(keep).collect::<String>();
    out.push_str(TRUNCATION_MARKER);
    out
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

    fn message(body: &str) -> GroupEntryInput {
        GroupEntryInput {
            author: GroupEntryAuthor {
                agent_id: Some(AgentId::new()),
                role: Some("Worker".into()),
            },
            kind: GroupEntryKind::Message,
            audience: None,
            reply_to: None,
            source: None,
            body: body.into(),
        }
    }

    #[test]
    fn group_log_roundtrip_cap_and_seq() {
        let mut group = AgentGroup::new(AgentGroupId(Uuid::new_v4()), "lane", None);
        for index in 0..129 {
            group
                .append(message(&format!("note {index}")))
                .expect("message");
        }
        assert_eq!(group.entries.len(), MAX_GROUP_LOG_ENTRIES);
        assert_eq!(group.dropped_oldest, 1);
        let seqs = group
            .entries
            .iter()
            .map(|entry| entry.seq)
            .collect::<Vec<_>>();
        assert!(seqs.windows(2).all(|pair| pair[0] < pair[1]));
        assert_eq!(seqs[0], 2);
        assert_eq!(*seqs.last().unwrap(), 129);
        let kept = group.append(message("after trim")).expect("after trim");
        assert_eq!(kept.seq, 130);
        assert_eq!(group.entries.len(), MAX_GROUP_LOG_ENTRIES);
        assert_eq!(group.dropped_oldest, 2);
        assert_eq!(group.entries.back().unwrap().seq, 130);

        let wire = group.wire();
        let encoded = serde_json::to_string(&wire).expect("encode");
        let loaded: AgentGroupWire = serde_json::from_str(&encoded).expect("decode");
        assert_eq!(loaded, wire);
        assert_eq!(loaded.schema, SCHEMA);
        assert_eq!(loaded.entries_sha256, entries_digest(&loaded.entries));
        assert!(!loaded.integrity_mismatch);
        assert_eq!(
            GroupEntryKind::parse("decision"),
            Some(GroupEntryKind::Decision)
        );
        assert_eq!(GroupEntryKind::parse("nope"), None);
    }

    #[test]
    fn group_entry_body_validation_matches_degenerate_rule() {
        assert_eq!(
            bounded_body(GroupEntryKind::Claim, "too short"),
            Err(GroupBodyError::Degenerate)
        );
        assert_eq!(
            bounded_body(GroupEntryKind::Finding, "fifteen chars!!"),
            Err(GroupBodyError::Degenerate)
        );
        assert!(bounded_body(GroupEntryKind::Decision, "sixteen chars ok").is_ok());
        assert_eq!(
            bounded_body(GroupEntryKind::Message, "   "),
            Err(GroupBodyError::Empty)
        );
        let accepted = bounded_body(GroupEntryKind::Message, "ok").expect("message");
        assert_eq!(accepted, "ok");
        let long = "a".repeat(5000);
        let truncated = bounded_body(GroupEntryKind::Message, &long).expect("truncated");
        assert!(truncated.ends_with(TRUNCATION_MARKER));
        assert_eq!(truncated.chars().count(), MAX_GROUP_ENTRY_CHARS);
        assert!(truncated.chars().count() < long.chars().count());
    }
}
