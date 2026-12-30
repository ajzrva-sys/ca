//! Frozen-suite adapter for the offline eval matrix. Cases come from the host
//! catalog, the committed frozen suite, or a benchmark manifest that names a family.
//! Failed-session regression fixtures capture recorded replies and rebuilt
//! outbound requests, then replay them offline.
use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use codex_team::self_improvement::HarnessCase;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};

pub const FAILED_SESSION_REGRESSION_SCHEMA: &str = "ca.failed-session-regression.v1";
const REDACTED: &str = "[REDACTED]";
const MAX_DIFF_CHARS: usize = 160;
const VOLATILE_KEYS: &[&str] = &[
    "timestamp",
    "created_at",
    "updated_at",
    "recorded_at",
    "request_id",
    "x-request-id",
    "x_request_id",
    "prompt_cache_key",
];

const MANIFEST_SCHEMA: &str = "ca.benchmark-manifest.v1";
const DEFAULT_FAMILY: &str = "unicode_parser_boundary";
const MANIFEST_PATHS: &[&str] = &[
    crate::harness_cases::FROZEN_BENCHMARK_MANIFEST,
    "tests/fixtures/reasoning_pilot/benchmark_manifest.json",
    "benchmarks/manifest.json",
    "tests/benchmarks/manifest.json",
];

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct BenchmarkManifest {
    schema: String,
    family: String,
}

#[allow(dead_code)]
pub fn frozen_eval_cases(repository: &Path) -> Result<Vec<HarnessCase>> {
    load_frozen_eval_cases(repository, discover_manifest(repository).as_deref())
}

pub(crate) fn load_frozen_eval_cases(
    repository: &Path,
    manifest: Option<&Path>,
) -> Result<Vec<HarnessCase>> {
    match manifest {
        Some(path) => cases_from_manifest(repository, path),
        None => catalog_cases(repository, DEFAULT_FAMILY),
    }
}

fn discover_manifest(repository: &Path) -> Option<PathBuf> {
    MANIFEST_PATHS
        .iter()
        .map(|relative| repository.join(relative))
        .find(|path| path.is_file())
}

fn cases_from_manifest(repository: &Path, path: &Path) -> Result<Vec<HarnessCase>> {
    let bytes = std::fs::read(path).context("read benchmark manifest")?;
    let value: serde_json::Value =
        serde_json::from_slice(&bytes).context("benchmark manifest JSON")?;
    let schema = value
        .get("schema")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    if schema == crate::harness_cases::FROZEN_BENCHMARK_SCHEMA {
        return cases_from_frozen_suite(repository, path);
    }
    if schema == MANIFEST_SCHEMA {
        let family = family_from_manifest(&bytes)?;
        return catalog_cases(repository, &family);
    }
    bail!("unsupported benchmark manifest schema");
}

fn cases_from_frozen_suite(repository: &Path, path: &Path) -> Result<Vec<HarnessCase>> {
    let manifest = crate::harness_cases::load_frozen_benchmark_manifest(path)?;
    crate::harness_cases::validate_frozen_benchmark_manifest(&manifest, repository)?;
    let family = frozen_suite_family(&manifest)?;
    let mut cases = catalog_cases(repository, &family)?;
    apply_frozen_suite_flags(&mut cases, &manifest)?;
    Ok(cases)
}

fn frozen_suite_family(manifest: &crate::harness_cases::FrozenBenchmarkManifest) -> Result<String> {
    let family = manifest
        .slots
        .target
        .verifier_id
        .clone()
        .unwrap_or_else(|| DEFAULT_FAMILY.to_string());
    if !crate::harness_cases::verifier::FIXTURE_IDS.contains(&family.as_str()) {
        bail!("benchmark manifest family is not a frozen fixture");
    }
    Ok(family)
}

fn apply_frozen_suite_flags(
    cases: &mut [HarnessCase],
    manifest: &crate::harness_cases::FrozenBenchmarkManifest,
) -> Result<()> {
    for case in cases.iter_mut() {
        if let Some(row) = manifest.cases.iter().find(|row| row.id == case.id) {
            case.held_out = row.held_out;
            case.predicted_fix = row.predicted_fix;
            continue;
        }
        if case.id == manifest.slots.target.id {
            case.held_out = manifest.slots.target.held_out;
            case.predicted_fix = manifest.slots.target.predicted_fix;
            continue;
        }
        if let Some(slot) = manifest
            .slots
            .held_out
            .iter()
            .find(|slot| slot.id == case.id)
        {
            case.held_out = slot.held_out;
            case.predicted_fix = slot.predicted_fix;
            continue;
        }
        bail!(
            "frozen suite case {} is not in the committed manifest",
            case.id
        );
    }
    Ok(())
}

fn catalog_cases(repository: &Path, family: &str) -> Result<Vec<HarnessCase>> {
    if !crate::harness_cases::verifier::FIXTURE_IDS.contains(&family) {
        bail!("benchmark manifest family is not a frozen fixture");
    }
    Ok(crate::harness_catalog::automatic_cases(repository, family)?
        .into_iter()
        .map(|case| case.case)
        .collect())
}

fn family_from_manifest(bytes: &[u8]) -> Result<String> {
    let manifest: BenchmarkManifest =
        serde_json::from_slice(bytes).context("benchmark manifest JSON")?;
    if manifest.schema != MANIFEST_SCHEMA {
        bail!("unsupported benchmark manifest schema");
    }
    if manifest.family.is_empty() {
        bail!("benchmark manifest family is empty");
    }
    Ok(manifest.family)
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct FailedSessionRegressionFixture {
    pub schema: String,
    pub session_id: String,
    pub provider: String,
    pub model: String,
    pub failed: bool,
    #[serde(default)]
    pub tools: Vec<Value>,
    pub events: Vec<RegressionEvent>,
    pub steps: Vec<RegressionStep>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum RegressionEvent {
    User {
        content: String,
    },
    Assistant {
        content: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        thinking: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        tool_calls: Vec<RecordedToolCall>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        response_items: Vec<crate::agent::stream::ProviderResponseItem>,
    },
    ToolResults {
        results: Vec<RecordedToolResult>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RecordedToolCall {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RecordedToolResult {
    pub id: String,
    pub name: String,
    pub arguments: String,
    pub output: String,
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RegressionStep {
    pub turn: usize,
    pub step: usize,
    pub request: Value,
    pub reply: RecordedReply,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RecordedReply {
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<RecordedToolCall>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestDivergence {
    pub turn: usize,
    pub step: usize,
    pub field: String,
    pub expected: String,
    pub actual: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegressionReplayReport {
    pub passed: bool,
    pub steps_checked: usize,
    pub divergence: Option<RequestDivergence>,
}

impl RegressionReplayReport {
    pub fn failure_message(&self) -> Option<String> {
        self.divergence.as_ref().map(|divergence| {
            format!(
                "offline regression failed at turn {} step {} field {}: expected {} actual {}",
                divergence.turn,
                divergence.step,
                divergence.field,
                divergence.expected,
                divergence.actual
            )
        })
    }
}

#[derive(Debug, Parser)]
#[command(
    name = "ca eval-matrix",
    about = "Export or replay offline failed-session regression fixtures"
)]
pub struct EvalMatrixCliArgs {
    #[command(subcommand)]
    command: EvalMatrixCommand,
}

#[derive(Debug, Subcommand)]
enum EvalMatrixCommand {
    Export {
        #[arg(long, value_name = "PATH")]
        session_file: PathBuf,
        #[arg(long, value_name = "PATH")]
        out: PathBuf,
    },
    Replay {
        #[arg(long, value_name = "PATH")]
        fixture: PathBuf,
    },
}

pub fn parse_eval_matrix_cli<I, T>(args: I) -> std::result::Result<EvalMatrixCliArgs, clap::Error>
where
    I: IntoIterator<Item = T>,
    T: Into<std::ffi::OsString> + Clone,
{
    EvalMatrixCliArgs::try_parse_from(args)
}

pub fn run_eval_matrix_cli(cli: EvalMatrixCliArgs) -> i32 {
    match run_eval_matrix_cli_inner(cli) {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("ca eval-matrix: {error}");
            1
        }
    }
}

fn run_eval_matrix_cli_inner(cli: EvalMatrixCliArgs) -> Result<()> {
    match cli.command {
        EvalMatrixCommand::Export { session_file, out } => {
            let fixture = capture_failed_session_fixture_file(&session_file)?;
            write_failed_session_fixture(&out, &fixture)?;
            println!("wrote {} steps to {}", fixture.steps.len(), out.display());
            Ok(())
        }
        EvalMatrixCommand::Replay { fixture } => {
            let loaded = load_failed_session_fixture(&fixture)?;
            let report = replay_failed_session_fixture(&loaded)?;
            if report.passed {
                println!("offline regression passed: {} steps", report.steps_checked);
                Ok(())
            } else {
                bail!(
                    "{}",
                    report
                        .failure_message()
                        .unwrap_or_else(|| "offline regression failed".into())
                )
            }
        }
    }
}

pub fn capture_failed_session_fixture(
    session: &crate::session::SessionV2,
) -> Result<FailedSessionRegressionFixture> {
    capture_failed_session_fixture_with_tools(session, &[])
}

pub fn capture_failed_session_fixture_with_tools(
    session: &crate::session::SessionV2,
    tools: &[crate::agent::client::ToolDef],
) -> Result<FailedSessionRegressionFixture> {
    if !session_failed(session) {
        bail!("session is not marked failed");
    }
    let projected = crate::context::messages_for_request(
        &session.messages,
        session.context_checkpoint.as_ref(),
    );
    let mut conversation = Vec::new();
    let mut events = Vec::new();
    let mut steps = Vec::new();
    let mut turn = 0usize;
    let mut step = 0usize;
    let mut saw_reply = false;
    for message in &projected {
        match message.role {
            crate::app::Role::User => {
                turn = turn.saturating_add(1);
                events.push(RegressionEvent::User {
                    content: redact_text(&message.content),
                });
                conversation.push(redacted_message(message));
            }
            crate::app::Role::Assistant => {
                let request = canonical_request(&construct_outbound_request(
                    session,
                    &conversation,
                    tools,
                    request_kind(&conversation),
                )?)?;
                let reply = recorded_reply(message);
                steps.push(RegressionStep {
                    turn: turn.max(1),
                    step,
                    request,
                    reply: reply.clone(),
                });
                step = step.saturating_add(1);
                saw_reply = true;
                events.push(RegressionEvent::Assistant {
                    content: reply.content.clone(),
                    thinking: reply.thinking.clone(),
                    tool_calls: reply.tool_calls.clone(),
                    response_items: message.response_items.clone(),
                });
                conversation.push(assistant_message_from_reply(message, &reply));
                let results = recorded_tool_results(message);
                if !results.is_empty() {
                    events.push(RegressionEvent::ToolResults {
                        results: results.clone(),
                    });
                    apply_tool_results(
                        conversation.last_mut().expect("assistant message"),
                        &results,
                    );
                }
            }
            crate::app::Role::Tool => {
                let results = recorded_tool_results(message);
                if !results.is_empty() {
                    events.push(RegressionEvent::ToolResults {
                        results: results.clone(),
                    });
                    conversation.push(redacted_message(message));
                }
            }
            crate::app::Role::System => {}
        }
    }
    if !saw_reply {
        bail!("failed session has no recorded model reply");
    }
    Ok(FailedSessionRegressionFixture {
        schema: FAILED_SESSION_REGRESSION_SCHEMA.into(),
        session_id: session.id.to_string(),
        provider: session.provider.clone(),
        model: session.model.clone(),
        failed: true,
        tools: tools
            .iter()
            .map(|tool| serde_json::to_value(tool).unwrap_or(Value::Null))
            .collect(),
        events,
        steps,
    })
}

pub fn capture_failed_session_fixture_file(path: &Path) -> Result<FailedSessionRegressionFixture> {
    let bytes =
        std::fs::read(path).with_context(|| format!("read session file {}", path.display()))?;
    let session = load_session_from_bytes(&bytes)?;
    capture_failed_session_fixture(&session)
}

pub fn write_failed_session_fixture(
    path: &Path,
    fixture: &FailedSessionRegressionFixture,
) -> Result<()> {
    let mut value = serde_json::to_value(fixture).context("serialize regression fixture")?;
    redact_and_strip_value(&mut value);
    let mut bytes = serde_json::to_vec_pretty(&value).context("encode regression fixture")?;
    bytes.push(b'\n');
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("create fixture directory {}", parent.display()))?;
        }
    }
    std::fs::write(path, bytes).with_context(|| format!("write fixture {}", path.display()))?;
    Ok(())
}

pub fn load_failed_session_fixture(path: &Path) -> Result<FailedSessionRegressionFixture> {
    let bytes = std::fs::read(path).with_context(|| format!("read fixture {}", path.display()))?;
    parse_failed_session_fixture(&bytes)
}

pub fn parse_failed_session_fixture(bytes: &[u8]) -> Result<FailedSessionRegressionFixture> {
    let fixture: FailedSessionRegressionFixture =
        serde_json::from_slice(bytes).context("regression fixture JSON")?;
    if fixture.schema != FAILED_SESSION_REGRESSION_SCHEMA {
        bail!("unsupported failed-session regression schema");
    }
    if fixture.steps.is_empty() {
        bail!("regression fixture has no recorded steps");
    }
    Ok(fixture)
}

pub fn replay_failed_session_fixture(
    fixture: &FailedSessionRegressionFixture,
) -> Result<RegressionReplayReport> {
    if fixture.schema != FAILED_SESSION_REGRESSION_SCHEMA {
        bail!("unsupported failed-session regression schema");
    }
    let mut conversation = Vec::new();
    let mut step_index = 0usize;
    let session_stub = replay_session_stub(fixture);
    for event in &fixture.events {
        match event {
            RegressionEvent::User { content } => {
                conversation.push(user_message(content));
            }
            RegressionEvent::Assistant {
                content,
                thinking,
                tool_calls,
                response_items,
            } => {
                let expected = fixture
                    .steps
                    .get(step_index)
                    .with_context(|| format!("missing recorded request for step {step_index}"))?;
                let actual = canonical_request(&construct_outbound_request(
                    &session_stub,
                    &conversation,
                    &tool_defs_from_fixture(&fixture.tools)?,
                    request_kind(&conversation),
                )?)?;
                let expected_request = canonical_request(&expected.request)?;
                if let Some((field, expected_value, actual_value)) =
                    first_divergence(&expected_request, &actual, "")
                {
                    return Ok(RegressionReplayReport {
                        passed: false,
                        steps_checked: step_index + 1,
                        divergence: Some(RequestDivergence {
                            turn: expected.turn,
                            step: expected.step,
                            field,
                            expected: expected_value,
                            actual: actual_value,
                        }),
                    });
                }
                conversation.push(assistant_from_event(
                    content,
                    thinking.clone(),
                    tool_calls,
                    response_items.clone(),
                ));
                step_index = step_index.saturating_add(1);
            }
            RegressionEvent::ToolResults { results } => {
                if let Some(assistant) = conversation
                    .iter_mut()
                    .rev()
                    .find(|message| message.role == crate::app::Role::Assistant)
                {
                    apply_tool_results(assistant, results);
                } else {
                    conversation.push(legacy_tool_message(results));
                }
            }
        }
    }
    if step_index != fixture.steps.len() {
        bail!(
            "replay consumed {step_index} replies but fixture recorded {}",
            fixture.steps.len()
        );
    }
    Ok(RegressionReplayReport {
        passed: true,
        steps_checked: step_index,
        divergence: None,
    })
}

pub fn canonical_request(value: &Value) -> Result<Value> {
    let mut canonical = value.clone();
    redact_and_strip_value(&mut canonical);
    Ok(sort_value(canonical))
}

fn session_failed(session: &crate::session::SessionV2) -> bool {
    session.transcript_annotations.iter().any(|annotation| {
        annotation.terminal_outcome == Some(crate::app::TranscriptTurnOutcome::Failed)
    }) || session.messages.iter().any(|message| {
        message.tool_calls.as_ref().is_some_and(|calls| {
            calls
                .iter()
                .any(|call| call.status == crate::app::ToolStatus::Error)
        })
    })
}

fn load_session_from_bytes(bytes: &[u8]) -> Result<crate::session::SessionV2> {
    let value: Value = serde_json::from_slice(bytes).context("session JSON")?;
    if value.get("messages").is_some() && value.get("id").is_some() {
        return serde_json::from_value(value).context("session document");
    }
    if let Some(session) = value.get("session") {
        return serde_json::from_value(session.clone()).context("session bundle document");
    }
    bail!("session file is not a SessionV4 document");
}

fn tool_defs_from_fixture(tools: &[Value]) -> Result<Vec<crate::agent::client::ToolDef>> {
    let mut parsed = Vec::with_capacity(tools.len());
    for tool in tools {
        let def_type = tool
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("function")
            .to_string();
        let function = tool
            .get("function")
            .context("fixture tool is missing function")?;
        parsed.push(crate::agent::client::ToolDef {
            def_type,
            function: crate::agent::client::ToolFunction {
                name: function
                    .get("name")
                    .and_then(Value::as_str)
                    .context("fixture tool is missing name")?
                    .to_string(),
                description: function
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                parameters: function
                    .get("parameters")
                    .cloned()
                    .unwrap_or(Value::Object(Map::new())),
            },
        });
    }
    Ok(parsed)
}

fn construct_outbound_request(
    session: &crate::session::SessionV2,
    conversation: &[crate::app::Message],
    tools: &[crate::agent::client::ToolDef],
    kind: crate::request::RequestKind,
) -> Result<Value> {
    let mut messages = Vec::new();
    for message in conversation {
        crate::agent::client::append_provider_messages(&mut messages, message)
            .map_err(|error| anyhow::anyhow!(error.to_string()))?;
    }
    let prepared = crate::request::PreparedModelRequest::new(
        kind,
        session.provider.clone(),
        session.model.clone(),
        messages,
        tools.to_vec(),
        crate::agent::client::ChatRequestOptions {
            reasoning_effort: session.reasoning_effort,
            ..crate::agent::client::ChatRequestOptions::default()
        },
    );
    Ok(serde_json::json!({
        "kind": request_kind_label(kind),
        "provider": prepared.provider,
        "model": prepared.model,
        "messages": prepared.messages,
        "tools": prepared.tools,
        "options": prepared.options,
        "stream": true,
    }))
}

fn request_kind(conversation: &[crate::app::Message]) -> crate::request::RequestKind {
    if conversation
        .last()
        .is_some_and(|message| message.role == crate::app::Role::User)
    {
        crate::request::RequestKind::MainTurn
    } else {
        crate::request::RequestKind::ToolContinuation
    }
}

fn request_kind_label(kind: crate::request::RequestKind) -> &'static str {
    match kind {
        crate::request::RequestKind::MainTurn => "main_turn",
        crate::request::RequestKind::ToolContinuation => "tool_continuation",
        _ => "other",
    }
}

fn recorded_reply(message: &crate::app::Message) -> RecordedReply {
    RecordedReply {
        content: redact_text(&message.content),
        thinking: message.thinking.as_ref().map(|text| redact_text(text)),
        tool_calls: message
            .tool_calls
            .as_ref()
            .map(|calls| {
                calls
                    .iter()
                    .map(|call| RecordedToolCall {
                        id: call.id.clone(),
                        name: call.name.clone(),
                        arguments: redact_text(&call.arguments),
                    })
                    .collect()
            })
            .unwrap_or_default(),
    }
}

fn recorded_tool_results(message: &crate::app::Message) -> Vec<RecordedToolResult> {
    message
        .tool_calls
        .as_ref()
        .map(|calls| {
            calls
                .iter()
                .filter_map(|call| {
                    call.output.as_ref().map(|output| RecordedToolResult {
                        id: call.id.clone(),
                        name: call.name.clone(),
                        arguments: redact_text(&call.arguments),
                        output: redact_text(output),
                        status: match call.status {
                            crate::app::ToolStatus::Done => "done".into(),
                            crate::app::ToolStatus::Error => "error".into(),
                            crate::app::ToolStatus::Pending => "pending".into(),
                            crate::app::ToolStatus::Running => "running".into(),
                        },
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

fn redacted_message(message: &crate::app::Message) -> crate::app::Message {
    let mut cloned = message.clone();
    cloned.content = redact_text(&cloned.content);
    if let Some(thinking) = cloned.thinking.as_mut() {
        *thinking = redact_text(thinking);
    }
    if let Some(calls) = cloned.tool_calls.as_mut() {
        for call in calls {
            call.arguments = redact_text(&call.arguments);
            if let Some(output) = call.output.as_mut() {
                *output = redact_text(output);
            }
        }
    }
    cloned
}

fn assistant_message_from_reply(
    source: &crate::app::Message,
    reply: &RecordedReply,
) -> crate::app::Message {
    crate::app::Message {
        retrieved_spans: source.retrieved_spans.clone(),
        role: crate::app::Role::Assistant,
        content: reply.content.clone(),
        tool_calls: if reply.tool_calls.is_empty() {
            None
        } else {
            Some(
                reply
                    .tool_calls
                    .iter()
                    .map(|call| crate::app::ToolCall {
                        observation: None,
                        output_source: None,
                        id: call.id.clone(),
                        name: call.name.clone(),
                        arguments: call.arguments.clone(),
                        arguments_retrieved_spans: Vec::new(),
                        status: crate::app::ToolStatus::Pending,
                        output: None,
                        started_at: None,
                    })
                    .collect(),
            )
        },
        thinking: reply.thinking.clone(),
        timestamp: source.timestamp,
        response_items: source.response_items.clone(),
    }
}

fn apply_tool_results(message: &mut crate::app::Message, results: &[RecordedToolResult]) {
    let Some(calls) = message.tool_calls.as_mut() else {
        return;
    };
    for result in results {
        if let Some(call) = calls.iter_mut().find(|call| call.id == result.id) {
            call.output = Some(result.output.clone());
            call.status = if result.status == "error" {
                crate::app::ToolStatus::Error
            } else {
                crate::app::ToolStatus::Done
            };
        }
    }
}

fn user_message(content: &str) -> crate::app::Message {
    crate::app::Message {
        retrieved_spans: Some(Vec::new()),
        role: crate::app::Role::User,
        content: content.to_string(),
        tool_calls: None,
        thinking: None,
        timestamp: chrono::DateTime::<chrono::Utc>::from_timestamp(0, 0)
            .unwrap_or_else(chrono::Utc::now),
        response_items: Vec::new(),
    }
}

fn assistant_from_event(
    content: &str,
    thinking: Option<String>,
    tool_calls: &[RecordedToolCall],
    response_items: Vec<crate::agent::stream::ProviderResponseItem>,
) -> crate::app::Message {
    crate::app::Message {
        retrieved_spans: Some(Vec::new()),
        role: crate::app::Role::Assistant,
        content: content.to_string(),
        tool_calls: if tool_calls.is_empty() {
            None
        } else {
            Some(
                tool_calls
                    .iter()
                    .map(|call| crate::app::ToolCall {
                        observation: None,
                        output_source: None,
                        id: call.id.clone(),
                        name: call.name.clone(),
                        arguments: call.arguments.clone(),
                        arguments_retrieved_spans: Vec::new(),
                        status: crate::app::ToolStatus::Pending,
                        output: None,
                        started_at: None,
                    })
                    .collect(),
            )
        },
        thinking,
        timestamp: chrono::DateTime::<chrono::Utc>::from_timestamp(0, 0)
            .unwrap_or_else(chrono::Utc::now),
        response_items,
    }
}

fn legacy_tool_message(results: &[RecordedToolResult]) -> crate::app::Message {
    crate::app::Message {
        retrieved_spans: Some(Vec::new()),
        role: crate::app::Role::Tool,
        content: String::new(),
        tool_calls: Some(
            results
                .iter()
                .map(|result| crate::app::ToolCall {
                    observation: None,
                    output_source: None,
                    id: result.id.clone(),
                    name: result.name.clone(),
                    arguments: result.arguments.clone(),
                    arguments_retrieved_spans: Vec::new(),
                    status: if result.status == "error" {
                        crate::app::ToolStatus::Error
                    } else {
                        crate::app::ToolStatus::Done
                    },
                    output: Some(result.output.clone()),
                    started_at: None,
                })
                .collect(),
        ),
        thinking: None,
        timestamp: chrono::DateTime::<chrono::Utc>::from_timestamp(0, 0)
            .unwrap_or_else(chrono::Utc::now),
        response_items: Vec::new(),
    }
}

fn replay_session_stub(fixture: &FailedSessionRegressionFixture) -> crate::session::SessionV2 {
    let mut session = crate::session::SessionV4::new(
        "regression-replay",
        ".",
        fixture.provider.clone(),
        fixture.model.clone(),
        Vec::new(),
    );
    if let Ok(id) = uuid::Uuid::parse_str(&fixture.session_id) {
        session.id = id;
    }
    session
}

fn redact_text(text: &str) -> String {
    crate::request::safe_text(text, &[])
}

fn redact_and_strip_value(value: &mut Value) {
    match value {
        Value::Object(map) => {
            let keys: Vec<String> = map.keys().cloned().collect();
            for key in keys {
                if volatile_key(&key) {
                    map.remove(&key);
                    continue;
                }
                if sensitive_key(&key) {
                    map.insert(key, Value::String(REDACTED.into()));
                    continue;
                }
                if let Some(child) = map.get_mut(&key) {
                    redact_and_strip_value(child);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                redact_and_strip_value(item);
            }
        }
        Value::String(text) => {
            *text = redact_text(text);
        }
        _ => {}
    }
}

fn volatile_key(key: &str) -> bool {
    let normalized = key.to_ascii_lowercase();
    VOLATILE_KEYS
        .iter()
        .any(|candidate| *candidate == normalized)
}

fn sensitive_key(key: &str) -> bool {
    let normalized = key.to_ascii_lowercase().replace(['-', '_', ' '], "");
    normalized.contains("authorization")
        || normalized.contains("cookie")
        || normalized.contains("apikey")
        || normalized.contains("secret")
        || normalized.contains("password")
        || normalized.contains("credential")
        || normalized.contains("accesstoken")
        || normalized.contains("refreshtoken")
        || normalized == "token"
        || normalized.ends_with("token")
}

fn sort_value(value: Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut sorted = Map::new();
            let mut keys: Vec<String> = map.keys().cloned().collect();
            keys.sort();
            for key in keys {
                if let Some(child) = map.get(&key) {
                    sorted.insert(key, sort_value(child.clone()));
                }
            }
            Value::Object(sorted)
        }
        Value::Array(items) => Value::Array(items.into_iter().map(sort_value).collect()),
        other => other,
    }
}

fn first_divergence(
    expected: &Value,
    actual: &Value,
    path: &str,
) -> Option<(String, String, String)> {
    match (expected, actual) {
        (Value::Object(expected_map), Value::Object(actual_map)) => {
            let mut keys: Vec<&String> = expected_map.keys().chain(actual_map.keys()).collect();
            keys.sort();
            keys.dedup();
            for key in keys {
                let child_path = join_path(path, key);
                match (expected_map.get(key), actual_map.get(key)) {
                    (Some(left), Some(right)) => {
                        if let Some(found) = first_divergence(left, right, &child_path) {
                            return Some(found);
                        }
                    }
                    (Some(left), None) => {
                        return Some((child_path, concise_value(left), "missing".into()));
                    }
                    (None, Some(right)) => {
                        return Some((child_path, "missing".into(), concise_value(right)));
                    }
                    (None, None) => {}
                }
            }
            None
        }
        (Value::Array(expected_items), Value::Array(actual_items)) => {
            let limit = expected_items.len().max(actual_items.len());
            for index in 0..limit {
                let child_path = format!("{path}[{index}]");
                match (expected_items.get(index), actual_items.get(index)) {
                    (Some(left), Some(right)) => {
                        if let Some(found) = first_divergence(left, right, &child_path) {
                            return Some(found);
                        }
                    }
                    (Some(left), None) => {
                        return Some((child_path, concise_value(left), "missing".into()));
                    }
                    (None, Some(right)) => {
                        return Some((child_path, "missing".into(), concise_value(right)));
                    }
                    (None, None) => {}
                }
            }
            None
        }
        (left, right) if left == right => None,
        (left, right) => Some((
            if path.is_empty() {
                "$".into()
            } else {
                path.to_string()
            },
            concise_value(left),
            concise_value(right),
        )),
    }
}

fn join_path(path: &str, key: &str) -> String {
    if path.is_empty() {
        key.to_string()
    } else {
        format!("{path}.{key}")
    }
}

fn concise_value(value: &Value) -> String {
    let rendered = match value {
        Value::String(text) => format!("\"{}\"", redact_text(text)),
        other => redact_text(&other.to_string()),
    };
    if rendered.chars().count() <= MAX_DIFF_CHARS {
        rendered
    } else {
        let clipped: String = rendered.chars().take(MAX_DIFF_CHARS).collect();
        format!("{clipped}…")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use codex_team::self_improvement::{
        parse_eval_matrix, run_eval_matrix, run_eval_matrix_files, EvalTrialProvider, HarnessCase,
        HarnessLane, HarnessVerdict, MatrixVerdict, TrialMeasurement, TrialQuery,
    };
    use std::fs;

    struct Equal;

    impl EvalTrialProvider for Equal {
        fn measure(&self, _query: &TrialQuery<'_>) -> anyhow::Result<Option<TrialMeasurement>> {
            Ok(Some(TrialMeasurement {
                verified_pass: true,
                infrastructure_failure: false,
                false_completion: false,
                output_digest: "ab".repeat(32),
                cost_microusd: 100,
                elapsed_millis: 40,
            }))
        }
    }

    struct FailHeldOut;

    impl EvalTrialProvider for FailHeldOut {
        fn measure(&self, query: &TrialQuery<'_>) -> anyhow::Result<Option<TrialMeasurement>> {
            let failed = query.lane == HarnessLane::Candidate
                && query.case_id == "held-out-0"
                && query.repetition == 0;
            Ok(Some(TrialMeasurement {
                verified_pass: !failed,
                infrastructure_failure: false,
                false_completion: false,
                output_digest: "ab".repeat(32),
                cost_microusd: 100,
                elapsed_millis: 40,
            }))
        }
    }

    fn assert_reasoning_pilot_split(cases: &[HarnessCase]) {
        assert_eq!(cases.len(), 9);
        for id in crate::harness_cases::verifier::FIXTURE_IDS {
            assert!(cases
                .iter()
                .any(|case| { case.id == id && !case.held_out && !case.predicted_fix }));
        }
        assert_eq!(
            cases
                .iter()
                .filter(|case| case.predicted_fix && !case.held_out)
                .count(),
            1
        );
        assert_eq!(cases.iter().filter(|case| case.held_out).count(), 2);
        assert!(cases
            .iter()
            .any(|case| case.id == "target" && case.predicted_fix && !case.held_out));
        assert!(cases
            .iter()
            .any(|case| case.id == "held-out-0" && case.held_out && !case.predicted_fix));
        assert!(cases
            .iter()
            .any(|case| case.id == "held-out-1" && case.held_out && !case.predicted_fix));
    }

    #[test]
    fn eval_matrix_frozen_suite_is_the_reasoning_pilot_catalog() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let discovered = discover_manifest(root).expect("frozen suite manifest");
        assert_eq!(
            discovered,
            root.join(crate::harness_cases::FROZEN_BENCHMARK_MANIFEST)
        );
        let cases = frozen_eval_cases(root).unwrap();
        assert_reasoning_pilot_split(&cases);
        let matrix = parse_eval_matrix(
            br#"{"schema":"ca.eval-matrix.v1","cells":[{"name":"listed-knobs","overlay":{"compact_at_tokens":4096,"compaction_model":"small","cheap_subtask_route":"local","delegation":{"mode":"fixed","route":"stub/small","allowed_routes":["stub/small"]},"skills":{"disabled":["demo-skill"]}}}]}"#,
        )
        .unwrap();
        let report = run_eval_matrix(&matrix, &cases, &Equal).unwrap();
        assert_eq!(report.cells[0].verdict, MatrixVerdict::Pass);
        assert_eq!(report.promotion, "not-performed");
        assert!(!report.config_written);
        assert_eq!(report.cells[0].receipt_digests.len(), 54);
    }

    #[test]
    fn eval_matrix_loads_the_committed_frozen_suite_end_to_end() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let path = root.join(crate::harness_cases::FROZEN_BENCHMARK_MANIFEST);
        let cases = load_frozen_eval_cases(root, Some(&path)).unwrap();
        assert_reasoning_pilot_split(&cases);
        let fallback = load_frozen_eval_cases(root, None).unwrap();
        assert_eq!(cases, fallback);
        let sample =
            fs::read(root.join("tests/benchmarks/eval_matrix.tool_discovery.v1.json")).unwrap();
        let matrix = parse_eval_matrix(&sample).unwrap();
        assert_eq!(matrix.cells.len(), 2);
        assert_eq!(matrix.cells[0].name, "tool-discovery-eager");
        assert_eq!(matrix.cells[1].name, "tool-discovery-thin");
        let report = run_eval_matrix(&matrix, &cases, &Equal).unwrap();
        assert_eq!(report.disposition, "proposal-only");
        assert_eq!(report.promotion, "not-performed");
        assert_eq!(report.activation, "not-performed");
        assert!(!report.config_written);
        assert_eq!(report.cells[0].verdict, MatrixVerdict::Pass);
        assert_eq!(report.cells[1].verdict, MatrixVerdict::Pass);
    }

    #[test]
    fn eval_matrix_frozen_suite_digest_mismatch_is_rejected() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut manifest = crate::harness_cases::load_frozen_benchmark_manifest(
            &root.join(crate::harness_cases::FROZEN_BENCHMARK_MANIFEST),
        )
        .unwrap();
        let replacement = if manifest.cases[0].content_sha256.starts_with('0') {
            "1"
        } else {
            "0"
        };
        manifest.cases[0]
            .content_sha256
            .replace_range(0..1, replacement);
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("frozen_suite.v1.json");
        fs::write(&path, serde_json::to_vec(&manifest).unwrap()).unwrap();
        let error = load_frozen_eval_cases(root, Some(&path)).unwrap_err();
        let message = error.to_string();
        assert!(
            message.contains("content digest") || message.contains("digest"),
            "{message}"
        );
    }

    #[test]
    fn eval_matrix_frozen_suite_held_out_split_fails_capability_gate() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let cases = frozen_eval_cases(root).unwrap();
        assert_reasoning_pilot_split(&cases);
        let matrix = parse_eval_matrix(
            br#"{"schema":"ca.eval-matrix.v1","cells":[{"name":"tool-discovery-thin","overlay":{"agent":{"tool_discovery":"thin"}}}]}"#,
        )
        .unwrap();
        let report = run_eval_matrix(&matrix, &cases, &FailHeldOut).unwrap();
        assert_eq!(report.cells[0].capability, MatrixVerdict::Fail);
        assert_eq!(report.cells[0].verdict, MatrixVerdict::Fail);
        assert!(report.cells[0]
            .reasons
            .iter()
            .any(|reason| reason.contains("held-out case held-out-0")));
        assert_eq!(report.promotion, "not-performed");
        assert!(!report.config_written);
    }

    #[test]
    fn eval_matrix_benchmark_manifest_selects_the_frozen_family() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let temp = tempfile::tempdir().unwrap();
        let manifest = temp.path().join("benchmark_manifest.json");
        fs::write(
            &manifest,
            r#"{"schema":"ca.benchmark-manifest.v1","family":"config_migration"}"#,
        )
        .unwrap();
        let selected = load_frozen_eval_cases(root, Some(&manifest)).unwrap();
        let default_cases = load_frozen_eval_cases(root, None).unwrap();
        let target = |cases: &[HarnessCase]| {
            cases
                .iter()
                .find(|case| case.id == "target")
                .unwrap()
                .input_digest
                .clone()
        };
        assert_ne!(target(&selected), target(&default_cases));
        assert!(selected.iter().any(|case| {
            case.id == "config_migration" && !case.held_out && !case.predicted_fix
        }));
        fs::write(
            &manifest,
            r#"{"schema":"other.v1","family":"config_migration"}"#,
        )
        .unwrap();
        assert!(load_frozen_eval_cases(root, Some(&manifest)).is_err());
        fs::write(
            &manifest,
            r#"{"schema":"ca.benchmark-manifest.v1","family":"config_migration","passes":true}"#,
        )
        .unwrap();
        assert!(load_frozen_eval_cases(root, Some(&manifest)).is_err());
    }

    #[test]
    fn eval_matrix_rejects_disallowed_knobs_before_trials() {
        for overlay in [
            r#"{"approval_mode":"yolo"}"#,
            r#"{"sandbox_mode":"off"}"#,
            r#"{"permission":{"mode":"allow"}}"#,
            r#"{"automatic_promotion":true}"#,
            r#"{"agent":{"sandbox_mode":"off"}}"#,
            r#"{"agent":{"tool_discovery":"thin","approval_mode":"yolo"}}"#,
            r#"{"evaluator":{"repetitions":1}}"#,
        ] {
            let raw = format!(
                r#"{{"schema":"ca.eval-matrix.v1","cells":[{{"name":"cell-a","overlay":{overlay}}}]}}"#
            );
            let error = parse_eval_matrix(raw.as_bytes()).unwrap_err().to_string();
            assert!(
                error.contains("disallowed knob"),
                "{overlay} produced {error}"
            );
        }
        parse_eval_matrix(
            br#"{"schema":"ca.eval-matrix.v1","cells":[{"name":"cell-a","overlay":{"agent":{"tool_discovery":"eager"}}}]}"#,
        )
        .unwrap();
    }

    #[test]
    fn eval_matrix_frozen_replay_file_does_not_write_config() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let cases = frozen_eval_cases(root).unwrap();
        let temp = tempfile::tempdir().unwrap();
        let config = temp.path().join("untouched.toml");
        fs::write(&config, "sandbox_mode = \"required\"\n").unwrap();
        let before = fs::read(&config).unwrap();
        let matrix_path = temp.path().join("matrix.json");
        let cases_path = temp.path().join("cases.json");
        let replay_path = temp.path().join("replay.json");
        let json_out = temp.path().join("report.json");
        let markdown_out = temp.path().join("report.md");
        fs::write(
            &matrix_path,
            r#"{"schema":"ca.eval-matrix.v1","cells":[{"name":"listed-knobs","overlay":{"skills":{"disabled":["demo-skill"]}}}]}"#,
        )
        .unwrap();
        fs::write(&cases_path, serde_json::to_vec(&cases).unwrap()).unwrap();
        let mut trials = Vec::new();
        for case in &cases {
            for repetition in 0..3u8 {
                for lane in ["baseline", "candidate"] {
                    trials.push(serde_json::json!({
                        "cell": "listed-knobs",
                        "lane": lane,
                        "case_id": case.id,
                        "repetition": repetition,
                        "verified_pass": true,
                        "infrastructure_failure": false,
                        "false_completion": false,
                        "output_digest": "ef".repeat(32),
                        "cost_microusd": 80,
                        "elapsed_millis": 20
                    }));
                }
            }
        }
        fs::write(
            &replay_path,
            serde_json::to_vec(&serde_json::json!({
                "schema": "ca.eval-matrix-replay.v1",
                "trials": trials
            }))
            .unwrap(),
        )
        .unwrap();
        let first = run_eval_matrix_files(
            &matrix_path,
            &cases_path,
            &replay_path,
            &json_out,
            &markdown_out,
        )
        .unwrap();
        let second = run_eval_matrix_files(
            &matrix_path,
            &cases_path,
            &replay_path,
            &json_out,
            &markdown_out,
        )
        .unwrap();
        assert_eq!(first, second);
        assert_eq!(first.cells[0].verdict, MatrixVerdict::Pass);
        assert_eq!(first.cells[0].harness_verdict, HarnessVerdict::Reject);
        assert!(!first.config_written);
        assert_eq!(fs::read(&config).unwrap(), before);
        let markdown = fs::read_to_string(&markdown_out).unwrap();
        assert!(markdown.contains("| listed-knobs | pass |"));
        assert!(markdown.contains(&first.cells[0].receipt_digests[0]));
        assert!(markdown.contains("does not promote"));
    }

    fn failed_session_fixture() -> crate::session::SessionV2 {
        let user = crate::app::Message {
            retrieved_spans: Some(Vec::new()),
            role: crate::app::Role::User,
            content: "read the file".into(),
            tool_calls: None,
            thinking: None,
            timestamp: chrono::Utc::now(),
            response_items: Vec::new(),
        };
        let assistant = crate::app::Message {
            retrieved_spans: Some(Vec::new()),
            role: crate::app::Role::Assistant,
            content: String::new(),
            tool_calls: Some(vec![crate::app::ToolCall {
                observation: None,
                output_source: None,
                id: "call_1".into(),
                name: "read_file".into(),
                arguments: "{\"path\":\"README.md\"}".into(),
                arguments_retrieved_spans: Vec::new(),
                status: crate::app::ToolStatus::Done,
                output: Some("hello".into()),
                started_at: None,
            }]),
            thinking: None,
            timestamp: chrono::Utc::now(),
            response_items: Vec::new(),
        };
        let follow = crate::app::Message {
            retrieved_spans: Some(Vec::new()),
            role: crate::app::Role::Assistant,
            content: "the file says hello".into(),
            tool_calls: None,
            thinking: None,
            timestamp: chrono::Utc::now(),
            response_items: Vec::new(),
        };
        let mut session = crate::session::SessionV4::new(
            "failed regression",
            ".",
            "fixture",
            "fixture-model",
            vec![user, assistant, follow],
        );
        session
            .transcript_annotations
            .push(crate::app::TranscriptMessageAnnotation {
                message_timestamp: session.messages[0].timestamp,
                turn_id: uuid::Uuid::nil(),
                reasoning_duration_ms: None,
                provider: Some(session.provider.clone()),
                model: Some(session.model.clone()),
                total_turn_duration_ms: None,
                terminal_outcome: Some(crate::app::TranscriptTurnOutcome::Failed),
            });
        session
    }

    #[test]
    fn eval_matrix_failed_session_capture_exports_redacted_fixture() {
        let mut session = failed_session_fixture();
        session.messages[0].content =
            "read the file\napi_key=super-secret-token\nAuthorization: Bearer abc.def".into();
        let fixture = capture_failed_session_fixture(&session).unwrap();
        assert_eq!(fixture.schema, FAILED_SESSION_REGRESSION_SCHEMA);
        assert!(fixture.failed);
        assert_eq!(fixture.steps.len(), 2);
        assert_eq!(fixture.steps[0].turn, 1);
        assert_eq!(fixture.steps[0].step, 0);
        assert_eq!(fixture.steps[1].step, 1);
        assert_eq!(fixture.steps[0].reply.tool_calls[0].name, "read_file");
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("failed-session.regression.json");
        write_failed_session_fixture(&path, &fixture).unwrap();
        let written = fs::read_to_string(&path).unwrap();
        assert!(!written.contains("super-secret-token"));
        assert!(!written.contains("abc.def"));
        assert!(written.contains("[REDACTED]"));
        let loaded = load_failed_session_fixture(&path).unwrap();
        assert_eq!(loaded.steps.len(), 2);
    }

    #[test]
    fn eval_matrix_failed_session_offline_replay_passes() {
        let session = failed_session_fixture();
        let fixture = capture_failed_session_fixture(&session).unwrap();
        let report = replay_failed_session_fixture(&fixture).unwrap();
        assert!(report.passed, "{:?}", report.failure_message());
        assert_eq!(report.steps_checked, 2);
        assert!(report.divergence.is_none());
        let encoded = serde_json::to_vec(&fixture).unwrap();
        let parsed = parse_failed_session_fixture(&encoded).unwrap();
        let second = replay_failed_session_fixture(&parsed).unwrap();
        assert!(second.passed);
        assert_eq!(second.steps_checked, report.steps_checked);
    }

    #[test]
    fn eval_matrix_failed_session_replay_reports_first_changed_field() {
        let session = failed_session_fixture();
        let mut fixture = capture_failed_session_fixture(&session).unwrap();
        fixture.steps[1].request["model"] = Value::String("changed-model".into());
        let report = replay_failed_session_fixture(&fixture).unwrap();
        assert!(!report.passed);
        let divergence = report.divergence.clone().expect("divergence");
        assert_eq!(divergence.turn, 1);
        assert_eq!(divergence.step, 1);
        assert_eq!(divergence.field, "model");
        assert!(divergence.expected.contains("changed-model"));
        assert!(divergence.actual.contains("fixture-model"));
        let message = report.failure_message().unwrap();
        assert!(message.contains("turn 1"));
        assert!(message.contains("step 1"));
        assert!(message.contains("field model"));
    }

    #[test]
    fn eval_matrix_failed_session_ignores_volatile_fields_and_redacts_secrets() {
        let session = failed_session_fixture();
        let mut fixture = capture_failed_session_fixture(&session).unwrap();
        fixture.steps[0].request["timestamp"] = Value::String("2026-12-30T00:00:00Z".into());
        fixture.steps[0].request["request_id"] = Value::String("req_live_123".into());
        fixture.steps[0].request["prompt_cache_key"] = Value::String("cache-secret".into());
        let report = replay_failed_session_fixture(&fixture).unwrap();
        assert!(
            report.passed,
            "volatile fields should not fail replay: {:?}",
            report.failure_message()
        );
        let mut secret_request = fixture.steps[0].request.clone();
        secret_request["api_key"] = Value::String("sk-live-secret".into());
        secret_request["headers"] = serde_json::json!({
            "Authorization": "Bearer live-token",
            "X-Request-Id": "volatile-id"
        });
        let canonical = canonical_request(&secret_request).unwrap();
        let rendered = canonical.to_string();
        assert!(!rendered.contains("sk-live-secret"));
        assert!(!rendered.contains("live-token"));
        assert!(!rendered.contains("cache-secret"));
        assert!(!rendered.contains("req_live_123"));
        assert!(!rendered.contains("2026-12-30T00:00:00Z"));
        assert!(canonical.get("timestamp").is_none());
        assert!(canonical.get("request_id").is_none());
        assert_eq!(canonical["api_key"], "[REDACTED]");
        assert_eq!(canonical["headers"]["Authorization"], "[REDACTED]");
        assert!(canonical["headers"].get("X-Request-Id").is_none());
    }
}
