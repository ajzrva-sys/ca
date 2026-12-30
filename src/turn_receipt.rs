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
const CHANGE_CLAIM_PHRASES: &[&str] = &[
    "I've updated",
    "I have updated",
    "I updated",
    "I've saved",
    "I have saved",
    "I saved",
    "I've edited",
    "I have edited",
    "I edited",
    "I've deleted",
    "I have deleted",
    "I deleted",
    "I've created",
    "I have created",
    "I created",
    "I've run",
    "I have run",
    "I ran",
    "changes have been applied",
    "fixed and saved",
];
const EARLIER_TURN_MARKERS: &[&str] = &[
    "previous turn",
    "earlier turn",
    "last turn",
    "prior turn",
    "in an earlier",
    "from earlier",
    "as I did earlier",
];
const UNBACKED_CHANGE_NOTE: &str =
    "Note: reply says a change was made, but no file edit or command completed in this turn.";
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
    pub unbacked_change: bool,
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
        if self.unbacked_change {
            lines.push(UNBACKED_CHANGE_NOTE.to_string());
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
    let reply = final_assistant_reply(messages, receipt.since_message);
    let unbacked_change =
        unbacked_change_claim(reply).is_some() && !turn_backs_change_claim(messages, receipt);
    TurnView {
        shell: !commands.is_empty(),
        files,
        commands,
        requests: receipt.requests,
        prompt_tokens: receipt.prompt_tokens,
        completion_tokens: receipt.completion_tokens,
        cached_tokens: receipt.cached_tokens,
        cost: receipt.cost.clone(),
        unbacked_change,
    }
}

pub fn unbacked_change_claim(reply: &str) -> Option<&'static str> {
    if refers_to_earlier_turn(reply) {
        return None;
    }
    let prose = prose_without_quotes_or_code(reply);
    for phrase in CHANGE_CLAIM_PHRASES {
        let mut search_from = 0;
        if !prose.is_char_boundary(search_from) {
            break;
        }
        while let Some(relative) = find_claim_phrase(&prose[search_from..], phrase) {
            let start = search_from + relative;
            if claim_match_is_actionable(&prose, start, phrase.len()) {
                return Some(*phrase);
            }
            search_from = start.saturating_add(phrase.len().max(1));
            if search_from >= prose.len() {
                break;
            }
        }
    }
    None
}

fn final_assistant_reply(messages: &[Message], since_message: Option<usize>) -> &str {
    messages
        .iter()
        .skip(
            since_message
                .map(|index| index.saturating_add(1))
                .unwrap_or(0),
        )
        .rev()
        .find(|message| message.role == Role::Assistant && !message.content.trim().is_empty())
        .map(|message| message.content.as_str())
        .unwrap_or("")
}

fn turn_backs_change_claim(messages: &[Message], receipt: &TurnReceipt) -> bool {
    messages
        .iter()
        .skip(
            receipt
                .since_message
                .map(|index| index.saturating_add(1))
                .unwrap_or(0),
        )
        .filter_map(|message| message.tool_calls.as_deref())
        .flatten()
        .any(tool_backs_change_claim)
}

fn tool_backs_change_claim(call: &ToolCall) -> bool {
    if call.id == "diff-review-follow-up" {
        return false;
    }
    if FILE_TOOLS.contains(&call.name.as_str()) {
        return call.status == ToolStatus::Done;
    }
    if !matches!(call.status, ToolStatus::Done | ToolStatus::Error) {
        return false;
    }
    if call.name == "run_command" {
        return true;
    }
    match crate::agent::registry::ToolRegistry::builtins().get(&call.name) {
        Some(spec) => spec.mutation == crate::agent::registry::ToolMutation::Mutating,
        None => true,
    }
}

fn refers_to_earlier_turn(reply: &str) -> bool {
    EARLIER_TURN_MARKERS
        .iter()
        .any(|marker| find_claim_phrase(reply, marker).is_some())
}

fn prose_without_quotes_or_code(reply: &str) -> String {
    let mut out = String::with_capacity(reply.len());
    let mut rest = reply;
    while !rest.is_empty() {
        if rest.starts_with("```") {
            if let Some(end) = rest[3..].find("```") {
                rest = &rest[3 + end + 3..];
                out.push(' ');
                continue;
            }
            break;
        }
        let ch = rest.chars().next().unwrap_or('\0');
        if ch == '`' {
            if let Some(end) = rest[1..].find('`') {
                rest = &rest[1 + end + 1..];
                out.push(' ');
                continue;
            }
        }
        if ch == '"' || ch == '\u{201c}' {
            let closer = if ch == '"' { '"' } else { '\u{201d}' };
            if let Some(end) = rest[ch.len_utf8()..].find(closer) {
                rest = &rest[ch.len_utf8() + end + closer.len_utf8()..];
                out.push(' ');
                continue;
            }
        }
        if ch == '\'' && quote_opens_here(rest, &out) {
            if let Some(end) = rest[1..].find('\'') {
                rest = &rest[1 + end + 1..];
                out.push(' ');
                continue;
            }
        }
        out.push(ch);
        rest = &rest[ch.len_utf8()..];
    }
    out
}

fn quote_opens_here(rest: &str, out: &str) -> bool {
    let previous = out.chars().next_back();
    previous.is_none_or(|ch| ch.is_whitespace() || matches!(ch, '(' | '[' | '{' | ':' | '-'))
        && rest[1..]
            .chars()
            .next()
            .is_some_and(|ch| !ch.is_whitespace())
}

fn find_claim_phrase(haystack: &str, phrase: &str) -> Option<usize> {
    let hay = haystack.as_bytes();
    let needle = phrase.as_bytes();
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    for start in 0..=hay.len() - needle.len() {
        if haystack.is_char_boundary(start)
            && haystack.is_char_boundary(start + needle.len())
            && hay[start..start + needle.len()].eq_ignore_ascii_case(needle)
            && claim_boundaries_hold(haystack, start, needle.len())
        {
            return Some(start);
        }
    }
    None
}

fn claim_boundaries_hold(text: &str, start: usize, len: usize) -> bool {
    let before_ok = text[..start]
        .chars()
        .next_back()
        .is_none_or(|ch| !ch.is_ascii_alphanumeric());
    let after_ok = text[start + len..]
        .chars()
        .next()
        .is_none_or(|ch| !ch.is_ascii_alphanumeric());
    before_ok && after_ok
}

fn claim_match_is_actionable(prose: &str, start: usize, len: usize) -> bool {
    let sentence = sentence_around(prose, start);
    if sentence.contains('?') {
        return false;
    }
    let before = prose[..start].trim_end();
    if ends_with_negation(before) || ends_with_future_or_conditional(before) {
        return false;
    }
    let window = nearby_claim_window(prose, start, len);
    !window_has_negation(window) && !window_has_future_or_conditional(window)
}

fn sentence_around(prose: &str, start: usize) -> &str {
    let begin = prose[..start]
        .char_indices()
        .rev()
        .find(|(index, _)| sentence_breaks_at(prose, *index))
        .map(|(index, ch)| index + ch.len_utf8())
        .unwrap_or(0);
    let end = prose[start..]
        .char_indices()
        .find(|(index, _)| sentence_breaks_at(prose, start + index))
        .map(|(index, ch)| start + index + ch.len_utf8())
        .unwrap_or(prose.len());
    prose[begin..end].trim()
}

fn sentence_breaks_at(prose: &str, index: usize) -> bool {
    let Some(ch) = prose[index..].chars().next() else {
        return false;
    };
    match ch {
        '?' | '!' | '\n' => true,
        '.' => prose[index + ch.len_utf8()..]
            .chars()
            .next()
            .is_none_or(|next| next.is_whitespace()),
        _ => false,
    }
}

fn nearby_claim_window(prose: &str, start: usize, len: usize) -> &str {
    let begin = prose[..start]
        .char_indices()
        .rev()
        .nth(24)
        .map(|(index, _)| index)
        .unwrap_or(0);
    let end = prose[start + len..]
        .char_indices()
        .nth(12)
        .map(|(index, _)| start + len + index)
        .unwrap_or(prose.len());
    &prose[begin..end]
}

fn ends_with_negation(before: &str) -> bool {
    const MARKERS: &[&str] = &[
        "haven't",
        "hasn't",
        "hadn't",
        "have not",
        "has not",
        "had not",
        "did not",
        "didn't",
        "do not",
        "don't",
        "couldn't",
        "could not",
        "cannot",
        "can't",
        "never",
        "not",
    ];
    MARKERS
        .iter()
        .any(|marker| ends_with_phrase(before, marker))
}

fn ends_with_future_or_conditional(before: &str) -> bool {
    const MARKERS: &[&str] = &[
        "I'll", "I will", "will", "would", "should", "going to", "gonna",
    ];
    MARKERS
        .iter()
        .any(|marker| ends_with_phrase(before, marker))
}

fn window_has_negation(window: &str) -> bool {
    const MARKERS: &[&str] = &[
        "haven't",
        "hasn't",
        "hadn't",
        "have not",
        "has not",
        "did not",
        "didn't",
        "couldn't",
        "could not",
        "cannot",
        "can't",
    ];
    MARKERS
        .iter()
        .any(|marker| find_claim_phrase(window, marker).is_some())
}

fn window_has_future_or_conditional(window: &str) -> bool {
    const MARKERS: &[&str] = &["I'll", "I will", "going to", "gonna"];
    MARKERS
        .iter()
        .any(|marker| find_claim_phrase(window, marker).is_some())
}

fn ends_with_phrase(text: &str, phrase: &str) -> bool {
    let text = text.trim_end();
    if text.len() < phrase.len() {
        return false;
    }
    let start = text.len() - phrase.len();
    text.is_char_boundary(start)
        && text.as_bytes()[start..].eq_ignore_ascii_case(phrase.as_bytes())
        && claim_boundaries_hold(text, start, phrase.len())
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

    fn receipt_text(messages: Vec<Message>) -> String {
        let mut state = AppState::new(crate::context::ShellHistory::new());
        state.messages = messages;
        note_completed_response(&mut state, Some(&usage(10, 4, None)));
        view(
            &state.messages,
            state.turn_receipt.as_ref().expect("receipt"),
        )
        .lines()
        .join("\n")
    }

    fn claimed_turn(reply: &str, calls: Vec<ToolCall>) -> Vec<Message> {
        vec![
            message(Role::User, "update the file", Vec::new()),
            message(Role::Assistant, reply, calls),
        ]
    }

    #[test]
    fn unbacked_change_claim_matches_completed_first_person_phrases() {
        assert_eq!(
            unbacked_change_claim("I've updated src/lib.rs."),
            Some("I've updated")
        );
        assert_eq!(
            unbacked_change_claim("I have saved the patch."),
            Some("I have saved")
        );
        assert_eq!(unbacked_change_claim("I edited main.rs."), Some("I edited"));
        assert_eq!(
            unbacked_change_claim("I deleted old.rs."),
            Some("I deleted")
        );
        assert_eq!(
            unbacked_change_claim("I created notes.txt."),
            Some("I created")
        );
        assert_eq!(unbacked_change_claim("I ran cargo test."), Some("I ran"));
        assert_eq!(
            unbacked_change_claim("The changes have been applied."),
            Some("changes have been applied")
        );
        assert_eq!(
            unbacked_change_claim("The retry is fixed and saved."),
            Some("fixed and saved")
        );
    }

    #[test]
    fn unbacked_change_claim_skips_questions_negations_future_quotes_and_code() {
        assert_eq!(unbacked_change_claim("I've updated src/lib.rs?"), None);
        assert_eq!(unbacked_change_claim("I haven't updated src/lib.rs."), None);
        assert_eq!(unbacked_change_claim("I did not edit src/lib.rs."), None);
        assert_eq!(unbacked_change_claim("I couldn't save the file."), None);
        assert_eq!(unbacked_change_claim("I'll update src/lib.rs."), None);
        assert_eq!(unbacked_change_claim("I will save the file."), None);
        assert_eq!(unbacked_change_claim("I would edit src/lib.rs."), None);
        assert_eq!(unbacked_change_claim("I should delete old.rs."), None);
        assert_eq!(
            unbacked_change_claim("I am going to create notes.txt."),
            None
        );
        assert_eq!(
            unbacked_change_claim("The model wrote \"I've updated src/lib.rs.\""),
            None
        );
        assert_eq!(
            unbacked_change_claim("```\nI've updated src/lib.rs.\n```"),
            None
        );
        assert_eq!(
            unbacked_change_claim("See `I've updated src/lib.rs.` in the log."),
            None
        );
        assert_eq!(
            unbacked_change_claim("I've updated src/lib.rs in the previous turn."),
            None
        );
    }

    #[test]
    fn turn_receipt_notes_an_unbacked_change_claim() {
        let text = receipt_text(claimed_turn("I've updated src/lib.rs.", Vec::new()));
        assert!(
            text.contains(
                "Note: reply says a change was made, but no file edit or command completed in this turn."
            ),
            "{text}"
        );
    }

    #[test]
    fn turn_receipt_omits_the_note_after_a_successful_edit_file() {
        let text = receipt_text(claimed_turn(
            "I've updated src/lib.rs.",
            vec![call(
                "edit_file",
                serde_json::json!({"path":"src/lib.rs","old_string":"a","new_string":"b"}),
                ToolStatus::Done,
                Some("edited"),
            )],
        ));
        assert!(text.contains("src/lib.rs"), "{text}");
        assert!(
            !text.contains("Note: reply says a change was made"),
            "{text}"
        );
    }

    #[test]
    fn turn_receipt_omits_the_note_for_future_negated_question_and_fenced_claims() {
        for reply in [
            "I'll update src/lib.rs.",
            "I haven't updated src/lib.rs.",
            "I've updated src/lib.rs?",
            "```\nI've updated src/lib.rs.\n```",
        ] {
            let text = receipt_text(claimed_turn(reply, Vec::new()));
            assert!(
                !text.contains("Note: reply says a change was made"),
                "{reply}: {text}"
            );
        }
    }

    #[test]
    fn turn_receipt_omits_the_note_after_completed_command_or_ssh() {
        let command = receipt_text(claimed_turn(
            "I've updated src/lib.rs.",
            vec![call(
                "run_command",
                serde_json::json!({"command":"printf ok"}),
                ToolStatus::Done,
                Some("exit code: 0\nstdout:\nok"),
            )],
        ));
        assert!(
            !command.contains("Note: reply says a change was made"),
            "{command}"
        );

        let ssh = receipt_text(claimed_turn(
            "I've updated src/lib.rs.",
            vec![call(
                "ssh_operation",
                serde_json::json!({"command":"true"}),
                ToolStatus::Done,
                Some("ok"),
            )],
        ));
        assert!(!ssh.contains("Note: reply says a change was made"), "{ssh}");

        let mcp = receipt_text(claimed_turn(
            "I've updated src/lib.rs.",
            vec![call(
                "use_tool",
                serde_json::json!({"name":"write","arguments":{}}),
                ToolStatus::Done,
                Some("ok"),
            )],
        ));
        assert!(!mcp.contains("Note: reply says a change was made"), "{mcp}");

        let child = receipt_text(claimed_turn(
            "I've updated src/lib.rs.",
            vec![call(
                "spawn_agent",
                serde_json::json!({"task":"edit src/lib.rs"}),
                ToolStatus::Done,
                Some("done"),
            )],
        ));
        assert!(
            !child.contains("Note: reply says a change was made"),
            "{child}"
        );
    }

    #[test]
    fn turn_receipt_still_notes_a_claim_after_a_read_or_failed_edit() {
        let read = receipt_text(claimed_turn(
            "I've updated src/lib.rs.",
            vec![call(
                "read_file",
                serde_json::json!({"path":"src/lib.rs"}),
                ToolStatus::Done,
                Some("fn main() {}"),
            )],
        ));
        assert!(
            read.contains("Note: reply says a change was made"),
            "{read}"
        );

        let failed = receipt_text(claimed_turn(
            "I've updated src/lib.rs.",
            vec![call(
                "edit_file",
                serde_json::json!({"path":"src/lib.rs","old_string":"a","new_string":"b"}),
                ToolStatus::Error,
                Some("denied"),
            )],
        ));
        assert!(
            failed.contains("Note: reply says a change was made"),
            "{failed}"
        );
    }
}
