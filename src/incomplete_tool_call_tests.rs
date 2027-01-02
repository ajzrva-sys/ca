use super::*;
use crate::agent::client::{ChatBackend, ChatMessage, ToolDef};
use crate::agent::stream::{FinishReason, ProviderError, ProviderEvent};
use std::collections::VecDeque;
use std::sync::Mutex;
use tokio::sync::mpsc;

struct ScriptedProvider {
    turns: Mutex<VecDeque<Vec<ProviderEvent>>>,
}

impl ScriptedProvider {
    fn new(turns: Vec<Vec<ProviderEvent>>) -> Self {
        Self {
            turns: Mutex::new(turns.into()),
        }
    }
}

#[async_trait::async_trait]
impl ChatBackend for ScriptedProvider {
    async fn stream_chat(
        &self,
        _messages: &[ChatMessage],
        _tools: &[ToolDef],
    ) -> Result<mpsc::UnboundedReceiver<Result<ProviderEvent, ProviderError>>, ProviderError> {
        let turn = self
            .turns
            .lock()
            .unwrap()
            .pop_front()
            .ok_or_else(|| ProviderError::Protocol("no scripted response remaining".into()))?;
        let (sender, receiver) = mpsc::unbounded_channel();
        for event in turn {
            sender.send(Ok(event)).unwrap();
        }
        drop(sender);
        Ok(receiver)
    }

    async fn stream_prepared(
        &self,
        request: &crate::request::PreparedModelRequest,
    ) -> Result<mpsc::UnboundedReceiver<Result<ProviderEvent, ProviderError>>, ProviderError> {
        self.stream_chat(&request.messages, &request.tools).await
    }
}

fn incomplete_write_events(kind: &str) -> Vec<ProviderEvent> {
    let arguments = r#"{"path":"must-not-exist.txt","content":"no"}"#;
    let mut events = Vec::new();
    match kind {
        "missing_id" => {
            events.push(ProviderEvent::ToolCallStart {
                index: 0,
                id: String::new(),
                name: "write_file".into(),
            });
            events.push(ProviderEvent::ToolCallArg {
                index: 0,
                arg: arguments.into(),
            });
        }
        "missing_name" => {
            events.push(ProviderEvent::ToolCallStart {
                index: 0,
                id: "call-1".into(),
                name: String::new(),
            });
            events.push(ProviderEvent::ToolCallArg {
                index: 0,
                arg: arguments.into(),
            });
        }
        "missing_arguments" => {
            events.push(ProviderEvent::ToolCallStart {
                index: 0,
                id: "call-1".into(),
                name: "write_file".into(),
            });
        }
        "invalid_arguments" => {
            events.push(ProviderEvent::ToolCallStart {
                index: 0,
                id: "call-1".into(),
                name: "write_file".into(),
            });
            events.push(ProviderEvent::ToolCallArg {
                index: 0,
                arg: "{\"path\":".into(),
            });
        }
        "arg_without_start" => {
            events.push(ProviderEvent::ToolCallArg {
                index: 0,
                arg: arguments.into(),
            });
        }
        other => panic!("unknown incomplete kind {other}"),
    }
    events.push(ProviderEvent::Finish {
        reason: FinishReason::ToolCalls,
        usage: None,
    });
    events.push(ProviderEvent::Done);
    events
}

fn streaming_state() -> AppState {
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.messages.push(Message {
        retrieved_spans: Some(Vec::new()),
        role: Role::User,
        content: "write the file".into(),
        tool_calls: None,
        thinking: None,
        timestamp: chrono::Utc::now(),
        response_items: Vec::new(),
    });
    state.active_turn_start_message_count = Some(0);
    state.turn_lifecycle.begin();
    state.active_tool_names = std::collections::HashSet::from(["write_file".to_string()]);
    state.streaming = Some(StreamingState {
        provider_text: Default::default(),
        usage_handle: crate::usage::UsageHandle::test_handle(),
        content: String::new(),
        tool_calls: Vec::new(),
        thinking: None,
        last_usage: None,
        response_items: Vec::new(),
        reasoning_started_at: None,
        reasoning_duration: None,
        generation_started_at: None,
    });
    state
}

fn assert_incomplete_turn_failed(state: &AppState) {
    assert_eq!(
        state.status_message.as_deref(),
        Some(crate::agent::stream::INCOMPLETE_PROVIDER_TOOL_CALL)
    );
    assert!(state.messages.iter().any(|message| {
        message.role == Role::Assistant
            && message.content == crate::agent::stream::INCOMPLETE_PROVIDER_TOOL_CALL
            && message.tool_calls.is_none()
    }));
    assert!(state
        .messages
        .iter()
        .all(|message| message.tool_calls.is_none()));
    assert!(state.streaming.is_none());
    assert_eq!(state.turn_lifecycle.outcome, activity::TurnOutcome::Failed);
}

#[tokio::test]
async fn tui_scripted_incomplete_tool_call_ends_the_turn_without_running_tools() {
    for kind in [
        "missing_id",
        "missing_name",
        "missing_arguments",
        "invalid_arguments",
        "arg_without_start",
    ] {
        let backend = ScriptedProvider::new(vec![incomplete_write_events(kind)]);
        let prepared = crate::request::PreparedModelRequest::new(
            crate::request::RequestKind::Scripted,
            "fake",
            "model",
            vec![ChatMessage {
                role: "user".into(),
                content: crate::image_content::ModelContent::text("write the file"),
                tool_calls: None,
                tool_call_id: None,
                response_items: Vec::new(),
            }],
            Vec::new(),
            crate::agent::client::ChatRequestOptions::default(),
        );
        let mut stream = backend.stream_prepared(&prepared).await.unwrap();
        let mut state = streaming_state();
        let error = agent::stream::consume_stream(&mut stream, |event| {
            handle_stream_delta(&mut state, event.clone());
        })
        .await
        .expect_err(kind);
        assert!(error.is_incomplete_tool_call(), "{kind}: {error:?}");
        apply_stream_failure(&mut state, "fake", &error);
        assert_incomplete_turn_failed(&state);
    }
}

#[test]
fn tui_finish_incomplete_partial_tool_call_fails_closed() {
    for (id, name, arguments) in [
        (None, Some("write_file"), r#"{"path":"must-not-exist.txt"}"#),
        (
            Some(""),
            Some("write_file"),
            r#"{"path":"must-not-exist.txt"}"#,
        ),
        (Some("call-1"), None, r#"{"path":"must-not-exist.txt"}"#),
        (Some("call-1"), Some(""), r#"{"path":"must-not-exist.txt"}"#),
        (Some("call-1"), Some("write_file"), ""),
        (Some("call-1"), Some("write_file"), "{\"path\":"),
    ] {
        let mut state = streaming_state();
        if let Some(streaming) = state.streaming.as_mut() {
            streaming.tool_calls.push(PartialToolCall {
                index: 0,
                id: id.map(str::to_string),
                name: name.map(str::to_string),
                arguments: arguments.into(),
            });
        }
        let finalized = state.streaming.as_ref().map(|streaming| {
            finalize_streamed_tool_calls(
                streamed_tool_calls_for_finalization(streaming),
                &state.active_tool_names,
                false,
            )
        });
        assert_eq!(
            finalized.as_ref().and_then(|result| result.as_ref().err()),
            Some(&FinalizeStreamedToolCallsError::Incomplete)
        );
        assert!(streamed_tool_finalize_is_incomplete(
            state.streaming.is_some(),
            finalized.as_ref()
        ));
        fail_interactive_incomplete_tool_call(&mut state);
        assert_incomplete_turn_failed(&state);
    }
}

#[test]
fn tui_finish_finalize_mismatch_fails_closed() {
    let mut missing_finalize = streaming_state();
    assert!(streamed_tool_finalize_is_incomplete(true, None));
    fail_interactive_incomplete_tool_call(&mut missing_finalize);
    assert_incomplete_turn_failed(&missing_finalize);

    let mut missing_streaming = streaming_state();
    missing_streaming.streaming = None;
    let finalized = Ok((Vec::new(), false));
    assert!(streamed_tool_finalize_is_incomplete(
        false,
        Some(&finalized)
    ));
    fail_interactive_incomplete_tool_call(&mut missing_streaming);
    assert_eq!(
        missing_streaming.status_message.as_deref(),
        Some(crate::agent::stream::INCOMPLETE_PROVIDER_TOOL_CALL)
    );
    assert!(missing_streaming
        .messages
        .iter()
        .any(|message| { message.content == crate::agent::stream::INCOMPLETE_PROVIDER_TOOL_CALL }));
}

#[test]
fn complete_streamed_tool_call_still_finalizes() {
    let advertised = std::collections::HashSet::from(["write_file".to_string()]);
    let (calls, recovered) = finalize_streamed_tool_calls(
        vec![PartialToolCall {
            index: 0,
            id: Some("call-1".into()),
            name: Some("write_file".into()),
            arguments: r#"{"path":"ok.txt","content":"yes"}"#.into(),
        }],
        &advertised,
        false,
    )
    .unwrap();
    assert!(!recovered);
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].id, "call-1");
    assert_eq!(calls[0].name, "write_file");
    assert_eq!(calls[0].status, ToolStatus::Running);
}
