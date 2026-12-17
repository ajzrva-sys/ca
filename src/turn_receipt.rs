//! Host-only receipt for the last idle turn. It is not a transcript message.

use crate::agent::stream::UsageInfo;
use crate::app::{AppState, Message, Role, ToolCall, ToolStatus};

const FILE_TOOLS: &[&str] = &[
    "write_file",
    "edit_file",
    "search_replace",
    "hashline_edit",
    "apply_patch",
    "delete_file",
];
const MAX_FILES: usize = 8;
const MAX_COMMANDS: usize = 4;
const MAX_COMMAND_CHARS: usize = 48;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnReceipt {
    /// Index of the user message that opened the turn. Tool calls after it count.
    since_message: Option<usize>,
    requests: u32,
    prompt_tokens: Option<u32>,
    completion_tokens: u64,
    cached_tokens: Option<u32>,
    cost: Option<String>,
}

impl TurnReceipt {
    fn anchor(messages: &[Message]) -> Option<usize> {
        messages.iter().rposition(|message| {
            message.role == Role::User && !crate::model_meter::is_host_meter(message)
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandRow {
    pub command: String,
    pub outcome: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnView {
    pub files: Vec<String>,
    pub commands: Vec<CommandRow>,
    pub shell: bool,
    pub requests: u32,
    pub prompt_tokens: Option<u32>,
    pub completion_tokens: u64,
    pub cached_tokens: Option<u32>,
    pub cost: Option<String>,
}

impl TurnView {
    pub fn visible(&self) -> bool {
        !self.lines().is_empty()
    }

    pub fn lines(&self) -> Vec<String> {
        let mut lines = Vec::new();
        if !self.files.is_empty() || self.shell {
            if self.files.is_empty() {
                lines.push("Files: none from file tools".to_string());
            } else {
                let shown = self
                    .files
                    .iter()
                    .take(MAX_FILES)
                    .map(|path| truncate_chars(path, 64))
                    .collect::<Vec<_>>()
                    .join(", ");
                let extra = self.files.len().saturating_sub(MAX_FILES);
                if extra == 0 {
                    lines.push(format!("Files: {shown}"));
                } else {
                    lines.push(format!("Files: {shown} (+{extra} more)"));
                }
            }
        }
        if !self.commands.is_empty() {
            let tail = self.commands.len().saturating_sub(MAX_COMMANDS);
            let shown = self
                .commands
                .iter()
                .skip(tail)
                .map(|row| {
                    format!(
                        "{} {}",
                        truncate_chars(&row.command, MAX_COMMAND_CHARS),
                        row.outcome
                    )
                })
                .collect::<Vec<_>>()
                .join(" · ");
            if tail == 0 {
                lines.push(format!("Commands: {shown}"));
            } else {
                lines.push(format!("Commands: {tail} earlier · {shown}"));
            }
        }
        if self.shell {
            lines.push("Shell edits undo with /undo".to_string());
        }
        if self.requests > 0 {
            let mut usage = format!(
                "{} request{} · context {} · output {}",
                self.requests,
                if self.requests == 1 { "" } else { "s" },
                self.prompt_tokens
                    .map(|tokens| tokens.to_string())
                    .unwrap_or_else(|| "unknown".into()),
                self.completion_tokens
            );
            if let Some(cached) = self.cached_tokens {
                usage.push_str(&format!(" · cached {cached}"));
            }
            if let Some(cost) = self.cost.as_deref() {
                usage.push_str(" · ");
                usage.push_str(cost);
            }
            lines.push(usage);
        }
        lines
    }
}

pub fn note_completed_response(state: &mut AppState, usage: Option<&UsageInfo>) {
    let mut receipt = state.turn_receipt.take().unwrap_or(TurnReceipt {
        since_message: TurnReceipt::anchor(&state.messages),
        requests: 0,
        prompt_tokens: None,
        completion_tokens: 0,
        cached_tokens: None,
        cost: None,
    });
    if let Some(usage) = usage {
        receipt.requests = receipt.requests.saturating_add(1);
        receipt.prompt_tokens = Some(usage.prompt_tokens);
        receipt.completion_tokens = receipt
            .completion_tokens
            .saturating_add(u64::from(usage.completion_tokens));
        receipt.cached_tokens = usage.cache_usage().read.tokens();
        receipt.cost = if receipt.requests == 1 {
            crate::model_meter::known_cost(state, usage)
        } else {
            None
        };
    }
    let view = view(&state.messages, &receipt);
    state.turn_receipt = view.visible().then_some(receipt);
}

pub fn clear(state: &mut AppState) {
    state.turn_receipt = None;
}

pub fn view(messages: &[Message], receipt: &TurnReceipt) -> TurnView {
    let mut files = Vec::new();
    let mut commands = Vec::new();
    let calls = messages
        .iter()
        .skip(
            receipt
                .since_message
                .map(|index| index.saturating_add(1))
                .unwrap_or(0),
        )
        .filter_map(|message| message.tool_calls.as_deref())
        .flatten();
    for call in calls {
        if call.id == "diff-review-follow-up" {
            continue;
        }
        if FILE_TOOLS.contains(&call.name.as_str()) && call.status == ToolStatus::Done {
            if let Some(path) = argument_str(&call.arguments, "path") {
                if !files.iter().any(|existing| existing == &path) {
                    files.push(path);
                }
            }
        } else if call.name == "run_command" {
            if let Some(command) = argument_str(&call.arguments, "command") {
                commands.push(CommandRow {
                    command: collapse_ws(&command),
                    outcome: command_outcome(call),
                });
            }
        }
    }
    TurnView {
        shell: !commands.is_empty(),
        files,
        commands,
        requests: receipt.requests,
        prompt_tokens: receipt.prompt_tokens,
        completion_tokens: receipt.completion_tokens,
        cached_tokens: receipt.cached_tokens,
        cost: receipt.cost.clone(),
    }
}

fn command_outcome(call: &ToolCall) -> String {
    let first = call
        .output
        .as_deref()
        .and_then(|output| output.lines().next())
        .unwrap_or("");
    if let Some(rest) = first.strip_prefix("exit code:") {
        if let Ok(code) = rest.trim().parse::<i32>() {
            return format!("exit {code}");
        }
    }
    if let Some(rest) = first.strip_prefix("status:") {
        let status = rest.trim();
        if !status.is_empty() {
            return status.to_string();
        }
    }
    match call.status {
        ToolStatus::Done => "exit 0".into(),
        ToolStatus::Error => "failed".into(),
        ToolStatus::Pending => "pending".into(),
        ToolStatus::Running => "running".into(),
    }
}

fn argument_str(arguments: &str, key: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(arguments).ok()?;
    value
        .get(key)
        .and_then(|item| item.as_str())
        .map(str::to_string)
}

fn collapse_ws(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn truncate_chars(text: &str, max: usize) -> String {
    let mut chars = text.chars();
    let head: String = chars.by_ref().take(max).collect();
    if chars.next().is_none() {
        head
    } else {
        let mut shortened: String = head.chars().take(max.saturating_sub(1)).collect();
        shortened.push('…');
        shortened
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;

    fn message(role: Role, content: &str, calls: Vec<ToolCall>) -> Message {
        Message {
            retrieved_spans: Some(Vec::new()),
            role,
            content: content.into(),
            tool_calls: (!calls.is_empty()).then_some(calls),
            thinking: None,
            response_items: Vec::new(),
            timestamp: Utc::now(),
        }
    }

    fn call(
        name: &str,
        arguments: serde_json::Value,
        status: ToolStatus,
        output: Option<&str>,
    ) -> ToolCall {
        ToolCall {
            observation: None,
            output_source: None,
            id: name.into(),
            name: name.into(),
            arguments: arguments.to_string(),
            arguments_retrieved_spans: Vec::new(),
            status,
            output: output.map(str::to_string),
            started_at: None,
        }
    }

    fn usage(prompt: u32, completion: u32, cached: Option<u32>) -> UsageInfo {
        UsageInfo {
            prompt_tokens: prompt,
            completion_tokens: completion,
            total_tokens: prompt + completion,
            cached_prompt_tokens: cached,
            cache_write_tokens: None,
            reasoning_tokens: None,
            response_metadata: None,
            cache_usage_override: None,
        }
    }

    #[test]
    fn turn_receipt_reads_real_exit_codes_and_file_tools() {
        let mut state = AppState::new(crate::context::ShellHistory::new());
        state.messages = vec![
            message(Role::User, "fix the retry", Vec::new()),
            message(
                Role::Assistant,
                "edited",
                vec![
                    call(
                        "hashline_edit",
                        serde_json::json!({"path":"src/client.rs","replacement":"next"}),
                        ToolStatus::Done,
                        Some("edited"),
                    ),
                    call(
                        "delete_file",
                        serde_json::json!({"path":"src/old.rs"}),
                        ToolStatus::Done,
                        Some("deleted"),
                    ),
                    call(
                        "write_file",
                        serde_json::json!({"path":"src/client.rs","contents":"next"}),
                        ToolStatus::Error,
                        Some("denied"),
                    ),
                    call(
                        "run_command",
                        serde_json::json!({"command":"printf failed >&2; exit 7"}),
                        ToolStatus::Error,
                        Some("exit code: 7\nstderr:\nfailed"),
                    ),
                    call(
                        "run_command",
                        serde_json::json!({"command":"cargo test retry"}),
                        ToolStatus::Done,
                        Some("exit code: 0\nstdout:\nok"),
                    ),
                ],
            ),
        ];
        let before = state.messages.len();
        note_completed_response(&mut state, Some(&usage(1_200, 30, Some(400))));
        assert_eq!(state.messages.len(), before);
        assert!(!state
            .messages
            .iter()
            .any(|message| message.content.contains("Turn receipt")));
        let receipt = state.turn_receipt.clone().expect("receipt");
        let lines = view(&state.messages, &receipt).lines();
        let text = lines.join("\n");
        assert!(text.contains("src/client.rs"), "{text}");
        assert!(text.contains("src/old.rs"), "{text}");
        assert_eq!(text.matches("src/client.rs").count(), 1, "{text}");
        assert!(!text.contains("denied"), "{text}");
        assert!(text.contains("exit 7"), "{text}");
        assert!(text.contains("exit 0"), "{text}");
        assert!(text.contains("Shell edits undo with /undo"), "{text}");
        assert!(
            text.contains("1 request · context 1200 · output 30 · cached 400"),
            "{text}"
        );
        assert!(!text.contains("cost"), "{text}");

        note_completed_response(&mut state, Some(&usage(1_800, 50, Some(900))));
        let again = view(&state.messages, state.turn_receipt.as_ref().unwrap()).lines();
        let again = again.join("\n");
        assert_eq!(again.matches("src/client.rs").count(), 1, "{again}");
        assert!(
            again.contains("2 requests · context 1800 · output 80 · cached 900"),
            "{again}"
        );
        assert!(!again.contains('$'), "{again}");
    }

    #[test]
    fn turn_receipt_keeps_one_priced_response_and_skips_a_meter_boundary() {
        let mut state = AppState::new(crate::context::ShellHistory::new());
        state.official_pricing = Some(crate::pricing::OfficialPriceCatalog::seeded());
        state.current_model = Some(crate::app::ModelInfo {
            id: "gpt-5.6-sol".into(),
            provider: "openai".into(),
            display_name: "sol".into(),
        });
        state.messages = vec![
            message(Role::User, "explain the lock", Vec::new()),
            message(
                Role::Assistant,
                "The lock is held until the read finishes.",
                Vec::new(),
            ),
            message(Role::User, "Host meter 1: context 10 tokens", Vec::new()),
        ];
        let mut priced = usage(10, 4, Some(4));
        priced.cache_write_tokens = Some(0);
        note_completed_response(&mut state, Some(&priced));
        let lines = view(&state.messages, state.turn_receipt.as_ref().unwrap())
            .lines()
            .join("\n");
        assert!(!lines.contains("Files:"), "{lines}");
        assert!(!lines.contains("Commands:"), "{lines}");
        assert!(
            lines.contains("1 request · context 10 · output 4 · cached 4 · $"),
            "{lines}"
        );
        assert!(lines.contains("incremental"), "{lines}");

        state.messages.insert(
            1,
            message(
                Role::Assistant,
                "ran",
                vec![call(
                    "run_command",
                    serde_json::json!({"command":"sleep 1"}),
                    ToolStatus::Error,
                    Some("status: timed out"),
                )],
            ),
        );
        let lines = view(&state.messages, state.turn_receipt.as_ref().unwrap())
            .lines()
            .join("\n");
        assert!(lines.contains("timed out"), "{lines}");
        assert!(lines.contains("Shell edits undo with /undo"), "{lines}");
    }

    #[test]
    fn turn_receipt_clear_drops_the_card_and_a_missing_code_stays_failed() {
        let mut state = AppState::new(crate::context::ShellHistory::new());
        state.messages = vec![message(
            Role::Assistant,
            "ran",
            vec![call(
                "run_command",
                serde_json::json!({"command":"false"}),
                ToolStatus::Error,
                None,
            )],
        )];
        note_completed_response(&mut state, None);
        let lines = view(&state.messages, state.turn_receipt.as_ref().unwrap())
            .lines()
            .join("\n");
        assert!(lines.contains("failed"), "{lines}");
        assert!(!lines.contains("exit 1"), "{lines}");
        clear(&mut state);
        assert!(state.turn_receipt.is_none());
    }
}
