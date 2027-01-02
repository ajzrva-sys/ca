//! Paired memory ablation. One saved record is injected or withheld, then
//! existing eval-matrix paired stats classify the note. The store is never written.
use crate::eval_matrix::{
    compare_harness_variants, PairedComparisonInput, PairedComparisonReport, PairedOutcome,
    PairedTask, PAIRED_COMPARISON_SCHEMA,
};
use crate::memory::{render_recall_index, MemoryRecord, MemoryScope, MemoryStore};
use anyhow::{bail, Context, Result};
use codex_team::self_improvement::HarnessLane;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Read;
use std::path::Path;
use uuid::Uuid;

pub const MEMORY_TRIAL_SCHEMA: &str = "ca.memory-trial.v1";
pub const MEMORY_TRIAL_REPORT_SCHEMA: &str = "ca.memory-trial-report.v1";
const WITHOUT_VARIANT: &str = "without";
const WITH_VARIANT: &str = "with";
const DEFAULT_REPETITIONS: u8 = 8;
const DEFAULT_SEED: u64 = 1;
const DEFAULT_BOOTSTRAP_SAMPLES: usize = 2_000;
const DEFAULT_ALPHA: f64 = 0.05;
const MAX_FIXTURE_BYTES: u64 = 8 * 1024 * 1024;
const MAX_REPETITIONS: u8 = 32;
const MIN_REFERENCE_CHARS: usize = 8;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MemoryTrialVerdict {
    Helps,
    NoEffect,
    Ignored,
    Hurts,
}

impl MemoryTrialVerdict {
    pub fn label(self) -> &'static str {
        match self {
            Self::Helps => "helps",
            Self::NoEffect => "no effect",
            Self::Ignored => "ignored",
            Self::Hurts => "hurts",
        }
    }

    pub fn recommendation(self) -> &'static str {
        match self {
            Self::Helps => "keep this memory",
            Self::NoEffect => {
                "this memory did not change the measured outcome; review whether to keep it"
            }
            Self::Ignored => {
                "the model did not use this memory; rewrite it or enforce the rule another way"
            }
            Self::Hurts => "consider removing this memory after review",
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryTrialFixture {
    pub schema: String,
    pub task_id: String,
    pub prompt: String,
    #[serde(default = "default_repetitions")]
    pub repetitions: u8,
    #[serde(default = "default_seed")]
    pub seed: u64,
    #[serde(default = "default_bootstrap_samples")]
    pub bootstrap_samples: usize,
    #[serde(default = "default_alpha")]
    pub alpha: f64,
    #[serde(default)]
    pub difficulty: Option<String>,
    pub check: MemoryTrialCheck,
    pub scripted: MemoryTrialScript,
}

fn default_repetitions() -> u8 {
    DEFAULT_REPETITIONS
}

fn default_seed() -> u64 {
    DEFAULT_SEED
}

fn default_bootstrap_samples() -> usize {
    DEFAULT_BOOTSTRAP_SAMPLES
}

fn default_alpha() -> f64 {
    DEFAULT_ALPHA
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryTrialCheck {
    pub kind: String,
    pub value: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryTrialScript {
    pub without_memory: Vec<MemoryTrialScriptedReply>,
    pub with_memory: Vec<MemoryTrialScriptedReply>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum MemoryTrialScriptedReply {
    Text(String),
    Object { reply: String },
}

impl MemoryTrialScriptedReply {
    fn text(&self) -> &str {
        match self {
            Self::Text(text) => text,
            Self::Object { reply } => reply,
        }
    }
}

#[derive(Debug, Clone)]
pub struct MemoryTrialRequest<'a> {
    pub prompt: &'a str,
    pub injected_memory: Option<&'a str>,
    pub repetition: u8,
    pub lane: HarnessLane,
}

pub trait MemoryTrialProvider {
    fn complete(&self, request: &MemoryTrialRequest<'_>) -> Result<String>;
}

pub struct ScriptedMemoryTrialProvider {
    without_memory: Vec<String>,
    with_memory: Vec<String>,
}

impl ScriptedMemoryTrialProvider {
    pub fn from_fixture(fixture: &MemoryTrialFixture) -> Result<Self> {
        Ok(Self {
            without_memory: expand_script(&fixture.scripted.without_memory, fixture.repetitions)?,
            with_memory: expand_script(&fixture.scripted.with_memory, fixture.repetitions)?,
        })
    }
}

impl MemoryTrialProvider for ScriptedMemoryTrialProvider {
    fn complete(&self, request: &MemoryTrialRequest<'_>) -> Result<String> {
        match request.lane {
            HarnessLane::Baseline => {
                if request.injected_memory.is_some() {
                    bail!("without-memory trial received an injected memory");
                }
            }
            HarnessLane::Candidate => {
                let injected = request
                    .injected_memory
                    .context("with-memory trial is missing the injected memory")?;
                if !request.prompt.contains(injected) {
                    bail!("with-memory trial prompt omitted the injected memory");
                }
            }
        }
        let replies = match request.lane {
            HarnessLane::Baseline => &self.without_memory,
            HarnessLane::Candidate => &self.with_memory,
        };
        replies
            .get(usize::from(request.repetition))
            .cloned()
            .context("scripted memory trial reply is missing")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MemoryTrialLaneResult {
    pub lane: String,
    pub repetition: u8,
    pub passed: bool,
    pub referenced_memory: bool,
    pub reply: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MemoryTrialReport {
    pub schema: String,
    pub disposition: String,
    pub memory_written: bool,
    pub memory_id: String,
    pub memory_digest: String,
    pub task_id: String,
    pub verdict: MemoryTrialVerdict,
    pub recommendation: String,
    pub referenced_memory: bool,
    pub with_memory_references: usize,
    pub with_memory_trials: usize,
    pub without_pass_rate: f64,
    pub with_pass_rate: f64,
    pub comparison: PairedComparisonReport,
    pub trials: Vec<MemoryTrialLaneResult>,
}

pub fn parse_memory_trial_fixture(bytes: &[u8]) -> Result<MemoryTrialFixture> {
    let fixture: MemoryTrialFixture =
        serde_json::from_slice(bytes).context("memory trial fixture JSON")?;
    validate_fixture(&fixture)?;
    Ok(fixture)
}

pub fn load_memory_trial_fixture(path: &Path) -> Result<MemoryTrialFixture> {
    parse_memory_trial_fixture(&read_bounded(path)?)
}

pub fn run_memory_trial(
    record: &MemoryRecord,
    fixture: &MemoryTrialFixture,
    provider: &dyn MemoryTrialProvider,
) -> Result<MemoryTrialReport> {
    validate_fixture(fixture)?;
    let injected = render_recall_index(record.scope, std::slice::from_ref(record));
    let schedule = memory_trial_schedule(&fixture.task_id, fixture.repetitions);
    let mut trials = Vec::with_capacity(schedule.len());
    let mut outcomes = Vec::with_capacity(schedule.len());
    for (task_id, repetition, lane) in schedule {
        let with_memory = lane == HarnessLane::Candidate;
        let prompt = assemble_prompt(&fixture.prompt, with_memory.then_some(injected.as_str()));
        if with_memory && !prompt.contains(record.text.trim()) {
            bail!("with-memory trial did not inject the saved memory");
        }
        if !with_memory
            && prompt.contains(record.text.trim())
            && !fixture.prompt.contains(record.text.trim())
        {
            bail!("without-memory trial leaked the saved memory");
        }
        let reply = provider.complete(&MemoryTrialRequest {
            prompt: &prompt,
            injected_memory: with_memory.then_some(injected.as_str()),
            repetition,
            lane,
        })?;
        let passed = check_reply(&fixture.check, &reply)?;
        let referenced_memory = with_memory && reply_references_memory(&reply, record);
        trials.push(MemoryTrialLaneResult {
            lane: variant_name(lane).into(),
            repetition,
            passed,
            referenced_memory,
            reply,
        });
        outcomes.push(PairedOutcome {
            variant: variant_name(lane).into(),
            task_id,
            repetition,
            passed,
        });
    }
    let comparison = compare_harness_variants(&PairedComparisonInput {
        schema: PAIRED_COMPARISON_SCHEMA.into(),
        seed: fixture.seed,
        sample_size: None,
        baseline: WITHOUT_VARIANT.into(),
        tasks: vec![PairedTask {
            id: fixture.task_id.clone(),
            difficulty: fixture.difficulty.clone(),
        }],
        historical_pass_rates: Default::default(),
        outcomes,
        bootstrap_samples: fixture.bootstrap_samples,
        alpha: fixture.alpha,
    })?;
    let delta = comparison
        .comparisons
        .first()
        .context("paired memory trial produced no comparison")?;
    let with_memory_trials = trials
        .iter()
        .filter(|trial| trial.lane == WITH_VARIANT)
        .count();
    let with_memory_references = trials
        .iter()
        .filter(|trial| trial.lane == WITH_VARIANT && trial.referenced_memory)
        .count();
    let verdict = classify_verdict(delta.significant, delta.delta, with_memory_references);
    let without_pass_rate = comparison
        .variants
        .iter()
        .find(|variant| variant.name == WITHOUT_VARIANT)
        .map(|variant| variant.pass_rate)
        .unwrap_or(0.0);
    let with_pass_rate = comparison
        .variants
        .iter()
        .find(|variant| variant.name == WITH_VARIANT)
        .map(|variant| variant.pass_rate)
        .unwrap_or(0.0);
    Ok(MemoryTrialReport {
        schema: MEMORY_TRIAL_REPORT_SCHEMA.into(),
        disposition: "measurement-only".into(),
        memory_written: false,
        memory_id: record.id.to_string(),
        memory_digest: record
            .digest()
            .map_err(|error| anyhow::anyhow!("{error}"))?,
        task_id: fixture.task_id.clone(),
        verdict,
        recommendation: verdict.recommendation().into(),
        referenced_memory: with_memory_references > 0,
        with_memory_references,
        with_memory_trials,
        without_pass_rate,
        with_pass_rate,
        comparison,
        trials,
    })
}

pub fn render_memory_trial_report(report: &MemoryTrialReport) -> String {
    let comparison = report
        .comparison
        .comparisons
        .first()
        .map(|row| row.summary.as_str())
        .unwrap_or("paired comparison unavailable");
    format!(
        "Memory trial {id}\nTask: {task}\nWithout pass rate: {without:.3}\nWith pass rate: {with:.3}\n{comparison}\nReferenced memory: {refs}/{total} with-memory trials\nVerdict: {verdict}\nRecommendation: {recommendation}.\nMemory store unchanged.\n",
        id = report.memory_id,
        task = report.task_id,
        without = report.without_pass_rate,
        with = report.with_pass_rate,
        refs = report.with_memory_references,
        total = report.with_memory_trials,
        verdict = report.verdict.label(),
        recommendation = report.recommendation,
    )
}

pub fn load_saved_memory(
    memory_id: &str,
    profile: &str,
    workspace: Option<&Path>,
    memory_file: Option<&Path>,
) -> Result<MemoryRecord> {
    let id = Uuid::parse_str(memory_id).context("memory id must be a UUID")?;
    if let Some(path) = memory_file {
        return find_record_in_file(path, id);
    }
    let paths =
        crate::runtime::RuntimePaths::discover().map_err(|error| anyhow::anyhow!("{error}"))?;
    let profile = crate::runtime::ActiveProfile::parse(Some(profile))
        .map_err(|error| anyhow::anyhow!("{error}"))?;
    let user =
        MemoryStore::user(&paths, &profile, false).map_err(|error| anyhow::anyhow!("{error}"))?;
    if let Some(record) = find_record(
        &user.load().map_err(|error| anyhow::anyhow!("{error}"))?,
        id,
    ) {
        return Ok(record);
    }
    if let Some(workspace) = workspace {
        let canonical = workspace
            .canonicalize()
            .with_context(|| format!("workspace {}", workspace.display()))?;
        let store = MemoryStore::workspace(&paths, &profile, &canonical, false)
            .map_err(|error| anyhow::anyhow!("{error}"))?;
        if let Some(record) = find_record(
            &store.load().map_err(|error| anyhow::anyhow!("{error}"))?,
            id,
        ) {
            return Ok(record);
        }
    }
    bail!("saved memory {id} was not found")
}

pub fn snapshot_memory_file(path: &Path) -> Result<Vec<u8>> {
    match fs::read(path) {
        Ok(bytes) => Ok(bytes),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error.into()),
    }
}

fn validate_fixture(fixture: &MemoryTrialFixture) -> Result<()> {
    if fixture.schema != MEMORY_TRIAL_SCHEMA {
        bail!("unsupported memory trial schema");
    }
    if fixture.task_id.trim().is_empty() {
        bail!("memory trial task id is empty");
    }
    if fixture.prompt.trim().is_empty() {
        bail!("memory trial prompt is empty");
    }
    if fixture.repetitions == 0 || fixture.repetitions > MAX_REPETITIONS {
        bail!("memory trial repetitions must be between 1 and {MAX_REPETITIONS}");
    }
    if fixture.bootstrap_samples == 0 {
        bail!("bootstrap_samples must be positive");
    }
    if !(fixture.alpha > 0.0 && fixture.alpha < 1.0) {
        bail!("alpha must be between 0 and 1");
    }
    if fixture.check.value.is_empty() {
        bail!("memory trial check value is empty");
    }
    match fixture.check.kind.as_str() {
        "contains" | "equals" | "not_contains" => {}
        other => bail!("unsupported memory trial check {other}"),
    }
    expand_script(&fixture.scripted.without_memory, fixture.repetitions)?;
    expand_script(&fixture.scripted.with_memory, fixture.repetitions)?;
    Ok(())
}

fn expand_script(replies: &[MemoryTrialScriptedReply], repetitions: u8) -> Result<Vec<String>> {
    if replies.is_empty() {
        bail!("scripted memory trial replies are empty");
    }
    if replies.len() == 1 {
        return Ok(vec![
            replies[0].text().to_string();
            usize::from(repetitions)
        ]);
    }
    if replies.len() != usize::from(repetitions) {
        bail!("scripted memory trial replies must contain one reply or one per repetition");
    }
    Ok(replies
        .iter()
        .map(|reply| reply.text().to_string())
        .collect())
}

fn memory_trial_schedule(task_id: &str, repetitions: u8) -> Vec<(String, u8, HarnessLane)> {
    let mut schedule = Vec::new();
    for repetition in 0..repetitions {
        let lanes = if repetition % 2 == 0 {
            [HarnessLane::Baseline, HarnessLane::Candidate]
        } else {
            [HarnessLane::Candidate, HarnessLane::Baseline]
        };
        for lane in lanes {
            schedule.push((task_id.to_string(), repetition, lane));
        }
    }
    schedule
}

fn assemble_prompt(task: &str, injected_memory: Option<&str>) -> String {
    match injected_memory {
        Some(memory) if !memory.trim().is_empty() => {
            format!("{task}\n\n## Recalled Memory\n{memory}")
        }
        _ => task.to_string(),
    }
}

fn variant_name(lane: HarnessLane) -> &'static str {
    match lane {
        HarnessLane::Baseline => WITHOUT_VARIANT,
        HarnessLane::Candidate => WITH_VARIANT,
    }
}

fn check_reply(check: &MemoryTrialCheck, reply: &str) -> Result<bool> {
    Ok(match check.kind.as_str() {
        "contains" => reply.contains(&check.value),
        "equals" => reply.trim() == check.value,
        "not_contains" => !reply.contains(&check.value),
        other => bail!("unsupported memory trial check {other}"),
    })
}

pub fn reply_references_memory(reply: &str, record: &MemoryRecord) -> bool {
    if reply.contains(&record.id.to_string()) {
        return true;
    }
    let text = record.text.trim();
    if text.len() >= MIN_REFERENCE_CHARS && reply.contains(text) {
        return true;
    }
    text.lines().any(|line| {
        let line = line.trim();
        line.len() >= MIN_REFERENCE_CHARS && reply.contains(line)
    })
}

fn classify_verdict(
    significant: bool,
    delta: f64,
    with_memory_references: usize,
) -> MemoryTrialVerdict {
    if significant && delta > 0.0 {
        MemoryTrialVerdict::Helps
    } else if significant && delta < 0.0 {
        MemoryTrialVerdict::Hurts
    } else if with_memory_references == 0 {
        MemoryTrialVerdict::Ignored
    } else {
        MemoryTrialVerdict::NoEffect
    }
}

fn find_record(records: &[MemoryRecord], id: Uuid) -> Option<MemoryRecord> {
    records.iter().find(|record| record.id == id).cloned()
}

fn find_record_in_file(path: &Path, id: Uuid) -> Result<MemoryRecord> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    for scope in [MemoryScope::User, MemoryScope::Workspace] {
        let store = MemoryStore::new(parent, path, scope, false)
            .map_err(|error| anyhow::anyhow!("{error}"))?;
        match store.load() {
            Ok(records) => {
                if let Some(record) = find_record(&records, id) {
                    return Ok(record);
                }
                if !records.is_empty() {
                    bail!("saved memory {id} was not found");
                }
            }
            Err(_) => continue,
        }
    }
    bail!("saved memory {id} was not found")
}

fn read_bounded(path: &Path) -> Result<Vec<u8>> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = options
        .open(path)
        .with_context(|| format!("fixture unavailable: {}", path.display()))?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() > MAX_FIXTURE_BYTES {
        bail!("fixture must be a regular JSON file of at most 8MiB");
    }
    let mut bytes = Vec::new();
    file.take(MAX_FIXTURE_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_FIXTURE_BYTES {
        bail!("fixture grew beyond 8MiB");
    }
    Ok(bytes)
}

pub fn run_memory_trial_cli(
    memory_id: &str,
    task: &Path,
    profile: &str,
    workspace: Option<&Path>,
    memory_file: Option<&Path>,
    json_out: Option<&Path>,
) -> Result<()> {
    let fixture = load_memory_trial_fixture(task)?;
    let record = load_saved_memory(memory_id, profile, workspace, memory_file)?;
    let before = memory_file
        .map(snapshot_memory_file)
        .transpose()?
        .unwrap_or_default();
    let provider = ScriptedMemoryTrialProvider::from_fixture(&fixture)?;
    let report = run_memory_trial(&record, &fixture, &provider)?;
    if let Some(path) = memory_file {
        let after = snapshot_memory_file(path)?;
        if after != before {
            bail!("memory trial mutated the saved memory store");
        }
    }
    if let Some(path) = json_out {
        let mut json = serde_json::to_vec_pretty(&report)?;
        json.push(b'\n');
        fs::write(path, json).with_context(|| format!("write {}", path.display()))?;
    } else {
        print!("{}", render_memory_trial_report(&report));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::{MemoryKind, MemoryProvenance};
    use crate::memory_benchmark_cli::{MemoryCli, MemoryCommand};
    use clap::Parser;
    use std::fs;
    use std::path::PathBuf;

    const MEMORY_TEXT: &str = "Always include the codeword ORCHID-17 in the reply.";

    fn record() -> MemoryRecord {
        MemoryRecord::new(
            MemoryScope::User,
            MemoryKind::UserPreference,
            MEMORY_TEXT,
            MemoryProvenance::Manual,
        )
        .unwrap()
    }

    fn fixture(without: &str, with: &str) -> MemoryTrialFixture {
        parse_memory_trial_fixture(
            serde_json::json!({
                "schema": MEMORY_TRIAL_SCHEMA,
                "task_id": "include-codeword",
                "prompt": "Reply with the project status.",
                "repetitions": 8,
                "seed": 1,
                "bootstrap_samples": 400,
                "check": {"kind": "contains", "value": "ORCHID-17"},
                "scripted": {
                    "without_memory": [without],
                    "with_memory": [with]
                }
            })
            .to_string()
            .as_bytes(),
        )
        .unwrap()
    }

    fn write_store(dir: &Path, record: &MemoryRecord) -> PathBuf {
        let root = dir.join("data");
        let path = root.join("memory").join("user.json");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let store = MemoryStore::new(&root, &path, MemoryScope::User, true).unwrap();
        store.upsert(record.clone()).unwrap();
        path
    }

    #[test]
    fn memory_trial_schedule_alternates_without_and_with_lanes() {
        let schedule = memory_trial_schedule("include-codeword", 3);
        let lanes: Vec<_> = schedule.iter().map(|(_, _, lane)| *lane).collect();
        assert_eq!(
            lanes,
            vec![
                HarnessLane::Baseline,
                HarnessLane::Candidate,
                HarnessLane::Candidate,
                HarnessLane::Baseline,
                HarnessLane::Baseline,
                HarnessLane::Candidate,
            ]
        );
    }

    #[test]
    fn memory_trial_helps_when_with_memory_passes_and_without_fails() {
        let record = record();
        let fixture = fixture(
            "Status is ready.",
            "Status is ready. ORCHID-17. Always include the codeword ORCHID-17 in the reply.",
        );
        let provider = ScriptedMemoryTrialProvider::from_fixture(&fixture).unwrap();
        let report = run_memory_trial(&record, &fixture, &provider).unwrap();
        assert_eq!(report.verdict, MemoryTrialVerdict::Helps);
        assert!(report.referenced_memory);
        assert_eq!(report.with_memory_references, 8);
        assert!((report.without_pass_rate - 0.0).abs() < 1e-12);
        assert!((report.with_pass_rate - 1.0).abs() < 1e-12);
        assert!(report.comparison.comparisons[0].significant);
        assert!(!report.memory_written);
        assert_eq!(
            report.recommendation,
            MemoryTrialVerdict::Helps.recommendation()
        );
    }

    #[test]
    fn memory_trial_hurts_when_with_memory_fails_and_without_passes() {
        let record = record();
        let fixture = parse_memory_trial_fixture(
            serde_json::json!({
                "schema": MEMORY_TRIAL_SCHEMA,
                "task_id": "include-codeword",
                "prompt": "Reply with the project status.",
                "repetitions": 8,
                "seed": 1,
                "bootstrap_samples": 400,
                "check": {"kind": "equals", "value": "Status is ready. ORCHID-17."},
                "scripted": {
                    "without_memory": ["Status is ready. ORCHID-17."],
                    "with_memory": ["Status is ready. Always include the codeword ORCHID-17 in the reply."]
                }
            })
            .to_string()
            .as_bytes(),
        )
        .unwrap();
        let provider = ScriptedMemoryTrialProvider::from_fixture(&fixture).unwrap();
        let report = run_memory_trial(&record, &fixture, &provider).unwrap();
        assert_eq!(report.verdict, MemoryTrialVerdict::Hurts);
        assert!(report.referenced_memory);
        assert!(report.comparison.comparisons[0].significant);
        assert!(report.comparison.comparisons[0].delta < 0.0);
    }

    #[test]
    fn memory_trial_no_effect_when_both_sides_pass_and_memory_is_referenced() {
        let record = record();
        let fixture = fixture(
            "Status is ready. ORCHID-17.",
            "Status is ready. ORCHID-17. Always include the codeword ORCHID-17 in the reply.",
        );
        let provider = ScriptedMemoryTrialProvider::from_fixture(&fixture).unwrap();
        let report = run_memory_trial(&record, &fixture, &provider).unwrap();
        assert_eq!(report.verdict, MemoryTrialVerdict::NoEffect);
        assert!(report.referenced_memory);
        assert!(!report.comparison.comparisons[0].significant);
        assert!(report.comparison.comparisons[0]
            .summary
            .contains("difference is not significant"));
    }

    #[test]
    fn memory_trial_ignored_when_both_sides_fail_and_memory_is_not_referenced() {
        let record = record();
        let fixture = fixture("Status is ready.", "Status is ready.");
        let provider = ScriptedMemoryTrialProvider::from_fixture(&fixture).unwrap();
        let report = run_memory_trial(&record, &fixture, &provider).unwrap();
        assert_eq!(report.verdict, MemoryTrialVerdict::Ignored);
        assert!(!report.referenced_memory);
        assert_eq!(report.with_memory_references, 0);
        assert!(!report.comparison.comparisons[0].significant);
    }

    #[test]
    fn memory_trial_injects_saved_memory_only_on_the_with_lane() {
        struct Probe {
            saw_with: std::sync::Mutex<bool>,
            saw_without_leak: std::sync::Mutex<bool>,
        }
        impl MemoryTrialProvider for Probe {
            fn complete(&self, request: &MemoryTrialRequest<'_>) -> Result<String> {
                if request.lane == HarnessLane::Candidate {
                    assert!(request.prompt.contains(MEMORY_TEXT));
                    assert!(request.injected_memory.unwrap().contains(MEMORY_TEXT));
                    *self.saw_with.lock().unwrap() = true;
                    Ok(format!("ORCHID-17 {MEMORY_TEXT}"))
                } else {
                    if request.prompt.contains(MEMORY_TEXT) {
                        *self.saw_without_leak.lock().unwrap() = true;
                    }
                    assert!(request.injected_memory.is_none());
                    Ok("Status is ready.".into())
                }
            }
        }
        let record = record();
        let fixture = fixture("unused", "unused");
        let probe = Probe {
            saw_with: std::sync::Mutex::new(false),
            saw_without_leak: std::sync::Mutex::new(false),
        };
        let report = run_memory_trial(&record, &fixture, &probe).unwrap();
        assert!(*probe.saw_with.lock().unwrap());
        assert!(!*probe.saw_without_leak.lock().unwrap());
        assert_eq!(report.verdict, MemoryTrialVerdict::Helps);
    }

    #[test]
    fn memory_trial_cli_reads_saved_memory_and_leaves_the_store_unchanged() {
        let temp = tempfile::tempdir().unwrap();
        let record = record();
        let store = write_store(temp.path(), &record);
        let before = fs::read(&store).unwrap();
        let fixture_path = temp.path().join("task.json");
        fs::write(
            &fixture_path,
            serde_json::to_vec(&serde_json::json!({
                "schema": MEMORY_TRIAL_SCHEMA,
                "task_id": "include-codeword",
                "prompt": "Reply with the project status.",
                "repetitions": 8,
                "seed": 1,
                "bootstrap_samples": 400,
                "check": {"kind": "contains", "value": "ORCHID-17"},
                "scripted": {
                    "without_memory": ["Status is ready."],
                    "with_memory": [{"reply": "Status is ready. ORCHID-17. Always include the codeword ORCHID-17 in the reply."}]
                }
            }))
            .unwrap(),
        )
        .unwrap();
        let json_out = temp.path().join("report.json");
        run_memory_trial_cli(
            &record.id.to_string(),
            &fixture_path,
            "default",
            None,
            Some(&store),
            Some(&json_out),
        )
        .unwrap();
        assert_eq!(fs::read(&store).unwrap(), before);
        let report: MemoryTrialReport =
            serde_json::from_slice(&fs::read(&json_out).unwrap()).unwrap();
        assert_eq!(report.verdict, MemoryTrialVerdict::Helps);
        assert!(!report.memory_written);
        let loaded = MemoryStore::new(
            store.parent().unwrap().parent().unwrap(),
            &store,
            MemoryScope::User,
            false,
        )
        .unwrap()
        .load()
        .unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].id, record.id);
        assert_eq!(loaded[0].text, MEMORY_TEXT);
    }

    #[test]
    fn memory_trial_cli_parses_trial_command() {
        let args = MemoryCli::try_parse_from([
            "ca memory",
            "trial",
            "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee",
            "--task",
            "fixture.json",
            "--memory-file",
            "user.json",
        ])
        .unwrap();
        match args.command {
            MemoryCommand::Trial {
                memory_id,
                task,
                memory_file,
                ..
            } => {
                assert_eq!(memory_id, "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee");
                assert_eq!(task, PathBuf::from("fixture.json"));
                assert_eq!(memory_file, Some(PathBuf::from("user.json")));
            }
            MemoryCommand::Benchmark { .. } | MemoryCommand::Search { .. } => {
                panic!("expected trial command")
            }
        }
    }

    #[test]
    fn memory_trial_rejects_missing_saved_memory_without_writing() {
        let temp = tempfile::tempdir().unwrap();
        let record = record();
        let store = write_store(temp.path(), &record);
        let before = fs::read(&store).unwrap();
        let error = load_saved_memory(
            "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee",
            "default",
            None,
            Some(&store),
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("was not found"), "{error}");
        assert_eq!(fs::read(&store).unwrap(), before);
    }

    #[test]
    fn memory_trial_report_names_reference_and_recommendation() {
        let record = record();
        let fixture = fixture(
            "Status is ready.",
            "Status is ready. ORCHID-17. Always include the codeword ORCHID-17 in the reply.",
        );
        let provider = ScriptedMemoryTrialProvider::from_fixture(&fixture).unwrap();
        let report = run_memory_trial(&record, &fixture, &provider).unwrap();
        let rendered = render_memory_trial_report(&report);
        assert!(rendered.contains("Verdict: helps"));
        assert!(rendered.contains("Referenced memory: 8/8"));
        assert!(rendered.contains("Recommendation: keep this memory."));
        assert!(rendered.contains("Memory store unchanged."));
        assert!(rendered.contains("95% CI"));
    }
}
