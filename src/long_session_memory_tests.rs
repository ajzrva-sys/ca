//! Long-session memory measurements and retainer checks.
use super::*;
use crate::agent::stream::{ProviderResponseItem, ProviderStateSourceV1};
use crate::app::{
    Message, Role, ToolCall, ToolStatus, TranscriptAgentSummary, TranscriptMessageAnnotation,
    TranscriptTurnOutcome,
};
use sha2::{Digest, Sha256};

const TURNS: usize = 1100;
const TOOL_BYTES: usize = 8 * 1024;
const DIFF_BYTES: usize = 12 * 1024;
const SUBAGENT_BYTES: usize = 4 * 1024;

fn stamp(turn: usize, step: i64) -> chrono::DateTime<chrono::Utc> {
    chrono::DateTime::from_timestamp(1_700_000_000 + (turn as i64) * 3 + step, 0).unwrap()
}

fn fill(prefix: &str, bytes: usize) -> String {
    let mut out = String::with_capacity(bytes + prefix.len() + 8);
    out.push_str(prefix);
    while out.len() < bytes {
        out.push_str(" payload-line-0123456789abcdef\n");
    }
    out.truncate(bytes);
    out
}

fn tool_output(turn: usize) -> String {
    if turn % 10 == 0 {
        fill(
            &format!("diff --git a/src/turn_{turn}.rs b/src/turn_{turn}.rs\n@@ -1,3 +1,4 @@\n"),
            DIFF_BYTES,
        )
    } else if turn % 20 == 1 {
        format!(
            "[image/png 1280×720; image available only in this process]\n{}",
            fill(&format!("image-meta-{turn} "), 512)
        )
    } else {
        fill(&format!("tool-result-{turn} "), TOOL_BYTES)
    }
}

fn synthetic_messages() -> Vec<Message> {
    let mut messages = Vec::with_capacity(TURNS * 2);
    for turn in 0..TURNS {
        messages.push(Message {
            retrieved_spans: Some(Vec::new()),
            role: Role::User,
            content: format!("Turn {turn}: inspect the workspace and report the result."),
            tool_calls: None,
            thinking: None,
            response_items: Vec::new(),
            timestamp: stamp(turn, 0),
        });
        let output = tool_output(turn);
        let mut response_items = Vec::new();
        if turn % 15 == 0 {
            response_items.push(ProviderResponseItem::ChatReasoning {
                source: ProviderStateSourceV1::for_test(
                    "memory-fixture",
                    crate::agent::ProviderProtocol::ChatCompletions,
                ),
                content: fill(&format!("reasoning-{turn} "), 1024),
            });
        }
        messages.push(Message {
            retrieved_spans: Some(Vec::new()),
            role: Role::Assistant,
            content: format!("Completed turn {turn}."),
            tool_calls: Some(vec![ToolCall {
                observation: None,
                output_source: None,
                id: format!("call-{turn}"),
                name: if turn % 10 == 0 {
                    "edit_file".into()
                } else {
                    "read_file".into()
                },
                arguments: format!("{{\"path\":\"src/turn_{turn}.rs\"}}"),
                arguments_retrieved_spans: Vec::new(),
                status: ToolStatus::Done,
                output: Some(output),
                started_at: Some(stamp(turn, 1)),
            }]),
            thinking: Some(fill(&format!("think-{turn} "), 256)),
            response_items,
            timestamp: stamp(turn, 1),
        });
    }
    messages
}

fn synthetic_session() -> session::SessionV2 {
    let messages = synthetic_messages();
    let mut session = session::SessionV2::new(
        "long session memory fixture",
        "/workspace/ca",
        "local",
        "memory-model",
        messages,
    );
    session.id = uuid::Uuid::from_u128(0x10_55_e551_0_u128);
    session.created_at = stamp(0, 0);
    session.updated_at = stamp(TURNS - 1, 2);
    for turn in 0..TURNS {
        session
            .transcript_annotations
            .push(TranscriptMessageAnnotation {
                message_timestamp: stamp(turn, 1),
                turn_id: uuid::Uuid::from_u128(turn as u128 + 1),
                reasoning_duration_ms: Some(25),
                provider: Some("local".into()),
                model: Some("memory-model".into()),
                total_turn_duration_ms: Some(40),
                terminal_outcome: Some(TranscriptTurnOutcome::Completed),
            });
        if turn % 25 == 0 {
            session
                .transcript_agent_summaries
                .push(TranscriptAgentSummary {
                    agent_id: crate::agent::subagent::AgentId(uuid::Uuid::from_u128(
                        10_000 + turn as u128,
                    )),
                    turn_id: uuid::Uuid::from_u128(turn as u128 + 1),
                    purpose: crate::agent::subagent::AgentRunPurpose::Subagent,
                    task: format!("Summarize turn {turn}"),
                    role: Some("explore".into()),
                    model: Some("memory-model".into()),
                    provider: Some("local".into()),
                    created_at: Some(stamp(turn, 1)),
                    status: crate::agent::subagent::AgentStatus::Completed,
                    summary: fill(&format!("subagent-transcript-{turn}\n"), SUBAGENT_BYTES),
                    updated_at: stamp(turn, 2),
                });
        }
    }
    session
}

fn message_payload_bytes(messages: &[Message]) -> usize {
    let mut bytes = messages.len() * std::mem::size_of::<Message>();
    for message in messages {
        bytes = bytes
            .saturating_add(message.content.capacity())
            .saturating_add(message.thinking.as_ref().map_or(0, String::capacity));
        if let Some(calls) = &message.tool_calls {
            bytes = bytes.saturating_add(calls.capacity() * std::mem::size_of::<ToolCall>());
            for call in calls {
                bytes = bytes
                    .saturating_add(call.id.capacity())
                    .saturating_add(call.name.capacity())
                    .saturating_add(call.arguments.capacity())
                    .saturating_add(call.output.as_ref().map_or(0, String::capacity));
            }
        }
        for item in &message.response_items {
            if let ProviderResponseItem::ChatReasoning { content, .. } = item {
                bytes = bytes.saturating_add(content.capacity());
            }
        }
    }
    bytes
}

fn summary_payload_bytes(summaries: &[TranscriptAgentSummary]) -> usize {
    summaries
        .iter()
        .map(|summary| {
            summary.task.capacity()
                + summary.summary.capacity()
                + summary.role.as_ref().map_or(0, String::capacity)
                + summary.model.as_ref().map_or(0, String::capacity)
                + summary.provider.as_ref().map_or(0, String::capacity)
        })
        .sum()
}

fn proc_status_kb(key: &str) -> u64 {
    let Ok(status) = std::fs::read_to_string("/proc/self/status") else {
        return 0;
    };
    status
        .lines()
        .find_map(|line| {
            let rest = line.strip_prefix(key)?.trim();
            rest.split_whitespace().next()?.parse().ok()
        })
        .unwrap_or(0)
}

fn rss_kb() -> u64 {
    proc_status_kb("VmRSS:")
}

fn hwm_kb() -> u64 {
    proc_status_kb("VmHWM:")
}

fn retained_payload(state: &AppState) -> (usize, usize, usize) {
    let live = message_payload_bytes(&state.messages);
    let saved = state
        .current_session
        .as_ref()
        .map(|session| message_payload_bytes(&session.messages))
        .unwrap_or(0);
    let summaries = summary_payload_bytes(&state.transcript_agent_summaries)
        + state
            .current_session
            .as_ref()
            .map(|session| summary_payload_bytes(&session.transcript_agent_summaries))
            .unwrap_or(0);
    (live, saved, summaries)
}

fn request_bytes(state: &AppState) -> Vec<u8> {
    let projected =
        context::messages_for_request(&state.messages, state.context_checkpoint.as_ref());
    serde_json::to_vec(&projected).expect("request projection serializes")
}

fn save_fixture(root: &std::path::Path) -> (session::SessionStore, uuid::Uuid, usize) {
    let store = session::SessionStore::new(root.join("sessions"));
    let mut session = synthetic_session();
    let id = session.id;
    let turns = session.messages.len();
    store.save(&mut session).expect("save synthetic session");
    (store, id, turns)
}

#[test]
fn long_session_memory_resume_hydrate_and_render() {
    let root = tempfile::tempdir().unwrap();
    let (store, id, message_count) = save_fixture(root.path());
    assert!(message_count >= 2000, "fixture needs 1,000+ turns");

    let rss_before = rss_kb();
    let recent = store
        .load_recent(&id.to_string(), session::SESSION_HISTORY_PAGE_SIZE)
        .expect("paged resume");
    let mut state = crate::tui::test_support::test_state();
    apply_recent_session(&mut state, recent);
    let screen_paged = crate::tui::test_support::render_to_text(&state, 100, 30);
    let (live_paged, saved_paged, summaries_paged) = retained_payload(&state);
    let rss_paged = rss_kb();
    let hwm_paged = hwm_kb();

    let loaded = store.load(&id.to_string()).expect("full resume");
    apply_loaded_session(&mut state, loaded);
    let request_before_render = request_bytes(&state);
    let screen_full = crate::tui::test_support::render_to_text(&state, 100, 30);
    let (live_full, saved_full, summaries_full) = retained_payload(&state);
    let cache_bytes = state.transcript_cache.debug_stats().2.unwrap_or(0);
    let rss_full = rss_kb();
    let hwm_full = hwm_kb();
    let request_after_render = request_bytes(&state);

    let screen_sha = format!("{:x}", Sha256::digest(screen_full.as_bytes()));
    let request_sha = format!("{:x}", Sha256::digest(&request_after_render));
    eprintln!(
        "LONG_SESSION_MEMORY messages={message_count} rss_before_kb={rss_before} \
         paged_live={live_paged} paged_saved={saved_paged} paged_summaries={summaries_paged} \
         paged_rss_kb={rss_paged} paged_hwm_kb={hwm_paged} \
         full_live={live_full} full_saved={saved_full} full_summaries={summaries_full} \
         cache_bytes={cache_bytes} full_rss_kb={rss_full} full_hwm_kb={hwm_full} \
         request_bytes={} request_sha={request_sha} screen_sha={screen_sha}",
        request_after_render.len()
    );

    assert_eq!(state.messages.len(), message_count);
    assert_eq!(request_before_render, request_after_render);
    assert!(screen_paged.contains("Completed turn") || screen_paged.contains("Turn "));
    assert!(screen_full.contains("Completed turn") || screen_full.contains("Turn "));
    assert!(live_full > 0);
    assert_eq!(
        request_sha,
        "869f90add26dab4ae00d246ba3e51b9af822c1253eb6829c5f397dd9e3c537de"
    );
    assert_eq!(
        screen_sha,
        "fb10e957567d11ac2a8d462b8dd0061097fe811cf60ed197f5aeadf5a4c098ef"
    );
    assert!(
        saved_full.saturating_mul(4) < live_full,
        "resumed session kept a second copy of history: live={live_full} saved={saved_full}"
    );
    assert!(
        saved_paged.saturating_mul(4) < live_paged.max(1),
        "paged resume kept a second copy of history: live={live_paged} saved={saved_paged}"
    );
    let saved_summaries = state
        .current_session
        .as_ref()
        .map(|session| summary_payload_bytes(&session.transcript_agent_summaries))
        .unwrap_or(0);
    assert_eq!(saved_summaries, 0);
}

#[test]
fn long_session_headless_history_load_keeps_request_bytes() {
    let root = tempfile::tempdir().unwrap();
    let (store, id, message_count) = save_fixture(root.path());
    let loaded = store.load(&id.to_string()).expect("headless full load");
    assert_eq!(loaded.messages.len(), message_count);
    let projected =
        context::messages_for_request(&loaded.messages, loaded.context_checkpoint.as_ref());
    let bytes = serde_json::to_vec(&projected).unwrap();
    let again = store.load(&id.to_string()).expect("repeat load");
    let projected_again =
        context::messages_for_request(&again.messages, again.context_checkpoint.as_ref());
    assert_eq!(bytes, serde_json::to_vec(&projected_again).unwrap());
    let mut state = crate::tui::test_support::test_state();
    apply_loaded_session(&mut state, loaded);
    let rss = rss_kb();
    let hwm = hwm_kb();
    let (live, saved, summaries) = retained_payload(&state);
    eprintln!(
        "LONG_SESSION_HEADLESS messages={message_count} live={live} saved={saved} \
         summaries={summaries} rss_kb={rss} hwm_kb={hwm} request_bytes={}",
        bytes.len()
    );
    assert_eq!(state.messages.len(), message_count);
    assert_eq!(request_bytes(&state), bytes);
    assert!(
        saved.saturating_mul(4) < live,
        "headless resume kept a second copy of history: live={live} saved={saved}"
    );
}
