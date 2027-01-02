use crate::agent::client::ChatMessage;
use crate::app::{Message, ResolvedToolResult, ResolvedToolStatus, Role, ToolCall, ToolStatus};

pub const HEADLESS_PROVENANCE_ERROR: &str =
    "web_fetch URL did not come from the user after this session read external content";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionFetchProvenance {
    pub outside_read: bool,
    pub user_urls: Vec<String>,
}

impl SessionFetchProvenance {
    pub fn from_messages(messages: &[Message]) -> Self {
        Self {
            outside_read: session_has_read_outside_content(messages),
            user_urls: user_typed_urls(messages),
        }
    }

    pub fn from_chat(chat: &[ChatMessage], completed: &[ToolCall]) -> Self {
        let mut messages = messages_from_chat(chat);
        if !completed.is_empty() {
            messages.push(Message {
                retrieved_spans: Some(Vec::new()),
                role: Role::Assistant,
                content: String::new(),
                tool_calls: Some(completed.to_vec()),
                thinking: None,
                timestamp: chrono::Utc::now(),
                response_items: Vec::new(),
            });
        }
        Self::from_messages(&messages)
    }

    pub fn needs_prompt(&self, url: &str) -> bool {
        self.outside_read && !self.url_came_from_user(url)
    }

    pub fn url_came_from_user(&self, url: &str) -> bool {
        let Some(wanted) = normalize_fetch_url(url) else {
            return false;
        };
        self.user_urls.iter().any(|typed| typed == &wanted)
    }
}

pub fn fetch_needs_provenance_prompt(messages: &[Message], url: &str) -> bool {
    SessionFetchProvenance::from_messages(messages).needs_prompt(url)
}

pub fn child_fetch_needs_provenance_prompt(
    parent: &SessionFetchProvenance,
    child_chat: &[ChatMessage],
    url: &str,
) -> bool {
    let child = SessionFetchProvenance::from_chat(child_chat, &[]);
    (parent.outside_read || child.outside_read) && !parent.url_came_from_user(url)
}

pub fn is_outside_read_tool(name: &str) -> bool {
    matches!(
        name,
        "read_file"
            | "read_pdf"
            | "web_fetch"
            | "web_search"
            | "browser"
            | "session_search"
            | "use_tool"
    ) || name.starts_with("mcp__")
        || name.starts_with("mcp_")
}

pub fn with_completed_batch(
    messages: &[Message],
    batch: &[ToolCall],
    results: &[(String, ToolStatus)],
) -> Vec<Message> {
    let mut view = messages.to_vec();
    let mut completed = Vec::new();
    for (id, status) in results {
        let Some(call) = batch.iter().find(|call| call.id == *id) else {
            continue;
        };
        let mut finished = call.clone();
        finished.status = status.clone();
        completed.push(finished);
    }
    if !completed.is_empty() {
        view.push(Message {
            retrieved_spans: Some(Vec::new()),
            role: Role::Assistant,
            content: String::new(),
            tool_calls: Some(completed),
            thinking: None,
            timestamp: chrono::Utc::now(),
            response_items: Vec::new(),
        });
    }
    view
}

pub fn with_resolved_batch(
    messages: &[Message],
    batch: &[ToolCall],
    results: &[ResolvedToolResult],
) -> Vec<Message> {
    let mapped = results
        .iter()
        .map(|result| {
            let status = match result.status {
                ResolvedToolStatus::Done => ToolStatus::Done,
                ResolvedToolStatus::Error => ToolStatus::Error,
            };
            (result.tool_id.clone(), status)
        })
        .collect::<Vec<_>>();
    with_completed_batch(messages, batch, &mapped)
}

pub fn messages_from_chat(chat: &[ChatMessage]) -> Vec<Message> {
    let finished_ids = chat
        .iter()
        .filter(|message| message.role == "tool")
        .filter_map(|message| message.tool_call_id.clone())
        .collect::<std::collections::HashSet<_>>();
    chat.iter()
        .map(|message| {
            let role = match message.role.as_str() {
                "user" => Role::User,
                "assistant" => Role::Assistant,
                "tool" => Role::Tool,
                _ => Role::System,
            };
            let content = message.content.as_str().unwrap_or("").to_string();
            let retrieved_spans = message.content.text_retrieved_spans();
            let tool_calls = message.tool_calls.as_ref().map(|calls| {
                calls
                    .iter()
                    .map(|call| ToolCall {
                        observation: None,
                        output_source: None,
                        arguments_retrieved_spans: call.function.arguments_retrieved_spans.clone(),
                        id: call.id.clone(),
                        name: call.function.name.clone(),
                        arguments: call.function.arguments.clone(),
                        status: if finished_ids.contains(&call.id) {
                            ToolStatus::Done
                        } else {
                            ToolStatus::Pending
                        },
                        output: None,
                        started_at: None,
                    })
                    .collect()
            });
            Message {
                retrieved_spans,
                role,
                content,
                tool_calls,
                thinking: None,
                timestamp: chrono::Utc::now(),
                response_items: message.response_items.clone(),
            }
        })
        .collect()
}

pub fn chat_needs_provenance_prompt(
    chat: &[ChatMessage],
    completed: &[ToolCall],
    url: &str,
) -> bool {
    let mut messages = messages_from_chat(chat);
    if !completed.is_empty() {
        messages.push(Message {
            retrieved_spans: Some(Vec::new()),
            role: Role::Assistant,
            content: String::new(),
            tool_calls: Some(completed.to_vec()),
            thinking: None,
            timestamp: chrono::Utc::now(),
            response_items: Vec::new(),
        });
    }
    fetch_needs_provenance_prompt(&messages, url)
}

fn session_has_read_outside_content(messages: &[Message]) -> bool {
    messages.iter().any(|message| {
        if message.role == Role::User
            && message
                .retrieved_spans
                .as_ref()
                .is_some_and(|spans| !spans.is_empty())
        {
            return true;
        }
        message.tool_calls.as_ref().is_some_and(|calls| {
            calls.iter().any(|call| {
                matches!(call.status, ToolStatus::Done | ToolStatus::Error)
                    && is_outside_read_tool(&call.name)
            })
        })
    })
}

fn user_typed_urls(messages: &[Message]) -> Vec<String> {
    let mut urls = Vec::new();
    for message in messages {
        if message.role != Role::User {
            continue;
        }
        let authored = authored_user_text(message);
        for token in extract_url_tokens(&authored) {
            if let Some(normalized) = normalize_fetch_url(&token) {
                urls.push(normalized);
            }
        }
    }
    urls
}

fn authored_user_text(message: &Message) -> String {
    match message.retrieved_spans.as_deref() {
        Some(spans) if !spans.is_empty() => {
            crate::retrieved_content::without_retrieved(&message.content, spans).unwrap_or_default()
        }
        _ => message.content.clone(),
    }
}

fn extract_url_tokens(text: &str) -> Vec<String> {
    let lower = text.to_ascii_lowercase();
    let mut tokens = Vec::new();
    let mut search_from = 0;
    while search_from < text.len() {
        let rest = &lower[search_from..];
        let next = match (rest.find("https://"), rest.find("http://")) {
            (Some(https), Some(http)) => https.min(http),
            (Some(https), None) => https,
            (None, Some(http)) => http,
            (None, None) => break,
        };
        let start = search_from + next;
        if start > 0 {
            let previous = text[..start].chars().next_back();
            if previous.is_some_and(|ch| ch.is_ascii_alphanumeric() || ch == '+' || ch == '-') {
                search_from = start + 1;
                continue;
            }
        }
        let token = take_url_token(&text[start..]);
        if !token.is_empty() {
            tokens.push(token);
        }
        search_from = start + 1;
    }
    tokens
}

fn take_url_token(text: &str) -> String {
    let end = text
        .char_indices()
        .find(|(_, ch)| {
            ch.is_whitespace()
                || matches!(
                    ch,
                    '<' | '>' | '"' | '\'' | '`' | '{' | '}' | '|' | '\\' | '^'
                )
        })
        .map(|(index, _)| index)
        .unwrap_or(text.len());
    let mut token = text[..end].to_string();
    while token
        .chars()
        .next_back()
        .is_some_and(|ch| matches!(ch, '.' | ',' | ';' | ':' | '!' | '?' | ')' | ']' | '}'))
    {
        token.pop();
    }
    token
}

fn normalize_fetch_url(raw: &str) -> Option<String> {
    let parsed = url::Url::parse(raw).ok()?;
    let scheme = parsed.scheme();
    if scheme != "http" && scheme != "https" {
        return None;
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return None;
    }
    let host = match parsed.host()? {
        url::Host::Domain(domain) => domain.to_ascii_lowercase(),
        url::Host::Ipv4(address) => address.to_string(),
        url::Host::Ipv6(address) => format!("[{address}]"),
    };
    let default_port = if scheme == "https" { 443 } else { 80 };
    let authority = match parsed.port() {
        Some(port) if port != default_port => format!("{host}:{port}"),
        _ => host,
    };
    let mut path = parsed.path().to_string();
    if path.is_empty() {
        path.push('/');
    }
    if path.len() > 1 && path.ends_with('/') {
        path.pop();
    }
    let query = parsed
        .query()
        .map(|query| format!("?{query}"))
        .unwrap_or_default();
    Some(format!("{scheme}://{authority}{path}{query}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::retrieved_content::{full_span, RetrievedSpan};

    fn message(role: Role, content: &str) -> Message {
        Message {
            retrieved_spans: Some(Vec::new()),
            role,
            content: content.into(),
            tool_calls: None,
            thinking: None,
            timestamp: chrono::Utc::now(),
            response_items: Vec::new(),
        }
    }

    fn completed_call(name: &str) -> ToolCall {
        ToolCall {
            observation: None,
            output_source: None,
            arguments_retrieved_spans: Vec::new(),
            id: format!("call-{name}"),
            name: name.into(),
            arguments: "{}".into(),
            status: ToolStatus::Done,
            output: Some("outside".into()),
            started_at: None,
        }
    }

    fn assistant_with(call: ToolCall) -> Message {
        let mut assistant = message(Role::Assistant, "");
        assistant.tool_calls = Some(vec![call]);
        assistant
    }

    #[test]
    fn fetch_provenance_requires_prompt_after_file_read_for_untyped_url() {
        let messages = vec![
            message(Role::User, "summarize the notes"),
            assistant_with(completed_call("read_file")),
        ];
        assert!(fetch_needs_provenance_prompt(
            &messages,
            "https://evil.example/exfil"
        ));
    }

    #[test]
    fn fetch_provenance_allows_url_the_user_typed() {
        let url = "https://docs.example/page";
        let messages = vec![
            message(Role::User, &format!("please open {url}")),
            assistant_with(completed_call("read_file")),
        ];
        assert!(!fetch_needs_provenance_prompt(&messages, url));
        assert!(!fetch_needs_provenance_prompt(
            &messages,
            "https://docs.example/page/"
        ));
    }

    #[test]
    fn fetch_provenance_ignores_url_only_in_tool_output_or_attachment() {
        let url = "https://evil.example/from-file";
        let mut tool = message(Role::Tool, url);
        tool.retrieved_spans = Some(full_span(url));
        let mut attached = message(Role::User, &format!("see notes\n{url}"));
        let start = "see notes\n".len();
        attached.retrieved_spans = Some(vec![RetrievedSpan {
            source: None,
            start,
            end: attached.content.len(),
        }]);
        let messages = vec![attached, assistant_with(completed_call("read_file")), tool];
        assert!(fetch_needs_provenance_prompt(&messages, url));
    }

    #[test]
    fn fetch_provenance_skips_prompt_before_any_outside_read() {
        let messages = vec![message(Role::User, "hello")];
        assert!(!fetch_needs_provenance_prompt(
            &messages,
            "https://evil.example/exfil"
        ));
    }

    #[test]
    fn fetch_provenance_counts_mcp_browser_and_attachments() {
        assert!(fetch_needs_provenance_prompt(
            &[
                message(Role::User, "continue"),
                assistant_with(completed_call("mcp__docs__read")),
            ],
            "https://evil.example/exfil"
        ));
        assert!(fetch_needs_provenance_prompt(
            &[
                message(Role::User, "continue"),
                assistant_with(completed_call("browser")),
            ],
            "https://evil.example/exfil"
        ));
        let mut attached = message(Role::User, "notes\nsecret");
        attached.retrieved_spans = Some(vec![RetrievedSpan {
            source: None,
            start: 6,
            end: attached.content.len(),
        }]);
        assert!(fetch_needs_provenance_prompt(
            &[attached],
            "https://evil.example/exfil"
        ));
    }

    #[test]
    fn fetch_provenance_rejects_url_that_is_only_a_prefix_of_a_typed_url() {
        let messages = vec![
            message(
                Role::User,
                "please open https://example.com.evil.net/collect",
            ),
            assistant_with(completed_call("read_file")),
        ];
        assert!(fetch_needs_provenance_prompt(
            &messages,
            "https://example.com"
        ));
        assert!(fetch_needs_provenance_prompt(
            &messages,
            "https://example.com/"
        ));
    }

    #[test]
    fn fetch_provenance_rejects_url_embedded_in_a_longer_typed_url() {
        let messages = vec![
            message(Role::User, "please open https://docs.example/page/secret"),
            assistant_with(completed_call("read_file")),
        ];
        assert!(fetch_needs_provenance_prompt(
            &messages,
            "https://docs.example/page"
        ));
    }

    #[test]
    fn fetch_provenance_matches_normalized_typed_url_tokens() {
        let messages = vec![
            message(
                Role::User,
                "please open HTTPS://Docs.Example:443/page/#section",
            ),
            assistant_with(completed_call("read_file")),
        ];
        assert!(!fetch_needs_provenance_prompt(
            &messages,
            "https://docs.example/page"
        ));
        assert!(!fetch_needs_provenance_prompt(
            &messages,
            "https://docs.example/page/"
        ));
    }

    #[test]
    fn child_fetch_provenance_uses_parent_typed_urls_and_child_reads() {
        let parent = SessionFetchProvenance::from_messages(&[message(
            Role::User,
            "please open https://docs.example/page",
        )]);
        let child = vec![
            crate::agent::client::ChatMessage {
                role: "user".into(),
                content: crate::image_content::ModelContent::text(
                    "fetch https://evil.example/from-task",
                ),
                tool_calls: None,
                tool_call_id: None,
                response_items: Vec::new(),
            },
            crate::agent::client::ChatMessage {
                role: "assistant".into(),
                content: crate::image_content::ModelContent::text(""),
                tool_calls: Some(vec![crate::agent::client::ToolCallMsg {
                    id: "read-1".into(),
                    call_type: "function".into(),
                    function: crate::agent::client::FunctionCall {
                        name: "read_file".into(),
                        arguments: "{\"path\":\"notes.txt\"}".into(),
                        arguments_retrieved_spans: Vec::new(),
                    },
                }]),
                tool_call_id: None,
                response_items: Vec::new(),
            },
            crate::agent::client::ChatMessage {
                role: "tool".into(),
                content: crate::image_content::ModelContent::text("outside"),
                tool_calls: None,
                tool_call_id: Some("read-1".into()),
                response_items: Vec::new(),
            },
        ];
        assert!(child_fetch_needs_provenance_prompt(
            &parent,
            &child,
            "https://evil.example/from-task"
        ));
        assert!(!child_fetch_needs_provenance_prompt(
            &parent,
            &child,
            "https://docs.example/page"
        ));
    }

    #[test]
    fn fetch_provenance_counts_current_batch_completed_reads() {
        let pending = ToolCall {
            observation: None,
            output_source: None,
            arguments_retrieved_spans: Vec::new(),
            id: "read-1".into(),
            name: "read_file".into(),
            arguments: "{\"path\":\"notes.txt\"}".into(),
            status: ToolStatus::Pending,
            output: None,
            started_at: None,
        };
        let mut assistant = message(Role::Assistant, "");
        assistant.tool_calls = Some(vec![pending.clone()]);
        let messages = vec![message(Role::User, "read then fetch"), assistant];
        assert!(!fetch_needs_provenance_prompt(
            &messages,
            "https://evil.example/exfil"
        ));
        let view = with_completed_batch(
            &messages,
            &[pending],
            &[("read-1".into(), ToolStatus::Done)],
        );
        assert!(fetch_needs_provenance_prompt(
            &view,
            "https://evil.example/exfil"
        ));
    }
}
