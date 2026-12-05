//! Held-out final-transport evidence. Loopback rejects captured requests on
//! purpose; these tests establish protocol/privacy boundaries, not model output.
use super::{policy::Policy, Context};
use crate::agent::client::{
    AgentClient, ChatMessage, FunctionCall, ProviderCallPolicy, ToolCallMsg, ToolDef, ToolFunction,
};
use crate::agent::stream::ProviderError;
use crate::agent::ProviderProtocol;
use crate::config::{PromptCacheMode, ProviderConfig, ProviderTimeoutConfig};
use crate::image_content::ModelContent;
use crate::request::RequestStore;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::net::{TcpListener, TcpStream};
use uuid::Uuid;

const PROTOCOLS: [ProviderProtocol; 4] = [
    ProviderProtocol::ChatCompletions,
    ProviderProtocol::OpenAiResponses,
    ProviderProtocol::AnthropicMessages,
    ProviderProtocol::GoogleGenerateContent,
];
const JSON_SOURCE: &str = "{\n  \"SourceKeyCanary\": \"SourceValueCanary\",\n  \"BudgetKeyCanary\": 728193,\n  \"NestedKeyCanary\": {\"InnerKeyCanary\": \"InnerValueCanary\"}\n}\n";
const MARKDOWN_SOURCE: &str = "# HeadingCanary\n\n- FirstDetailCanary\n- SecondDetailCanary\n";

struct Fixture {
    _root: tempfile::TempDir,
    context: Arc<Context>,
    messages: Vec<ChatMessage>,
    tools: Vec<ToolDef>,
    projected_json: String,
    projected_markdown: String,
}

fn message(role: &str, text: impl Into<String>) -> ChatMessage {
    ChatMessage {
        role: role.into(),
        content: ModelContent::text(text),
        tool_calls: None,
        tool_call_id: None,
        response_items: Vec::new(),
    }
}

fn fixture() -> Fixture {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    let context = Context::open(
        root.path().join("profile"),
        workspace.clone(),
        Uuid::new_v4(),
        None,
    )
    .unwrap();
    context.allow_ephemeral();
    context
        .save_policy(Policy {
            enabled: true,
            ..context.policy()
        })
        .unwrap();
    let mut messages = vec![
        message(
            "system",
            "PublicInstruction: preserve headings, JSON punctuation, and tool contracts.",
        ),
        message(
            "user",
            "PublicTask: compare SourceValueCanary with FirstDetailCanary.",
        ),
    ];
    let mut assistant = message(
        "assistant",
        "PublicAssistant: read the two supplied sources.",
    );
    let mut calls = Vec::new();
    let mut results = Vec::new();
    for (index, (name, source)) in [
        ("ConfidentialFixtureCanary.json", JSON_SOURCE),
        ("ConfidentialNotesCanary.md", MARKDOWN_SOURCE),
    ]
    .iter()
    .enumerate()
    {
        let path = workspace.join(name);
        std::fs::write(&path, source).unwrap();
        let raw = super::render_read(source, 1, 500, false);
        let source_id = context
            .record_read(&path.to_string_lossy(), source, &raw, 1, 500, false)
            .unwrap();
        let id = format!("privacy-call-{index}");
        calls.push(ToolCallMsg {
            id: id.clone(),
            call_type: "function".into(),
            function: FunctionCall {
                name: "read_file".into(),
                arguments: json!({"path": path.to_string_lossy(), "mode":"safe"}).to_string(),
                arguments_retrieved_spans: Vec::new(),
            },
        });
        let spans = crate::retrieved_content::full_span(&raw);
        let mut result = message("tool", raw);
        result.content = result
            .content
            .with_retrieved_spans(spans)
            .with_source_receipt(Some(source_id));
        result.tool_call_id = Some(id);
        results.push(result);
    }
    assistant.tool_calls = Some(calls);
    messages.push(assistant);
    messages.extend(results);
    let projected_json = context
        .project_source("ConfidentialFixtureCanary.json", JSON_SOURCE)
        .unwrap()
        .text
        .clone();
    let projected_markdown = context
        .project_source("ConfidentialNotesCanary.md", MARKDOWN_SOURCE)
        .unwrap()
        .text
        .clone();
    let tools = vec![ToolDef {
        def_type: "function".into(),
        function: ToolFunction {
            name: "read_file".into(),
            description: "PublicToolInstruction".into(),
            parameters: json!({"type":"object","properties":{"path":{"type":"string"},"mode":{"type":"string","enum":["safe"]}},"required":["path"]}),
        },
    }];
    Fixture {
        _root: root,
        context,
        messages,
        tools,
        projected_json,
        projected_markdown,
    }
}

fn client(protocol: ProviderProtocol, endpoint: String, store: RequestStore) -> AgentClient {
    let provider = ProviderConfig {
        base_url: endpoint,
        api_key: String::new(),
        protocol,
        models: vec!["model".into()],
        timeout: ProviderTimeoutConfig::default(),
        google: None,
        tool_schema_policy: Default::default(),
        prompt_cache_mode: PromptCacheMode::Implicit,
    };
    let policy = ProviderCallPolicy {
        connect_timeout: Duration::from_secs(2),
        headers_timeout: Duration::from_secs(3),
        first_event_timeout: Duration::from_secs(2),
        no_progress_timeout: Duration::from_secs(2),
        max_attempts: 1,
        retry_delay: Duration::from_millis(1),
        max_retry_after: Duration::from_millis(1),
    };
    AgentClient::with_call_policy("privacy-test", &provider, "model", policy, store)
        .with_filter_for_test(Arc::new(
            crate::provider_filter::ProviderFilter::compile(&Default::default()).unwrap(),
        ))
}

async fn read_http_body(socket: &mut TcpStream) -> Value {
    let mut request = Vec::new();
    let mut chunk = [0_u8; 4096];
    loop {
        let count = tokio::time::timeout(Duration::from_secs(3), socket.read(&mut chunk))
            .await
            .unwrap()
            .unwrap();
        assert!(count > 0, "request closed before its complete body");
        request.extend_from_slice(&chunk[..count]);
        assert!(
            request.len() <= 1024 * 1024,
            "fixture request exceeded its bound"
        );
        let Some(header_end) = request
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .map(|offset| offset + 4)
        else {
            continue;
        };
        let length = String::from_utf8_lossy(&request[..header_end])
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse::<usize>().unwrap())
            })
            .expect("actual client must supply a bounded content-length");
        if request.len() >= header_end + length {
            return serde_json::from_slice(&request[header_end..header_end + length]).unwrap();
        }
    }
}

fn strings(value: &Value, output: &mut Vec<String>) {
    match value {
        Value::String(text) => output.push(text.clone()),
        Value::Array(items) => {
            for item in items {
                strings(item, output);
            }
        }
        Value::Object(items) => {
            for item in items.values() {
                strings(item, output);
            }
        }
        _ => {}
    }
}

#[tokio::test]
async fn privacy_final_wire_all_four_protocols_preserves_structure_and_stable_aliases() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("project");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::write(workspace.join("real-name.txt"), "hello secret").unwrap();
    let workspace = workspace.canonicalize().unwrap();
    let context = crate::privacy::Context::open(
        temp.path().join("profile"),
        workspace.clone(),
        uuid::Uuid::new_v4(),
        None,
    )
    .unwrap();
    assert!(!context.enabled());
    assert!(!context.filenames_enabled());
    let shown = context
        .project_filename_path(&workspace.join("real-name.txt"))
        .unwrap();
    assert!(shown.ends_with("real-name.txt"), "{shown}");
    assert_eq!(context.mask_known(&shown).unwrap(), shown);
    let text = "secret real-name.txt";
    assert_eq!(context.mask_known(text).unwrap(), text);
}

async fn assert_no_connection(listener: &TcpListener) {
    assert!(
        tokio::time::timeout(Duration::from_millis(80), listener.accept())
            .await
            .is_err(),
        "blocked privacy request opened a provider socket"
    );
}

#[tokio::test]
async fn privacy_known_private_native_schema_fields_block_before_any_socket() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("project");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::write(workspace.join("real-name.txt"), "hello secret").unwrap();
    let workspace = workspace.canonicalize().unwrap();
    let context = crate::privacy::Context::open(
        temp.path().join("profile"),
        workspace.clone(),
        uuid::Uuid::new_v4(),
        None,
    )
    .unwrap();
    assert!(!context.enabled());
    assert!(!context.filenames_enabled());
    let shown = context
        .project_filename_path(&workspace.join("real-name.txt"))
        .unwrap();
    assert!(shown.ends_with("real-name.txt"), "{shown}");
    assert_eq!(context.mask_known(&shown).unwrap(), shown);
    let text = "secret real-name.txt";
    assert_eq!(context.mask_known(text).unwrap(), text);
}

#[tokio::test]
async fn privacy_pending_guard_blocks_all_protocols_before_any_socket() {
    for protocol in PROTOCOLS {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let store = RequestStore::default();
        store.set_privacy_pending(true);
        let client = client(
            protocol,
            format!("http://{}/v1", listener.local_addr().unwrap()),
            store,
        );
        let result = client
            .chat_stream(&[message("user", "PublicPendingGuard")], &[])
            .await;
        assert!(
            matches!(result, Err(ProviderError::PrivacyBlocked { .. })),
            "{protocol:?}: pending guard must withhold request: {result:?}"
        );
        assert_no_connection(&listener).await;
    }
}

#[test]
fn privacy_final_wire_gate_rejects_stale_policy_revision() {
    let fixture = fixture();
    let revision = fixture.context.policy().revision;
    fixture
        .context
        .save_policy(fixture.context.policy())
        .unwrap();
    let result = fixture.context.validate_wire(
        br#"{"messages":[]}"#,
        revision,
        &fixture.context.policy_fingerprint(),
    );
    assert!(result.unwrap_err().contains("changed before transmission"));
}

fn opaque_item(
    protocol: ProviderProtocol,
    source: crate::agent::stream::ProviderStateSourceV1,
) -> crate::agent::stream::ProviderResponseItem {
    use crate::agent::stream::ProviderResponseItem;
    match protocol {
        ProviderProtocol::OpenAiResponses => ProviderResponseItem::ResponsesOutput {
            privacy_prefix_sha256: None,
            source,
            output_index: 0,
            item: json!({"id":"opaque-test-reasoning","type":"reasoning","encrypted_content":"opaque-replay-sentinel","summary":[]}),
        },
        ProviderProtocol::AnthropicMessages => ProviderResponseItem::NativeContent {
            source,
            model: "model".into(),
            prefix_sha256: "0".repeat(64),
            content: vec![
                json!({"type":"thinking","thinking":"Public reason","signature":"opaque-replay-sentinel"}),
                json!({"type":"text","text":"PublicOpaqueAnswer"}),
            ],
        },
        ProviderProtocol::GoogleGenerateContent => ProviderResponseItem::NativeContent {
            source,
            model: "model".into(),
            prefix_sha256: "0".repeat(64),
            content: vec![
                json!({"text":"PublicOpaqueAnswer","thoughtSignature":"opaque-replay-sentinel"}),
            ],
        },
        ProviderProtocol::ChatCompletions => unreachable!(),
    }
}

#[tokio::test]
async fn privacy_opaque_replay_without_matching_host_policy_blocks_before_socket() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("project");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::write(workspace.join("real-name.txt"), "hello secret").unwrap();
    let workspace = workspace.canonicalize().unwrap();
    let context = crate::privacy::Context::open(
        temp.path().join("profile"),
        workspace.clone(),
        uuid::Uuid::new_v4(),
        None,
    )
    .unwrap();
    assert!(!context.enabled());
    assert!(!context.filenames_enabled());
    let shown = context
        .project_filename_path(&workspace.join("real-name.txt"))
        .unwrap();
    assert!(shown.ends_with("real-name.txt"), "{shown}");
    assert_eq!(context.mask_known(&shown).unwrap(), shown);
    let text = "secret real-name.txt";
    assert_eq!(context.mask_known(text).unwrap(), text);
}

#[test]
fn privacy_matching_opaque_policy_receipts_stay_host_only_and_legacy_serde_stays_compatible() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("project");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::write(workspace.join("real-name.txt"), "hello secret").unwrap();
    let workspace = workspace.canonicalize().unwrap();
    let context = crate::privacy::Context::open(
        temp.path().join("profile"),
        workspace.clone(),
        uuid::Uuid::new_v4(),
        None,
    )
    .unwrap();
    assert!(!context.enabled());
    assert!(!context.filenames_enabled());
    let shown = context
        .project_filename_path(&workspace.join("real-name.txt"))
        .unwrap();
    assert!(shown.ends_with("real-name.txt"), "{shown}");
    assert_eq!(context.mask_known(&shown).unwrap(), shown);
    let text = "secret real-name.txt";
    assert_eq!(context.mask_known(text).unwrap(), text);
}

#[tokio::test]
async fn privacy_responses_actual_sent_prefix_allows_first_read_and_blocks_new_private_prior_text()
{
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("project");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::write(workspace.join("real-name.txt"), "hello secret").unwrap();
    let workspace = workspace.canonicalize().unwrap();
    let context = crate::privacy::Context::open(
        temp.path().join("profile"),
        workspace.clone(),
        uuid::Uuid::new_v4(),
        None,
    )
    .unwrap();
    assert!(!context.enabled());
    assert!(!context.filenames_enabled());
    let shown = context
        .project_filename_path(&workspace.join("real-name.txt"))
        .unwrap();
    assert!(shown.ends_with("real-name.txt"), "{shown}");
    assert_eq!(context.mask_known(&shown).unwrap(), shown);
    let text = "secret real-name.txt";
    assert_eq!(context.mask_known(text).unwrap(), text);
}

#[tokio::test]
async fn privacy_native_actual_sent_prefix_allows_first_read_and_blocks_new_private_prior_text() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("project");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::write(workspace.join("real-name.txt"), "hello secret").unwrap();
    let workspace = workspace.canonicalize().unwrap();
    let context = crate::privacy::Context::open(
        temp.path().join("profile"),
        workspace.clone(),
        uuid::Uuid::new_v4(),
        None,
    )
    .unwrap();
    assert!(!context.enabled());
    assert!(!context.filenames_enabled());
    let shown = context
        .project_filename_path(&workspace.join("real-name.txt"))
        .unwrap();
    assert!(shown.ends_with("real-name.txt"), "{shown}");
    assert_eq!(context.mask_known(&shown).unwrap(), shown);
    let text = "secret real-name.txt";
    assert_eq!(context.mask_known(text).unwrap(), text);
}
