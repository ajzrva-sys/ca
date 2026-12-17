//! Frozen-suite adapter for the offline eval matrix. Cases come from the host
//! catalog and, when present, a benchmark manifest that only names a family.
use anyhow::{bail, Context, Result};
use codex_team::self_improvement::HarnessCase;
use serde::Deserialize;
use std::path::{Path, PathBuf};

const MANIFEST_SCHEMA: &str = "ca.benchmark-manifest.v1";
const DEFAULT_FAMILY: &str = "unicode_parser_boundary";
const MANIFEST_PATHS: &[&str] = &[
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
    let family = match manifest {
        Some(path) => family_from_manifest(path)?,
        None => DEFAULT_FAMILY.to_string(),
    };
    if !crate::harness_cases::verifier::FIXTURE_IDS.contains(&family.as_str()) {
        bail!("benchmark manifest family is not a frozen fixture");
    }
    Ok(
        crate::harness_catalog::automatic_cases(repository, &family)?
            .into_iter()
            .map(|case| case.case)
            .collect(),
    )
}

fn discover_manifest(repository: &Path) -> Option<PathBuf> {
    MANIFEST_PATHS
        .iter()
        .map(|relative| repository.join(relative))
        .find(|path| path.is_file())
}

fn family_from_manifest(path: &Path) -> Result<String> {
    let manifest: BenchmarkManifest =
        serde_json::from_slice(&std::fs::read(path).context("read benchmark manifest")?)
            .context("benchmark manifest JSON")?;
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
        HarnessVerdict, MatrixVerdict, TrialMeasurement, TrialQuery,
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

    #[test]
    fn eval_matrix_frozen_suite_is_the_reasoning_pilot_catalog() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        assert!(discover_manifest(root).is_none());
        let cases = frozen_eval_cases(root).unwrap();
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
        let default_cases = frozen_eval_cases(root).unwrap();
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
