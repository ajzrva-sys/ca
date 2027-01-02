//! Frozen-suite adapter for the offline eval matrix. Cases come from the host
//! catalog, the committed frozen suite, or a benchmark manifest that names a family.
//! Failed-session regression fixtures capture recorded replies and rebuilt
//! outbound requests, then replay them offline.
//! Reviewed-session capture writes the same fixture plus an editable expectations
//! file, and `--mutate` checks that tool-call mutants fail that fixture.
//! Paired comparison samples one shared task set with a fixed seed, stratifies
//! by difficulty, and reports pass rates, deltas, and confidence intervals.
use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use codex_team::self_improvement::HarnessCase;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

pub const FAILED_SESSION_REGRESSION_SCHEMA: &str = "ca.failed-session-regression.v1";
pub const REVIEWED_SESSION_EXPECTATIONS_SCHEMA: &str = "ca.reviewed-session-expectations.v1";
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

pub const PAIRED_COMPARISON_SCHEMA: &str = "ca.eval-matrix-paired.v1";
pub const PAIRED_COMPARISON_REPORT_SCHEMA: &str = "ca.eval-matrix-paired-report.v1";
const DEFAULT_BOOTSTRAP_SAMPLES: usize = 2_000;
const DEFAULT_ALPHA: f64 = 0.05;
const EASY_PASS_RATE: f64 = 0.80;
const MEDIUM_PASS_RATE: f64 = 0.40;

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
    about = "Export, capture, replay, mutate, or compare offline eval-matrix fixtures"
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
        #[arg(long)]
        reviewed: bool,
        #[arg(long, value_name = "PATH")]
        expectations: Option<PathBuf>,
    },
    Capture {
        #[arg(long, value_name = "ID")]
        session: Option<String>,
        #[arg(long, value_name = "PATH")]
        session_file: Option<PathBuf>,
        #[arg(long, value_name = "PATH")]
        sessions_dir: Option<PathBuf>,
        #[arg(long, value_name = "PATH")]
        out: PathBuf,
        #[arg(long)]
        reviewed: bool,
        #[arg(long, value_name = "PATH")]
        expectations: Option<PathBuf>,
    },
    Replay {
        #[arg(long, value_name = "PATH")]
        fixture: PathBuf,
        #[arg(long, value_name = "PATH")]
        expectations: Option<PathBuf>,
        #[arg(long)]
        mutate: bool,
        #[arg(long, value_name = "PATH")]
        workspace: Option<PathBuf>,
    },
    Compare {
        #[arg(long, value_name = "PATH")]
        input: PathBuf,
        #[arg(long, value_name = "PATH")]
        json_out: Option<PathBuf>,
        #[arg(long, value_name = "PATH")]
        markdown_out: Option<PathBuf>,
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
        EvalMatrixCommand::Export {
            session_file,
            out,
            reviewed,
            expectations,
        } => {
            if reviewed {
                write_captured_session(
                    &load_session_from_path(&session_file)?,
                    &out,
                    true,
                    expectations.as_deref(),
                )
            } else {
                let fixture = capture_failed_session_fixture_file(&session_file)?;
                write_failed_session_fixture(&out, &fixture)?;
                println!("wrote {} steps to {}", fixture.steps.len(), out.display());
                Ok(())
            }
        }
        EvalMatrixCommand::Capture {
            session,
            session_file,
            sessions_dir,
            out,
            reviewed,
            expectations,
        } => {
            if !reviewed {
                bail!("capture requires --reviewed after the session is reviewed");
            }
            let loaded = load_capture_session(
                session.as_deref(),
                session_file.as_deref(),
                sessions_dir.as_deref(),
            )?;
            write_captured_session(&loaded, &out, true, expectations.as_deref())
        }
        EvalMatrixCommand::Replay {
            fixture,
            expectations,
            mutate,
            workspace,
        } => {
            let loaded = load_failed_session_fixture(&fixture)?;
            let report = replay_failed_session_fixture(&loaded)?;
            if !report.passed {
                bail!(
                    "{}",
                    report
                        .failure_message()
                        .unwrap_or_else(|| "offline regression failed".into())
                )
            }
            let expectations_path = expectations
                .clone()
                .or_else(|| existing_expectations_path(&fixture));
            if mutate {
                let expected = match expectations_path.as_deref() {
                    Some(path) => load_reviewed_expectations(path)?,
                    None => expectations_from_fixture(&loaded),
                };
                let mutation = check_fixture_mutations(&loaded, &expected)?;
                if mutation.passed {
                    println!(
                        "offline regression passed: {} steps; mutation check passed: {} mutants",
                        report.steps_checked, mutation.mutants_checked
                    );
                    Ok(())
                } else {
                    bail!("{}", mutation.failure_message())
                }
            } else {
                if let Some(path) = expectations_path.as_deref() {
                    let expected = load_reviewed_expectations(path)?;
                    let checked =
                        check_reviewed_expectations(&loaded, &expected, workspace.as_deref())?;
                    if !checked.passed {
                        bail!("{}", checked.failure_message());
                    }
                }
                println!("offline regression passed: {} steps", report.steps_checked);
                Ok(())
            }
        }
        EvalMatrixCommand::Compare {
            input,
            json_out,
            markdown_out,
        } => {
            let parsed =
                parse_paired_comparison(&std::fs::read(&input).context("read paired input")?)?;
            let report = compare_harness_variants(&parsed)?;
            let markdown = render_paired_comparison_markdown(&report);
            let print_markdown = json_out.is_none() && markdown_out.is_none();
            if let Some(path) = json_out {
                let mut json = serde_json::to_vec_pretty(&report)?;
                json.push(b'\n');
                std::fs::write(&path, json).with_context(|| format!("write {}", path.display()))?;
            }
            if let Some(path) = markdown_out {
                std::fs::write(&path, markdown.as_bytes())
                    .with_context(|| format!("write {}", path.display()))?;
            } else if print_markdown {
                print!("{markdown}");
            }
            Ok(())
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
    capture_session_fixture_with_tools(session, tools, false)
}

pub fn capture_reviewed_session_fixture(
    session: &crate::session::SessionV2,
) -> Result<FailedSessionRegressionFixture> {
    capture_session_fixture_with_tools(session, &[], true)
}

pub fn capture_session_fixture_with_tools(
    session: &crate::session::SessionV2,
    tools: &[crate::agent::client::ToolDef],
    reviewed: bool,
) -> Result<FailedSessionRegressionFixture> {
    if !reviewed && !session_failed(session) {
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
        if reviewed {
            bail!("session has no recorded model reply");
        }
        bail!("failed session has no recorded model reply");
    }
    Ok(FailedSessionRegressionFixture {
        schema: FAILED_SESSION_REGRESSION_SCHEMA.into(),
        session_id: session.id.to_string(),
        provider: session.provider.clone(),
        model: session.model.clone(),
        failed: session_failed(session),
        tools: tools
            .iter()
            .map(|tool| serde_json::to_value(tool).unwrap_or(Value::Null))
            .collect(),
        events,
        steps,
    })
}

pub fn capture_failed_session_fixture_file(path: &Path) -> Result<FailedSessionRegressionFixture> {
    capture_failed_session_fixture(&load_session_from_path(path)?)
}

fn load_session_from_path(path: &Path) -> Result<crate::session::SessionV2> {
    let bytes =
        std::fs::read(path).with_context(|| format!("read session file {}", path.display()))?;
    load_session_from_bytes(&bytes)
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

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ExpectedToolCall {
    pub name: String,
    #[serde(default)]
    pub arguments: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ExpectedToolResult {
    pub name: String,
    #[serde(default)]
    pub output: String,
    #[serde(default)]
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct FinalFileAssertion {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub equals: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contains: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ReviewedSessionExpectations {
    pub schema: String,
    #[serde(default)]
    pub expected_tool_sequence: Vec<ExpectedToolCall>,
    #[serde(default)]
    pub forbidden_tools: Vec<String>,
    #[serde(default)]
    pub expected_tool_results: Vec<ExpectedToolResult>,
    #[serde(default)]
    pub final_files: Vec<FinalFileAssertion>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpectationsReport {
    pub passed: bool,
    pub failure: Option<String>,
}

impl ExpectationsReport {
    pub fn failure_message(&self) -> String {
        self.failure
            .clone()
            .unwrap_or_else(|| "reviewed-session expectations failed".into())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MutationCheckReport {
    pub passed: bool,
    pub mutants_checked: usize,
    pub survivors: Vec<String>,
    pub failure: Option<String>,
}

impl MutationCheckReport {
    pub fn failure_message(&self) -> String {
        if let Some(failure) = &self.failure {
            return failure.clone();
        }
        if self.survivors.is_empty() {
            "mutation check failed".into()
        } else {
            format!(
                "weak fixture: mutant survived: {}",
                self.survivors.join(", ")
            )
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum TraceMutant {
    Drop { index: usize, name: String },
    Reorder,
    AlterArgs { index: usize, name: String },
    SwapResults,
}

impl TraceMutant {
    fn label(&self) -> String {
        match self {
            Self::Drop { index, name } => format!("drop[{index}:{name}]"),
            Self::Reorder => "reorder".into(),
            Self::AlterArgs { index, name } => format!("alter-args[{index}:{name}]"),
            Self::SwapResults => "swap-results".into(),
        }
    }
}

pub fn default_expectations_path(fixture: &Path) -> PathBuf {
    fixture.with_extension("expectations.json")
}

fn existing_expectations_path(fixture: &Path) -> Option<PathBuf> {
    let path = default_expectations_path(fixture);
    path.is_file().then_some(path)
}

fn load_capture_session(
    session_id: Option<&str>,
    session_file: Option<&Path>,
    sessions_dir: Option<&Path>,
) -> Result<crate::session::SessionV2> {
    match (session_id, session_file) {
        (Some(_), Some(_)) => bail!("pass either --session or --session-file"),
        (None, None) => bail!("capture requires --session or --session-file"),
        (None, Some(path)) => load_session_from_path(path),
        (Some(id), None) => {
            let dir = match sessions_dir {
                Some(path) => path.to_path_buf(),
                None => {
                    crate::runtime::RuntimePaths::discover()
                        .context("discover runtime paths")?
                        .sessions_dir
                }
            };
            crate::session::SessionStore::new(dir)
                .load(id)
                .with_context(|| format!("load session {id}"))
        }
    }
}

fn write_captured_session(
    session: &crate::session::SessionV2,
    out: &Path,
    reviewed: bool,
    expectations: Option<&Path>,
) -> Result<()> {
    let fixture = if reviewed {
        capture_reviewed_session_fixture(session)?
    } else {
        capture_failed_session_fixture(session)?
    };
    write_failed_session_fixture(out, &fixture)?;
    if reviewed {
        let expected = expectations_from_fixture(&fixture);
        let expectations_path = expectations
            .map(Path::to_path_buf)
            .unwrap_or_else(|| default_expectations_path(out));
        write_reviewed_expectations(&expectations_path, &expected)?;
        println!(
            "wrote {} steps to {} and expectations to {}",
            fixture.steps.len(),
            out.display(),
            expectations_path.display()
        );
    } else {
        println!("wrote {} steps to {}", fixture.steps.len(), out.display());
    }
    Ok(())
}

pub fn expectations_from_fixture(
    fixture: &FailedSessionRegressionFixture,
) -> ReviewedSessionExpectations {
    let mut expected_tool_sequence = Vec::new();
    let mut expected_tool_results = Vec::new();
    let mut final_files = BTreeMap::new();
    for event in &fixture.events {
        match event {
            RegressionEvent::Assistant { tool_calls, .. } => {
                for call in tool_calls {
                    expected_tool_sequence.push(ExpectedToolCall {
                        name: call.name.clone(),
                        arguments: call.arguments.clone(),
                    });
                    record_file_assertion(&mut final_files, call);
                }
            }
            RegressionEvent::ToolResults { results } => {
                for result in results {
                    expected_tool_results.push(ExpectedToolResult {
                        name: result.name.clone(),
                        output: result.output.clone(),
                        status: result.status.clone(),
                    });
                }
            }
            RegressionEvent::User { .. } => {}
        }
    }
    ReviewedSessionExpectations {
        schema: REVIEWED_SESSION_EXPECTATIONS_SCHEMA.into(),
        expected_tool_sequence,
        forbidden_tools: Vec::new(),
        expected_tool_results,
        final_files: final_files.into_values().collect(),
    }
}

fn record_file_assertion(
    final_files: &mut BTreeMap<String, FinalFileAssertion>,
    call: &RecordedToolCall,
) {
    let Ok(args) = serde_json::from_str::<Value>(&call.arguments) else {
        return;
    };
    let Some(path) = args.get("path").and_then(Value::as_str) else {
        return;
    };
    if call.name == "write_file" {
        if let Some(content) = args.get("content").and_then(Value::as_str) {
            final_files.insert(
                path.to_string(),
                FinalFileAssertion {
                    path: path.to_string(),
                    equals: Some(redact_text(content)),
                    contains: None,
                },
            );
        }
        return;
    }
    if call.name == "edit_file" || call.name == "search_replace" {
        if let Some(new_string) = args.get("new_string").and_then(Value::as_str) {
            final_files.insert(
                path.to_string(),
                FinalFileAssertion {
                    path: path.to_string(),
                    equals: None,
                    contains: Some(redact_text(new_string)),
                },
            );
        }
    }
}

pub fn write_reviewed_expectations(
    path: &Path,
    expectations: &ReviewedSessionExpectations,
) -> Result<()> {
    let mut value = serde_json::to_value(expectations).context("serialize expectations")?;
    redact_and_strip_value(&mut value);
    let mut bytes = serde_json::to_vec_pretty(&value).context("encode expectations")?;
    bytes.push(b'\n');
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("create expectations directory {}", parent.display()))?;
        }
    }
    std::fs::write(path, bytes)
        .with_context(|| format!("write expectations {}", path.display()))?;
    Ok(())
}

pub fn load_reviewed_expectations(path: &Path) -> Result<ReviewedSessionExpectations> {
    let bytes =
        std::fs::read(path).with_context(|| format!("read expectations {}", path.display()))?;
    parse_reviewed_expectations(&bytes)
}

pub fn parse_reviewed_expectations(bytes: &[u8]) -> Result<ReviewedSessionExpectations> {
    let expectations: ReviewedSessionExpectations =
        serde_json::from_slice(bytes).context("expectations JSON")?;
    if expectations.schema != REVIEWED_SESSION_EXPECTATIONS_SCHEMA {
        bail!("unsupported reviewed-session expectations schema");
    }
    Ok(expectations)
}

pub fn check_reviewed_expectations(
    fixture: &FailedSessionRegressionFixture,
    expectations: &ReviewedSessionExpectations,
    workspace: Option<&Path>,
) -> Result<ExpectationsReport> {
    if expectations.schema != REVIEWED_SESSION_EXPECTATIONS_SCHEMA {
        bail!("unsupported reviewed-session expectations schema");
    }
    let observed = observed_trace(fixture);
    if observed.sequence != expectations.expected_tool_sequence {
        return Ok(ExpectationsReport {
            passed: false,
            failure: Some(format!(
                "expected tool sequence {:?}, observed {:?}",
                tool_names(&expectations.expected_tool_sequence),
                tool_names(&observed.sequence)
            )),
        });
    }
    if !expectations.expected_tool_results.is_empty()
        && observed.results != expectations.expected_tool_results
    {
        return Ok(ExpectationsReport {
            passed: false,
            failure: Some("expected tool results diverged from the recorded trace".into()),
        });
    }
    for forbidden in &expectations.forbidden_tools {
        if observed.sequence.iter().any(|call| call.name == *forbidden) {
            return Ok(ExpectationsReport {
                passed: false,
                failure: Some(format!("forbidden tool {forbidden} appeared in the trace")),
            });
        }
    }
    for assertion in &expectations.final_files {
        if let Some(workspace) = workspace {
            let path = workspace.join(&assertion.path);
            let content = std::fs::read_to_string(&path)
                .with_context(|| format!("read final file {}", path.display()))?;
            if let Some(equals) = &assertion.equals {
                if content != *equals {
                    return Ok(ExpectationsReport {
                        passed: false,
                        failure: Some(format!(
                            "final file {} did not match equals",
                            assertion.path
                        )),
                    });
                }
            }
            if let Some(contains) = &assertion.contains {
                if !content.contains(contains) {
                    return Ok(ExpectationsReport {
                        passed: false,
                        failure: Some(format!(
                            "final file {} did not contain expected text",
                            assertion.path
                        )),
                    });
                }
            }
            continue;
        }
        if let Some(equals) = &assertion.equals {
            match observed.files.get(&assertion.path) {
                Some(actual) if actual == equals => {}
                Some(_) => {
                    return Ok(ExpectationsReport {
                        passed: false,
                        failure: Some(format!(
                            "final file {} content diverged from the recorded write",
                            assertion.path
                        )),
                    });
                }
                None => {
                    return Ok(ExpectationsReport {
                        passed: false,
                        failure: Some(format!(
                            "final file {} was not written in the recorded trace",
                            assertion.path
                        )),
                    });
                }
            }
        }
        if let Some(contains) = &assertion.contains {
            match observed.files.get(&assertion.path) {
                Some(actual) if actual.contains(contains) => {}
                Some(_) => {
                    return Ok(ExpectationsReport {
                        passed: false,
                        failure: Some(format!(
                            "final file {} did not contain expected text",
                            assertion.path
                        )),
                    });
                }
                None => {
                    if !observed
                        .edit_contains
                        .get(&assertion.path)
                        .is_some_and(|text| text.contains(contains) || contains.contains(text))
                    {
                        return Ok(ExpectationsReport {
                            passed: false,
                            failure: Some(format!(
                                "final file {} has no recorded write or edit containing the expected text",
                                assertion.path
                            )),
                        });
                    }
                }
            }
        }
    }
    Ok(ExpectationsReport {
        passed: true,
        failure: None,
    })
}

struct ObservedTrace {
    sequence: Vec<ExpectedToolCall>,
    results: Vec<ExpectedToolResult>,
    files: BTreeMap<String, String>,
    edit_contains: BTreeMap<String, String>,
}

fn observed_trace(fixture: &FailedSessionRegressionFixture) -> ObservedTrace {
    let mut sequence = Vec::new();
    let mut results = Vec::new();
    let mut files = BTreeMap::new();
    let mut edit_contains = BTreeMap::new();
    for event in &fixture.events {
        match event {
            RegressionEvent::Assistant { tool_calls, .. } => {
                for call in tool_calls {
                    sequence.push(ExpectedToolCall {
                        name: call.name.clone(),
                        arguments: call.arguments.clone(),
                    });
                    if let Ok(args) = serde_json::from_str::<Value>(&call.arguments) {
                        if let Some(path) = args.get("path").and_then(Value::as_str) {
                            if call.name == "write_file" {
                                if let Some(content) = args.get("content").and_then(Value::as_str) {
                                    files.insert(path.to_string(), content.to_string());
                                }
                            }
                            if call.name == "edit_file" || call.name == "search_replace" {
                                if let Some(new_string) =
                                    args.get("new_string").and_then(Value::as_str)
                                {
                                    edit_contains.insert(path.to_string(), new_string.to_string());
                                }
                            }
                        }
                    }
                }
            }
            RegressionEvent::ToolResults { results: recorded } => {
                for result in recorded {
                    results.push(ExpectedToolResult {
                        name: result.name.clone(),
                        output: result.output.clone(),
                        status: result.status.clone(),
                    });
                }
            }
            RegressionEvent::User { .. } => {}
        }
    }
    ObservedTrace {
        sequence,
        results,
        files,
        edit_contains,
    }
}

fn tool_names(calls: &[ExpectedToolCall]) -> Vec<&str> {
    calls.iter().map(|call| call.name.as_str()).collect()
}

pub fn check_fixture_mutations(
    fixture: &FailedSessionRegressionFixture,
    expectations: &ReviewedSessionExpectations,
) -> Result<MutationCheckReport> {
    let baseline = check_reviewed_expectations(fixture, expectations, None)?;
    if !baseline.passed {
        return Ok(MutationCheckReport {
            passed: false,
            mutants_checked: 0,
            survivors: Vec::new(),
            failure: Some(format!(
                "unmutated fixture failed expectations: {}",
                baseline.failure_message()
            )),
        });
    }
    let mutants = trace_mutants(fixture);
    if mutants.is_empty() {
        bail!("mutation check requires at least one recorded tool call");
    }
    let mut survivors = Vec::new();
    for mutant in &mutants {
        let mutated = apply_trace_mutant(fixture, mutant)?;
        let report = check_reviewed_expectations(&mutated, expectations, None)?;
        if report.passed {
            survivors.push(mutant.label());
        }
    }
    Ok(MutationCheckReport {
        passed: survivors.is_empty(),
        mutants_checked: mutants.len(),
        survivors,
        failure: None,
    })
}

fn trace_mutants(fixture: &FailedSessionRegressionFixture) -> Vec<TraceMutant> {
    let calls = recorded_tool_calls(fixture);
    let mut mutants = Vec::new();
    for (index, call) in calls.iter().enumerate() {
        mutants.push(TraceMutant::Drop {
            index,
            name: call.name.clone(),
        });
        mutants.push(TraceMutant::AlterArgs {
            index,
            name: call.name.clone(),
        });
    }
    if calls.len() >= 2 {
        mutants.push(TraceMutant::Reorder);
        if recorded_tool_results_from_fixture(fixture).len() >= 2 {
            mutants.push(TraceMutant::SwapResults);
        }
    }
    mutants
}

fn recorded_tool_calls(fixture: &FailedSessionRegressionFixture) -> Vec<RecordedToolCall> {
    fixture
        .events
        .iter()
        .flat_map(|event| match event {
            RegressionEvent::Assistant { tool_calls, .. } => tool_calls.clone(),
            _ => Vec::new(),
        })
        .collect()
}

fn recorded_tool_results_from_fixture(
    fixture: &FailedSessionRegressionFixture,
) -> Vec<RecordedToolResult> {
    fixture
        .events
        .iter()
        .flat_map(|event| match event {
            RegressionEvent::ToolResults { results } => results.clone(),
            _ => Vec::new(),
        })
        .collect()
}

fn apply_trace_mutant(
    fixture: &FailedSessionRegressionFixture,
    mutant: &TraceMutant,
) -> Result<FailedSessionRegressionFixture> {
    let mut mutated = fixture.clone();
    match mutant {
        TraceMutant::Drop { index, .. } => drop_tool_call(&mut mutated, *index)?,
        TraceMutant::Reorder => reorder_tool_calls(&mut mutated)?,
        TraceMutant::AlterArgs { index, .. } => alter_tool_args(&mut mutated, *index)?,
        TraceMutant::SwapResults => swap_tool_results(&mut mutated)?,
    }
    sync_step_tool_calls(&mut mutated);
    Ok(mutated)
}

fn drop_tool_call(fixture: &mut FailedSessionRegressionFixture, index: usize) -> Result<()> {
    let mut seen = 0usize;
    let mut dropped_id = None;
    for event in &mut fixture.events {
        if let RegressionEvent::Assistant { tool_calls, .. } = event {
            if seen + tool_calls.len() > index {
                let local = index - seen;
                dropped_id = Some(tool_calls.remove(local).id);
                break;
            }
            seen += tool_calls.len();
        }
    }
    let Some(id) = dropped_id else {
        bail!("drop mutant index {index} is out of range");
    };
    for event in &mut fixture.events {
        if let RegressionEvent::ToolResults { results } = event {
            results.retain(|result| result.id != id);
        }
    }
    Ok(())
}

fn reorder_tool_calls(fixture: &mut FailedSessionRegressionFixture) -> Result<()> {
    let mut swapped = false;
    for event in &mut fixture.events {
        if let RegressionEvent::Assistant { tool_calls, .. } = event {
            if tool_calls.len() >= 2 {
                tool_calls.swap(0, 1);
                swapped = true;
                break;
            }
        }
    }
    if !swapped {
        let mut calls = recorded_tool_calls(fixture);
        if calls.len() < 2 {
            bail!("reorder mutant requires two recorded tool calls");
        }
        calls.swap(0, 1);
        rewrite_tool_calls(fixture, &calls);
    }
    Ok(())
}

fn rewrite_tool_calls(fixture: &mut FailedSessionRegressionFixture, calls: &[RecordedToolCall]) {
    let mut next = 0usize;
    for event in &mut fixture.events {
        if let RegressionEvent::Assistant { tool_calls, .. } = event {
            for slot in tool_calls.iter_mut() {
                if let Some(call) = calls.get(next) {
                    *slot = call.clone();
                    next += 1;
                }
            }
        }
    }
}

fn alter_tool_args(fixture: &mut FailedSessionRegressionFixture, index: usize) -> Result<()> {
    let mut seen = 0usize;
    for event in &mut fixture.events {
        if let RegressionEvent::Assistant { tool_calls, .. } = event {
            if seen + tool_calls.len() > index {
                let local = index - seen;
                tool_calls[local].arguments = mutated_arguments(&tool_calls[local].arguments);
                return Ok(());
            }
            seen += tool_calls.len();
        }
    }
    bail!("alter-args mutant index {index} is out of range")
}

fn mutated_arguments(arguments: &str) -> String {
    if let Ok(mut value) = serde_json::from_str::<Value>(arguments) {
        if let Some(object) = value.as_object_mut() {
            object.insert("mutated".into(), Value::Bool(true));
            return value.to_string();
        }
    }
    format!("{arguments} mutated")
}

fn swap_tool_results(fixture: &mut FailedSessionRegressionFixture) -> Result<()> {
    let mut positions = Vec::new();
    for (event_index, event) in fixture.events.iter().enumerate() {
        if let RegressionEvent::ToolResults { results } = event {
            for result_index in 0..results.len() {
                positions.push((event_index, result_index));
            }
        }
    }
    if positions.len() < 2 {
        bail!("swap-results mutant requires two recorded tool results");
    }
    let (first_event, first_result) = positions[0];
    let (second_event, second_result) = positions[1];
    let first = match &fixture.events[first_event] {
        RegressionEvent::ToolResults { results } => results[first_result].clone(),
        _ => bail!("swap-results mutant lost the first tool result"),
    };
    let second = match &fixture.events[second_event] {
        RegressionEvent::ToolResults { results } => results[second_result].clone(),
        _ => bail!("swap-results mutant lost the second tool result"),
    };
    if let RegressionEvent::ToolResults { results } = &mut fixture.events[first_event] {
        results[first_result].output = second.output;
        results[first_result].status = second.status;
    }
    if let RegressionEvent::ToolResults { results } = &mut fixture.events[second_event] {
        results[second_result].output = first.output;
        results[second_result].status = first.status;
    }
    Ok(())
}

fn sync_step_tool_calls(fixture: &mut FailedSessionRegressionFixture) {
    let mut replies = fixture.events.iter().filter_map(|event| match event {
        RegressionEvent::Assistant { tool_calls, .. } => Some(tool_calls.clone()),
        _ => None,
    });
    for step in &mut fixture.steps {
        if let Some(tool_calls) = replies.next() {
            step.reply.tool_calls = tool_calls;
        }
    }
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

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PairedTask {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub difficulty: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PairedOutcome {
    pub variant: String,
    pub task_id: String,
    #[serde(default)]
    pub repetition: u8,
    pub passed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PairedComparisonInput {
    pub schema: String,
    pub seed: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample_size: Option<usize>,
    pub baseline: String,
    pub tasks: Vec<PairedTask>,
    #[serde(default)]
    pub historical_pass_rates: BTreeMap<String, f64>,
    pub outcomes: Vec<PairedOutcome>,
    #[serde(default = "default_bootstrap_samples")]
    pub bootstrap_samples: usize,
    #[serde(default = "default_alpha")]
    pub alpha: f64,
}

fn default_bootstrap_samples() -> usize {
    DEFAULT_BOOTSTRAP_SAMPLES
}

fn default_alpha() -> f64 {
    DEFAULT_ALPHA
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PairedVariantSummary {
    pub name: String,
    pub task_ids: Vec<String>,
    pub pass_rate: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PairedDeltaReport {
    pub variant: String,
    pub baseline: String,
    pub delta: f64,
    pub ci_low: f64,
    pub ci_high: f64,
    pub mcnemar_b: u32,
    pub mcnemar_c: u32,
    pub mcnemar_p: f64,
    pub significant: bool,
    pub summary: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PairedStratumReport {
    pub difficulty: String,
    pub difficulty_source: String,
    pub task_ids: Vec<String>,
    pub pass_rates: BTreeMap<String, f64>,
    pub comparisons: Vec<PairedDeltaReport>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PairedComparisonReport {
    pub schema: String,
    pub disposition: String,
    pub promotion: String,
    pub activation: String,
    pub config_written: bool,
    pub seed: u64,
    pub baseline: String,
    pub sampled_task_ids: Vec<String>,
    pub variants: Vec<PairedVariantSummary>,
    pub comparisons: Vec<PairedDeltaReport>,
    pub strata: Vec<PairedStratumReport>,
}

pub fn parse_paired_comparison(bytes: &[u8]) -> Result<PairedComparisonInput> {
    let input: PairedComparisonInput =
        serde_json::from_slice(bytes).context("paired comparison JSON")?;
    validate_paired_input(&input)?;
    Ok(input)
}

pub fn sample_shared_task_ids(
    task_ids: &[String],
    sample_size: Option<usize>,
    seed: u64,
) -> Result<Vec<String>> {
    let mut ids: Vec<String> = task_ids
        .iter()
        .map(|id| id.trim().to_string())
        .filter(|id| !id.is_empty())
        .collect();
    ids.sort();
    ids.dedup();
    if ids.is_empty() {
        bail!("paired comparison requires task IDs");
    }
    let take = match sample_size {
        Some(0) => bail!("sample_size must be positive"),
        Some(size) => size.min(ids.len()),
        None => ids.len(),
    };
    if take == ids.len() {
        return Ok(ids);
    }
    let mut rng = SplitMix64::new(seed);
    for index in (1..ids.len()).rev() {
        let swap = (rng.next_u64() as usize) % (index + 1);
        ids.swap(index, swap);
    }
    ids.truncate(take);
    ids.sort();
    Ok(ids)
}

pub fn compare_harness_variants(input: &PairedComparisonInput) -> Result<PairedComparisonReport> {
    validate_paired_input(input)?;
    let catalog_ids: Vec<String> = input.tasks.iter().map(|task| task.id.clone()).collect();
    let sampled = sample_shared_task_ids(&catalog_ids, input.sample_size, input.seed)?;
    let sampled_set: BTreeSet<String> = sampled.iter().cloned().collect();
    let variants = variant_names(&input.outcomes)?;
    if !variants.iter().any(|name| name == &input.baseline) {
        bail!("baseline variant {} has no outcomes", input.baseline);
    }
    if variants.len() < 2 {
        bail!("paired comparison requires at least two variants");
    }
    let indexed = index_outcomes(&input.outcomes, &sampled_set)?;
    require_identical_task_ids(&variants, &sampled, &indexed)?;
    let difficulty = assign_difficulty(&input.tasks, &input.historical_pass_rates, &sampled)?;
    let variants_report = variants
        .iter()
        .map(|name| PairedVariantSummary {
            name: name.clone(),
            task_ids: sampled.clone(),
            pass_rate: pass_rate_for(name, &sampled, &indexed),
        })
        .collect();
    let comparisons = paired_deltas(
        &input.baseline,
        &variants,
        &sampled,
        &indexed,
        input.seed,
        input.bootstrap_samples,
        input.alpha,
    )?;
    let strata = stratum_reports(
        &difficulty,
        &input.baseline,
        &variants,
        &indexed,
        input.seed,
        input.bootstrap_samples,
        input.alpha,
    )?;
    Ok(PairedComparisonReport {
        schema: PAIRED_COMPARISON_REPORT_SCHEMA.into(),
        disposition: "measurement-only".into(),
        promotion: "not-performed".into(),
        activation: "not-performed".into(),
        config_written: false,
        seed: input.seed,
        baseline: input.baseline.clone(),
        sampled_task_ids: sampled,
        variants: variants_report,
        comparisons,
        strata,
    })
}

pub fn render_paired_comparison_markdown(report: &PairedComparisonReport) -> String {
    let mut out = String::new();
    out.push_str("# Paired harness comparison\n\n");
    out.push_str(
        "This report is measurement only. It does not promote a candidate, activate a setting, write configuration, or change the harness acceptance gate.\n\n",
    );
    out.push_str(&format!("Seed: {}\n", report.seed));
    out.push_str(&format!("Baseline: {}\n", report.baseline));
    out.push_str(&format!(
        "Sampled tasks: {}\n\n",
        report.sampled_task_ids.join(", ")
    ));
    out.push_str("## Overall\n\n");
    out.push_str("| Variant | Pass rate |\n| --- | --- |\n");
    for variant in &report.variants {
        out.push_str(&format!(
            "| {} | {:.3} |\n",
            variant.name, variant.pass_rate
        ));
    }
    out.push('\n');
    for comparison in &report.comparisons {
        out.push_str(&comparison.summary);
        out.push('\n');
    }
    out.push('\n');
    for stratum in &report.strata {
        out.push_str(&format!("## Stratum {}\n\n", stratum.difficulty));
        out.push_str(&format!(
            "Difficulty source: {}\n\n",
            stratum.difficulty_source
        ));
        out.push_str("| Variant | Pass rate |\n| --- | --- |\n");
        for (variant, rate) in &stratum.pass_rates {
            out.push_str(&format!("| {variant} | {rate:.3} |\n"));
        }
        out.push('\n');
        for comparison in &stratum.comparisons {
            out.push_str(&comparison.summary);
            out.push('\n');
        }
        out.push('\n');
    }
    out
}

fn validate_paired_input(input: &PairedComparisonInput) -> Result<()> {
    if input.schema != PAIRED_COMPARISON_SCHEMA {
        bail!("unsupported paired comparison schema");
    }
    if input.baseline.trim().is_empty() {
        bail!("paired comparison baseline is empty");
    }
    if input.tasks.is_empty() {
        bail!("paired comparison has no tasks");
    }
    if input.outcomes.is_empty() {
        bail!("paired comparison has no outcomes");
    }
    if input.bootstrap_samples == 0 {
        bail!("bootstrap_samples must be positive");
    }
    if !(input.alpha > 0.0 && input.alpha < 1.0) {
        bail!("alpha must be between 0 and 1");
    }
    let mut seen = BTreeSet::new();
    for task in &input.tasks {
        if task.id.trim().is_empty() {
            bail!("paired comparison task id is empty");
        }
        if !seen.insert(task.id.clone()) {
            bail!("duplicate paired comparison task {}", task.id);
        }
    }
    for (task_id, rate) in &input.historical_pass_rates {
        if !(0.0..=1.0).contains(rate) {
            bail!("historical pass rate for {task_id} must be between 0 and 1");
        }
    }
    Ok(())
}

fn variant_names(outcomes: &[PairedOutcome]) -> Result<Vec<String>> {
    let mut names = BTreeSet::new();
    for outcome in outcomes {
        if outcome.variant.trim().is_empty() {
            bail!("paired comparison variant is empty");
        }
        names.insert(outcome.variant.clone());
    }
    Ok(names.into_iter().collect())
}

fn index_outcomes(
    outcomes: &[PairedOutcome],
    sampled: &BTreeSet<String>,
) -> Result<BTreeMap<(String, String, u8), bool>> {
    let mut indexed = BTreeMap::new();
    for outcome in outcomes {
        if !sampled.contains(&outcome.task_id) {
            continue;
        }
        let key = (
            outcome.variant.clone(),
            outcome.task_id.clone(),
            outcome.repetition,
        );
        if indexed.insert(key, outcome.passed).is_some() {
            bail!(
                "duplicate outcome for {} {} repetition {}",
                outcome.variant,
                outcome.task_id,
                outcome.repetition
            );
        }
    }
    Ok(indexed)
}

fn require_identical_task_ids(
    variants: &[String],
    sampled: &[String],
    indexed: &BTreeMap<(String, String, u8), bool>,
) -> Result<()> {
    for task_id in sampled {
        let mut expected: Option<BTreeSet<u8>> = None;
        for variant in variants {
            let repetitions: BTreeSet<u8> = indexed
                .keys()
                .filter(|(name, id, _)| name == variant && id == task_id)
                .map(|(_, _, repetition)| *repetition)
                .collect();
            if repetitions.is_empty() {
                bail!(
                    "variant {variant} is missing sampled task {task_id}; paired comparison requires identical task IDs"
                );
            }
            match &expected {
                None => expected = Some(repetitions),
                Some(previous) if previous != &repetitions => {
                    bail!(
                        "variant {variant} repetitions for {task_id} do not match the shared sample"
                    );
                }
                Some(_) => {}
            }
        }
    }
    Ok(())
}

fn assign_difficulty(
    tasks: &[PairedTask],
    historical: &BTreeMap<String, f64>,
    sampled: &[String],
) -> Result<BTreeMap<String, (String, String)>> {
    let by_id: BTreeMap<&str, &PairedTask> =
        tasks.iter().map(|task| (task.id.as_str(), task)).collect();
    let mut assigned = BTreeMap::new();
    for task_id in sampled {
        let task = by_id
            .get(task_id.as_str())
            .with_context(|| format!("sampled task {task_id} is not in the catalog"))?;
        if let Some(label) = task
            .difficulty
            .as_deref()
            .map(str::trim)
            .filter(|label| !label.is_empty())
        {
            assigned.insert(
                task_id.clone(),
                (label.to_ascii_lowercase(), "metadata".into()),
            );
            continue;
        }
        if let Some(rate) = historical.get(task_id) {
            assigned.insert(
                task_id.clone(),
                (
                    historical_bucket(*rate).into(),
                    "historical_pass_rate".into(),
                ),
            );
            continue;
        }
        assigned.insert(task_id.clone(), ("unknown".into(), "unknown".into()));
    }
    Ok(assigned)
}

fn historical_bucket(rate: f64) -> &'static str {
    if rate >= EASY_PASS_RATE {
        "easy"
    } else if rate >= MEDIUM_PASS_RATE {
        "medium"
    } else {
        "hard"
    }
}

fn pass_rate_for(
    variant: &str,
    task_ids: &[String],
    indexed: &BTreeMap<(String, String, u8), bool>,
) -> f64 {
    let mut passed = 0usize;
    let mut total = 0usize;
    for ((name, task_id, _), outcome) in indexed {
        if name == variant && task_ids.iter().any(|id| id == task_id) {
            total += 1;
            if *outcome {
                passed += 1;
            }
        }
    }
    if total == 0 {
        0.0
    } else {
        passed as f64 / total as f64
    }
}

fn task_pass_rate(
    variant: &str,
    task_id: &str,
    indexed: &BTreeMap<(String, String, u8), bool>,
) -> f64 {
    let mut passed = 0usize;
    let mut total = 0usize;
    for ((name, id, _), outcome) in indexed {
        if name == variant && id == task_id {
            total += 1;
            if *outcome {
                passed += 1;
            }
        }
    }
    if total == 0 {
        0.0
    } else {
        passed as f64 / total as f64
    }
}

fn paired_deltas(
    baseline: &str,
    variants: &[String],
    task_ids: &[String],
    indexed: &BTreeMap<(String, String, u8), bool>,
    seed: u64,
    bootstrap_samples: usize,
    alpha: f64,
) -> Result<Vec<PairedDeltaReport>> {
    let mut reports = Vec::new();
    for variant in variants {
        if variant == baseline {
            continue;
        }
        reports.push(paired_delta(
            baseline,
            variant,
            task_ids,
            indexed,
            seed,
            bootstrap_samples,
            alpha,
        )?);
    }
    Ok(reports)
}

fn paired_delta(
    baseline: &str,
    variant: &str,
    task_ids: &[String],
    indexed: &BTreeMap<(String, String, u8), bool>,
    seed: u64,
    bootstrap_samples: usize,
    alpha: f64,
) -> Result<PairedDeltaReport> {
    if task_ids.is_empty() {
        bail!("paired comparison stratum has no tasks");
    }
    let mut diffs = Vec::with_capacity(task_ids.len());
    for task_id in task_ids {
        diffs.push(
            task_pass_rate(variant, task_id, indexed) - task_pass_rate(baseline, task_id, indexed),
        );
    }
    let delta = diffs.iter().sum::<f64>() / diffs.len() as f64;
    let (ci_low, ci_high) = paired_bootstrap_ci(&diffs, seed, bootstrap_samples, alpha);
    let (mcnemar_b, mcnemar_c) = mcnemar_counts(baseline, variant, task_ids, indexed);
    let mcnemar_p = mcnemar_exact_p(mcnemar_b, mcnemar_c);
    let significant = ci_excludes_zero(ci_low, ci_high) && mcnemar_p < alpha;
    let summary = format_delta_summary(variant, baseline, delta, ci_low, ci_high, significant);
    Ok(PairedDeltaReport {
        variant: variant.into(),
        baseline: baseline.into(),
        delta,
        ci_low,
        ci_high,
        mcnemar_b,
        mcnemar_c,
        mcnemar_p,
        significant,
        summary,
    })
}

fn paired_bootstrap_ci(
    diffs: &[f64],
    seed: u64,
    bootstrap_samples: usize,
    alpha: f64,
) -> (f64, f64) {
    let mut rng = SplitMix64::new(seed ^ 0xA5A5_5A5A_0123_4567);
    let mut samples = Vec::with_capacity(bootstrap_samples);
    for _ in 0..bootstrap_samples {
        let mut sum = 0.0;
        for _ in 0..diffs.len() {
            let index = (rng.next_u64() as usize) % diffs.len();
            sum += diffs[index];
        }
        samples.push(sum / diffs.len() as f64);
    }
    samples.sort_by(|left, right| left.partial_cmp(right).unwrap_or(std::cmp::Ordering::Equal));
    let low = percentile(&samples, alpha / 2.0);
    let high = percentile(&samples, 1.0 - alpha / 2.0);
    (low, high)
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let rank = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[rank.min(sorted.len() - 1)]
}

fn ci_excludes_zero(low: f64, high: f64) -> bool {
    high < 0.0 || low > 0.0
}

fn mcnemar_counts(
    baseline: &str,
    variant: &str,
    task_ids: &[String],
    indexed: &BTreeMap<(String, String, u8), bool>,
) -> (u32, u32) {
    let mut b = 0u32;
    let mut c = 0u32;
    for task_id in task_ids {
        for ((name, id, repetition), baseline_passed) in indexed {
            if name != baseline || id != task_id {
                continue;
            }
            let Some(variant_passed) =
                indexed.get(&(variant.to_string(), task_id.clone(), *repetition))
            else {
                continue;
            };
            match (*baseline_passed, *variant_passed) {
                (false, true) => b = b.saturating_add(1),
                (true, false) => c = c.saturating_add(1),
                _ => {}
            }
        }
    }
    (b, c)
}

fn mcnemar_exact_p(b: u32, c: u32) -> f64 {
    let n = b.saturating_add(c);
    if n == 0 {
        return 1.0;
    }
    let k = b.min(c);
    let mut term = 0.5f64.powi(n as i32);
    let mut tail = term;
    for i in 1..=k {
        term *= (n - i + 1) as f64 / i as f64;
        tail += term;
    }
    (2.0 * tail).min(1.0)
}

fn format_delta_summary(
    variant: &str,
    baseline: &str,
    delta: f64,
    ci_low: f64,
    ci_high: f64,
    significant: bool,
) -> String {
    let verdict = if significant {
        "difference is significant"
    } else {
        "difference is not significant"
    };
    format!(
        "{variant} vs {baseline}: delta {delta:.3}, 95% CI [{ci_low:.3}, {ci_high:.3}]; {verdict}"
    )
}

fn stratum_reports(
    difficulty: &BTreeMap<String, (String, String)>,
    baseline: &str,
    variants: &[String],
    indexed: &BTreeMap<(String, String, u8), bool>,
    seed: u64,
    bootstrap_samples: usize,
    alpha: f64,
) -> Result<Vec<PairedStratumReport>> {
    let mut grouped: BTreeMap<String, (BTreeSet<String>, Vec<String>)> = BTreeMap::new();
    for (task_id, (label, source)) in difficulty {
        let entry = grouped
            .entry(label.clone())
            .or_insert_with(|| (BTreeSet::new(), Vec::new()));
        entry.0.insert(source.clone());
        entry.1.push(task_id.clone());
    }
    let mut reports = Vec::new();
    for (difficulty_label, (sources, mut task_ids)) in grouped {
        task_ids.sort();
        let difficulty_source = if sources.len() == 1 {
            sources
                .iter()
                .next()
                .cloned()
                .unwrap_or_else(|| "unknown".into())
        } else {
            "mixed".into()
        };
        let mut pass_rates = BTreeMap::new();
        for variant in variants {
            pass_rates.insert(variant.clone(), pass_rate_for(variant, &task_ids, indexed));
        }
        let stratum_seed = seed ^ difficulty_seed(&difficulty_label);
        reports.push(PairedStratumReport {
            difficulty: difficulty_label,
            difficulty_source,
            comparisons: paired_deltas(
                baseline,
                variants,
                &task_ids,
                indexed,
                stratum_seed,
                bootstrap_samples,
                alpha,
            )?,
            task_ids,
            pass_rates,
        });
    }
    Ok(reports)
}

fn difficulty_seed(label: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in label.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use codex_team::self_improvement::{
        parse_eval_matrix, run_eval_matrix, run_eval_matrix_files, EvalTrialProvider, HarnessCase,
        HarnessLane, HarnessVerdict, MatrixVerdict, TrialMeasurement, TrialQuery,
    };
    use std::collections::BTreeMap;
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

    fn paired_task(id: &str, difficulty: Option<&str>) -> PairedTask {
        PairedTask {
            id: id.into(),
            difficulty: difficulty.map(str::to_string),
        }
    }

    fn paired_outcome(variant: &str, task_id: &str, passed: bool) -> PairedOutcome {
        PairedOutcome {
            variant: variant.into(),
            task_id: task_id.into(),
            repetition: 0,
            passed,
        }
    }

    fn paired_input(
        seed: u64,
        sample_size: Option<usize>,
        tasks: Vec<PairedTask>,
        historical_pass_rates: BTreeMap<String, f64>,
        outcomes: Vec<PairedOutcome>,
    ) -> PairedComparisonInput {
        PairedComparisonInput {
            schema: PAIRED_COMPARISON_SCHEMA.into(),
            seed,
            sample_size,
            baseline: "eager".into(),
            tasks,
            historical_pass_rates,
            outcomes,
            bootstrap_samples: 400,
            alpha: 0.05,
        }
    }

    #[test]
    fn eval_matrix_paired_sample_is_identical_across_variants_for_a_fixed_seed() {
        let ids: Vec<String> = (0..12).map(|index| format!("task-{index:02}")).collect();
        let first = sample_shared_task_ids(&ids, Some(5), 11).unwrap();
        let second = sample_shared_task_ids(&ids, Some(5), 11).unwrap();
        let other = sample_shared_task_ids(&ids, Some(5), 12).unwrap();
        assert_eq!(first, second);
        assert_eq!(first.len(), 5);
        assert_ne!(first, other);
        let mut outcomes = Vec::new();
        for id in &ids {
            outcomes.push(paired_outcome("eager", id, true));
            outcomes.push(paired_outcome("thin", id, id.ends_with('0')));
        }
        let report = compare_harness_variants(&paired_input(
            11,
            Some(5),
            ids.iter().map(|id| paired_task(id, None)).collect(),
            BTreeMap::new(),
            outcomes,
        ))
        .unwrap();
        assert_eq!(report.sampled_task_ids, first);
        assert_eq!(report.variants.len(), 2);
        for variant in &report.variants {
            assert_eq!(variant.task_ids, first);
        }
        let again = compare_harness_variants(&paired_input(
            11,
            Some(5),
            ids.iter().map(|id| paired_task(id, None)).collect(),
            BTreeMap::new(),
            report_outcomes_from_ids(&ids),
        ))
        .unwrap();
        assert_eq!(again.sampled_task_ids, report.sampled_task_ids);
        assert_eq!(again.comparisons[0].delta, report.comparisons[0].delta);
        assert_eq!(again.comparisons[0].ci_low, report.comparisons[0].ci_low);
        assert_eq!(again.comparisons[0].ci_high, report.comparisons[0].ci_high);
    }

    fn report_outcomes_from_ids(ids: &[String]) -> Vec<PairedOutcome> {
        let mut outcomes = Vec::new();
        for id in ids {
            outcomes.push(paired_outcome("eager", id, true));
            outcomes.push(paired_outcome("thin", id, id.ends_with('0')));
        }
        outcomes
    }

    #[test]
    fn eval_matrix_paired_difficulty_uses_metadata_then_historical_buckets() {
        let tasks = vec![
            paired_task("meta-easy", Some("easy")),
            paired_task("hist-hard", None),
            paired_task("hist-medium", None),
            paired_task("unknown-task", None),
        ];
        let mut history = BTreeMap::new();
        history.insert("meta-easy".into(), 0.10);
        history.insert("hist-hard".into(), 0.20);
        history.insert("hist-medium".into(), 0.55);
        let outcomes = vec![
            paired_outcome("eager", "meta-easy", true),
            paired_outcome("thin", "meta-easy", true),
            paired_outcome("eager", "hist-hard", false),
            paired_outcome("thin", "hist-hard", false),
            paired_outcome("eager", "hist-medium", true),
            paired_outcome("thin", "hist-medium", false),
            paired_outcome("eager", "unknown-task", true),
            paired_outcome("thin", "unknown-task", true),
        ];
        let report =
            compare_harness_variants(&paired_input(3, None, tasks, history, outcomes)).unwrap();
        let stratum = |name: &str| {
            report
                .strata
                .iter()
                .find(|row| row.difficulty == name)
                .unwrap_or_else(|| panic!("missing stratum {name}"))
        };
        assert_eq!(stratum("easy").task_ids, vec!["meta-easy".to_string()]);
        assert_eq!(stratum("hard").task_ids, vec!["hist-hard".to_string()]);
        assert_eq!(stratum("medium").task_ids, vec!["hist-medium".to_string()]);
        assert_eq!(
            stratum("unknown").task_ids,
            vec!["unknown-task".to_string()]
        );
        assert_eq!(stratum("easy").difficulty_source, "metadata");
        assert_eq!(stratum("hard").difficulty_source, "historical_pass_rate");
        assert_eq!(stratum("unknown").difficulty_source, "unknown");
    }

    #[test]
    fn eval_matrix_paired_report_includes_stratum_rates_deltas_and_ci() {
        let tasks = vec![
            paired_task("easy-a", Some("easy")),
            paired_task("easy-b", Some("easy")),
            paired_task("hard-a", Some("hard")),
            paired_task("hard-b", Some("hard")),
        ];
        let outcomes = vec![
            paired_outcome("eager", "easy-a", true),
            paired_outcome("thin", "easy-a", true),
            paired_outcome("eager", "easy-b", true),
            paired_outcome("thin", "easy-b", false),
            paired_outcome("eager", "hard-a", false),
            paired_outcome("thin", "hard-a", true),
            paired_outcome("eager", "hard-b", false),
            paired_outcome("thin", "hard-b", true),
        ];
        let report =
            compare_harness_variants(&paired_input(5, None, tasks, BTreeMap::new(), outcomes))
                .unwrap();
        let easy = report
            .strata
            .iter()
            .find(|row| row.difficulty == "easy")
            .unwrap();
        let hard = report
            .strata
            .iter()
            .find(|row| row.difficulty == "hard")
            .unwrap();
        assert!((easy.pass_rates["eager"] - 1.0).abs() < 1e-12);
        assert!((easy.pass_rates["thin"] - 0.5).abs() < 1e-12);
        assert!((hard.pass_rates["eager"] - 0.0).abs() < 1e-12);
        assert!((hard.pass_rates["thin"] - 1.0).abs() < 1e-12);
        let easy_cmp = easy
            .comparisons
            .iter()
            .find(|row| row.variant == "thin")
            .unwrap();
        let hard_cmp = hard
            .comparisons
            .iter()
            .find(|row| row.variant == "thin")
            .unwrap();
        assert!((easy_cmp.delta + 0.5).abs() < 1e-12);
        assert!((hard_cmp.delta - 1.0).abs() < 1e-12);
        assert!(easy_cmp.ci_low <= easy_cmp.delta && easy_cmp.delta <= easy_cmp.ci_high);
        assert!(hard_cmp.ci_low <= hard_cmp.delta && hard_cmp.delta <= hard_cmp.ci_high);
        let overall = report
            .comparisons
            .iter()
            .find(|row| row.variant == "thin")
            .unwrap();
        assert!((overall.delta - 0.25).abs() < 1e-12);
        assert!(overall.ci_low <= overall.delta && overall.delta <= overall.ci_high);
        let markdown = render_paired_comparison_markdown(&report);
        assert!(markdown.contains("easy"));
        assert!(markdown.contains("hard"));
        assert!(markdown.contains("delta"));
        assert!(markdown.contains("95% CI"));
    }

    #[test]
    fn eval_matrix_paired_nonsignificant_difference_is_reported() {
        let mut tasks = Vec::new();
        let mut outcomes = Vec::new();
        for index in 0..8 {
            let id = format!("same-{index}");
            tasks.push(paired_task(&id, Some("medium")));
            outcomes.push(paired_outcome("eager", &id, index < 4));
            outcomes.push(paired_outcome("thin", &id, index < 4));
        }
        tasks.push(paired_task("flip-a", Some("medium")));
        tasks.push(paired_task("flip-b", Some("medium")));
        outcomes.push(paired_outcome("eager", "flip-a", false));
        outcomes.push(paired_outcome("thin", "flip-a", true));
        outcomes.push(paired_outcome("eager", "flip-b", true));
        outcomes.push(paired_outcome("thin", "flip-b", false));
        let report =
            compare_harness_variants(&paired_input(9, None, tasks, BTreeMap::new(), outcomes))
                .unwrap();
        let comparison = &report.comparisons[0];
        assert!((comparison.delta - 0.0).abs() < 1e-12);
        assert!(!comparison.significant);
        assert!(comparison.summary.contains("difference is not significant"));
        let markdown = render_paired_comparison_markdown(&report);
        assert!(markdown.contains("difference is not significant"));
    }

    #[test]
    fn eval_matrix_paired_clear_gain_is_significant() {
        let mut tasks = Vec::new();
        let mut outcomes = Vec::new();
        for index in 0..16 {
            let id = format!("gain-{index:02}");
            tasks.push(paired_task(&id, Some("hard")));
            outcomes.push(paired_outcome("eager", &id, false));
            outcomes.push(paired_outcome("thin", &id, true));
        }
        let report =
            compare_harness_variants(&paired_input(1, None, tasks, BTreeMap::new(), outcomes))
                .unwrap();
        let comparison = &report.comparisons[0];
        assert!((comparison.delta - 1.0).abs() < 1e-12);
        assert!(comparison.significant);
        assert!(!comparison.summary.contains("difference is not significant"));
        assert!(comparison.mcnemar_b == 16 && comparison.mcnemar_c == 0);
        assert!(comparison.mcnemar_p < 0.05);
    }

    #[test]
    fn eval_matrix_paired_rejects_unmatched_task_ids() {
        let tasks = vec![
            paired_task("shared-a", Some("easy")),
            paired_task("shared-b", Some("easy")),
        ];
        let outcomes = vec![
            paired_outcome("eager", "shared-a", true),
            paired_outcome("eager", "shared-b", true),
            paired_outcome("thin", "shared-a", true),
        ];
        let error =
            compare_harness_variants(&paired_input(4, None, tasks, BTreeMap::new(), outcomes))
                .unwrap_err()
                .to_string();
        assert!(
            error.contains("shared-b") || error.contains("identical"),
            "{error}"
        );
    }

    #[test]
    fn eval_matrix_paired_cli_compare_writes_report_without_touching_config() {
        let temp = tempfile::tempdir().unwrap();
        let config = temp.path().join("untouched.toml");
        fs::write(&config, "sandbox_mode = \"required\"\n").unwrap();
        let before = fs::read(&config).unwrap();
        let input_path = temp.path().join("paired.json");
        let json_out = temp.path().join("paired-report.json");
        let markdown_out = temp.path().join("paired-report.md");
        let input = serde_json::json!({
            "schema": "ca.eval-matrix-paired.v1",
            "seed": 2,
            "baseline": "eager",
            "tasks": [
                {"id": "cli-a", "difficulty": "easy"},
                {"id": "cli-b"}
            ],
            "historical_pass_rates": {"cli-b": 0.2},
            "outcomes": [
                {"variant": "eager", "task_id": "cli-a", "passed": true},
                {"variant": "thin", "task_id": "cli-a", "passed": true},
                {"variant": "eager", "task_id": "cli-b", "passed": false},
                {"variant": "thin", "task_id": "cli-b", "passed": false}
            ]
        });
        fs::write(&input_path, serde_json::to_vec(&input).unwrap()).unwrap();
        let cli = parse_eval_matrix_cli([
            "ca eval-matrix",
            "compare",
            "--input",
            input_path.to_str().unwrap(),
            "--json-out",
            json_out.to_str().unwrap(),
            "--markdown-out",
            markdown_out.to_str().unwrap(),
        ])
        .unwrap();
        assert_eq!(run_eval_matrix_cli(cli), 0);
        let report: PairedComparisonReport =
            serde_json::from_slice(&fs::read(&json_out).unwrap()).unwrap();
        assert_eq!(report.schema, PAIRED_COMPARISON_REPORT_SCHEMA);
        assert_eq!(
            report.sampled_task_ids,
            vec!["cli-a".to_string(), "cli-b".to_string()]
        );
        let markdown = fs::read_to_string(&markdown_out).unwrap();
        assert!(markdown.contains("difference is not significant"));
        assert!(markdown.contains("hard"));
        assert_eq!(fs::read(&config).unwrap(), before);
        assert!(!report.config_written);
        assert_eq!(report.disposition, "measurement-only");
    }

    fn reviewed_session_fixture() -> crate::session::SessionV2 {
        let user = crate::app::Message {
            retrieved_spans: Some(Vec::new()),
            role: crate::app::Role::User,
            content: "write two files".into(),
            tool_calls: None,
            thinking: None,
            timestamp: chrono::Utc::now(),
            response_items: Vec::new(),
        };
        let assistant = crate::app::Message {
            retrieved_spans: Some(Vec::new()),
            role: crate::app::Role::Assistant,
            content: String::new(),
            tool_calls: Some(vec![
                crate::app::ToolCall {
                    observation: None,
                    output_source: None,
                    id: "call_1".into(),
                    name: "write_file".into(),
                    arguments: "{\"path\":\"notes.txt\",\"content\":\"hello\"}".into(),
                    arguments_retrieved_spans: Vec::new(),
                    status: crate::app::ToolStatus::Done,
                    output: Some("wrote notes.txt".into()),
                    started_at: None,
                },
                crate::app::ToolCall {
                    observation: None,
                    output_source: None,
                    id: "call_2".into(),
                    name: "write_file".into(),
                    arguments: "{\"path\":\"other.txt\",\"content\":\"world\"}".into(),
                    arguments_retrieved_spans: Vec::new(),
                    status: crate::app::ToolStatus::Done,
                    output: Some("wrote other.txt".into()),
                    started_at: None,
                },
            ]),
            thinking: None,
            timestamp: chrono::Utc::now(),
            response_items: Vec::new(),
        };
        let follow = crate::app::Message {
            retrieved_spans: Some(Vec::new()),
            role: crate::app::Role::Assistant,
            content: "wrote the files".into(),
            tool_calls: None,
            thinking: None,
            timestamp: chrono::Utc::now(),
            response_items: Vec::new(),
        };
        crate::session::SessionV4::new(
            "reviewed regression",
            ".",
            "fixture",
            "fixture-model",
            vec![user, assistant, follow],
        )
    }

    #[test]
    fn eval_matrix_reviewed_session_capture_requires_reviewed_flag() {
        let session = reviewed_session_fixture();
        let error = capture_failed_session_fixture(&session)
            .unwrap_err()
            .to_string();
        assert!(error.contains("session is not marked failed"), "{error}");
        let fixture = capture_reviewed_session_fixture(&session).unwrap();
        assert!(!fixture.failed);
        assert_eq!(fixture.steps.len(), 2);
        let expected = expectations_from_fixture(&fixture);
        assert_eq!(expected.expected_tool_sequence.len(), 2);
        assert_eq!(expected.expected_tool_sequence[0].name, "write_file");
        assert_eq!(expected.final_files.len(), 2);
    }

    #[test]
    fn eval_matrix_reviewed_session_capture_redacts_secrets_in_fixture_and_expectations() {
        let mut session = reviewed_session_fixture();
        session.messages[0].content =
            "write two files\napi_key=super-secret-token\nAuthorization: Bearer abc.def".into();
        session.messages[1].tool_calls.as_mut().unwrap()[0].arguments =
            "{\"path\":\"notes.txt\",\"content\":\"hello api_key=sk-live-secret\"}".into();
        let fixture = capture_reviewed_session_fixture(&session).unwrap();
        let expected = expectations_from_fixture(&fixture);
        let temp = tempfile::tempdir().unwrap();
        let fixture_path = temp.path().join("reviewed.regression.json");
        let expectations_path = temp.path().join("reviewed.regression.expectations.json");
        write_failed_session_fixture(&fixture_path, &fixture).unwrap();
        write_reviewed_expectations(&expectations_path, &expected).unwrap();
        let written_fixture = fs::read_to_string(&fixture_path).unwrap();
        let written_expectations = fs::read_to_string(&expectations_path).unwrap();
        for secret in ["super-secret-token", "abc.def", "sk-live-secret"] {
            assert!(
                !written_fixture.contains(secret),
                "fixture leaked {secret}: {written_fixture}"
            );
            assert!(
                !written_expectations.contains(secret),
                "expectations leaked {secret}: {written_expectations}"
            );
        }
        assert!(written_fixture.contains("[REDACTED]"));
    }

    #[test]
    fn eval_matrix_reviewed_session_replay_checks_editable_expectations() {
        let session = reviewed_session_fixture();
        let fixture = capture_reviewed_session_fixture(&session).unwrap();
        let replay = replay_failed_session_fixture(&fixture).unwrap();
        assert!(replay.passed, "{:?}", replay.failure_message());
        let mut expected = expectations_from_fixture(&fixture);
        let passed = check_reviewed_expectations(&fixture, &expected, None).unwrap();
        assert!(passed.passed, "{}", passed.failure_message());
        expected.forbidden_tools.push("write_file".into());
        let failed = check_reviewed_expectations(&fixture, &expected, None).unwrap();
        assert!(!failed.passed);
        assert!(failed
            .failure_message()
            .contains("forbidden tool write_file"));
        expected.forbidden_tools.clear();
        expected.expected_tool_sequence[0].name = "read_file".into();
        let sequence = check_reviewed_expectations(&fixture, &expected, None).unwrap();
        assert!(!sequence.passed);
        assert!(sequence
            .failure_message()
            .contains("expected tool sequence"));
    }

    #[test]
    fn eval_matrix_reviewed_session_mutate_fails_each_tool_call_mutant() {
        let session = reviewed_session_fixture();
        let fixture = capture_reviewed_session_fixture(&session).unwrap();
        let expected = expectations_from_fixture(&fixture);
        let report = check_fixture_mutations(&fixture, &expected).unwrap();
        assert!(report.passed, "{}", report.failure_message());
        assert!(report.mutants_checked >= 4, "{}", report.mutants_checked);
        assert!(report.survivors.is_empty());
    }

    #[test]
    fn eval_matrix_reviewed_session_mutate_reports_surviving_weak_fixture() {
        let session = reviewed_session_fixture();
        let fixture = capture_reviewed_session_fixture(&session).unwrap();
        let mut weak = expectations_from_fixture(&fixture);
        weak.expected_tool_results.clear();
        weak.final_files.clear();
        let report = check_fixture_mutations(&fixture, &weak).unwrap();
        assert!(!report.passed);
        assert!(!report.survivors.is_empty());
        assert!(report.failure_message().contains("weak fixture"));
        assert!(report.failure_message().contains("mutant survived"));
    }

    #[test]
    fn eval_matrix_reviewed_session_cli_capture_and_mutate() {
        let temp = tempfile::tempdir().unwrap();
        let session = reviewed_session_fixture();
        let session_path = temp.path().join("session.json");
        fs::write(&session_path, serde_json::to_vec(&session).unwrap()).unwrap();
        let fixture_path = temp.path().join("reviewed.regression.json");
        let capture = parse_eval_matrix_cli([
            "ca eval-matrix",
            "capture",
            "--session-file",
            session_path.to_str().unwrap(),
            "--reviewed",
            "--out",
            fixture_path.to_str().unwrap(),
        ])
        .unwrap();
        assert_eq!(run_eval_matrix_cli(capture), 0);
        let expectations_path = default_expectations_path(&fixture_path);
        assert!(fixture_path.is_file());
        assert!(expectations_path.is_file());
        let replay = parse_eval_matrix_cli([
            "ca eval-matrix",
            "replay",
            "--fixture",
            fixture_path.to_str().unwrap(),
            "--mutate",
        ])
        .unwrap();
        assert_eq!(run_eval_matrix_cli(replay), 0);

        let denied = parse_eval_matrix_cli([
            "ca eval-matrix",
            "capture",
            "--session-file",
            session_path.to_str().unwrap(),
            "--out",
            fixture_path.to_str().unwrap(),
        ])
        .unwrap();
        assert_eq!(run_eval_matrix_cli(denied), 1);
    }

    #[test]
    fn eval_matrix_reviewed_session_cli_loads_session_id_from_sessions_dir() {
        let temp = tempfile::tempdir().unwrap();
        let sessions = temp.path().join("sessions");
        fs::create_dir_all(&sessions).unwrap();
        let mut session = reviewed_session_fixture();
        let store = crate::session::SessionStore::new(&sessions);
        store.save(&mut session).unwrap();
        let fixture_path = temp.path().join("from-id.regression.json");
        let capture = parse_eval_matrix_cli([
            "ca eval-matrix",
            "capture",
            "--session",
            &session.id.to_string(),
            "--sessions-dir",
            sessions.to_str().unwrap(),
            "--reviewed",
            "--out",
            fixture_path.to_str().unwrap(),
        ])
        .unwrap();
        assert_eq!(run_eval_matrix_cli(capture), 0);
        let loaded = load_failed_session_fixture(&fixture_path).unwrap();
        assert_eq!(loaded.session_id, session.id.to_string());
        assert!(!loaded.failed);
    }
}
