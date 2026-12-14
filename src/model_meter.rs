//! Host-authored context meter. The model can read the line. It cannot edit history.

use std::time::Duration;

use crate::agent::stream::UsageInfo;
use crate::app::{AppState, Message, Role};

pub const METER_PREFIX: &str = "Host meter ";

pub fn is_host_meter(message: &Message) -> bool {
    message.role == Role::User && message.content.starts_with(METER_PREFIX)
}

pub fn last_non_meter(messages: &[Message]) -> Option<&Message> {
    messages
        .iter()
        .rev()
        .find(|message| !is_host_meter(message))
}

pub fn last_non_meter_mut(messages: &mut [Message]) -> Option<&mut Message> {
    messages
        .iter_mut()
        .rev()
        .find(|message| !is_host_meter(message))
}

pub struct MeterFacts {
    pub turn: u64,
    pub prompt_tokens: Option<u32>,
    pub context_window: Option<u64>,
    pub cached_tokens: Option<u32>,
    pub cost: Option<String>,
    pub elapsed: Option<Duration>,
}

pub fn format_model_meter(facts: &MeterFacts) -> String {
    let mut line = format!("{METER_PREFIX}{}:", facts.turn);
    match facts.prompt_tokens {
        Some(tokens) => line.push_str(&format!(" context {tokens} tokens")),
        None => line.push_str(" context unknown"),
    }
    if let Some(window) = facts.context_window {
        line.push_str(&format!(", window {window}"));
    }
    if let Some(cached) = facts.cached_tokens {
        line.push_str(&format!(", cached {cached}"));
    }
    if let Some(cost) = facts.cost.as_deref() {
        line.push_str(&format!(", cost {cost}"));
    }
    if let Some(elapsed) = facts.elapsed {
        line.push_str(&format!(", elapsed {}", format_elapsed(elapsed)));
    }
    line
}

fn format_elapsed(elapsed: Duration) -> String {
    let millis = u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX);
    if millis < 1_000 {
        format!("{millis}ms")
    } else {
        format!("{}s", millis / 1_000)
    }
}

pub fn append_model_meter(
    state: &mut AppState,
    enabled: bool,
    usage: Option<&UsageInfo>,
    elapsed: Option<Duration>,
    has_tools: bool,
) {
    if !enabled || has_tools {
        return;
    }
    let turn = state
        .messages
        .iter()
        .filter(|message| message.role == Role::User && message.content.starts_with(METER_PREFIX))
        .count() as u64
        + 1;
    let line = format_model_meter(&MeterFacts {
        turn,
        prompt_tokens: usage.map(|usage| usage.prompt_tokens),
        context_window: state.current_context_window_tokens,
        cached_tokens: usage.and_then(|usage| usage.cache_usage().read.tokens()),
        cost: usage.and_then(|usage| known_cost(state, usage)),
        elapsed,
    });
    state.messages.push(Message {
        retrieved_spans: Some(Vec::new()),
        role: Role::User,
        content: line,
        tool_calls: None,
        thinking: None,
        response_items: Vec::new(),
        timestamp: chrono::Utc::now(),
    });
}

pub(crate) fn known_cost(state: &AppState, usage: &UsageInfo) -> Option<String> {
    let catalog = state.official_pricing.as_ref()?;
    let (provider, model) = route_identity(state)?;
    let card = catalog.find(&provider, &model)?;
    let now = chrono::Utc::now();
    crate::pricing::actual_cost_for(card, None, usage, now, now).map(|cost| cost.render())
}

fn route_identity(state: &AppState) -> Option<(String, String)> {
    if let Some(route) = state.active_turn_route.as_ref() {
        return Some((route.active.provider.clone(), route.active.model.clone()));
    }
    state
        .current_model
        .as_ref()
        .map(|model| (model.provider.clone(), model.id.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::client::AgentClient;
    use crate::agent::stream::UsageInfo;

    fn usage(cached: Option<u32>) -> UsageInfo {
        UsageInfo {
            prompt_tokens: 1_200,
            completion_tokens: 30,
            total_tokens: 1_230,
            cached_prompt_tokens: cached,
            cache_write_tokens: None,
            reasoning_tokens: None,
            response_metadata: None,
            cache_usage_override: None,
        }
    }

    fn message(role: Role, content: &str) -> Message {
        Message {
            retrieved_spans: Some(Vec::new()),
            role,
            content: content.into(),
            tool_calls: None,
            thinking: None,
            response_items: Vec::new(),
            timestamp: chrono::DateTime::parse_from_rfc3339("2026-12-05T00:00:00Z")
                .unwrap()
                .to_utc(),
        }
    }

    #[test]
    fn meter_line_includes_known_price_and_omits_unknown_price() {
        let priced = format_model_meter(&MeterFacts {
            turn: 2,
            prompt_tokens: Some(1_200),
            context_window: Some(128_000),
            cached_tokens: Some(400),
            cost: Some("$0.012000 incremental".into()),
            elapsed: Some(Duration::from_secs(3)),
        });
        assert!(priced.starts_with("Host meter 2:"));
        assert!(priced.contains("context 1200 tokens"));
        assert!(priced.contains("window 128000"));
        assert!(priced.contains("cached 400"));
        assert!(priced.contains("cost $0.012000 incremental"));
        assert!(priced.contains("elapsed 3s"));

        let unpriced = format_model_meter(&MeterFacts {
            turn: 2,
            prompt_tokens: Some(1_200),
            context_window: Some(128_000),
            cached_tokens: Some(400),
            cost: None,
            elapsed: Some(Duration::from_millis(250)),
        });
        assert!(!unpriced.contains("cost"));
        assert!(unpriced.contains("elapsed 250ms"));
    }

    #[test]
    fn meter_stays_out_of_the_system_prefix_and_off_means_absent() {
        let mut with_meter = vec![
            message(Role::System, "checkpoint stays in the prefix"),
            message(Role::User, "fix the test"),
            message(Role::Assistant, "done"),
        ];
        let mut state = AppState {
            messages: with_meter.clone(),
            current_context_window_tokens: Some(128_000),
            ..Default::default()
        };
        append_model_meter(
            &mut state,
            false,
            Some(&usage(Some(400))),
            Some(Duration::from_secs(1)),
            false,
        );
        assert_eq!(state.messages.len(), 3);

        append_model_meter(
            &mut state,
            true,
            Some(&usage(Some(400))),
            Some(Duration::from_secs(1)),
            true,
        );
        assert_eq!(state.messages.len(), 3, "a tool call is still mid-turn");

        append_model_meter(
            &mut state,
            true,
            Some(&usage(Some(400))),
            Some(Duration::from_secs(1)),
            false,
        );
        let line = state.messages.last().unwrap().content.clone();
        assert!(line.contains("Host meter 1:"));
        assert!(line.contains("context 1200 tokens"));
        assert!(line.contains("window 128000"));
        assert!(line.contains("cached 400"));
        assert!(line.contains("elapsed 1s"));
        assert!(!line.contains("cost"));
        with_meter.push(state.messages.last().unwrap().clone());

        let mut second = with_meter.clone();
        second.last_mut().unwrap().content =
            "Host meter 1: context 1400 tokens, window 128000, cached 10, elapsed 4s".into();
        let first = AgentClient::build_segmented_messages(
            Some("stable system"),
            None,
            &with_meter,
            None,
            &[],
        )
        .unwrap();
        let next =
            AgentClient::build_segmented_messages(Some("stable system"), None, &second, None, &[])
                .unwrap();
        let prefix = |assembly: crate::request::PromptAssembly| {
            serde_json::to_vec(&assembly.messages[..assembly.stable_prefix_messages]).unwrap()
        };
        assert_eq!(prefix(first.clone()), prefix(next));
        let wire = serde_json::to_string(&first.messages).unwrap();
        assert!(wire.contains("Host meter 1:"));
        assert!(wire.contains("stable system"));

        append_model_meter(
            &mut state,
            true,
            Some(&usage(Some(400))),
            Some(Duration::from_secs(2)),
            false,
        );
        assert!(state
            .messages
            .last()
            .unwrap()
            .content
            .contains("Host meter 2:"));
    }

    #[test]
    fn host_meter_is_not_the_substantive_tail() {
        let mut messages = vec![
            message(Role::Assistant, "done"),
            message(Role::User, "Host meter 1: context 1 tokens"),
        ];
        assert_eq!(last_non_meter(&messages).unwrap().content, "done");
        last_non_meter_mut(&mut messages).unwrap().content = "noted".into();
        assert_eq!(messages[0].content, "noted");
        assert!(is_host_meter(&messages[1]));
    }
}
