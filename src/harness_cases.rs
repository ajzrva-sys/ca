//! Frozen coding inputs and host-owned verifier identity. Evaluation fixtures
//! are data; candidate edits never supply a command or success flag.
use anyhow::{bail, Context, Result};
use codex_team::self_improvement::{canonical_digest, HarnessCase, HarnessPlan};
use serde::{Deserialize, Serialize};
#[cfg(test)]
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path};

#[cfg(test)]
pub const FROZEN_BENCHMARK_SCHEMA: &str = "ca.frozen-benchmark-suite.v1";
#[cfg(test)]
pub const FROZEN_BENCHMARK_MANIFEST: &str = "tests/benchmarks/frozen_suite.v1.json";
#[cfg(test)]
const FIXTURE_CONTENT_DOMAIN: &[u8] = b"ca.fixture-content.v1\n";
#[cfg(test)]
const REASONING_FIXTURES_ROOT: &str = "tests/fixtures/reasoning_pilot";

#[path = "../tests/reasoning_pilot_hidden/src/lib.rs"]
pub(crate) mod verifier;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FrozenCodingCase {
    pub case: HarnessCase,
    pub fixture_id: String,
    pub files: BTreeMap<String, Vec<u8>>,
    pub allowed_paths: BTreeSet<String>,
}

impl FrozenCodingCase {
    pub fn freeze(
        source: &Path,
        fixture_id: &str,
        id: &str,
        predicted_fix: bool,
        held_out: bool,
    ) -> Result<Self> {
        if !verifier::FIXTURE_IDS.contains(&fixture_id) {
            bail!("unknown host verifier");
        }
        verifier::validate_fixture_source(source, fixture_id).map_err(anyhow::Error::msg)?;
        let files = read_files(source)?;
        let metadata: serde_json::Value = serde_json::from_slice(
            files
                .get("fixture.json")
                .context("missing fixture manifest")?,
        )?;
        let allowed_paths: BTreeSet<String> =
            serde_json::from_value(metadata["allowed_paths"].clone())?;
        let input_digest = canonical_digest(&files)?;
        let verifier_digest = verifier_digest(fixture_id)?;
        let grants_digest = grants_digest(&allowed_paths)?;
        let frozen = Self {
            case: HarnessCase {
                id: id.into(),
                input_digest,
                verifier_digest,
                grants_digest,
                held_out,
                predicted_fix,
            },
            fixture_id: fixture_id.into(),
            files,
            allowed_paths,
        };
        frozen.validate()?;
        Ok(frozen)
    }

    pub fn validate(&self) -> Result<()> {
        if !verifier::FIXTURE_IDS.contains(&self.fixture_id.as_str())
            || self.files.is_empty()
            || self.files.len() > 64
            || self.files.values().map(Vec::len).sum::<usize>() > 1024 * 1024
            || self.allowed_paths.is_empty()
            || self.files.keys().any(|name| !safe_path(name))
            || self
                .allowed_paths
                .iter()
                .any(|name| !safe_path(name) || !self.files.contains_key(name))
            || canonical_digest(&self.files)? != self.case.input_digest
            || verifier_digest(&self.fixture_id)? != self.case.verifier_digest
            || grants_digest(&self.allowed_paths)? != self.case.grants_digest
        {
            bail!("frozen coding case changed or exceeds its grants");
        }
        self.task()?;
        Ok(())
    }

    pub fn task(&self) -> Result<&str> {
        let task = std::str::from_utf8(self.files.get("TASK.md").context("missing task")?)?;
        if task.is_empty() || task.len() > 128 * 1024 {
            bail!("invalid task size");
        }
        Ok(task)
    }

    /// Destination must be a newly created host-owned directory. Files are
    /// created exclusively; preexisting contents are never overwritten.
    pub fn materialize(&self, destination: &Path) -> Result<()> {
        use std::io::Write;
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
        self.validate()?;
        std::fs::DirBuilder::new().mode(0o700).create(destination)?;
        for (name, bytes) in &self.files {
            let path = destination.join(name);
            std::fs::create_dir_all(path.parent().context("missing parent")?)?;
            std::fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW)
                .open(path)?
                .write_all(bytes)?;
        }
        if canonical_digest(&read_files(destination)?)? != self.case.input_digest {
            bail!("materialized fixture differs from frozen input");
        }
        Ok(())
    }

    /// Check the original files and reject extra files before running tests.
    /// Build products belong outside the trial workspace.
    pub fn check_edits(&self, workspace: &Path) -> Result<String> {
        canonical_digest(&self.result_files(workspace)?)
    }

    pub fn result_files(&self, workspace: &Path) -> Result<BTreeMap<String, Vec<u8>>> {
        self.validate()?;
        let actual = read_files(workspace)?;
        self.validate_result_files(&actual)?;
        Ok(actual)
    }

    /// Apply identical edit grants to local snapshots and imported VM bytes.
    pub(crate) fn validate_result_files(&self, actual: &BTreeMap<String, Vec<u8>>) -> Result<()> {
        self.validate()?;
        if actual.values().map(Vec::len).sum::<usize>() > 1024 * 1024 {
            bail!("candidate result exceeds its byte bound");
        }
        if actual.keys().ne(self.files.keys()) {
            bail!("candidate added or removed fixture files");
        }
        for (name, bytes) in actual {
            if !self.allowed_paths.contains(name) && self.files.get(name) != Some(bytes) {
                bail!("candidate changed protected fixture input");
            }
        }
        Ok(())
    }
}

pub fn freeze_reasoning_cases(repository: &Path) -> Result<Vec<FrozenCodingCase>> {
    verifier::FIXTURE_IDS
        .iter()
        .map(|id| {
            FrozenCodingCase::freeze(
                &repository.join("tests/fixtures/reasoning_pilot").join(id),
                id,
                id,
                false,
                false,
            )
        })
        .collect()
}

/// A production evaluation must carry the six regression fixtures plus a
/// separate target and two distinct, undisclosed held-out inputs.
pub fn validate_frozen_suite(plan: &HarnessPlan, cases: &[FrozenCodingCase]) -> Result<()> {
    plan.validate()?;
    if cases.len() != 9 || plan.cases.len() != cases.len() {
        bail!("evaluation requires nine frozen coding cases");
    }
    let mut ids = BTreeSet::new();
    for frozen in cases {
        frozen.validate()?;
        if !ids.insert(&frozen.case.id) || !plan.cases.contains(&frozen.case) {
            bail!("case is not bound to the frozen plan");
        }
    }
    for id in verifier::FIXTURE_IDS {
        if !cases.iter().any(|c| {
            c.case.id == id && c.fixture_id == id && !c.case.held_out && !c.case.predicted_fix
        }) {
            bail!("missing required reasoning regression fixture");
        }
    }
    let target: Vec<_> = cases
        .iter()
        .filter(|c| c.case.predicted_fix && !c.case.held_out)
        .collect();
    let held: Vec<_> = cases
        .iter()
        .filter(|c| c.case.held_out && !c.case.predicted_fix)
        .collect();
    if target.len() != 1
        || held.len() != 2
        || held[0].case.input_digest == held[1].case.input_digest
        || held
            .iter()
            .any(|c| c.case.input_digest == target[0].case.input_digest)
    {
        bail!("target and held-out cases must be distinct frozen inputs");
    }
    let implementation = |case: &FrozenCodingCase| -> Result<String> {
        canonical_digest(
            &case
                .allowed_paths
                .iter()
                .map(|name| (name, &case.files[name]))
                .collect::<BTreeMap<_, _>>(),
        )
    };
    let mut disclosed = cases
        .iter()
        .filter(|case| !case.case.held_out)
        .map(implementation)
        .collect::<Result<BTreeSet<_>>>()?;
    for case in held {
        if case.fixture_id != target[0].fixture_id || !disclosed.insert(implementation(case)?) {
            bail!("held-out variants must match the target family and have undisclosed implementations");
        }
    }
    Ok(())
}

#[cfg(test)]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct FrozenBenchmarkCase {
    pub id: String,
    pub path: String,
    pub content_sha256: String,
    pub held_out: bool,
    pub predicted_fix: bool,
    pub verifier_id: String,
}

/// Counts `validate_frozen_suite` requires: six regressions, one target,
/// two held-out cases, and three repetitions.
#[cfg(test)]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct FrozenSuiteShape {
    pub regression_cases: u8,
    pub target_slots: u8,
    pub held_out_slots: u8,
    pub repetitions: u8,
}

/// A target or held-out input that is not one of the six committed fixtures.
/// Content and verifier stay empty until a freeze supplies the undisclosed bytes.
#[cfg(test)]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct FrozenBenchmarkSlot {
    pub id: String,
    pub held_out: bool,
    pub predicted_fix: bool,
    pub verifier_id: Option<String>,
    pub content_sha256: Option<String>,
}

#[cfg(test)]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct FrozenBenchmarkSlots {
    pub target: FrozenBenchmarkSlot,
    pub held_out: Vec<FrozenBenchmarkSlot>,
    pub same_verifier_family: bool,
    pub distinct_content_digests: bool,
    pub undisclosed_implementations: bool,
}

#[cfg(test)]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct FrozenBenchmarkManifest {
    pub schema: String,
    pub fixtures_root: String,
    pub suite: FrozenSuiteShape,
    pub cases: Vec<FrozenBenchmarkCase>,
    pub slots: FrozenBenchmarkSlots,
}

#[cfg(test)]
pub fn load_frozen_benchmark_manifest(path: &Path) -> Result<FrozenBenchmarkManifest> {
    let bytes = std::fs::read(path)
        .with_context(|| format!("missing frozen benchmark manifest {}", path.display()))?;
    serde_json::from_slice(&bytes)
        .with_context(|| format!("frozen benchmark manifest {} is not valid", path.display()))
}

/// SHA-256 of a fixture tree. Regular files only, in sorted `/` relative-path
/// order. Each file contributes its path, a NUL, its little-endian length, its
/// bytes, and a trailing NUL, after the domain prefix `ca.fixture-content.v1`.
#[cfg(test)]
pub fn fixture_content_sha256(directory: &Path) -> Result<String> {
    let files = fixture_files(directory)?;
    let mut hasher = Sha256::new();
    hasher.update(FIXTURE_CONTENT_DOMAIN);
    for (name, bytes) in &files {
        hasher.update(name.as_bytes());
        hasher.update([0]);
        hasher.update((bytes.len() as u64).to_le_bytes());
        hasher.update(bytes);
        hasher.update([0]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

/// Check the committed six-fixture manifest and the target / held-out slots.
///
/// The six regression rows must match the files under `tests/fixtures/reasoning_pilot`.
/// The slots record the one predicted-fix target and two held-out cases
/// `validate_frozen_suite` requires. Their bytes are not in this manifest.
#[cfg(test)]
pub fn validate_frozen_benchmark_manifest(
    manifest: &FrozenBenchmarkManifest,
    repository: &Path,
) -> Result<()> {
    if manifest.schema != FROZEN_BENCHMARK_SCHEMA {
        bail!("frozen benchmark manifest schema is {}", manifest.schema);
    }
    if manifest.fixtures_root != REASONING_FIXTURES_ROOT || !repo_relative(&manifest.fixtures_root)
    {
        bail!("frozen benchmark fixtures root must be {REASONING_FIXTURES_ROOT}");
    }
    let shape = &manifest.suite;
    if shape.regression_cases as usize != verifier::FIXTURE_IDS.len()
        || shape.target_slots != 1
        || shape.held_out_slots != 2
        || shape.repetitions != 3
        || usize::from(shape.regression_cases)
            + usize::from(shape.target_slots)
            + usize::from(shape.held_out_slots)
            != 9
    {
        bail!(
            "frozen suite shape must match validate_frozen_suite: six regressions, one target, two held-out, three repetitions"
        );
    }
    if manifest.cases.len() != verifier::FIXTURE_IDS.len() {
        bail!("frozen benchmark manifest must list the six reasoning fixtures");
    }
    validate_benchmark_slots(&manifest.slots)?;
    let mut seen = BTreeSet::new();
    for case in &manifest.cases {
        if !seen.insert(case.id.as_str()) {
            bail!("duplicate frozen benchmark case {}", case.id);
        }
        if !verifier::FIXTURE_IDS.contains(&case.id.as_str())
            || case.verifier_id != case.id
            || case.held_out
            || case.predicted_fix
            || case.path != format!("{}/{}", manifest.fixtures_root, case.id)
            || !repo_relative(&case.path)
            || !is_sha256_hex(&case.content_sha256)
        {
            bail!(
                "regression case {} is not a committed reasoning fixture",
                case.id
            );
        }
        let actual = fixture_content_sha256(&repository.join(&case.path))
            .with_context(|| format!("could not digest fixture {} at {}", case.id, case.path))?;
        if actual != case.content_sha256 {
            bail!(
                "fixture {} content digest is {actual}, manifest has {}; update {FROZEN_BENCHMARK_MANIFEST}",
                case.id, case.content_sha256
            );
        }
    }
    if verifier::FIXTURE_IDS.iter().any(|id| !seen.contains(id)) {
        bail!("frozen benchmark manifest is missing a reasoning fixture");
    }
    Ok(())
}

#[cfg(test)]
fn validate_benchmark_slots(slots: &FrozenBenchmarkSlots) -> Result<()> {
    if !slots.same_verifier_family
        || !slots.distinct_content_digests
        || !slots.undisclosed_implementations
    {
        bail!(
            "target and held-out slots must keep validate_frozen_suite's family, digest, and disclosure rules"
        );
    }
    if slots.held_out.len() != 2 {
        bail!("frozen suite needs two held-out slots");
    }
    let mut ids = BTreeSet::new();
    check_benchmark_slot(&slots.target, false, &mut ids)?;
    for slot in &slots.held_out {
        check_benchmark_slot(slot, true, &mut ids)?;
    }
    if slots.target.id != "target"
        || slots.held_out[0].id != "held-out-0"
        || slots.held_out[1].id != "held-out-1"
    {
        bail!("target and held-out slot ids must be target, held-out-0, and held-out-1");
    }
    let verifiers = [
        slots.target.verifier_id.as_deref(),
        slots.held_out[0].verifier_id.as_deref(),
        slots.held_out[1].verifier_id.as_deref(),
    ];
    if verifiers.iter().any(Option::is_some) {
        let family =
            verifiers[0].context("target and held-out slots must name the same verifier")?;
        if !verifier::FIXTURE_IDS.contains(&family)
            || verifiers.iter().any(|id| id != &Some(family))
        {
            bail!("held-out slots must use the target verifier family");
        }
    }
    let digests = [
        slots.target.content_sha256.as_deref(),
        slots.held_out[0].content_sha256.as_deref(),
        slots.held_out[1].content_sha256.as_deref(),
    ];
    if digests.iter().any(Option::is_some) {
        if digests
            .iter()
            .any(|digest| digest.is_none_or(|value| !is_sha256_hex(value)))
        {
            bail!("target and held-out content digests must be sha256 hex when present");
        }
        if digests[1] == digests[2] || digests[0] == digests[1] || digests[0] == digests[2] {
            bail!("target and held-out content digests must be distinct");
        }
    }
    Ok(())
}

#[cfg(test)]
fn check_benchmark_slot(
    slot: &FrozenBenchmarkSlot,
    held_out: bool,
    ids: &mut BTreeSet<String>,
) -> Result<()> {
    let role_ok = if held_out {
        slot.held_out && !slot.predicted_fix
    } else {
        !slot.held_out && slot.predicted_fix
    };
    if !role_ok
        || slot.id.is_empty()
        || verifier::FIXTURE_IDS.contains(&slot.id.as_str())
        || !ids.insert(slot.id.clone())
    {
        bail!(
            "slot {} does not match the target or held-out role",
            slot.id
        );
    }
    Ok(())
}

#[cfg(test)]
fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

#[cfg(test)]
fn repo_relative(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('/')
        && !path.contains('\\')
        && !path.contains('\0')
        && Path::new(path)
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
}

#[cfg(test)]
fn fixture_files(directory: &Path) -> Result<BTreeMap<String, Vec<u8>>> {
    let mut files = BTreeMap::new();
    collect_fixture_files(directory, directory, &mut files)?;
    if files.is_empty() {
        bail!("fixture directory has no files: {}", directory.display());
    }
    Ok(files)
}

#[cfg(test)]
fn collect_fixture_files(
    root: &Path,
    directory: &Path,
    files: &mut BTreeMap<String, Vec<u8>>,
) -> Result<()> {
    let entries = std::fs::read_dir(directory)
        .with_context(|| format!("missing fixture directory {}", directory.display()))?;
    for entry in entries {
        let entry = entry.with_context(|| format!("could not read {}", directory.display()))?;
        let path = entry.path();
        let listed = entry
            .file_type()
            .with_context(|| format!("could not stat {}", path.display()))?;
        let kind = if listed.is_symlink() || listed.is_dir() || listed.is_file() {
            listed
        } else {
            std::fs::symlink_metadata(&path)
                .with_context(|| format!("could not stat {}", path.display()))?
                .file_type()
        };
        if kind.is_symlink() {
            bail!("fixture contains a symlink: {}", path.display());
        }
        if kind.is_dir() {
            collect_fixture_files(root, &path, files)?;
            continue;
        }
        if !kind.is_file() {
            bail!("fixture contains a non-regular file: {}", path.display());
        }
        let relative = path
            .strip_prefix(root)
            .context("fixture path escaped its directory")?;
        let name = relative
            .to_str()
            .context("non-UTF-8 fixture path")?
            .to_owned();
        if !safe_path(&name) {
            bail!("unsafe fixture path {name}");
        }
        let bytes =
            std::fs::read(&path).with_context(|| format!("could not read {}", path.display()))?;
        files.insert(name, bytes);
    }
    Ok(())
}

fn verifier_digest(fixture_id: &str) -> Result<String> {
    canonical_digest(&(
        fixture_id,
        include_str!("../tests/reasoning_pilot_hidden/src/lib.rs"),
        env!("CA_BUILD_DIGEST"),
    ))
}
fn grants_digest(paths: &BTreeSet<String>) -> Result<String> {
    canonical_digest(&(
        "offline-workspace-only-v1",
        crate::harness_worker::CODING_TOOLS,
        paths,
    ))
}
fn safe_path(name: &str) -> bool {
    !name.is_empty()
        && Path::new(name)
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
}
fn read_files(root: &Path) -> Result<BTreeMap<String, Vec<u8>>> {
    let mut policy = crate::workspace_materialization::MaterializationPolicy::benchmark();
    policy.max_entries = 80;
    policy.max_logical_bytes = 1024 * 1024;
    policy.max_depth = 8;
    crate::workspace_materialization::read_bounded_regular_snapshot(root, &policy)?
        .into_iter()
        .map(|(name, bytes)| {
            Ok((
                name.to_str().context("non-UTF-8 fixture path")?.to_owned(),
                bytes,
            ))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn root() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .canonicalize()
            .unwrap()
    }

    #[test]
    fn hrs253_all_six_regression_inputs_are_frozen_and_materialize_exactly() {
        let cases = freeze_reasoning_cases(&root()).unwrap();
        assert_eq!(cases.len(), 6);
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().canonicalize().unwrap();
        for case in cases {
            let path = destination.join(&case.case.id);
            case.materialize(&path).unwrap();
            assert_eq!(case.check_edits(&path).unwrap(), case.case.input_digest);
            assert!(case.materialize(&path).is_err());
            assert!(!case.task().unwrap().is_empty());
        }
    }

    #[test]
    fn hrs253_candidate_cannot_change_tests_or_redirect_fixture_reads() {
        let case = freeze_reasoning_cases(&root()).unwrap().remove(0);
        let temp = tempfile::tempdir().unwrap();
        let directory = temp.path().canonicalize().unwrap();
        let path = directory.join("case");
        case.materialize(&path).unwrap();
        std::fs::write(path.join("src/lib.rs"), "pub fn replacement() {}\n").unwrap();
        assert_ne!(case.check_edits(&path).unwrap(), case.case.input_digest);
        std::fs::write(path.join("tests/public.rs"), "// skip checks").unwrap();
        assert!(case.check_edits(&path).is_err());
        std::fs::write(path.join("tests/public.rs"), &case.files["tests/public.rs"]).unwrap();
        let private = directory.join("private");
        std::fs::create_dir(&private).unwrap();
        std::fs::write(private.join("lib.rs"), "host-private-sentinel").unwrap();
        std::fs::rename(path.join("src"), path.join("old-src")).unwrap();
        std::os::unix::fs::symlink(&private, path.join("src")).unwrap();
        assert!(case.check_edits(&path).is_err());
    }

    #[test]
    fn hrs253_held_out_duplicates_and_missing_regressions_cannot_form_suite() {
        use codex_team::self_improvement::{
            HarnessSettings, SourceRepositorySnapshotV1, HARNESS_SCHEMA,
        };
        let mut cases = freeze_reasoning_cases(&root()).unwrap();
        let mut target = cases[0].clone();
        target.case.id = "target".into();
        target.case.predicted_fix = true;
        let mut held_a = cases[0].clone();
        held_a.case.id = "held-a".into();
        held_a.case.held_out = true;
        let mut held_b = cases[0].clone();
        held_b.case.id = "held-b".into();
        held_b.case.held_out = true;
        for (variant, implementation) in [
            (
                &mut held_a,
                b"pub fn truncate_utf8(input: &str, _: usize) -> String { input.to_owned() }\n"
                    .to_vec(),
            ),
            (
                &mut held_b,
                b"pub fn truncate_utf8(_: &str, _: usize) -> String { String::new() }\n".to_vec(),
            ),
        ] {
            variant.files.insert("src/lib.rs".into(), implementation);
            variant.case.input_digest = canonical_digest(&variant.files).unwrap();
        }
        cases.extend([target, held_a, held_b]);
        let mut plan = HarnessPlan {
            vm: None,
            preparation_seconds: None,
            guidance_source: None,
            activation_executable: None,
            source_files: Default::default(),
            schema: HARNESS_SCHEMA.into(),
            id: "suite".into(),
            baseline: SourceRepositorySnapshotV1 {
                schema: "test".into(),
                branch: "main".into(),
                head: "a".repeat(40),
                tracked_tree_digest: "a".repeat(64),
                submodule_digest: "a".repeat(64),
                repository_fingerprint: "a".repeat(64),
            },
            baseline_binary_digest: "a".repeat(64),
            route_digest: "b".repeat(64),
            price_digest: "c".repeat(64),
            evidence_ids: vec!["task:event".into()],
            cases: cases.iter().map(|c| c.case.clone()).collect(),
            repetitions: 3,
            settings: HarnessSettings::default(),
            digest: String::new(),
        };
        plan.seal().unwrap();
        validate_frozen_suite(&plan, &cases).unwrap();
        cases[8] = cases[7].clone();
        cases[8].case.id = "held-b".into();
        plan.cases = cases.iter().map(|c| c.case.clone()).collect();
        plan.seal().unwrap();
        assert!(validate_frozen_suite(&plan, &cases).is_err());
        cases.remove(0);
        plan.cases = cases.iter().map(|c| c.case.clone()).collect();
        plan.seal().unwrap();
        assert!(validate_frozen_suite(&plan, &cases).is_err());
    }

    #[test]
    fn frozen_benchmark_manifest_matches_reasoning_pilot_fixtures() {
        let repository = root();
        let manifest =
            load_frozen_benchmark_manifest(&repository.join(FROZEN_BENCHMARK_MANIFEST)).unwrap();
        validate_frozen_benchmark_manifest(&manifest, &repository).unwrap();
        assert_eq!(manifest.cases.len(), verifier::FIXTURE_IDS.len());
        assert!(manifest
            .cases
            .iter()
            .all(|case| { !case.held_out && !case.predicted_fix && case.verifier_id == case.id }));
        assert!(manifest.slots.target.predicted_fix && !manifest.slots.target.held_out);
        assert_eq!(manifest.slots.held_out.len(), 2);
        assert!(manifest
            .slots
            .held_out
            .iter()
            .all(|slot| slot.held_out && !slot.predicted_fix));
    }

    #[test]
    fn frozen_benchmark_manifest_rejects_a_stale_fixture_digest() {
        let repository = root();
        let mut manifest =
            load_frozen_benchmark_manifest(&repository.join(FROZEN_BENCHMARK_MANIFEST)).unwrap();
        let case = &mut manifest.cases[0];
        let id = case.id.clone();
        let replacement = if case.content_sha256.starts_with('0') {
            "1"
        } else {
            "0"
        };
        case.content_sha256.replace_range(0..1, replacement);
        let error = validate_frozen_benchmark_manifest(&manifest, &repository).unwrap_err();
        let message = error.to_string();
        assert!(message.contains(&id), "{message}");
        assert!(message.contains(FROZEN_BENCHMARK_MANIFEST), "{message}");
    }

    #[test]
    fn frozen_benchmark_manifest_rejects_a_held_out_slot_marked_as_the_target() {
        let repository = root();
        let mut manifest =
            load_frozen_benchmark_manifest(&repository.join(FROZEN_BENCHMARK_MANIFEST)).unwrap();
        manifest.slots.held_out[0].predicted_fix = true;
        let error = validate_frozen_benchmark_manifest(&manifest, &repository).unwrap_err();
        assert!(error.to_string().contains("held-out-0"), "{error}");
    }
}
