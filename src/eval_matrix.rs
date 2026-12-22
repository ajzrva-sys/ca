//! Frozen-suite adapter for the offline eval matrix. Cases come from the host
//! catalog, the committed frozen suite, or a benchmark manifest that names a family.
use anyhow::{bail, Context, Result};
use codex_team::self_improvement::HarnessCase;
use serde::Deserialize;
use std::path::{Path, PathBuf};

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
}
