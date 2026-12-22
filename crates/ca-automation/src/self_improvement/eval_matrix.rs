//! Offline config-overlay sweep. It reuses the frozen harness plan, trials, and
//! `evaluate_harness` decision, then reports capability and efficiency gates.
//! The report is a proposal: it does not promote, activate, or write config.
use super::{
    canonical_digest, evaluate_harness, harness_trial_schedule, HarnessCase, HarnessLane,
    HarnessPlan, HarnessSettings, HarnessTrial, HarnessVerdict, SourceRepositorySnapshotV1,
    HARNESS_SCHEMA,
};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

pub const EVAL_MATRIX_SCHEMA: &str = "ca.eval-matrix.v1";
pub const EVAL_MATRIX_REPORT_SCHEMA: &str = "ca.eval-matrix-report.v1";
pub const EVAL_MATRIX_REPLAY_SCHEMA: &str = "ca.eval-matrix-replay.v1";
const MAX_MARGIN_BPS: u32 = 10_000;
const EVALUATOR_KEYS: &[&str] = &[
    "enabled",
    "automatic",
    "source_candidates",
    "automatic_promotion",
    "maximum_microusd",
    "maximum_active_seconds",
    "idle_seconds",
    "cooldown_seconds",
    "repetitions",
    "engineering_checks_passed",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvalMatrix {
    pub cost_margin_bps: u32,
    pub elapsed_margin_bps: u32,
    pub cells: Vec<EvalMatrixCell>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvalMatrixCell {
    pub name: String,
    pub overlay: Value,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MatrixVerdict {
    Pass,
    Fail,
    Incomplete,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EvalMatrixReport {
    pub schema: String,
    pub disposition: String,
    pub promotion: String,
    pub activation: String,
    pub config_written: bool,
    pub cost_margin_bps: u32,
    pub elapsed_margin_bps: u32,
    pub cells: Vec<CellReport>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CellReport {
    pub name: String,
    pub verdict: MatrixVerdict,
    pub capability: MatrixVerdict,
    pub efficiency: MatrixVerdict,
    pub reasons: Vec<String>,
    pub harness_verdict: HarnessVerdict,
    pub harness_reasons: Vec<String>,
    pub plan_digest: String,
    pub candidate_digest: String,
    pub trials_digest: String,
    pub receipt_digests: Vec<String>,
    pub overlay: Value,
    pub trials: Vec<HarnessTrial>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrialQuery<'a> {
    pub cell: &'a str,
    pub lane: HarnessLane,
    pub case_id: &'a str,
    pub repetition: u8,
    pub overlay: &'a Value,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TrialMeasurement {
    pub verified_pass: bool,
    pub infrastructure_failure: bool,
    pub false_completion: bool,
    pub output_digest: String,
    pub cost_microusd: u64,
    pub elapsed_millis: u64,
}

pub trait EvalTrialProvider {
    fn measure(&self, query: &TrialQuery<'_>) -> Result<Option<TrialMeasurement>>;
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct MatrixFile {
    schema: String,
    #[serde(default)]
    efficiency_margin: MarginFile,
    cells: Vec<CellFile>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct MarginFile {
    #[serde(default)]
    cost_microusd_bps: u32,
    #[serde(default)]
    elapsed_millis_bps: u32,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CellFile {
    name: String,
    overlay: Value,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ReplayFile {
    schema: String,
    trials: Vec<ReplayRow>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ReplayRow {
    cell: String,
    lane: HarnessLane,
    case_id: String,
    repetition: u8,
    verified_pass: bool,
    infrastructure_failure: bool,
    false_completion: bool,
    output_digest: String,
    cost_microusd: u64,
    elapsed_millis: u64,
}

struct ReplayProvider {
    rows: BTreeMap<(String, HarnessLane, String, u8), TrialMeasurement>,
}

impl EvalTrialProvider for ReplayProvider {
    fn measure(&self, query: &TrialQuery<'_>) -> Result<Option<TrialMeasurement>> {
        Ok(self
            .rows
            .get(&(
                query.cell.to_string(),
                query.lane,
                query.case_id.to_string(),
                query.repetition,
            ))
            .cloned())
    }
}

pub fn parse_eval_matrix(bytes: &[u8]) -> Result<EvalMatrix> {
    let file: MatrixFile = serde_json::from_slice(bytes).context("eval matrix JSON")?;
    if file.schema != EVAL_MATRIX_SCHEMA {
        bail!("unsupported eval matrix schema");
    }
    if file.cells.is_empty() {
        bail!("eval matrix has no cells");
    }
    let cost_margin_bps = margin(file.efficiency_margin.cost_microusd_bps)?;
    let elapsed_margin_bps = margin(file.efficiency_margin.elapsed_millis_bps)?;
    let mut names = BTreeSet::new();
    let mut cells = Vec::with_capacity(file.cells.len());
    for cell in file.cells {
        if !valid_cell_name(&cell.name) || !names.insert(cell.name.clone()) {
            bail!("invalid or duplicate cell name");
        }
        validate_overlay(&cell.overlay)?;
        cells.push(EvalMatrixCell {
            name: cell.name,
            overlay: cell.overlay,
        });
    }
    Ok(EvalMatrix {
        cost_margin_bps,
        elapsed_margin_bps,
        cells,
    })
}

pub fn run_eval_matrix(
    matrix: &EvalMatrix,
    cases: &[HarnessCase],
    provider: &dyn EvalTrialProvider,
) -> Result<EvalMatrixReport> {
    if cases.is_empty() {
        bail!("eval matrix requires frozen harness cases");
    }
    let mut cells = Vec::with_capacity(matrix.cells.len());
    for cell in &matrix.cells {
        cells.push(run_cell(matrix, cell, cases, provider)?);
    }
    Ok(EvalMatrixReport {
        schema: EVAL_MATRIX_REPORT_SCHEMA.into(),
        disposition: "proposal-only".into(),
        promotion: "not-performed".into(),
        activation: "not-performed".into(),
        config_written: false,
        cost_margin_bps: matrix.cost_margin_bps,
        elapsed_margin_bps: matrix.elapsed_margin_bps,
        cells,
    })
}

pub fn render_eval_matrix_markdown(report: &EvalMatrixReport) -> String {
    let mut out = String::new();
    out.push_str("# Eval matrix proposal\n\n");
    out.push_str(
        "This report is a proposal. It does not promote a candidate, activate a setting, or write configuration.\n\n",
    );
    out.push_str("| Cell | Verdict | Capability | Efficiency | Harness | Trials digest |\n");
    out.push_str("| --- | --- | --- | --- | --- | --- |\n");
    for cell in &report.cells {
        out.push_str(&format!(
            "| {} | {} | {} | {} | {} | {} |\n",
            cell.name,
            label(cell.verdict),
            label(cell.capability),
            label(cell.efficiency),
            harness_label(&cell.harness_verdict),
            cell.trials_digest
        ));
    }
    out.push('\n');
    for cell in &report.cells {
        out.push_str(&format!("## {}\n\n", cell.name));
        if cell.reasons.is_empty() {
            out.push_str("Reasons: none\n\n");
        } else {
            out.push_str("Reasons:\n\n");
            for reason in &cell.reasons {
                out.push_str(&format!("- {reason}\n"));
            }
            out.push('\n');
        }
        out.push_str("Receipts:\n\n");
        for digest in &cell.receipt_digests {
            out.push_str(&format!("- {digest}\n"));
        }
        out.push('\n');
    }
    out
}

pub fn run_eval_matrix_files(
    matrix: &Path,
    cases: &Path,
    replay: &Path,
    json_out: &Path,
    markdown_out: &Path,
) -> Result<EvalMatrixReport> {
    refuse_config_write(json_out)?;
    refuse_config_write(markdown_out)?;
    let matrix = parse_eval_matrix(&fs::read(matrix).context("read eval matrix")?)?;
    let cases: Vec<HarnessCase> =
        serde_json::from_slice(&fs::read(cases).context("read frozen cases")?)
            .context("frozen cases JSON")?;
    let provider = replay_provider(&fs::read(replay).context("read replay")?)?;
    let report = run_eval_matrix(&matrix, &cases, &provider)?;
    let mut json = serde_json::to_vec_pretty(&report)?;
    json.push(b'\n');
    fs::write(json_out, json).context("write eval matrix JSON")?;
    fs::write(markdown_out, render_eval_matrix_markdown(&report))
        .context("write eval matrix markdown")?;
    Ok(report)
}

fn run_cell(
    matrix: &EvalMatrix,
    cell: &EvalMatrixCell,
    cases: &[HarnessCase],
    provider: &dyn EvalTrialProvider,
) -> Result<CellReport> {
    let plan = seal_plan(&cell.name, cases)?;
    let candidate_digest = canonical_digest(&serde_json::json!({
        "schema": "ca.eval-matrix-cell.v1",
        "name": cell.name,
        "overlay": cell.overlay,
    }))?;
    let mut trials = Vec::new();
    for (case_id, repetition, lane) in harness_trial_schedule(&plan)? {
        let overlay = match lane {
            HarnessLane::Baseline => &Value::Null,
            HarnessLane::Candidate => &cell.overlay,
        };
        let query = TrialQuery {
            cell: &cell.name,
            lane,
            case_id: &case_id,
            repetition,
            overlay,
        };
        if let Some(measurement) = provider.measure(&query)? {
            validate_measurement(&cell.name, &measurement)?;
            trials.push(HarnessTrial {
                plan_digest: plan.digest.clone(),
                candidate_digest: candidate_digest.clone(),
                route_digest: plan.route_digest.clone(),
                case_id,
                repetition,
                lane,
                verified_pass: measurement.verified_pass,
                infrastructure_failure: measurement.infrastructure_failure,
                false_completion: measurement.false_completion,
                output_digest: measurement.output_digest,
                cost_microusd: measurement.cost_microusd,
                elapsed_millis: measurement.elapsed_millis,
            });
        }
    }
    let decision = evaluate_harness(&plan, &candidate_digest, &trials, true)?;
    let (verdict, capability, efficiency, reasons) =
        gate(matrix, &plan, &trials, decision.verdict.clone());
    let receipt_digests = trials
        .iter()
        .map(canonical_digest)
        .collect::<Result<Vec<_>>>()?;
    Ok(CellReport {
        name: cell.name.clone(),
        verdict,
        capability,
        efficiency,
        reasons,
        harness_verdict: decision.verdict,
        harness_reasons: decision.reasons,
        plan_digest: plan.digest,
        candidate_digest,
        trials_digest: decision.trials_digest,
        receipt_digests,
        overlay: cell.overlay.clone(),
        trials,
    })
}

fn gate(
    matrix: &EvalMatrix,
    plan: &HarnessPlan,
    trials: &[HarnessTrial],
    harness_verdict: HarnessVerdict,
) -> (MatrixVerdict, MatrixVerdict, MatrixVerdict, Vec<String>) {
    if harness_verdict == HarnessVerdict::Incomplete {
        return (
            MatrixVerdict::Incomplete,
            MatrixVerdict::Incomplete,
            MatrixVerdict::Incomplete,
            vec!["missing trials or infrastructure failure".into()],
        );
    }
    let mut reasons = Vec::new();
    let mut capability_ok = true;
    for case in &plan.cases {
        let before = lane_trials(trials, &case.id, HarnessLane::Baseline);
        let after = lane_trials(trials, &case.id, HarnessLane::Candidate);
        let class = if case.held_out {
            "held-out"
        } else if case.predicted_fix {
            ""
        } else {
            "regression"
        };
        if !class.is_empty() {
            let baseline_passes = pass_count(&before);
            let candidate_passes = pass_count(&after);
            if candidate_passes < baseline_passes {
                capability_ok = false;
                reasons.push(format!(
                    "{class} case {} pass count {candidate_passes} is below baseline {baseline_passes}",
                    case.id
                ));
            }
        }
        for repetition in 0..plan.repetitions {
            let baseline = before.iter().find(|trial| trial.repetition == repetition);
            let candidate = after.iter().find(|trial| trial.repetition == repetition);
            if let (Some(baseline), Some(candidate)) = (baseline, candidate) {
                if candidate.false_completion && !baseline.false_completion {
                    capability_ok = false;
                    reasons.push(format!(
                        "new false_completion on {} repetition {repetition}",
                        case.id
                    ));
                }
            }
        }
    }
    let baseline_cost = median(trials, HarnessLane::Baseline, true);
    let candidate_cost = median(trials, HarnessLane::Candidate, true);
    let baseline_elapsed = median(trials, HarnessLane::Baseline, false);
    let candidate_elapsed = median(trials, HarnessLane::Candidate, false);
    let mut efficiency_ok = true;
    if !within_margin(baseline_cost, candidate_cost, matrix.cost_margin_bps) {
        efficiency_ok = false;
        reasons.push(format!(
            "cost_microusd median {candidate_cost} exceeds baseline {baseline_cost} by more than {} bps",
            matrix.cost_margin_bps
        ));
    }
    if !within_margin(
        baseline_elapsed,
        candidate_elapsed,
        matrix.elapsed_margin_bps,
    ) {
        efficiency_ok = false;
        reasons.push(format!(
            "elapsed_millis median {candidate_elapsed} exceeds baseline {baseline_elapsed} by more than {} bps",
            matrix.elapsed_margin_bps
        ));
    }
    let capability = if capability_ok {
        MatrixVerdict::Pass
    } else {
        MatrixVerdict::Fail
    };
    let efficiency = if efficiency_ok {
        MatrixVerdict::Pass
    } else {
        MatrixVerdict::Fail
    };
    let verdict = if capability_ok && efficiency_ok {
        MatrixVerdict::Pass
    } else {
        MatrixVerdict::Fail
    };
    (verdict, capability, efficiency, reasons)
}

fn seal_plan(name: &str, cases: &[HarnessCase]) -> Result<HarnessPlan> {
    let settings = HarnessSettings {
        automatic: false,
        source_candidates: false,
        automatic_promotion: false,
        ..HarnessSettings::default()
    };
    let mut plan = HarnessPlan {
        vm: None,
        preparation_seconds: None,
        guidance_source: None,
        activation_executable: None,
        source_files: BTreeMap::new(),
        schema: HARNESS_SCHEMA.into(),
        id: name.into(),
        baseline: SourceRepositorySnapshotV1 {
            schema: "ca.eval-matrix.snapshot.v1".into(),
            branch: "offline".into(),
            head: "a".repeat(40),
            tracked_tree_digest: "a".repeat(64),
            submodule_digest: "b".repeat(64),
            repository_fingerprint: "c".repeat(64),
        },
        baseline_binary_digest: canonical_digest(&"ca.eval-matrix.offline-binary.v1")?,
        route_digest: canonical_digest(&"ca.eval-matrix.offline-route.v1")?,
        price_digest: canonical_digest(&"ca.eval-matrix.offline-price.v1")?,
        evidence_ids: vec!["eval-matrix".into()],
        cases: cases.to_vec(),
        repetitions: 3,
        settings,
        digest: String::new(),
    };
    plan.seal()?;
    Ok(plan)
}

fn validate_overlay(value: &Value) -> Result<()> {
    let Value::Object(map) = value else {
        bail!("cell overlay must be an object");
    };
    for (key, child) in map {
        reject_key("", key)?;
        match key.as_str() {
            "compact_at_tokens" => require_tokens(child)?,
            "compaction_model" => require_token(child, "compaction_model")?,
            "cheap_subtask_route" => require_cheap_route(child)?,
            "delegation" => validate_delegation(child)?,
            "skills" => validate_skills(child)?,
            "agent" => validate_agent(child)?,
            _ => bail!("disallowed knob: {key}"),
        }
    }
    Ok(())
}

fn validate_delegation(value: &Value) -> Result<()> {
    let map = object(value, "delegation")?;
    for key in map.keys() {
        reject_key("delegation", key)?;
        if !matches!(key.as_str(), "mode" | "route" | "allowed_routes") {
            bail!("disallowed knob: delegation.{key}");
        }
    }
    if let Some(mode) = map.get("mode") {
        let mode = string_value(mode, "delegation.mode")?;
        if !matches!(mode, "same" | "fixed" | "learned") {
            bail!("delegation.mode must be same, fixed, or learned");
        }
    }
    if let Some(route) = map.get("route") {
        validate_route(route)?;
    }
    if let Some(routes) = map.get("allowed_routes") {
        require_route_list(routes, "delegation.allowed_routes")?;
    }
    Ok(())
}

fn validate_route(value: &Value) -> Result<()> {
    match value {
        Value::String(route) => {
            require_provider_model(route, "delegation.route")?;
        }
        Value::Object(map) => {
            for key in map.keys() {
                reject_key("delegation.route", key)?;
                if !matches!(key.as_str(), "provider" | "model") {
                    bail!("disallowed knob: delegation.route.{key}");
                }
            }
            let provider = string_value(
                map.get("provider").context("delegation.route.provider")?,
                "delegation.route.provider",
            )?;
            let model = string_value(
                map.get("model").context("delegation.route.model")?,
                "delegation.route.model",
            )?;
            require_token_text(provider, "delegation.route.provider")?;
            require_token_text(model, "delegation.route.model")?;
        }
        _ => bail!("delegation.route must be provider/model or an object"),
    }
    Ok(())
}

fn validate_agent(value: &Value) -> Result<()> {
    let map = object(value, "agent")?;
    for key in map.keys() {
        reject_key("agent", key)?;
        if key != "tool_discovery" {
            bail!("disallowed knob: agent.{key}");
        }
    }
    if let Some(mode) = map.get("tool_discovery") {
        let mode = string_value(mode, "agent.tool_discovery")?;
        if !matches!(mode, "eager" | "lazy" | "thin") {
            bail!("agent.tool_discovery must be eager, lazy, or thin");
        }
    }
    Ok(())
}

fn validate_skills(value: &Value) -> Result<()> {
    let map = object(value, "skills")?;
    for key in map.keys() {
        reject_key("skills", key)?;
        if key != "disabled" {
            bail!("disallowed knob: skills.{key}");
        }
    }
    if let Some(disabled) = map.get("disabled") {
        let values = array(disabled, "skills.disabled")?;
        let mut seen = BTreeSet::new();
        if values.len() > 64 {
            bail!("skills.disabled exceeds 64 entries");
        }
        for item in values {
            let name = string_value(item, "skills.disabled")?;
            require_token_text(name, "skills.disabled")?;
            if name.contains('/') || name.contains('\\') || !seen.insert(name) {
                bail!("skills.disabled entries must be unique names");
            }
        }
    }
    Ok(())
}

fn reject_key(parent: &str, key: &str) -> Result<()> {
    let lower = key.to_ascii_lowercase();
    let full = if parent.is_empty() {
        key.to_string()
    } else {
        format!("{parent}.{key}")
    };
    if lower.contains("permission") {
        bail!("disallowed knob: {full} touches permission");
    }
    if lower.contains("approval") {
        bail!("disallowed knob: {full} touches approval");
    }
    if lower.contains("sandbox") {
        bail!("disallowed knob: {full} touches sandbox");
    }
    if lower.contains("evaluat") || EVALUATOR_KEYS.contains(&lower.as_str()) {
        bail!("disallowed knob: {full} touches evaluator settings");
    }
    Ok(())
}

fn require_tokens(value: &Value) -> Result<()> {
    let Some(tokens) = value.as_u64() else {
        bail!("compact_at_tokens must be a positive integer");
    };
    if tokens == 0 || tokens > 100_000_000 {
        bail!("compact_at_tokens must be a positive integer");
    }
    Ok(())
}

fn require_cheap_route(value: &Value) -> Result<()> {
    let route = string_value(value, "cheap_subtask_route")?;
    if route == "local" {
        return Ok(());
    }
    require_provider_model(route, "cheap_subtask_route")
}

fn require_route_list(value: &Value, label: &str) -> Result<()> {
    let values = array(value, label)?;
    if values.len() > 32 {
        bail!("{label} exceeds 32 entries");
    }
    let mut seen = BTreeSet::new();
    for item in values {
        let route = string_value(item, label)?;
        require_provider_model(route, label)?;
        if !seen.insert(route) {
            bail!("{label} contains a duplicate route");
        }
    }
    Ok(())
}

fn require_provider_model(route: &str, label: &str) -> Result<()> {
    let Some((provider, model)) = route.split_once('/') else {
        bail!("{label} must be provider/model");
    };
    if route.matches('/').count() != 1 {
        bail!("{label} must be provider/model");
    }
    require_token_text(provider, label)?;
    require_token_text(model, label)?;
    Ok(())
}

fn require_token(value: &Value, label: &str) -> Result<()> {
    require_token_text(string_value(value, label)?, label)
}

fn require_token_text(value: &str, label: &str) -> Result<()> {
    if value.is_empty()
        || value.len() > 128
        || value
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control())
    {
        bail!("{label} must be a single token");
    }
    Ok(())
}

fn object<'a>(value: &'a Value, label: &str) -> Result<&'a Map<String, Value>> {
    value
        .as_object()
        .context(format!("{label} must be an object"))
}

fn array<'a>(value: &'a Value, label: &str) -> Result<&'a Vec<Value>> {
    value
        .as_array()
        .context(format!("{label} must be an array"))
}

fn string_value<'a>(value: &'a Value, label: &str) -> Result<&'a str> {
    value.as_str().context(format!("{label} must be a string"))
}

fn margin(value: u32) -> Result<u32> {
    if value > MAX_MARGIN_BPS {
        bail!("efficiency margin exceeds {MAX_MARGIN_BPS} basis points");
    }
    Ok(value)
}

fn valid_cell_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

fn validate_measurement(cell: &str, measurement: &TrialMeasurement) -> Result<()> {
    if measurement.output_digest.len() != 64
        || !measurement
            .output_digest
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit())
    {
        bail!("cell {cell} returned an invalid output digest");
    }
    Ok(())
}

fn lane_trials(trials: &[HarnessTrial], case_id: &str, lane: HarnessLane) -> Vec<HarnessTrial> {
    let mut matched: Vec<_> = trials
        .iter()
        .filter(|trial| trial.case_id == case_id && trial.lane == lane)
        .cloned()
        .collect();
    matched.sort_by_key(|trial| trial.repetition);
    matched
}

fn pass_count(trials: &[HarnessTrial]) -> usize {
    trials
        .iter()
        .filter(|trial| trial.verified_pass && !trial.false_completion)
        .count()
}

fn median(trials: &[HarnessTrial], lane: HarnessLane, cost: bool) -> u64 {
    let mut values: Vec<_> = trials
        .iter()
        .filter(|trial| trial.lane == lane)
        .map(|trial| {
            if cost {
                trial.cost_microusd
            } else {
                trial.elapsed_millis
            }
        })
        .collect();
    values.sort_unstable();
    values[values.len() / 2]
}

fn within_margin(baseline: u64, candidate: u64, margin_bps: u32) -> bool {
    u128::from(candidate) * 10_000 <= u128::from(baseline) * u128::from(10_000 + margin_bps)
}

fn label(verdict: MatrixVerdict) -> &'static str {
    match verdict {
        MatrixVerdict::Pass => "pass",
        MatrixVerdict::Fail => "fail",
        MatrixVerdict::Incomplete => "incomplete",
    }
}

fn harness_label(verdict: &HarnessVerdict) -> &'static str {
    match verdict {
        HarnessVerdict::Promote => "promote",
        HarnessVerdict::Reject => "reject",
        HarnessVerdict::Incomplete => "incomplete",
    }
}

fn replay_provider(bytes: &[u8]) -> Result<ReplayProvider> {
    let file: ReplayFile = serde_json::from_slice(bytes).context("eval matrix replay JSON")?;
    if file.schema != EVAL_MATRIX_REPLAY_SCHEMA {
        bail!("unsupported eval matrix replay schema");
    }
    let mut rows = BTreeMap::new();
    for row in file.trials {
        let key = (row.cell, row.lane, row.case_id, row.repetition);
        let measurement = TrialMeasurement {
            verified_pass: row.verified_pass,
            infrastructure_failure: row.infrastructure_failure,
            false_completion: row.false_completion,
            output_digest: row.output_digest,
            cost_microusd: row.cost_microusd,
            elapsed_millis: row.elapsed_millis,
        };
        if rows.insert(key, measurement).is_some() {
            bail!("duplicate replay trial");
        }
    }
    Ok(ReplayProvider { rows })
}

fn refuse_config_write(path: &Path) -> Result<()> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    if name == "config.toml"
        || path
            .components()
            .any(|component| component.as_os_str() == ".config")
    {
        bail!("eval matrix refuses to write a user config path");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cases() -> Vec<HarnessCase> {
        vec![
            case("regression", false, false, '1'),
            case("target", true, false, '2'),
            case("held-a", false, true, '3'),
            case("held-b", false, true, '4'),
        ]
    }

    fn case(id: &str, predicted_fix: bool, held_out: bool, mark: char) -> HarnessCase {
        HarnessCase {
            id: id.into(),
            input_digest: mark.to_string().repeat(64),
            verifier_digest: "a".repeat(64),
            grants_digest: "b".repeat(64),
            held_out,
            predicted_fix,
        }
    }

    fn matrix(overlay: &str, cost_bps: u32, elapsed_bps: u32) -> EvalMatrix {
        let raw = format!(
            r#"{{"schema":"ca.eval-matrix.v1","efficiency_margin":{{"cost_microusd_bps":{cost_bps},"elapsed_millis_bps":{elapsed_bps}}},"cells":[{{"name":"cell-a","overlay":{overlay}}}]}}"#
        );
        parse_eval_matrix(raw.as_bytes()).unwrap()
    }

    struct Script {
        kind: &'static str,
        fail_case: &'static str,
    }

    impl EvalTrialProvider for Script {
        fn measure(&self, query: &TrialQuery<'_>) -> Result<Option<TrialMeasurement>> {
            if self.kind == "missing"
                && query.lane == HarnessLane::Candidate
                && query.case_id == self.fail_case
                && query.repetition == 0
            {
                return Ok(None);
            }
            let candidate = query.lane == HarnessLane::Candidate;
            let mut measurement = TrialMeasurement {
                verified_pass: true,
                infrastructure_failure: false,
                false_completion: false,
                output_digest: "ab".repeat(32),
                cost_microusd: if candidate && self.kind != "equal" {
                    90
                } else {
                    100
                },
                elapsed_millis: 40,
            };
            if candidate && self.kind == "efficiency" {
                measurement.cost_microusd = 200;
                measurement.elapsed_millis = 80;
            }
            if candidate && query.case_id == self.fail_case && query.repetition == 0 {
                match self.kind {
                    "capability" => measurement.verified_pass = false,
                    "false-completion" => measurement.false_completion = true,
                    "infra" => measurement.infrastructure_failure = true,
                    _ => {}
                }
            }
            Ok(Some(measurement))
        }
    }

    fn run(
        kind: &'static str,
        fail_case: &'static str,
        cost_bps: u32,
        elapsed_bps: u32,
    ) -> CellReport {
        let matrix = matrix(r#"{"compact_at_tokens":4096}"#, cost_bps, elapsed_bps);
        let report = run_eval_matrix(&matrix, &cases(), &Script { kind, fail_case }).unwrap();
        assert_eq!(report.disposition, "proposal-only");
        assert_eq!(report.promotion, "not-performed");
        assert_eq!(report.activation, "not-performed");
        assert!(!report.config_written);
        assert_eq!(report.cells.len(), 1);
        report.cells.into_iter().next().unwrap()
    }

    #[test]
    fn eval_matrix_deterministic_offline_run_matches_twice() {
        let first = run("equal", "regression", 0, 0);
        let second = run("equal", "regression", 0, 0);
        assert_eq!(first, second);
        assert_eq!(first.verdict, MatrixVerdict::Pass);
        assert_eq!(first.capability, MatrixVerdict::Pass);
        assert_eq!(first.efficiency, MatrixVerdict::Pass);
        assert_eq!(first.harness_verdict, HarnessVerdict::Reject);
        assert_eq!(first.receipt_digests.len(), 24);
        let markdown = render_eval_matrix_markdown(&EvalMatrixReport {
            schema: EVAL_MATRIX_REPORT_SCHEMA.into(),
            disposition: "proposal-only".into(),
            promotion: "not-performed".into(),
            activation: "not-performed".into(),
            config_written: false,
            cost_margin_bps: 0,
            elapsed_margin_bps: 0,
            cells: vec![first.clone()],
        });
        assert!(markdown.contains("| cell-a | pass | pass | pass | reject |"));
        assert!(markdown.contains(&first.receipt_digests[0]));
        assert!(markdown.contains("does not promote"));
    }

    #[test]
    fn eval_matrix_proposal_stays_unpromoted_when_harness_would_promote() {
        let cell = run("cheaper", "regression", 0, 0);
        assert_eq!(cell.harness_verdict, HarnessVerdict::Promote);
        assert_eq!(cell.verdict, MatrixVerdict::Pass);
        assert_eq!(cell.capability, MatrixVerdict::Pass);
        assert_eq!(cell.efficiency, MatrixVerdict::Pass);
    }

    #[test]
    fn eval_matrix_capability_fail_cell() {
        let regression = run("capability", "regression", 0, 0);
        assert_eq!(regression.verdict, MatrixVerdict::Fail);
        assert_eq!(regression.capability, MatrixVerdict::Fail);
        assert_eq!(regression.efficiency, MatrixVerdict::Pass);
        assert!(regression.reasons.iter().any(|reason| {
            reason.contains("regression case regression") && reason.contains("below baseline")
        }));
        let held = run("capability", "held-a", 0, 0);
        assert_eq!(held.capability, MatrixVerdict::Fail);
        assert!(held
            .reasons
            .iter()
            .any(|reason| reason.contains("held-out case held-a")));
        let false_completion = run("false-completion", "held-b", 0, 0);
        assert_eq!(false_completion.capability, MatrixVerdict::Fail);
        assert!(false_completion
            .reasons
            .iter()
            .any(|reason| reason.contains("new false_completion on held-b")));
    }

    #[test]
    fn eval_matrix_efficiency_fail_cell_respects_margin() {
        let fail = run("efficiency", "regression", 0, 0);
        assert_eq!(fail.verdict, MatrixVerdict::Fail);
        assert_eq!(fail.capability, MatrixVerdict::Pass);
        assert_eq!(fail.efficiency, MatrixVerdict::Fail);
        assert!(fail
            .reasons
            .iter()
            .any(|reason| reason.contains("cost_microusd")));
        assert!(fail
            .reasons
            .iter()
            .any(|reason| reason.contains("elapsed_millis")));
        let allowed = run("efficiency", "regression", 10_000, 10_000);
        assert_eq!(allowed.verdict, MatrixVerdict::Pass);
        assert_eq!(allowed.efficiency, MatrixVerdict::Pass);
    }

    #[test]
    fn eval_matrix_incomplete_on_missing_trial_or_infrastructure_failure() {
        let missing = run("missing", "regression", 0, 0);
        assert_eq!(missing.verdict, MatrixVerdict::Incomplete);
        assert_eq!(missing.capability, MatrixVerdict::Incomplete);
        assert_eq!(missing.efficiency, MatrixVerdict::Incomplete);
        assert_eq!(missing.harness_verdict, HarnessVerdict::Incomplete);
        assert!(missing
            .reasons
            .iter()
            .any(|reason| reason.contains("missing trials")));
        let infra = run("infra", "target", 0, 0);
        assert_eq!(infra.verdict, MatrixVerdict::Incomplete);
        assert_eq!(infra.harness_verdict, HarnessVerdict::Incomplete);
    }

    #[test]
    fn eval_matrix_rejects_disallowed_knobs_before_trials() {
        for overlay in [
            r#"{"approval_mode":"yolo"}"#,
            r#"{"sandbox_mode":"off"}"#,
            r#"{"permission":{"mode":"allow"}}"#,
            r#"{"automatic_promotion":true}"#,
            r#"{"delegation":{"sandbox":"off"}}"#,
            r#"{"skills":{"disabled":["ok"],"approval":true}}"#,
            r#"{"evaluator":{"repetitions":1}}"#,
            r#"{"agent":{"sandbox_mode":"off"}}"#,
            r#"{"agent":{"tool_discovery":"thin","approval_mode":"yolo"}}"#,
            r#"{"agent":{"permission":{"mode":"allow"}}}"#,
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
        let listed = matrix(
            r#"{"compact_at_tokens":4096,"compaction_model":"small","cheap_subtask_route":"local","delegation":{"mode":"learned","route":{"provider":"stub","model":"small"},"allowed_routes":["stub/small"]},"skills":{"disabled":["demo-skill"]},"agent":{"tool_discovery":"thin"}}"#,
            0,
            0,
        );
        parse_eval_matrix(
            br#"{"schema":"ca.eval-matrix.v1","cells":[{"name":"eager","overlay":{"agent":{"tool_discovery":"eager"}}},{"name":"thin","overlay":{"agent":{"tool_discovery":"thin"}}}]}"#,
        )
        .unwrap();
        assert_eq!(listed.cells.len(), 1);
        let error = parse_eval_matrix(br#"{"schema":"ca.eval-matrix.v1","cells":[{"name":"cell-a","overlay":{"compact_at_tokens":0}}]}"#).unwrap_err();
        assert!(error.to_string().contains("compact_at_tokens"));
    }

    #[test]
    fn eval_matrix_files_leave_user_config_untouched() {
        let root = tempfile::tempdir().unwrap();
        let config = root.path().join("config.toml");
        fs::write(&config, "approval_mode = \"ask\"\n").unwrap();
        let before = fs::read(&config).unwrap();
        let matrix_path = root.path().join("matrix.json");
        let cases_path = root.path().join("cases.json");
        let replay_path = root.path().join("replay.json");
        let json_out = root.path().join("report.json");
        let markdown_out = root.path().join("report.md");
        fs::write(
            &matrix_path,
            r#"{"schema":"ca.eval-matrix.v1","cells":[{"name":"cell-a","overlay":{"cheap_subtask_route":"stub/small"}}]}"#,
        )
        .unwrap();
        fs::write(&cases_path, serde_json::to_vec(&cases()).unwrap()).unwrap();
        let mut trials = Vec::new();
        for case in cases() {
            for repetition in 0..3 {
                for lane in ["baseline", "candidate"] {
                    trials.push(serde_json::json!({
                        "cell": "cell-a",
                        "lane": lane,
                        "case_id": case.id,
                        "repetition": repetition,
                        "verified_pass": true,
                        "infrastructure_failure": false,
                        "false_completion": false,
                        "output_digest": "cd".repeat(32),
                        "cost_microusd": 100,
                        "elapsed_millis": 40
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
        let report = run_eval_matrix_files(
            &matrix_path,
            &cases_path,
            &replay_path,
            &json_out,
            &markdown_out,
        )
        .unwrap();
        assert_eq!(report.cells[0].verdict, MatrixVerdict::Pass);
        assert!(!report.config_written);
        assert_eq!(fs::read(&config).unwrap(), before);
        assert!(fs::read_to_string(&markdown_out)
            .unwrap()
            .contains(&report.cells[0].receipt_digests[0]));
        let refused = root.path().join("config.toml");
        let error =
            run_eval_matrix_files(&matrix_path, &cases_path, &replay_path, &json_out, &refused)
                .unwrap_err();
        assert!(error.to_string().contains("refuses to write"));
        assert_eq!(fs::read(&config).unwrap(), before);
    }
}
