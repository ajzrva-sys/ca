use super::*;
use crate::app::{PendingApproval, Role, ToolCall, ToolStatus};
use crate::interaction::PendingManualResolution;

fn pending_command(tool_id: &str) -> PendingApproval {
    PendingApproval {
        tool_name: "run_command".into(),
        tool_args: r#"{"command":"echo stale"}"#.into(),
        tool_id: tool_id.into(),
        network_requested: false,
        email_preview: None,
        email_draft_ref: None,
    }
}

fn unfinished_call(tool_id: &str) -> ToolCall {
    ToolCall {
        observation: None,
        output_source: None,
        arguments_retrieved_spans: Vec::new(),
        id: tool_id.into(),
        name: "run_command".into(),
        arguments: r#"{"command":"echo stale"}"#.into(),
        status: ToolStatus::Running,
        output: None,
        started_at: Some(chrono::Utc::now()),
    }
}

fn workflow_pause_state(store: &session::SessionStore) -> (AppState, uuid::Uuid) {
    let session = session::SessionV2::new("Pause", "/workspace", "p", "m", Vec::new());
    let session_id = session.id;
    turn_journal::begin(store.access_coordinator().scope(), session_id, "0:pause").unwrap();
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.turn_lifecycle.begin();
    state.stream_generation = 7;
    state.active_turn_start_message_count = Some(0);
    state.current_session = Some(session);
    state.session_store = Some(store.clone());
    state.messages.push(Message {
        retrieved_spans: Some(Vec::new()),
        role: Role::Assistant,
        content: "Working.".into(),
        tool_calls: Some(vec![unfinished_call("pending-pause")]),
        thinking: None,
        timestamp: chrono::Utc::now(),
        response_items: Vec::new(),
    });
    state
        .approval_queue
        .begin_batch(vec![pending_command("pending-pause")]);
    state
        .manual_resolutions
        .begin(vec![PendingManualResolution::Approval(pending_command(
            "pending-pause",
        ))]);
    state.workflow_pause_requested = true;
    (state, session_id)
}

#[test]
fn workflow_pause_invalidates_pending_approval_and_fences_the_call() {
    let temp = tempfile::tempdir().unwrap();
    let store = session::SessionStore::new(temp.path());
    let (mut state, session_id) = workflow_pause_state(&store);
    state.approval_queue.bind_turn(state.stream_generation);
    let card_id = state.approval_queue.current_card_id().unwrap();
    let mut stream = None;
    let mut tools = None;
    let mut approval = None;
    let mut goal = None;
    apply_requested_workflow_pause(
        &mut state,
        &store,
        TurnTaskHandles {
            stream: &mut stream,
            tools: &mut tools,
            approval: &mut approval,
            goal: &mut goal,
        },
    );

    assert!(
        !state.approval_queue.is_active(),
        "workflow pause must drop the live approval card"
    );
    assert!(
        !state
            .approval_queue
            .bind_answer(card_id, crate::app::CardAnswer::Allow),
        "a yes after workflow pause must not bind to the cancelled card"
    );
    assert!(
        !state.manual_resolutions.is_active(),
        "workflow pause must drop queued manual approvals"
    );
    assert_ne!(
        state.stream_generation, 7,
        "workflow pause must invalidate in-flight tool and approval events"
    );
    assert!(turn_journal::approval_is_fenced(
        Some(&session_id.to_string()),
        "pending-pause"
    ));
    assert!(matches!(
        turn_journal::before_tool(
            Some(&session_id.to_string()),
            "pending-pause",
            "run_command",
            r#"{"command":"echo stale"}"#,
            turn_journal::ApprovalDecision::UserApproved,
        )
        .unwrap(),
        turn_journal::ToolGate::Hold { .. }
    ));
    let calls = state.messages[0]
        .tool_calls
        .as_ref()
        .expect("interrupted batch stays paired");
    assert_eq!(calls[0].output.as_deref(), Some("Cancelled"));
    assert_eq!(calls[0].status, ToolStatus::Error);
    turn_journal::close(session_id);
}

#[test]
fn cancelled_turn_does_not_present_a_queued_approval() {
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.turn_lifecycle.begin();
    state.stream_generation = 3;
    state.turn_lifecycle.cancel();
    state
        .manual_resolutions
        .begin(vec![PendingManualResolution::Approval(pending_command(
            "late-card",
        ))]);
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let mut cancel = None;
    activate_next_manual_resolution(&mut state, &CaConfig::default(), &tx, &mut cancel);
    assert!(
        !state.approval_queue.is_active(),
        "a cancelled turn must not resurface a queued approval card"
    );
}

#[test]
fn late_approval_answer_after_workflow_pause_is_rejected() {
    let temp = tempfile::tempdir().unwrap();
    let store = session::SessionStore::new(temp.path());
    let (mut state, session_id) = workflow_pause_state(&store);
    state.approval_queue.bind_turn(state.stream_generation);
    let mut stream = None;
    let mut tools = None;
    let mut approval = None;
    let mut goal = None;
    apply_requested_workflow_pause(
        &mut state,
        &store,
        TurnTaskHandles {
            stream: &mut stream,
            tools: &mut tools,
            approval: &mut approval,
            goal: &mut goal,
        },
    );
    assert!(
        state.approval_queue.current().is_none(),
        "the cancelled card must not remain answerable"
    );
    state
        .approval_queue
        .begin_batch(vec![pending_command("pending-pause")]);
    state.approval_queue.bind_turn(7);
    assert!(!approval_answer_is_live(&state));
    reject_stale_approval_answer(&mut state);
    assert_eq!(
        state.status_message.as_deref(),
        Some("Late approval rejected; the turn is no longer active")
    );
    assert!(!state.approval_queue.is_active());
    let calls = state.messages[0].tool_calls.as_ref().unwrap();
    assert_eq!(calls[0].output.as_deref(), Some("Cancelled"));
    turn_journal::close(session_id);
}

#[test]
fn live_approval_stays_bound_to_the_current_turn_generation() {
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.turn_lifecycle.begin();
    state.stream_generation = 4;
    state
        .approval_queue
        .begin_batch(vec![pending_command("live-yes")]);
    state.approval_queue.bind_turn(4);
    assert!(approval_answer_is_live(&state));
    state.stream_generation = 5;
    assert!(
        !approval_answer_is_live(&state),
        "an answer must match the live turn generation"
    );
}

#[test]
fn steer_interrupt_clears_approval_and_pairs_cancelled() {
    let temp = tempfile::tempdir().unwrap();
    let store = session::SessionStore::new(temp.path());
    let session = session::SessionV2::new("Steer", "/workspace", "p", "m", Vec::new());
    let session_id = session.id;
    turn_journal::begin(store.access_coordinator().scope(), session_id, "0:steer").unwrap();
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.turn_lifecycle.begin();
    state.stream_generation = 2;
    state.active_turn_start_message_count = Some(0);
    state.current_session = Some(session);
    state.session_store = Some(store.clone());
    state.messages.push(Message {
        retrieved_spans: Some(Vec::new()),
        role: Role::Assistant,
        content: "Working.".into(),
        tool_calls: Some(vec![unfinished_call("steer-1")]),
        thinking: None,
        timestamp: chrono::Utc::now(),
        response_items: Vec::new(),
    });
    state
        .approval_queue
        .begin_batch(vec![pending_command("steer-1")]);
    let mut stream = None;
    let mut tools = None;
    let mut approval = None;
    let mut goal = None;
    assert!(prepare_interrupt_submission(
        &mut state,
        "stop and do this instead",
        None,
        &store,
        TurnTaskHandles {
            stream: &mut stream,
            tools: &mut tools,
            approval: &mut approval,
            goal: &mut goal,
        },
    )
    .is_some());
    assert!(!state.approval_queue.is_active());
    let calls = state.messages[0].tool_calls.as_ref().unwrap();
    assert_eq!(calls[0].output.as_deref(), Some("Cancelled"));
    assert!(turn_journal::approval_is_fenced(
        Some(&session_id.to_string()),
        "steer-1"
    ));
    turn_journal::close(session_id);
}
