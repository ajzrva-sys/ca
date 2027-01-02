use crate::agent::client::{ChatMessage, ChatRequestOptions};
use crate::agent::provider::{
    AnthropicMessagesDecoder, ChatCompletionsDecoder, OpenAiResponsesDecoder,
};
use crate::agent::stream::{
    normalized_tool_arguments, AssembledAssistantTurn, AssistantTurnAssembler, ProviderError,
    ProviderEvent, ProviderStateSourceV1,
};
use crate::agent::tools::{apply_hashline_edit, apply_unified_patch, line_anchor};
use crate::agent::ProviderProtocol;
use crate::command_output::{summarize, CommandObservation};
use crate::config::CaConfig;
use crate::google_provider::Decoder as GoogleDecoder;
use crate::image_content::ModelContent;
use crate::jobs::JobStatus;
use crate::lsp::utf16_position;
use crate::markdown::render_markdown_document_with_palette;
use crate::precise_edit;
use crate::prose_recovery::{try_repair_tool_arguments, RepairTool};
use crate::request::PreparedModelRequest;
use crate::terminal_awareness::safe_link_destination;
use crate::workspace::WorkspaceContext;
use serde_json::{json, Value};
use std::panic::{catch_unwind, AssertUnwindSafe};

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed | 1)
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn usize(&mut self, max: usize) -> usize {
        if max == 0 {
            0
        } else {
            (self.next_u64() as usize) % max
        }
    }

    fn bool(&mut self) -> bool {
        self.next_u64() & 1 == 1
    }

    fn bytes(&mut self, max_len: usize) -> Vec<u8> {
        let len = self.usize(max_len.saturating_add(1));
        (0..len).map(|_| self.next_u64() as u8).collect()
    }

    fn text(&mut self, max_len: usize) -> String {
        const ALPHABET: &[char] = &[
            'a', 'Z', '0', ' ', '\n', '\r', '\t', '{', '}', '[', ']', '"', '\\', ':', ',', '@',
            '-', '+', '/', '.', 'é', '🙂', '\u{201c}', '\u{00a0}', '€', '`', '$', '(', ')',
        ];
        let len = self.usize(max_len.saturating_add(1));
        (0..len)
            .map(|_| ALPHABET[self.usize(ALPHABET.len())])
            .collect()
    }
}

fn case_count(default: usize) -> usize {
    std::env::var("CA_PARSER_FUZZ_CASES")
        .ok()
        .and_then(|value| value.parse().ok())
        .filter(|count| *count > 0)
        .unwrap_or(default)
}

fn no_panic<T>(label: &str, f: impl FnOnce() -> T) -> T {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(value) => value,
        Err(_) => panic!("{label} panicked"),
    }
}

fn split_chunks(bytes: &[u8], rng: &mut Rng) -> Vec<Vec<u8>> {
    if bytes.is_empty() {
        return vec![Vec::new()];
    }
    let mut chunks = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        let remaining = bytes.len() - index;
        let take = 1 + rng.usize(remaining);
        chunks.push(bytes[index..index + take].to_vec());
        index += take;
    }
    chunks
}

fn google_request() -> PreparedModelRequest {
    PreparedModelRequest::new(
        crate::request::RequestKind::Headless,
        "fixture",
        "gemini-3-flash",
        vec![ChatMessage {
            role: "user".into(),
            content: ModelContent::text("hi"),
            tool_calls: None,
            tool_call_id: None,
            response_items: vec![],
        }],
        vec![],
        ChatRequestOptions::default(),
    )
}

fn decode_chunks(
    protocol: ProviderProtocol,
    chunks: &[Vec<u8>],
) -> Result<Vec<ProviderEvent>, ProviderError> {
    let mut events = Vec::new();
    match protocol {
        ProviderProtocol::ChatCompletions => {
            let mut decoder = ChatCompletionsDecoder::with_reasoning_field(None);
            for chunk in chunks {
                events.extend(decoder.push(chunk)?);
            }
            events.extend(decoder.finish()?);
        }
        ProviderProtocol::OpenAiResponses => {
            let mut decoder = OpenAiResponsesDecoder::new();
            for chunk in chunks {
                events.extend(decoder.push(chunk)?);
            }
            events.extend(decoder.finish()?);
        }
        ProviderProtocol::AnthropicMessages => {
            let mut decoder = AnthropicMessagesDecoder::new();
            for chunk in chunks {
                events.extend(decoder.push(chunk)?);
            }
            events.extend(decoder.finish()?);
        }
        ProviderProtocol::GoogleGenerateContent => {
            let request = google_request();
            let source =
                ProviderStateSourceV1::for_test("fixture", ProviderProtocol::GoogleGenerateContent);
            let mut decoder = GoogleDecoder::new(&request, source, b"{}");
            for chunk in chunks {
                events.extend(decoder.push(chunk)?);
            }
            events.extend(decoder.finish()?);
        }
    }
    Ok(events)
}

fn decode_bytes(
    protocol: ProviderProtocol,
    bytes: &[u8],
) -> Result<Vec<ProviderEvent>, ProviderError> {
    decode_chunks(protocol, &[bytes.to_vec()])
}

fn assemble(events: &[ProviderEvent]) -> Result<AssembledAssistantTurn, ProviderError> {
    let mut assembler = AssistantTurnAssembler::new();
    for event in events {
        assembler.push(event)?;
    }
    assembler.finish()
}

fn event_fingerprint(events: &[ProviderEvent]) -> Vec<String> {
    events
        .iter()
        .map(|event| match event {
            ProviderEvent::Text(text) => format!("text:{text}"),
            ProviderEvent::Reasoning(text) => format!("reasoning:{text}"),
            ProviderEvent::ToolCallStart { index, name, .. } => {
                format!("tool-start:{index}:{name}")
            }
            ProviderEvent::ToolCallArg { index, arg } => format!("tool-arg:{index}:{arg}"),
            ProviderEvent::Finish { reason, usage } => format!("finish:{reason:?}:{usage:?}"),
            ProviderEvent::Usage(usage) => format!("usage:{usage:?}"),
            ProviderEvent::ResponseItem(_) => "item".into(),
            ProviderEvent::Done => "done".into(),
        })
        .collect()
}

fn turn_fingerprint(turn: &AssembledAssistantTurn) -> String {
    let calls = turn
        .tool_calls
        .iter()
        .map(|call| format!("{}:{}:{}", call.index, call.name, call.arguments))
        .collect::<Vec<_>>()
        .join(",");
    format!("{}|{:?}|{calls}", turn.content, turn.finish_reason)
}

fn valid_streams() -> Vec<(ProviderProtocol, &'static str)> {
    vec![
        (
            ProviderProtocol::ChatCompletions,
            concat!(
                "data: {\"choices\":[{\"delta\":{\"content\":\"hé🙂\"},\"finish_reason\":null}]}\n\n",
                "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
                "data: [DONE]\n\n"
            ),
        ),
        (
            ProviderProtocol::ChatCompletions,
            concat!(
                "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call-1\",\"function\":{\"name\":\"read_file\",\"arguments\":\"\"}}]},\"finish_reason\":null}]}\n\n",
                "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"{\\\"path\\\":\\\"src/main.rs\\\"}\"}}]},\"finish_reason\":null}]}\n\n",
                "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
                "data: [DONE]\n\n"
            ),
        ),
        (
            ProviderProtocol::OpenAiResponses,
            concat!(
                "data: {\"type\":\"response.output_text.delta\",\"output_index\":0,\"content_index\":0,\"delta\":\"answer\"}\n\n",
                "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp-1\",\"model\":\"gpt-test\",\"status\":\"completed\",\"output\":[{\"id\":\"msg_1\",\"type\":\"message\",\"role\":\"assistant\",\"content\":[{\"type\":\"output_text\",\"text\":\"answer\",\"annotations\":[]}],\"status\":\"completed\"}],\"usage\":{\"input_tokens\":1,\"output_tokens\":1,\"total_tokens\":2}}}\n\n"
            ),
        ),
        (
            ProviderProtocol::OpenAiResponses,
            concat!(
                "data: {\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{\"type\":\"function_call\",\"call_id\":\"call-1\",\"name\":\"read_file\",\"arguments\":\"\"}}\n\n",
                "data: {\"type\":\"response.function_call_arguments.delta\",\"output_index\":0,\"delta\":\"{\\\"path\\\":\\\"src/main.rs\\\"}\"}\n\n",
                "data: {\"type\":\"response.output_item.done\",\"output_index\":0,\"item\":{\"id\":\"fc_1\",\"type\":\"function_call\",\"call_id\":\"call-1\",\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\\\"src/main.rs\\\"}\",\"status\":\"completed\"}}\n\n",
                "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp-2\",\"model\":\"gpt-test\",\"status\":\"completed\",\"output\":[],\"usage\":{\"input_tokens\":1,\"output_tokens\":2,\"total_tokens\":3}}}\n\n"
            ),
        ),
        (
            ProviderProtocol::AnthropicMessages,
            concat!(
                "event: message_start\n",
                "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg-1\",\"content\":[],\"usage\":{\"input_tokens\":1,\"output_tokens\":1}}}\n\n",
                "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
                "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"answer\"}}\n\n",
                "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
                "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":1}}\n\n",
                "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n"
            ),
        ),
        (
            ProviderProtocol::AnthropicMessages,
            concat!(
                "data: {\"type\":\"message_start\",\"message\":{\"content\":[],\"usage\":{\"input_tokens\":1}}}\n\n",
                "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu-1\",\"name\":\"read_file\",\"input\":{}}}\n\n",
                "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"path\\\":\\\"src/main.rs\\\"}\"}}\n\n",
                "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
                "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":2}}\n\n",
                "data: {\"type\":\"message_stop\"}\n\n"
            ),
        ),
        (
            ProviderProtocol::GoogleGenerateContent,
            "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"answer\"}]},\"finishReason\":\"STOP\"}],\"usageMetadata\":{\"promptTokenCount\":1,\"candidatesTokenCount\":1,\"totalTokenCount\":2}}\n\n",
        ),
        (
            ProviderProtocol::GoogleGenerateContent,
            "data: {\"candidates\":[{\"content\":{\"parts\":[{\"functionCall\":{\"name\":\"read_file\",\"args\":{\"path\":\"src/main.rs\"},\"id\":\"wire-one\"}}]},\"finishReason\":\"STOP\"}],\"usageMetadata\":{\"promptTokenCount\":1,\"candidatesTokenCount\":1,\"totalTokenCount\":2}}\n\n",
        ),
    ]
}

fn split_lines_keep(text: &str) -> Vec<&str> {
    if text.is_empty() {
        Vec::new()
    } else {
        text.split_inclusive('\n')
            .map(|line| line.strip_suffix('\n').unwrap_or(line))
            .collect()
    }
}

fn make_whole_file_patch(original: &str, updated: &str) -> String {
    let old_lines = split_lines_keep(original);
    let new_lines = split_lines_keep(updated);
    let old_count = old_lines.len();
    let new_count = new_lines.len();
    let old_start = if old_count == 0 { 0 } else { 1 };
    let new_start = if new_count == 0 { 0 } else { 1 };
    let mut patch = format!("@@ -{old_start},{old_count} +{new_start},{new_count} @@\n");
    for line in &old_lines {
        patch.push('-');
        patch.push_str(line);
        patch.push('\n');
        if !original.ends_with('\n') && *line == *old_lines.last().unwrap() {
            patch.push_str("\\ No newline at end of file\n");
        }
    }
    for line in &new_lines {
        patch.push('+');
        patch.push_str(line);
        patch.push('\n');
        if !updated.ends_with('\n') && *line == *new_lines.last().unwrap() {
            patch.push_str("\\ No newline at end of file\n");
        }
    }
    patch
}

fn invert_unified_patch(patch: &str) -> String {
    let mut out = String::new();
    for line in patch.lines() {
        if let Some(rest) = line.strip_prefix("@@ ") {
            if let Some((ranges, tail)) = rest.split_once(" @@") {
                let parts: Vec<&str> = ranges.split_whitespace().collect();
                if parts.len() == 2 {
                    let old = parts[0].trim_start_matches('-');
                    let new = parts[1].trim_start_matches('+');
                    out.push_str(&format!("@@ -{new} +{old} @@{tail}\n"));
                    continue;
                }
            }
            out.push_str(line);
            out.push('\n');
        } else if let Some(rest) = line.strip_prefix('-') {
            out.push('+');
            out.push_str(rest);
            out.push('\n');
        } else if let Some(rest) = line.strip_prefix('+') {
            out.push('-');
            out.push_str(rest);
            out.push('\n');
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

fn unique_lines(rng: &mut Rng, count: usize) -> String {
    let mut out = String::new();
    for index in 0..count {
        out.push_str(&format!("line-{index}-{}", rng.usize(10_000)));
        if index + 1 != count || rng.bool() {
            out.push('\n');
        }
    }
    out
}

fn observation(command: &str, stdout: &str) -> CommandObservation {
    CommandObservation {
        log_artifact: None,
        build_diagnosis: None,
        command: command.into(),
        cwd: ".".into(),
        protected_sources: false,
        network_requested: false,
        status: JobStatus::Failed { exit_code: Some(1) },
        stdout: stdout.into(),
        stderr: String::new(),
        stdout_omitted_bytes: 0,
        stderr_omitted_bytes: 0,
        bounded_model_text: stdout.into(),
    }
}

fn assert_split_matches(protocol: ProviderProtocol, stream: &str, rng: &mut Rng, rounds: usize) {
    let unsplit = no_panic("unsplit decode", || {
        decode_bytes(protocol, stream.as_bytes())
    })
    .unwrap_or_else(|error| panic!("{protocol:?} valid stream failed: {error}"));
    let unsplit_turn = assemble(&unsplit)
        .unwrap_or_else(|error| panic!("{protocol:?} valid stream did not assemble: {error}"));
    for round in 0..rounds {
        let chunks = split_chunks(stream.as_bytes(), rng);
        let split = no_panic("split decode", || decode_chunks(protocol, &chunks))
            .unwrap_or_else(|error| panic!("{protocol:?} split {round} failed: {error}"));
        assert_eq!(
            event_fingerprint(&unsplit),
            event_fingerprint(&split),
            "{protocol:?} split {round} diverged"
        );
        let split_turn = assemble(&split)
            .unwrap_or_else(|error| panic!("{protocol:?} split {round} did not assemble: {error}"));
        assert_eq!(
            turn_fingerprint(&unsplit_turn),
            turn_fingerprint(&split_turn),
            "{protocol:?} assembled split {round} diverged"
        );
    }
    let bytewise: Vec<Vec<u8>> = stream.as_bytes().iter().map(|byte| vec![*byte]).collect();
    let split = decode_chunks(protocol, &bytewise).expect("bytewise valid stream");
    assert_eq!(event_fingerprint(&unsplit), event_fingerprint(&split));
    let crlf = stream.replace('\n', "\r\n");
    if crlf != stream {
        let crlf_events = no_panic("crlf decode", || decode_bytes(protocol, crlf.as_bytes()))
            .unwrap_or_else(|error| panic!("{protocol:?} CRLF stream failed: {error}"));
        let crlf_turn = assemble(&crlf_events)
            .unwrap_or_else(|error| panic!("{protocol:?} CRLF stream did not assemble: {error}"));
        assert_eq!(
            turn_fingerprint(&unsplit_turn),
            turn_fingerprint(&crlf_turn)
        );
    }
}

#[test]
fn provider_stream_chunk_splits_match_unsplit_for_each_protocol() {
    let mut rng = Rng::new(0xC0FFEE);
    let rounds = case_count(8);
    for (protocol, stream) in valid_streams() {
        assert_split_matches(protocol, stream, &mut rng, rounds);
    }
}

#[test]
fn provider_stream_garbage_errors_and_never_panics() {
    let mut rng = Rng::new(0xBADC0DE);
    let rounds = case_count(48);
    let protocols = [
        ProviderProtocol::ChatCompletions,
        ProviderProtocol::OpenAiResponses,
        ProviderProtocol::AnthropicMessages,
        ProviderProtocol::GoogleGenerateContent,
    ];
    for protocol in protocols {
        for round in 0..rounds {
            let garbage = if rng.bool() {
                rng.bytes(96)
            } else {
                format!("data: {}\n\n", rng.text(48)).into_bytes()
            };
            let decoded = no_panic("garbage decode", || decode_bytes(protocol, &garbage));
            match decoded {
                Err(_) => {}
                Ok(events) => {
                    let assembled = no_panic("garbage assemble", || assemble(&events));
                    assert!(
                        assembled.is_err(),
                        "{protocol:?} garbage round {round} assembled a turn from {garbage:?}"
                    );
                }
            }
        }
        for payload in [
            b"data: {nope}\n\n".as_slice(),
            b"data: \xff\n\n".as_slice(),
            b"not-sse".as_slice(),
            b"".as_slice(),
            b"data: {\"choices\":true}\n\n".as_slice(),
            b"data: {\"type\":\"response.completed\"}\n\n".as_slice(),
            b"event: message_start\ndata: []\n\n".as_slice(),
            b"data: {\"candidates\":{}}\n\n".as_slice(),
        ] {
            let decoded = no_panic("fixed garbage", || decode_bytes(protocol, payload));
            if let Ok(events) = decoded {
                assert!(assemble(&events).is_err());
            }
        }
    }
}

#[test]
fn tool_argument_json_repair_never_panics_and_valid_json_stays_stable() {
    let schema = json!({
        "type": "object",
        "properties": { "path": { "type": "string" } },
        "required": ["path"]
    });
    let tools = [RepairTool {
        name: "read_file",
        schema: &schema,
    }];
    let mut rng = Rng::new(0xA11CE);
    let rounds = case_count(64);
    for raw in [
        r#"{"path":"src/main.rs"}"#,
        r#"{"path":"src/main.rs",}"#,
        r#"{"path":"src/main.rs""#,
        r#"{"path":"src/main.rs"} trailing commentary"#,
        r#"{"path":"src/main.rs"}{"path":"src/main.rs"}"#,
        "not-json",
        "",
        "{",
        "[",
        "{\"path\":\"\u{201c}notes\u{201d}\"}",
        "{\"path\":\"src/🙂.rs\",}",
    ] {
        let normalized = no_panic("normalize", || normalized_tool_arguments(raw));
        let repaired = no_panic("repair", || {
            try_repair_tool_arguments("read_file", raw, &tools)
        });
        if let Ok(text) = &normalized {
            assert!(serde_json::from_str::<Value>(text).is_ok());
        }
        if let Some(text) = repaired {
            assert!(serde_json::from_str::<Value>(&text).unwrap().is_object());
        }
    }
    for round in 0..rounds {
        let raw = rng.text(80);
        let _ = no_panic("normalize random", || normalized_tool_arguments(&raw));
        let _ = no_panic("repair random", || {
            try_repair_tool_arguments("read_file", &raw, &tools)
        });
        let valid = json!({ "path": format!("src/{round}.rs") }).to_string();
        let normalized = normalized_tool_arguments(&valid).expect("valid object");
        assert_eq!(
            serde_json::from_str::<Value>(&normalized).unwrap(),
            serde_json::from_str::<Value>(&valid).unwrap()
        );
        assert!(try_repair_tool_arguments("read_file", &valid, &tools).is_none());
    }
}

#[test]
fn edit_and_patch_round_trip_and_never_panic_on_arbitrary_input() {
    let mut rng = Rng::new(0xED17);
    let rounds = case_count(32);
    for round in 0..rounds {
        let original_count = 1 + rng.usize(6);
        let updated_count = 1 + rng.usize(6);
        let original = unique_lines(&mut rng, original_count);
        let updated = unique_lines(&mut rng, updated_count);
        if original == updated {
            continue;
        }
        let patch = make_whole_file_patch(&original, &updated);
        let result = no_panic("apply patch", || apply_unified_patch(&original, &patch))
            .unwrap_or_else(|error| panic!("patch apply round {round} failed: {error}"));
        assert_eq!(result, updated, "patch apply round {round}");
        let inverted = invert_unified_patch(&patch);
        let restored = no_panic("invert patch", || apply_unified_patch(&result, &inverted))
            .unwrap_or_else(|error| panic!("invert round {round} failed: {error}"));
        assert_eq!(restored, original, "patch invert round {round}");

        let old = format!("tok-{round}-old");
        let new = format!("tok-{round}-new");
        let content = format!("keep {old} keep\n");
        let edited = no_panic("precise edit", || {
            precise_edit::apply(&content, &old, &new, false)
        })
        .expect("unique exact edit");
        let inverted = no_panic("precise invert", || {
            precise_edit::apply(&edited.content, &new, &old, false)
        })
        .expect("invert exact edit");
        assert_eq!(inverted.content, content);

        let quoted = format!("say \u{201c}{old}\u{201d} now\n");
        let ascii_old = format!("say \"{old}\" now");
        let ascii_new = format!("say \"{new}\" now");
        let edited = no_panic("unicode edit", || {
            precise_edit::apply(&quoted, &ascii_old, &ascii_new, false)
        })
        .unwrap_or_else(|error| panic!("unicode edit round {round} failed: {error}"));
        let inverted = no_panic("unicode invert", || {
            precise_edit::apply(&edited.content, &ascii_new, &ascii_old, false)
        })
        .unwrap_or_else(|error| panic!("unicode invert round {round} failed: {error}"));
        assert_eq!(inverted.content, format!("say \"{old}\" now\n"));

        let lines: Vec<&str> = original.lines().collect();
        if lines.len() >= 2 {
            let start = line_anchor(lines[0]);
            let end = line_anchor(lines[0]);
            let replacement = format!("hash-{round}");
            let output = no_panic("hashline", || {
                apply_hashline_edit(&original, &start, &end, &replacement)
            })
            .unwrap_or_else(|error| panic!("hashline round {round} failed: {error}"));
            let new_anchor = line_anchor(&replacement);
            let restored = no_panic("hashline invert", || {
                apply_hashline_edit(&output.content, &new_anchor, &new_anchor, lines[0])
            })
            .unwrap_or_else(|error| panic!("hashline invert round {round} failed: {error}"));
            assert_eq!(restored.content, original);
        }
    }

    for round in 0..rounds {
        let original = rng.text(64);
        let patch = rng.text(80);
        let _ = no_panic("arbitrary patch", || apply_unified_patch(&original, &patch));
        let _ = no_panic("arbitrary edit", || {
            precise_edit::apply(&original, &rng.text(12), &rng.text(12), rng.bool())
        });
        let _ = no_panic("arbitrary hashline", || {
            apply_hashline_edit(&original, &rng.text(8), &rng.text(8), &rng.text(16))
        });
        let _ = round;
    }
}

#[test]
fn config_toml_parse_never_panics() {
    let mut rng = Rng::new(0x70A1);
    let rounds = case_count(48);
    for sample in [
        "",
        "[[[",
        "providers = 1",
        "foo = \"unterminated",
        "[defaults]\nmodel = 1",
        "a = { b = [1, 2 }",
        "defaults = { model = \"x\" }\nproviders.demo.api_key = \"k\"",
        "ui = { color_depth = \"not-a-depth\" }",
    ] {
        let _ = no_panic("config sample", || toml::from_str::<CaConfig>(sample));
        let _ = no_panic("toml_edit sample", || {
            sample.parse::<toml_edit::DocumentMut>()
        });
    }
    for _ in 0..rounds {
        let raw = rng.text(96);
        let _ = no_panic("config random", || toml::from_str::<CaConfig>(&raw));
        let bytes = rng.bytes(64);
        if let Ok(raw) = std::str::from_utf8(&bytes) {
            let _ = no_panic("config utf8", || toml::from_str::<CaConfig>(raw));
        }
    }
    let encoded = toml::to_string(&CaConfig::default()).expect("default config serializes");
    let parsed: CaConfig = toml::from_str(&encoded).expect("default config parses");
    let again = toml::to_string(&parsed).expect("parsed config serializes");
    let reparsed: CaConfig = toml::from_str(&again).expect("round trip parses");
    assert_eq!(parsed.defaults.model, reparsed.defaults.model);
}

#[test]
fn git_status_summary_accepts_utf8_paths_without_panicking() {
    let leading = no_panic("utf8 git status", || {
        summarize(&observation(
            "git status --short",
            "“quoted.txt\n M src/main.rs\n",
        ))
    });
    assert!(leading.is_none());
    let parsed = no_panic("utf8 path git status", || {
        summarize(&observation(
            "git status --short",
            " M “quoted.txt\n?? notes.txt\n",
        ))
    })
    .expect("short status with a UTF-8 path still summarizes");
    assert!(parsed.collapsed.contains("Git status"));
    assert!(parsed.collapsed.contains("quoted.txt"));
}

#[test]
fn tui_diagnostic_and_link_parsing_never_panics() {
    let workspace = WorkspaceContext::from_primary(std::env::temp_dir(), std::env::temp_dir());
    let mut rng = Rng::new(0x11A5);
    let rounds = case_count(48);
    let document = render_markdown_document_with_palette(
        "See [docs](https://example.test/a) and [rel](file:notes.txt).",
        80,
        false,
        crate::markdown::MarkdownPalette::default(),
        None,
    );
    assert!(document
        .links
        .iter()
        .any(|link| link.destination.contains("example.test")));
    let commands = [
        "git status --short",
        "git diff",
        "cargo test",
        "cargo clippy",
        "pytest",
        "npx jest",
        "npx vitest",
        "npx tsc",
        "go test",
        "gh pr checks",
        "gh run view",
    ];
    for sample in [
        r"\(a+b\) and \[x\]",
        r"\\(not math\\)",
        "€uro `code` [x](https://example.test)",
        "src/lib.rs:12:3 error: boom",
        "error[E0308]: mismatched types",
        "“quoted path”",
    ] {
        let _ = no_panic("markdown sample", || {
            render_markdown_document_with_palette(
                sample,
                40,
                false,
                crate::markdown::MarkdownPalette::default(),
                None,
            )
        });
        for command in commands {
            let _ = no_panic("summary sample", || {
                summarize(&observation(command, sample))
            });
        }
    }
    for _ in 0..rounds {
        let text = rng.text(80);
        let rendered = no_panic("markdown", || {
            render_markdown_document_with_palette(
                &text,
                40 + rng.usize(40) as u16,
                rng.bool(),
                crate::markdown::MarkdownPalette::default(),
                None,
            )
        });
        for link in rendered.links {
            let _ = no_panic("safe link", || {
                safe_link_destination(&link.destination, &workspace)
            });
        }
        let dest = rng.text(40);
        let _ = no_panic("raw dest", || safe_link_destination(&dest, &workspace));
        let diagnostic = rng.text(80);
        for command in commands {
            let _ = no_panic("command summary", || {
                summarize(&observation(command, &diagnostic))
            });
        }
        let source = rng.text(40);
        let line = 1 + rng.usize(4);
        let column = 1 + rng.usize(6);
        let _ = no_panic("utf16", || utf16_position(&source, line, column));
    }
    assert!(safe_link_destination("javascript:alert(1)", &workspace).is_none());
    assert!(safe_link_destination("https://example.test/path", &workspace).is_some());
}
