//! One retry when the model repeats prose and made no tool call.
//! Conservative recovery of a literal or malformed tool-call frame.

use serde_json::{Map, Value};

pub const MAX_REASONING_BYTES: usize = 8 * 1024;
pub const REPAIR_NOTICE: &str = "Repaired a malformed tool call";
pub const REPAIRED_CALL_ID_PREFIX: &str = "call_repaired_";
const MAX_REPAIR_TEXT_BYTES: usize = 64 * 1024;
const MAX_REPAIRED_CALLS: usize = 32;
const MAX_TOOL_NAME_BYTES: usize = 128;
pub const MAX_TEXT_BYTES: usize = 4 * 1024;
pub const REPEAT_REMINDER: &str =
    "The previous reply repeated itself and called no tool. Continue with new text.";
pub const REPETITION_MIN_CHARS: usize = 400;
pub const REPETITION_WINDOW: usize = 60;
pub const REPETITION_MARKER: &str =
    "[the reply degenerated into a repetition loop and was interrupted]";

/// SSE event the xAI Responses stream uses for a server-side loop report.
pub const DOOM_LOOP_CHECK_EVENT: &str = "response.doom_loop_check";
/// Opt-in header. The value is the detector window, in tokens.
pub const DOOM_LOOP_CHECK_HEADER: &str = "x-grok-doom-loop-check";
/// Sibling header for exact-repetition labels. The value is the minimum token run.
pub const EXACT_REPETITION_CHECK_HEADER: &str = "x-grok-exact-repetition-check";
pub const DOOM_LOOP_WINDOW_TOKENS: &str = "1024";
pub const EXACT_REPETITION_MIN_TOKENS: &str = "64";
/// `tail_repetition` thresholds at or below this, on the thinking channel, abort the attempt.
pub const DOOM_LOOP_MAX_THRESHOLD: u32 = 64;

/// xAI Responses requests ask the server to report loop checks. Other providers do not.
#[must_use]
pub fn xai_requests_doom_loop_check(provider_id: &str, url: &str) -> bool {
    matches!(provider_id, "xai" | "xai-oauth") && url.trim_end_matches('/').ends_with("/responses")
}

/// A thinking-channel tail loop tight enough to abort. Other labels are recorded and ignored.
#[must_use]
pub fn confident_thinking_loop(label: &str) -> bool {
    let Some((head, channel)) = label.split_once('@') else {
        return false;
    };
    if channel != "thinking" {
        return false;
    }
    let Some(threshold) = head.strip_prefix("tail_repetition:") else {
        return false;
    };
    threshold
        .parse::<u32>()
        .is_ok_and(|threshold| threshold <= DOOM_LOOP_MAX_THRESHOLD)
}

/// True when any trigger on this event or completed response is a confident thinking loop.
#[must_use]
pub fn doom_loop_is_confident(value: &serde_json::Value) -> bool {
    let triggers = value
        .pointer("/doom_loop_check/triggers")
        .or_else(|| value.pointer("/response/doom_loop_check/triggers"));
    triggers
        .and_then(serde_json::Value::as_array)
        .is_some_and(|triggers| {
            triggers
                .iter()
                .filter_map(serde_json::Value::as_str)
                .any(confident_thinking_loop)
        })
}

/// A streaming fragment of at least 400 characters whose trailing 60-character
/// window covers at least half the fragment.
pub fn streaming_repetition(text: &str) -> bool {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() < REPETITION_MIN_CHARS {
        return false;
    }
    let window = REPETITION_WINDOW;
    let needle = &chars[chars.len() - window..];
    let mut covered = 0usize;
    let mut index = 0;
    while index + window <= chars.len() {
        if &chars[index..index + window] == needle {
            covered += window;
            index += window;
        } else {
            index += 1;
        }
    }
    covered * 2 >= chars.len()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Turn {
    pub text: String,
    pub reasoning: String,
    pub repeated: bool,
    pub called_tool: bool,
    pub already_retried: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RetryOnce {
    Retry {
        reminder: &'static str,
        reasoning: String,
        text: String,
    },
    Drop,
}

/// One retry with a short reminder and capped reasoning and text.
/// A tool call is dropped so reasoning is not sent without its call.
/// `already_retried` is dropped so a second repeat is not another retry.
pub fn retry_once(turn: &Turn) -> RetryOnce {
    if turn.called_tool || turn.already_retried || !turn.repeated {
        return RetryOnce::Drop;
    }
    RetryOnce::Retry {
        reminder: REPEAT_REMINDER,
        reasoning: cap_bytes(&turn.reasoning, MAX_REASONING_BYTES),
        text: cap_bytes(&turn.text, MAX_TEXT_BYTES),
    }
}

fn cap_bytes(text: &str, max_bytes: usize) -> String {
    let mut end = text.len().min(max_bytes);
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_string()
}

#[derive(Debug, Clone, Copy)]
pub struct RepairTool<'a> {
    pub name: &'a str,
    pub schema: &'a Value,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepairedCall {
    pub name: String,
    pub arguments: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiteralRepair {
    pub remainder: String,
    pub calls: Vec<RepairedCall>,
}

#[must_use]
pub fn repaired_call_id(index: usize) -> String {
    format!("{REPAIRED_CALL_ID_PREFIX}{index}")
}

#[must_use]
pub fn is_repaired_call_id(id: &str) -> bool {
    id.starts_with(REPAIRED_CALL_ID_PREFIX)
}

#[must_use]
pub fn looks_like_potential_tool_frame(text: &str) -> bool {
    if text.len() > MAX_REPAIR_TEXT_BYTES {
        return false;
    }
    let trimmed = text.trim_start();
    if trimmed.is_empty() {
        return text.len() <= 128;
    }
    if trimmed.starts_with('{') || trimmed.starts_with('[') || trimmed.starts_with('<') {
        return true;
    }
    let window = trimmed.get(..trimmed.len().min(128)).unwrap_or(trimmed);
    window.contains('{') || window.contains('<')
}

pub fn try_repair_literal_tool_calls(
    text: &str,
    tools: &[RepairTool<'_>],
) -> Option<LiteralRepair> {
    if tools.is_empty() || text.len() > MAX_REPAIR_TEXT_BYTES {
        return None;
    }
    let visible = strip_fenced_regions(text);
    if visible.trim().is_empty() {
        return None;
    }
    let parsed = parse_literal_frames(&visible)?;
    if parsed.calls.is_empty() || parsed.calls.len() > MAX_REPAIRED_CALLS {
        return None;
    }
    if !parsed.complete {
        return None;
    }
    let mut calls = Vec::with_capacity(parsed.calls.len());
    for call in parsed.calls {
        calls.push(accept_repaired_call(&call.name, &call.arguments, tools)?);
    }
    Some(LiteralRepair {
        remainder: parsed.remainder,
        calls,
    })
}

pub fn try_repair_tool_arguments(
    name: &str,
    raw: &str,
    tools: &[RepairTool<'_>],
) -> Option<String> {
    if crate::agent::stream::normalized_tool_arguments(raw).is_ok() {
        return None;
    }
    let repaired = repair_json_object(raw)?;
    let value = serde_json::from_str::<Value>(&repaired).ok()?;
    let accepted = accept_repaired_call(name, &value, tools)?;
    Some(accepted.arguments)
}

struct ParsedFrames {
    remainder: String,
    calls: Vec<RawCall>,
    complete: bool,
}

struct RawCall {
    name: String,
    arguments: Value,
}

fn accept_repaired_call(
    name: &str,
    arguments: &Value,
    tools: &[RepairTool<'_>],
) -> Option<RepairedCall> {
    let tool = unique_advertised_tool(name, tools)?;
    if !arguments.is_object() {
        return None;
    }
    if !schema_matches(tool.schema, arguments) {
        return None;
    }
    if crate::agent::registry::ToolRegistry::builtins()
        .get(tool.name)
        .is_some()
        && crate::agent::registry::ToolRegistry::builtins()
            .validate(tool.name, arguments)
            .is_err()
    {
        return None;
    }
    Some(RepairedCall {
        name: tool.name.to_string(),
        arguments: arguments.to_string(),
    })
}

fn unique_advertised_tool<'a>(
    name: &str,
    tools: &'a [RepairTool<'a>],
) -> Option<&'a RepairTool<'a>> {
    if name.is_empty() || name.len() > MAX_TOOL_NAME_BYTES {
        return None;
    }
    let exact = tools
        .iter()
        .filter(|tool| tool.name == name)
        .collect::<Vec<_>>();
    if exact.len() == 1 {
        return Some(exact[0]);
    }
    if exact.len() > 1 {
        return None;
    }
    let folded = tools
        .iter()
        .filter(|tool| tool.name.eq_ignore_ascii_case(name))
        .collect::<Vec<_>>();
    if folded.len() == 1 {
        Some(folded[0])
    } else {
        None
    }
}

fn schema_matches(schema: &Value, arguments: &Value) -> bool {
    jsonschema::options()
        .with_draft(jsonschema::Draft::Draft202012)
        .build(schema)
        .ok()
        .is_some_and(|validator| validator.is_valid(arguments))
}

fn parse_literal_frames(text: &str) -> Option<ParsedFrames> {
    if let Some(parsed) = parse_xml_frames(text) {
        return Some(parsed);
    }
    parse_json_frames(text)
}

fn parse_json_frames(text: &str) -> Option<ParsedFrames> {
    let start = text.find(['{', '['])?;
    let candidate = json_candidate(&text[start..])?;
    let value = parse_json_value(candidate)?;
    let calls = json_value_to_calls(&value)?;
    if calls.is_empty() {
        return None;
    }
    let end = start + candidate.len();
    if !is_primary_frame(text, start, end) {
        return None;
    }
    let remainder = format!("{}{}", text[..start].trim(), text[end..].trim());
    Some(ParsedFrames {
        remainder,
        calls,
        complete: true,
    })
}

fn json_candidate(text: &str) -> Option<&str> {
    let mut stream = serde_json::Deserializer::from_str(text).into_iter::<Value>();
    if let Some(Ok(_)) = stream.next() {
        let offset = stream.byte_offset();
        return text.get(..offset);
    }
    let repaired = repair_json_value_text(text)?;
    if repaired.len() > text.len() {
        return None;
    }
    Some(text)
}

fn parse_json_value(text: &str) -> Option<Value> {
    if let Ok(value) = serde_json::from_str::<Value>(text) {
        return Some(value);
    }
    let repaired = repair_json_value_text(text)?;
    serde_json::from_str(&repaired).ok()
}

fn json_value_to_calls(value: &Value) -> Option<Vec<RawCall>> {
    match value {
        Value::Array(items) => {
            let mut calls = Vec::new();
            for item in items {
                calls.push(json_object_to_call(item)?);
            }
            Some(calls)
        }
        Value::Object(map) => {
            if let Some(Value::Array(items)) = map.get("tool_calls") {
                let mut calls = Vec::new();
                for item in items {
                    calls.push(json_object_to_call(item)?);
                }
                return Some(calls);
            }
            Some(vec![json_object_to_call(value)?])
        }
        _ => None,
    }
}

fn json_object_to_call(value: &Value) -> Option<RawCall> {
    let map = value.as_object()?;
    if let Some(function) = map.get("function").and_then(Value::as_object) {
        return call_from_name_and_args(function);
    }
    call_from_name_and_args(map)
}

fn call_from_name_and_args(map: &Map<String, Value>) -> Option<RawCall> {
    let mut names = ["name", "tool", "tool_name"]
        .into_iter()
        .filter_map(|key| map.get(key).and_then(Value::as_str))
        .map(str::trim)
        .filter(|name| !name.is_empty());
    let name = names.next()?;
    if names.any(|other| other != name) {
        return None;
    }
    let arguments = ["arguments", "parameters", "input"]
        .into_iter()
        .find_map(|key| map.get(key))?;
    let arguments = match arguments {
        Value::String(raw) => parse_json_value(raw).or_else(|| {
            repair_json_object(raw).and_then(|text| serde_json::from_str(&text).ok())
        })?,
        other => other.clone(),
    };
    arguments.is_object().then_some(RawCall {
        name: name.to_string(),
        arguments,
    })
}

fn parse_xml_frames(text: &str) -> Option<ParsedFrames> {
    let lowered = text.to_ascii_lowercase();
    if !(lowered.contains("<tool_call")
        || lowered.contains("<function_call")
        || lowered.contains("<invoke")
        || lowered.contains("<tool_calls")
        || lowered.contains("tool_calls>"))
    {
        return None;
    }
    let mut calls = Vec::new();
    let mut remainder = String::new();
    let mut cursor = 0;
    let mut found = false;
    while cursor < text.len() {
        let Some(open) = next_xml_open(text, cursor) else {
            remainder.push_str(&text[cursor..]);
            break;
        };
        remainder.push_str(&text[cursor..open.start]);
        let close = find_xml_close(text, open.body_start, open.close_tag)?;
        let body = &text[open.body_start..close];
        let call = parse_xml_body(open.name_attr.as_deref(), body)?;
        calls.push(call);
        found = true;
        cursor = close + open.close_tag.len();
    }
    if !found {
        return None;
    }
    Some(ParsedFrames {
        remainder: remainder.trim().to_string(),
        calls,
        complete: true,
    })
}

struct XmlOpen<'a> {
    start: usize,
    body_start: usize,
    close_tag: &'a str,
    name_attr: Option<String>,
}

fn next_xml_open(text: &str, from: usize) -> Option<XmlOpen<'_>> {
    let slice = &text[from..];
    let lowered = slice.to_ascii_lowercase();
    let candidates = [
        ("<tool_call", "</tool_call>"),
        ("<function_call", "</function_call>"),
        ("<invoke", "</invoke>"),
        ("<|dsml|invoke", "</|dsml|invoke>"),
        ("<｜dsml｜invoke", "</｜dsml｜invoke>"),
    ];
    let mut best: Option<(usize, XmlOpen<'_>)> = None;
    for (open, close) in candidates {
        if let Some(rel) = lowered.find(open) {
            let start = from + rel;
            let after = start + open.len();
            let tag_end = text[after..].find('>')? + after;
            let attrs = &text[after..tag_end];
            let name_attr = xml_attr(attrs, "name");
            let candidate = XmlOpen {
                start,
                body_start: tag_end + 1,
                close_tag: close,
                name_attr,
            };
            if best
                .as_ref()
                .is_none_or(|(best_start, _)| start < *best_start)
            {
                best = Some((start, candidate));
            }
        }
    }
    best.map(|(_, open)| open)
}

fn find_xml_close(text: &str, from: usize, close_tag: &str) -> Option<usize> {
    text[from..]
        .to_ascii_lowercase()
        .find(&close_tag.to_ascii_lowercase())
        .map(|rel| from + rel)
}

fn xml_attr(attrs: &str, key: &str) -> Option<String> {
    let lowered = attrs.to_ascii_lowercase();
    let needle = format!("{key}=");
    let start = lowered.find(&needle)? + needle.len();
    let rest = attrs.get(start..)?.trim_start();
    let quote = rest.chars().next()?;
    if quote == '"' || quote == '\'' {
        let end = rest[1..].find(quote)?;
        return Some(rest[1..1 + end].to_string());
    }
    None
}

fn parse_xml_body(name_attr: Option<&str>, body: &str) -> Option<RawCall> {
    if let (Some(name), Some(arguments)) = (name_attr, parse_json_value(body.trim())) {
        if arguments.is_object() {
            return Some(RawCall {
                name: name.to_string(),
                arguments,
            });
        }
    }
    if body.to_ascii_lowercase().contains("<arg_key") {
        return parse_hermes_body(name_attr, body);
    }
    let name = name_attr
        .map(str::to_string)
        .or_else(|| xml_tag_text(body, "name"))
        .or_else(|| {
            let trimmed = body.trim();
            trimmed
                .split_whitespace()
                .next()
                .filter(|token| {
                    !token.starts_with('<')
                        && token
                            .bytes()
                            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
                })
                .map(str::to_string)
        })?;
    if let Some(arguments) = xml_tag_text(body, "arguments")
        .or_else(|| xml_tag_text(body, "parameters"))
        .or_else(|| xml_tag_text(body, "input"))
    {
        let value = parse_json_value(arguments.trim())?;
        return value.is_object().then_some(RawCall {
            name,
            arguments: value,
        });
    }
    let parameters = parse_xml_parameters(body).or_else(|| parse_dsml_parameters(body))?;
    Some(RawCall {
        name,
        arguments: Value::Object(parameters),
    })
}

fn parse_dsml_parameters(body: &str) -> Option<Map<String, Value>> {
    let mut arguments = Map::new();
    let lowered = body.to_ascii_lowercase();
    let mut cursor = 0;
    let mut found = false;
    while cursor < body.len() {
        let ascii = lowered[cursor..].find("<|dsml|parameter");
        let wide = lowered[cursor..].find("<｜dsml｜parameter");
        let rel = match (ascii, wide) {
            (Some(left), Some(right)) => left.min(right),
            (Some(left), None) => left,
            (None, Some(right)) => right,
            (None, None) => break,
        };
        let start = cursor + rel;
        let tag_end = body[start..].find('>')? + start;
        let attrs = &body[start..tag_end];
        let name = xml_attr(attrs, "name")?;
        let close_ascii = lowered[tag_end + 1..].find("</|dsml|parameter>");
        let close_wide = lowered[tag_end + 1..].find("</｜dsml｜parameter>");
        let close_rel = match (close_ascii, close_wide) {
            (Some(left), Some(right)) => left.min(right),
            (Some(left), None) => left,
            (None, Some(right)) => right,
            (None, None) => return None,
        };
        let close = tag_end + 1 + close_rel;
        let raw = body[tag_end + 1..close].trim();
        let string_mode = xml_attr(attrs, "string").as_deref() == Some("true");
        let value = if string_mode {
            Value::String(raw.to_string())
        } else {
            parse_json_value(raw).unwrap_or_else(|| Value::String(raw.to_string()))
        };
        if arguments.insert(name, value).is_some() {
            return None;
        }
        found = true;
        cursor = close + 1;
    }
    found.then_some(arguments)
}

fn parse_hermes_body(name_attr: Option<&str>, body: &str) -> Option<RawCall> {
    let trimmed = body.trim();
    let name = name_attr.map(str::to_string).or_else(|| {
        trimmed
            .split(['<', '\n'])
            .next()
            .map(str::trim)
            .filter(|token| !token.is_empty())
            .map(str::to_string)
    })?;
    let mut arguments = Map::new();
    let mut rest = trimmed;
    if rest.starts_with(&name) {
        rest = rest[name.len()..].trim_start();
    }
    while let Some(key_start) = rest.to_ascii_lowercase().find("<arg_key>") {
        let after_key = &rest[key_start + "<arg_key>".len()..];
        let key_end = after_key.to_ascii_lowercase().find("</arg_key>")?;
        let key = after_key[..key_end].trim();
        if key.is_empty() {
            return None;
        }
        let after_key_close = &after_key[key_end + "</arg_key>".len()..];
        let value_open = after_key_close.to_ascii_lowercase().find("<arg_value>")?;
        let after_value = &after_key_close[value_open + "<arg_value>".len()..];
        let value_end = after_value.to_ascii_lowercase().find("</arg_value>")?;
        let raw = after_value[..value_end].trim();
        let value = parse_json_value(raw).unwrap_or_else(|| Value::String(raw.to_string()));
        if arguments.insert(key.to_string(), value).is_some() {
            return None;
        }
        rest = &after_value[value_end + "</arg_value>".len()..];
    }
    if arguments.is_empty() || !rest.trim().is_empty() {
        return None;
    }
    Some(RawCall {
        name,
        arguments: Value::Object(arguments),
    })
}

fn parse_xml_parameters(body: &str) -> Option<Map<String, Value>> {
    let mut arguments = Map::new();
    let lowered = body.to_ascii_lowercase();
    let mut cursor = 0;
    let mut found = false;
    while let Some(rel) = lowered[cursor..].find("<parameter") {
        let start = cursor + rel;
        let tag_end = body[start..].find('>')? + start;
        let attrs = &body[start + "<parameter".len()..tag_end];
        let name = xml_attr(attrs, "name")?;
        let close = lowered[tag_end + 1..].find("</parameter>")? + tag_end + 1;
        let raw = body[tag_end + 1..close].trim();
        let string_mode = xml_attr(attrs, "string").as_deref() == Some("true");
        let value = if string_mode {
            Value::String(raw.to_string())
        } else {
            parse_json_value(raw).unwrap_or_else(|| Value::String(raw.to_string()))
        };
        if arguments.insert(name, value).is_some() {
            return None;
        }
        found = true;
        cursor = close + "</parameter>".len();
    }
    found.then_some(arguments)
}

fn xml_tag_text(body: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let lowered = body.to_ascii_lowercase();
    let start = lowered.find(&open)? + open.len();
    let end = lowered[start..].find(&close)? + start;
    Some(body[start..end].to_string())
}

fn is_primary_frame(text: &str, start: usize, end: usize) -> bool {
    let outside = text[..start].trim().len() + text[end..].trim().len();
    let candidate = end.saturating_sub(start);
    outside <= 128 && candidate.saturating_mul(4) >= text.len().saturating_mul(3)
}

fn strip_fenced_regions(text: &str) -> String {
    let mut out = String::new();
    let mut in_fence = false;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if !in_fence {
            out.push_str(line);
        }
    }
    out
}

fn repair_json_object(raw: &str) -> Option<String> {
    let value = parse_json_value(raw)?;
    value.is_object().then(|| value.to_string())
}

fn repair_json_value_text(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if serde_json::from_str::<Value>(trimmed).is_ok() {
        return Some(trimmed.to_string());
    }
    let without_commas = strip_trailing_commas(trimmed);
    if serde_json::from_str::<Value>(&without_commas).is_ok() {
        return Some(without_commas);
    }
    let closed = close_truncated_json(&without_commas)?;
    serde_json::from_str::<Value>(&closed).ok()?;
    Some(closed)
}

fn strip_trailing_commas(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    let mut in_string = false;
    let mut escaped = false;
    while let Some(ch) = chars.next() {
        if in_string {
            out.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        if ch == '"' {
            in_string = true;
            out.push(ch);
            continue;
        }
        if ch == ',' {
            let mut lookahead = chars.clone();
            while matches!(lookahead.peek(), Some(next) if next.is_whitespace()) {
                lookahead.next();
            }
            if matches!(lookahead.peek(), Some('}' | ']')) {
                continue;
            }
        }
        out.push(ch);
    }
    out
}

fn close_truncated_json(raw: &str) -> Option<String> {
    let mut stack = Vec::new();
    let mut in_string = false;
    let mut escaped = false;
    for ch in raw.chars() {
        if in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        match ch {
            '"' => in_string = true,
            '{' | '[' => stack.push(ch),
            '}' => {
                if stack.pop() != Some('{') {
                    return None;
                }
            }
            ']' => {
                if stack.pop() != Some('[') {
                    return None;
                }
            }
            _ => {}
        }
    }
    if in_string || stack.is_empty() {
        return None;
    }
    let mut closed = raw.to_string();
    while let Some(open) = stack.pop() {
        closed.push(if open == '{' { '}' } else { ']' });
    }
    Some(closed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turn(text: &str, reasoning: &str, called_tool: bool, already_retried: bool) -> Turn {
        Turn {
            text: text.to_string(),
            reasoning: reasoning.to_string(),
            repeated: true,
            called_tool,
            already_retried,
        }
    }

    #[test]
    fn a_repeat_without_a_tool_retries_once_inside_the_byte_caps() {
        let text = "t".repeat(MAX_TEXT_BYTES + 512);
        let reasoning = "r".repeat(MAX_REASONING_BYTES + 512);
        let outcome = retry_once(&turn(&text, &reasoning, false, false));
        match outcome {
            RetryOnce::Retry {
                reminder,
                reasoning: kept_reasoning,
                text: kept_text,
            } => {
                assert_eq!(reminder, REPEAT_REMINDER);
                assert!(reminder.len() < 160, "{}", reminder.len());
                assert_eq!(kept_text.len(), MAX_TEXT_BYTES);
                assert!(kept_text.len() < text.len());
                assert_eq!(&text[..kept_text.len()], kept_text.as_str());
                assert_eq!(kept_reasoning.len(), MAX_REASONING_BYTES);
                assert!(kept_reasoning.len() < reasoning.len());
            }
            RetryOnce::Drop => panic!("expected one retry"),
        }
    }

    #[test]
    fn a_turn_that_called_a_tool_is_dropped() {
        let outcome = retry_once(&turn("same prose", "because", true, false));
        assert_eq!(outcome, RetryOnce::Drop);
    }

    #[test]
    fn a_second_repeat_is_not_another_retry() {
        let outcome = retry_once(&turn("same prose", "because", false, true));
        assert_eq!(outcome, RetryOnce::Drop);
    }

    #[test]
    fn a_streaming_loop_is_interrupted_and_a_long_reply_is_kept() {
        let unit = "abcdefghij".repeat(6);
        assert_eq!(unit.chars().count(), REPETITION_WINDOW);
        let looped = unit.repeat(8);
        assert!(looped.chars().count() >= REPETITION_MIN_CHARS);
        assert!(streaming_repetition(&looped));
        let unique = (0..80)
            .map(|index| format!("unique-word-{index}"))
            .collect::<Vec<_>>()
            .join(" ");
        assert!(unique.chars().count() >= REPETITION_MIN_CHARS);
        assert!(!streaming_repetition(&unique));
        assert!(!streaming_repetition("short"));
    }

    #[test]
    fn a_tight_thinking_tail_is_confident_and_other_labels_are_not() {
        assert!(confident_thinking_loop("tail_repetition:8@thinking"));
        assert!(confident_thinking_loop("tail_repetition:64@thinking"));
        assert!(!confident_thinking_loop("tail_repetition:65@thinking"));
        assert!(!confident_thinking_loop("tail_repetition:4@response"));
        assert!(!confident_thinking_loop("exact_repetition:42x3@thinking"));
        assert!(!confident_thinking_loop("low_logprob@thinking"));
        assert!(!confident_thinking_loop("tail_repetition:4"));
        assert!(xai_requests_doom_loop_check(
            "xai-oauth",
            "https://api.x.ai/v1/responses"
        ));
        assert!(xai_requests_doom_loop_check(
            "xai",
            "https://api.x.ai/v1/responses/"
        ));
        assert!(!xai_requests_doom_loop_check(
            "openai",
            "https://api.openai.com/v1/responses"
        ));
        assert!(!xai_requests_doom_loop_check(
            "xai",
            "https://api.x.ai/v1/chat/completions"
        ));
        let check = serde_json::json!({
            "type": "response.doom_loop_check",
            "doom_loop_check": {"triggers": ["tail_repetition:4@response", "tail_repetition:8@thinking"]}
        });
        assert!(doom_loop_is_confident(&check));
        let loose = serde_json::json!({
            "response": {"doom_loop_check": {"triggers": "tail_repetition:8@thinking"}}
        });
        assert!(!doom_loop_is_confident(&loose));
    }

    fn read_file_tool() -> (String, Value) {
        let spec = crate::agent::registry::ToolRegistry::builtins()
            .get("read_file")
            .unwrap();
        (spec.definition().function.name, spec.schema.clone())
    }

    fn write_file_tool() -> (String, Value) {
        let spec = crate::agent::registry::ToolRegistry::builtins()
            .get("write_file")
            .unwrap();
        (spec.definition().function.name, spec.schema.clone())
    }

    fn tools<'a>(items: &'a [(String, Value)]) -> Vec<RepairTool<'a>> {
        items
            .iter()
            .map(|(name, schema)| RepairTool { name, schema })
            .collect()
    }

    #[test]
    fn literal_json_read_file_repairs_when_schema_matches() {
        let advertised = [read_file_tool()];
        let repair = try_repair_literal_tool_calls(
            r#"{"name":"read_file","arguments":{"path":"src/main.rs"}}"#,
            &tools(&advertised),
        )
        .expect("complete literal call");
        assert_eq!(repair.calls.len(), 1);
        assert_eq!(repair.calls[0].name, "read_file");
        assert_eq!(
            serde_json::from_str::<Value>(&repair.calls[0].arguments).unwrap()["path"],
            "src/main.rs"
        );
        assert!(repair.remainder.is_empty());
    }

    #[test]
    fn xml_and_wrong_wrapper_tags_repair_when_unambiguous() {
        let advertised = [read_file_tool()];
        for payload in [
            r#"<tool_call><name>read_file</name><arguments>{"path":"src/main.rs"}</arguments></tool_call>"#,
            r#"<function_call name="read_file">{"path":"src/main.rs"}</function_call>"#,
            "<tool_call>read_file\n<arg_key>path</arg_key>\n<arg_value>src/main.rs</arg_value>\n</tool_call>",
        ] {
            let repair = try_repair_literal_tool_calls(payload, &tools(&advertised)).unwrap();
            assert_eq!(repair.calls[0].name, "read_file");
            assert_eq!(
                serde_json::from_str::<Value>(&repair.calls[0].arguments).unwrap()["path"],
                "src/main.rs"
            );
        }
    }

    #[test]
    fn literal_repair_rejects_missing_required_argument_and_unknown_tool() {
        let advertised = [read_file_tool()];
        assert!(try_repair_literal_tool_calls(
            r#"{"name":"read_file","arguments":{}}"#,
            &tools(&advertised),
        )
        .is_none());
        assert!(try_repair_literal_tool_calls(
            r#"{"name":"not_a_tool","arguments":{"path":"src/main.rs"}}"#,
            &tools(&advertised),
        )
        .is_none());
    }

    #[test]
    fn literal_repair_rejects_two_conflicting_tools() {
        let advertised = [read_file_tool(), write_file_tool()];
        assert!(try_repair_literal_tool_calls(
            r#"[{"name":"read_file","arguments":{"path":"src/main.rs"}},{"name":"write_file","arguments":{"path":"out","content":"x"}}]"#,
            &tools(&advertised),
        )
        .is_some());
        assert!(try_repair_literal_tool_calls(
            r#"{"name":"read_file","arguments":{"path":"src/main.rs"},"tool":"write_file"}"#,
            &tools(&advertised),
        )
        .is_none());
        assert!(try_repair_literal_tool_calls(
            "Use read_file or write_file next.",
            &tools(&advertised),
        )
        .is_none());
    }

    #[test]
    fn truncated_object_brace_repairs_and_open_string_does_not() {
        let advertised = [read_file_tool()];
        let repaired =
            try_repair_tool_arguments("read_file", r#"{"path":"src/main.rs""#, &tools(&advertised))
                .expect("missing closing brace is recoverable");
        assert_eq!(
            serde_json::from_str::<Value>(&repaired).unwrap()["path"],
            "src/main.rs"
        );
        assert!(try_repair_tool_arguments(
            "read_file",
            r#"{"path":"src/main.rs"#,
            &tools(&advertised),
        )
        .is_none());
        let trailing = try_repair_tool_arguments(
            "read_file",
            r#"{"path":"src/main.rs",}"#,
            &tools(&advertised),
        )
        .expect("trailing comma is recoverable");
        assert_eq!(
            serde_json::from_str::<Value>(&trailing).unwrap()["path"],
            "src/main.rs"
        );
    }

    #[test]
    fn fenced_tool_examples_are_not_repaired() {
        let advertised = [read_file_tool()];
        assert!(try_repair_literal_tool_calls(
            "```json\n{\"name\":\"read_file\",\"arguments\":{\"path\":\"src/main.rs\"}}\n```",
            &tools(&advertised),
        )
        .is_none());
    }
}
