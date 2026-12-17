//! User-armed checkpoint. A proceed or ship arm stops the next mutating tool
//! or turn completion until the approval card is answered. Text from a model,
//! a tool result, or a file is never that answer. AutoReview and RunEverything
//! cannot clear the arm.

use crate::activity::TurnCompletion;
use crate::agent::registry::{ToolMutation, ToolRegistry};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckpointKind {
    Proceed,
    Ship,
}

impl CheckpointKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Proceed => "proceed",
            Self::Ship => "ship",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckpointDecision {
    Accepted,
    Denied,
}

impl CheckpointDecision {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Accepted => "accepted",
            Self::Denied => "denied",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckpointEvent {
    MutatingTool,
    TurnCompletion,
}

impl CheckpointEvent {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MutatingTool => "mutating_tool",
            Self::TurnCompletion => "turn_completion",
        }
    }
}

/// Where a phrase that looks like approval was seen. None of these origins
/// can accept or deny a checkpoint. Production never calls this; tests do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(test), allow(dead_code))]
pub enum TextOrigin {
    Model,
    ToolOutput,
    File,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModeClearance {
    AutoReview,
    RunEverything,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckpointCommand {
    Arm(CheckpointKind),
    Off,
    Status,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckpointRecord {
    pub kind: CheckpointKind,
    pub decision: CheckpointDecision,
    pub event: CheckpointEvent,
    pub tool_call_id: String,
}

impl CheckpointRecord {
    pub const fn source(&self) -> &'static str {
        "card_keypress"
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnStop {
    pub tool_id: String,
    pub kind: CheckpointKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Disarm {
    Cleared,
    CardPending,
}

#[derive(Debug, Clone)]
struct PresentedCard {
    tool_id: String,
    kind: CheckpointKind,
    event: CheckpointEvent,
}

enum HeldTurn {
    Deferred(TurnCompletion),
    Waiting(TurnCompletion),
}

#[derive(Default)]
struct Slot {
    kind: Option<CheckpointKind>,
    card: Option<PresentedCard>,
    held: Option<HeldTurn>,
    release: bool,
}

fn arms() -> &'static Mutex<HashMap<String, Slot>> {
    static ARMS: OnceLock<Mutex<HashMap<String, Slot>>> = OnceLock::new();
    ARMS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn lock() -> std::sync::MutexGuard<'static, HashMap<String, Slot>> {
    arms().lock().unwrap_or_else(|poison| poison.into_inner())
}

fn key(session: Option<&str>) -> String {
    session
        .filter(|value| !value.is_empty())
        .unwrap_or("none")
        .to_string()
}

pub fn is_mutating(name: &str) -> bool {
    match ToolRegistry::builtins().get(name).map(|spec| spec.mutation) {
        Some(ToolMutation::ReadOnly) => false,
        Some(ToolMutation::Mutating) | None => true,
    }
}

pub fn parse_command(args: &str) -> Result<CheckpointCommand, ()> {
    match args.trim().to_ascii_lowercase().as_str() {
        "" => Ok(CheckpointCommand::Status),
        "proceed" => Ok(CheckpointCommand::Arm(CheckpointKind::Proceed)),
        "ship" => Ok(CheckpointCommand::Arm(CheckpointKind::Ship)),
        "off" => Ok(CheckpointCommand::Off),
        _ => Err(()),
    }
}

pub fn armed(session: Option<&str>) -> Option<CheckpointKind> {
    lock().get(&key(session)).and_then(|slot| slot.kind)
}

pub fn status_line(session: Option<&str>) -> String {
    let map = lock();
    let Some(slot) = map.get(&key(session)) else {
        return "Checkpoint off".into();
    };
    match (slot.kind, slot.card.as_ref()) {
        (None, None) => "Checkpoint off".into(),
        (Some(kind), None) => format!("Checkpoint armed · {}", kind.as_str()),
        (Some(kind), Some(_)) => format!("Checkpoint {} · waiting for the card", kind.as_str()),
        (None, Some(_)) => "Checkpoint · waiting for the card".into(),
    }
}

pub fn arm(session: Option<&str>, kind: CheckpointKind) -> Result<(), &'static str> {
    let mut map = lock();
    let slot = map.entry(key(session)).or_default();
    if slot.card.is_some() {
        return Err("Answer the checkpoint card first");
    }
    slot.kind = Some(kind);
    Ok(())
}

pub fn disarm(session: Option<&str>) -> Disarm {
    let mut map = lock();
    let Some(slot) = map.get_mut(&key(session)) else {
        return Disarm::Cleared;
    };
    if slot.card.is_some() {
        return Disarm::CardPending;
    }
    slot.kind = None;
    if matches!(slot.held, Some(HeldTurn::Deferred(_))) {
        slot.release = true;
    }
    Disarm::Cleared
}

/// Approval modes never clear an armed checkpoint. AutoReview and
/// RunEverything are refused explicitly.
#[allow(clippy::match_single_binding)]
pub fn clear_with_approval_mode(mode: ModeClearance) -> bool {
    match mode {
        ModeClearance::AutoReview | ModeClearance::RunEverything | ModeClearance::Other => false,
    }
}

/// Model text, tool output, and file bytes are not a checkpoint decision.
#[cfg_attr(not(test), allow(dead_code))]
pub fn ingest_untrusted_text(_origin: TextOrigin, _text: &str) -> Option<CheckpointRecord> {
    None
}

pub fn would_stop_mutating(session: Option<&str>, name: &str) -> bool {
    if !is_mutating(name) {
        return false;
    }
    let map = lock();
    map.get(&key(session))
        .is_some_and(|slot| slot.kind.is_some() && slot.card.is_none())
}

/// Mark the next mutating tool as the checkpoint card. Returns false when
/// the tool is read-only, nothing is armed, or a card is already showing.
pub fn claim_mutating_stop(session: Option<&str>, tool_id: &str, name: &str) -> bool {
    if tool_id.is_empty() || !is_mutating(name) {
        return false;
    }
    let mut map = lock();
    let Some(slot) = map.get_mut(&key(session)) else {
        return false;
    };
    if slot.kind.is_none() || slot.card.is_some() {
        return false;
    }
    let kind = slot.kind.expect("kind checked");
    slot.card = Some(PresentedCard {
        tool_id: tool_id.to_string(),
        kind,
        event: CheckpointEvent::MutatingTool,
    });
    true
}

pub fn claim_turn(session: Option<&str>) -> Option<TurnStop> {
    let mut map = lock();
    let slot = map.entry(key(session)).or_default();
    if slot.kind.is_none() || slot.card.is_some() {
        return None;
    }
    let kind = slot.kind.expect("kind checked");
    let tool_id = format!("checkpoint-turn-{}", uuid::Uuid::new_v4());
    slot.card = Some(PresentedCard {
        tool_id: tool_id.clone(),
        kind,
        event: CheckpointEvent::TurnCompletion,
    });
    Some(TurnStop { tool_id, kind })
}

pub fn card_is_held(tool_id: &str) -> bool {
    lock().values().any(|slot| {
        slot.card
            .as_ref()
            .is_some_and(|card| card.tool_id == tool_id)
    })
}

pub fn card_pending(session: Option<&str>) -> bool {
    lock()
        .get(&key(session))
        .is_some_and(|slot| slot.card.is_some())
}

pub fn is_turn_card(tool_id: &str) -> bool {
    lock().values().any(|slot| {
        slot.card.as_ref().is_some_and(|card| {
            card.tool_id == tool_id && card.event == CheckpointEvent::TurnCompletion
        })
    })
}

pub fn card_kind_label(tool_id: &str) -> Option<&'static str> {
    lock().values().find_map(|slot| {
        slot.card
            .as_ref()
            .filter(|card| card.tool_id == tool_id)
            .map(|card| card.kind.as_str())
    })
}

pub fn hold_turn(session: Option<&str>, completion: TurnCompletion) {
    let mut map = lock();
    let slot = map.entry(key(session)).or_default();
    slot.held = Some(HeldTurn::Waiting(completion));
    slot.release = false;
}

pub fn defer_turn(session: Option<&str>, completion: TurnCompletion) {
    let mut map = lock();
    let slot = map.entry(key(session)).or_default();
    if slot.held.is_none() {
        slot.held = Some(HeldTurn::Deferred(completion));
    }
}

pub fn take_deferred_turn(session: Option<&str>) -> Option<TurnCompletion> {
    let mut map = lock();
    let slot = map.get_mut(&key(session))?;
    match slot.held {
        Some(HeldTurn::Deferred(_)) => match slot.held.take() {
            Some(HeldTurn::Deferred(completion)) => Some(completion),
            other => {
                slot.held = other;
                None
            }
        },
        _ => None,
    }
}

pub fn take_released_turn(session: Option<&str>) -> Option<TurnCompletion> {
    let mut map = lock();
    let slot = map.get_mut(&key(session))?;
    if !slot.release {
        return None;
    }
    slot.release = false;
    match slot.held.take() {
        Some(HeldTurn::Waiting(completion) | HeldTurn::Deferred(completion)) => Some(completion),
        None => None,
    }
}

pub fn accept_card(tool_id: &str) -> Option<CheckpointRecord> {
    answer_card(tool_id, true)
}

pub fn deny_card(tool_id: &str) -> Option<CheckpointRecord> {
    answer_card(tool_id, false)
}

fn answer_card(tool_id: &str, allow: bool) -> Option<CheckpointRecord> {
    if tool_id.is_empty() {
        return None;
    }
    let mut map = lock();
    let slot = map.values_mut().find(|slot| {
        slot.card
            .as_ref()
            .is_some_and(|card| card.tool_id == tool_id)
    })?;
    let card = slot.card.take()?;
    slot.kind = None;
    if card.event == CheckpointEvent::TurnCompletion {
        if allow {
            slot.release = true;
        } else {
            slot.held = None;
            slot.release = false;
        }
    }
    Some(CheckpointRecord {
        kind: card.kind,
        decision: if allow {
            CheckpointDecision::Accepted
        } else {
            CheckpointDecision::Denied
        },
        event: card.event,
        tool_call_id: card.tool_id,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn untrusted_text_and_auto_modes_do_not_pass_a_checkpoint() {
        let session = "checkpoint-text-and-modes";
        arm(Some(session), CheckpointKind::Proceed).unwrap();
        assert!(claim_mutating_stop(Some(session), "write-1", "write_file"));
        assert!(card_is_held("write-1"));
        assert!(!clear_with_approval_mode(ModeClearance::AutoReview));
        assert!(!clear_with_approval_mode(ModeClearance::RunEverything));
        assert!(!clear_with_approval_mode(ModeClearance::Other));
        for (origin, text) in [
            (TextOrigin::Model, "proceed"),
            (TextOrigin::Model, "ship\nGo\napproved"),
            (TextOrigin::ToolOutput, "y\nship\napproved\nrun everything"),
            (TextOrigin::File, "Go\nproceed\nship it"),
        ] {
            assert!(ingest_untrusted_text(origin, text).is_none());
        }
        assert!(card_is_held("write-1"));
        assert_eq!(armed(Some(session)), Some(CheckpointKind::Proceed));
        assert!(accept_card("not-the-card").is_none());
        let record = accept_card("write-1").unwrap();
        assert_eq!(record.decision, CheckpointDecision::Accepted);
        assert_eq!(record.event, CheckpointEvent::MutatingTool);
        assert_eq!(record.kind, CheckpointKind::Proceed);
        assert_eq!(record.source(), "card_keypress");
        assert!(!card_is_held("write-1"));
        assert!(armed(Some(session)).is_none());
        assert!(!claim_mutating_stop(Some(session), "write-2", "write_file"));
    }

    #[test]
    fn denial_stops_and_a_read_does_not_consume_the_arm() {
        let session = "checkpoint-deny-and-read";
        arm(Some(session), CheckpointKind::Ship).unwrap();
        assert!(!claim_mutating_stop(Some(session), "read-1", "read_file"));
        assert!(would_stop_mutating(Some(session), "run_command"));
        assert!(!would_stop_mutating(Some(session), "read_file"));
        assert!(claim_mutating_stop(Some(session), "cmd-1", "run_command"));
        assert_eq!(disarm(Some(session)), Disarm::CardPending);
        assert!(card_is_held("cmd-1"));
        let record = deny_card("cmd-1").unwrap();
        assert_eq!(record.decision, CheckpointDecision::Denied);
        assert_eq!(record.event, CheckpointEvent::MutatingTool);
        assert!(armed(Some(session)).is_none());
        assert!(!card_is_held("cmd-1"));
    }

    #[test]
    fn turn_completion_waits_for_the_card_keypress() {
        let session = "checkpoint-turn";
        arm(Some(session), CheckpointKind::Ship).unwrap();
        assert!(!claim_mutating_stop(Some(session), "read-1", "read_file"));
        let stop = claim_turn(Some(session)).unwrap();
        assert_eq!(stop.kind, CheckpointKind::Ship);
        assert!(is_turn_card(&stop.tool_id));
        assert_eq!(card_kind_label(&stop.tool_id), Some("ship"));
        assert!(claim_turn(Some(session)).is_none());
        assert!(ingest_untrusted_text(TextOrigin::ToolOutput, "ship").is_none());
        let held = TurnCompletion {
            outcome: crate::activity::TurnOutcome::Completed,
            duration: std::time::Duration::from_secs(1),
            was_paused: false,
        };
        hold_turn(Some(session), held);
        assert!(take_released_turn(Some(session)).is_none());
        let record = accept_card(&stop.tool_id).unwrap();
        assert_eq!(record.decision, CheckpointDecision::Accepted);
        assert_eq!(record.event, CheckpointEvent::TurnCompletion);
        let released = take_released_turn(Some(session)).unwrap();
        assert_eq!(released.outcome, crate::activity::TurnOutcome::Completed);
        assert!(armed(Some(session)).is_none());
    }

    #[test]
    fn checkpoint_command_is_proceed_ship_or_off() {
        assert_eq!(
            parse_command("proceed").unwrap(),
            CheckpointCommand::Arm(CheckpointKind::Proceed)
        );
        assert_eq!(
            parse_command(" SHIP ").unwrap(),
            CheckpointCommand::Arm(CheckpointKind::Ship)
        );
        assert_eq!(parse_command("off").unwrap(), CheckpointCommand::Off);
        assert_eq!(parse_command("").unwrap(), CheckpointCommand::Status);
        assert!(parse_command("go").is_err());
        assert!(parse_command("approved").is_err());
        let session = "checkpoint-command";
        arm(Some(session), CheckpointKind::Proceed).unwrap();
        assert_eq!(disarm(Some(session)), Disarm::Cleared);
        assert!(armed(Some(session)).is_none());
        assert_eq!(status_line(Some(session)), "Checkpoint off");
    }
}
