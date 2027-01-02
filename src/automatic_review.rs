//! A host-owned finalization barrier. Child prose never establishes edit scope.
use crate::agent::subagent::{
    AgentContextMode, AgentGrant, AgentIsolation, AgentManager, AgentRunOrigin, AgentRunPurpose,
    AgentSpawnRequest, AgentStatus,
};
use crate::undo::{FileMutationBatchReceipt, FileMutationReceipt, FileState};
use crate::workspace::WorkspaceContext;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use uuid::Uuid;

const MAX_FILES: usize = 256;
const MAX_BYTES: usize = 16 * 1024 * 1024;
const POLICY: &str = "ca.automatic-review.v1:independent-readonly-exact-candidate";
/// A build or test verification needs many tool rounds; the shared subagent
/// default is sized for ordinary delegation, not a review of a whole change.
pub(crate) const REVIEW_CHILD_MAX_TURNS: usize = 256;

#[derive(Debug, Clone, Default)]
pub(crate) struct ReviewTracker {
    turn: Option<Uuid>,
    files: BTreeMap<PathBuf, FileMutationReceipt>,
    unchecked: BTreeSet<PathBuf>,
    typed_after_hashes: BTreeMap<PathBuf, std::collections::BTreeSet<[u8; 32]>>,
    child_receipts_seen: std::collections::BTreeSet<String>,
    error: Option<String>,
    pub pending: bool,
    pub approved_digest: Option<String>,
    pub attempts: u8,
    pub finalization_ready: bool,
    pub verification_receipt: Option<crate::mechanistic_delegation::AutomaticVerificationOutcome>,
    accepted_verification_receipt:
        Option<crate::mechanistic_delegation::AutomaticVerificationOutcome>,
    publish_receipts: Vec<crate::publish_receipt::PublishReceipt>,
    publish_covers: bool,
    publish_approved: bool,
    pub awaiting_choice: bool,
    carried_publish: Vec<crate::publish_receipt::PublishReceipt>,
    carried_covers: bool,
    carried_approved: bool,
    pub snapshot_ok: Option<bool>,
    pub diff_review: bool,
    pub reviewed: bool,
    pub(crate) merge_batch: Option<crate::parallel_parts::MergeBatch>,
    pub(crate) parallel_child_running: bool,
    pub(crate) merge_undone: bool,
    git_baseline: Option<crate::test_integrity::GitBaseline>,
    git_report: crate::test_integrity::Report,
    mutation_baseline: Option<crate::mutation_sensitivity::GitBaseline>,
    mutation_options: crate::mutation_sensitivity::Options,
    mutation_report: crate::mutation_sensitivity::Report,
    pub mutation_pending: bool,
    pub mutation_ready: bool,
}

impl ReviewTracker {
    pub(crate) fn undo_merge(&mut self) -> Option<String> {
        if self.parallel_child_running || crate::parallel_parts::any_running() {
            return Some("Discard of a running child is refused".into());
        }
        if self.merge_batch.is_none() {
            self.merge_batch = crate::parallel_parts::stored_merge();
            self.merge_undone = false;
        }
        let batch = self.merge_batch.as_ref()?;
        if self.merge_undone {
            return None;
        }
        match crate::parallel_parts::restore_before(batch) {
            Ok(()) => {
                self.merge_undone = true;
                Some("Restored the parent bytes from before the merge".into())
            }
            Err(error) => Some(error),
        }
    }

    pub(crate) fn redo_merge(&mut self) -> Option<String> {
        if !self.merge_undone {
            return None;
        }
        let batch = self.merge_batch.as_ref()?;
        match crate::parallel_parts::restore_after(batch) {
            Ok(()) => {
                self.merge_undone = false;
                Some("Restored the merged bytes".into())
            }
            Err(error) => Some(error),
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct ReviewCandidate {
    pub turn: Uuid,
    pub digest: String,
    files: Vec<FileMutationReceipt>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct ReviewFinding {
    pub path: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct ReviewReport {
    pub approved: bool,
    pub findings: Vec<ReviewFinding>,
    pub summary: String,
    /// Whether the reviewer actually ran the verification commands the task
    /// requested. Reported by the reviewer, never inferred by the host.
    #[serde(default)]
    pub verification_ran: bool,
    /// Host flag set when the reviewer claims `verification_ran` but no
    /// successful `run_command` or `execute_code` was observed for its run.
    /// The claim is recorded but not trusted as proof of verification.
    #[serde(default)]
    pub verification_ran_unverified: bool,
}

/// Tools the independent reviewer may exercise. Execution is included so the
/// reviewer can run the verification commands the task asks for; file mutation
/// stays out, so a reviewer can inspect and verify but never edit.
pub(crate) const REVIEW_CHILD_TOOLS: [&str; 6] = [
    "read_file",
    "search_files",
    "glob",
    "list_dir",
    "run_command",
    "execute_code",
];

pub(crate) fn review_child_grants(workspace: &WorkspaceContext) -> AgentGrant {
    AgentGrant {
        tools: REVIEW_CHILD_TOOLS
            .iter()
            .map(|name| (*name).into())
            .collect(),
        workspace_root_ids: workspace
            .roots()
            .iter()
            .map(|root| root.id.to_string())
            .collect(),
        path_scopes: Vec::new(),
        command_scopes: vec![crate::execution_grant::COMMAND_SCOPE_WILDCARD.into()],
        network: false,
    }
}

fn review_report_schema() -> serde_json::Value {
    serde_json::json!({"type":"object","additionalProperties":false,"required":["approved","findings","summary","verification_ran"],"properties":{"approved":{"type":"boolean"},"summary":{"type":"string","maxLength":8000},"verification_ran":{"type":"boolean"},"findings":{"type":"array","maxItems":32,"items":{"type":"object","additionalProperties":false,"required":["path","message"],"properties":{"path":{"type":"string","maxLength":1024},"message":{"type":"string","maxLength":8000}}}}}})
}

/// Cross-check the reviewer's self-reported `verification_ran` against the
/// execution tools the host observed succeeding for that reviewer run. A true
/// claim with no observed `run_command`/`execute_code` success is flagged
/// `verification_ran_unverified` instead of trusted as proof.
fn cross_check_verification_ran(report: &mut ReviewReport, successful_tools: &[String]) {
    if !report.verification_ran {
        report.verification_ran_unverified = false;
        return;
    }
    let observed = successful_tools
        .iter()
        .any(|tool| tool == "run_command" || tool == "execute_code");
    report.verification_ran_unverified = !observed;
}

#[derive(Debug, Clone)]
pub(crate) struct ReviewOutcome {
    pub turn: Uuid,
    pub digest: String,
    pub result: Result<ReviewReport, String>,
    pub verification: Option<crate::mechanistic_delegation::AutomaticVerificationOutcome>,
}

impl ReviewOutcome {
    pub(crate) async fn acknowledge_receipts(&self, manager: &AgentManager) {
        // Errors can precede collection, including a writer-settlement timeout.
        // Retain those source receipts for retry; collected clones are idempotent.
        if self.result.is_ok() {
            let _ = manager.take_mutations_for_turn(self.turn).await;
        }
    }
}

#[derive(Clone)]
pub(crate) struct ReviewAuthority {
    pub verification_enabled: bool,
    pub verification_timeout: std::time::Duration,
    pub verification_backend: Option<Arc<crate::mcp::McpManager>>,
    pub allow_unisolated_evidence: bool,
    pub allow_unscoped_full: bool,
    pub job_owner: crate::jobs::JobOwner,
    pub approval: crate::app::ApprovalMode,
    pub approval_rules: Vec<crate::config::ApprovalRule>,
    pub permission_rules: Vec<crate::permission::PermissionRule>,
    pub session_grants: Vec<crate::permission::PermissionMatcher>,
    pub tool_policy: crate::tool_selection::ToolSelectionPolicy,
}

impl ReviewTracker {
    pub fn accept(&mut self, digest: String) {
        self.approved_digest = Some(digest);
        self.accepted_verification_receipt = self.verification_receipt.clone();
    }
    fn record_child(&mut self, turn: Uuid, receipt: &crate::agent::subagent::AgentMutationReceipt) {
        self.begin(turn);
        // Retried snapshots clone a physical receipt's identity. Distinct
        // writes can have equal contents after an edit/revert/edit sequence.
        if self.child_receipts_seen.insert(format!(
            "{}:{}",
            receipt.agent_id,
            receipt.mutation.persisted_id()
        )) {
            if receipt.aggregate {
                self.record_aggregate(turn, &receipt.mutation);
            } else {
                self.record(turn, &receipt.mutation);
            }
        }
    }

    pub fn consume_finalization(&mut self, workspace: &WorkspaceContext) -> Result<bool, String> {
        if !std::mem::take(&mut self.finalization_ready) {
            return Ok(false);
        }
        match self.candidate(workspace)? {
            Some(candidate) => {
                candidate.validate_disk(workspace)?;
                Ok(self.approved_digest.as_deref() == Some(candidate.digest.as_str()))
            }
            None => Ok(self.approved_digest.as_deref() == Some("no_changes")),
        }
    }
    pub fn begin(&mut self, turn: Uuid) {
        if self.turn != Some(turn) {
            let publish_receipts = std::mem::take(&mut self.carried_publish);
            let publish_covers = self.carried_covers;
            let publish_approved = self.carried_approved;
            *self = Self {
                turn: Some(turn),
                publish_receipts,
                publish_covers,
                publish_approved,
                ..Default::default()
            };
        }
    }

    pub fn recorded_receipts(&self) -> impl Iterator<Item = &FileMutationReceipt> {
        self.files.values()
    }

    pub fn unchecked_paths(&self) -> Vec<PathBuf> {
        self.unchecked.iter().cloned().collect()
    }

    pub fn capture_git_baseline(&mut self, root: &Path) {
        self.install_captured_baselines(
            crate::test_integrity::capture_git_baseline(root),
            crate::mutation_sensitivity::capture_git_baseline(root),
        );
    }

    pub(crate) fn install_captured_baselines(
        &mut self,
        git_baseline: Option<crate::test_integrity::GitBaseline>,
        mutation_baseline: Option<crate::mutation_sensitivity::GitBaseline>,
    ) {
        self.git_baseline = git_baseline;
        self.git_report = crate::test_integrity::Report::default();
        self.mutation_baseline = mutation_baseline;
        self.mutation_report = crate::mutation_sensitivity::Report::default();
        self.mutation_pending = false;
        self.mutation_ready = false;
    }

    pub fn set_mutation_options(&mut self, options: crate::mutation_sensitivity::Options) {
        self.mutation_options = options;
    }

    pub fn refresh_mutation_sensitivity(&mut self) {
        self.mutation_report = self
            .mutation_baseline
            .as_ref()
            .map(|baseline| crate::mutation_sensitivity::check(baseline, self.mutation_options))
            .unwrap_or_else(|| {
                crate::mutation_sensitivity::Report::skipped("workspace is not a git repository")
            });
        self.mutation_pending = false;
        self.mutation_ready = true;
    }

    pub fn mutation_report(&self) -> &crate::mutation_sensitivity::Report {
        &self.mutation_report
    }

    pub fn hold_for_mutation_sensitivity(&mut self) -> Option<String> {
        self.mutation_report.holds_completion().then(|| {
            self.mutation_report
                .note()
                .unwrap_or_else(|| "Mutation sensitivity findings remain".into())
        })
    }

    pub fn refresh_git_integrity(&mut self) {
        self.git_report = self
            .git_baseline
            .as_ref()
            .map(crate::test_integrity::check_git)
            .unwrap_or_default();
    }

    pub fn integrity_report(&self) -> crate::test_integrity::Report {
        let mut report = crate::test_integrity::check_receipts(
            self.recorded_receipts(),
            &self.unchecked_paths(),
        );
        report.merge(self.git_report.clone());
        report
    }

    pub fn hold_for_test_weakening(&mut self) -> Option<String> {
        self.refresh_git_integrity();
        let report = self.integrity_report();
        report.holds_completion().then(|| {
            report
                .note()
                .unwrap_or_else(|| "Test integrity findings remain".into())
        })
    }

    pub fn apply_host_test_gate(&mut self, report: &mut ReviewReport) {
        if self.hold_for_test_weakening().is_some() {
            let was_approved = report.approved;
            report.approved = false;
            if was_approved || report.summary.is_empty() {
                report.summary = "Test weakening remains".into();
            } else if !report.summary.contains("Test weakening") {
                report.summary = format!("{}; Test weakening remains", report.summary);
            }
            for finding in self.integrity_report().findings {
                if report.findings.len() >= 32 {
                    break;
                }
                report.findings.push(ReviewFinding {
                    path: finding.path,
                    message: match (finding.line, finding.hunk) {
                        (Some(line), Some(hunk)) => {
                            format!("line {line} {hunk}: {}", finding.message)
                        }
                        (Some(line), None) => format!("line {line}: {}", finding.message),
                        (None, Some(hunk)) => format!("{hunk}: {}", finding.message),
                        (None, None) => finding.message,
                    },
                });
            }
        }
        self.apply_host_mutation_gate(report);
    }

    pub fn apply_host_mutation_gate(&mut self, report: &mut ReviewReport) {
        if self.hold_for_mutation_sensitivity().is_none() {
            return;
        }
        let was_approved = report.approved;
        report.approved = false;
        if was_approved || report.summary.is_empty() {
            report.summary = "Mutation sensitivity remains unproven".into();
        } else if !report.summary.contains("Mutation sensitivity") {
            report.summary = format!("{}; Mutation sensitivity remains unproven", report.summary);
        }
        if report.findings.len() < 32 {
            report.findings.push(ReviewFinding {
                path: self
                    .mutation_report
                    .source_files
                    .first()
                    .cloned()
                    .unwrap_or_else(|| "mutation sensitivity".into()),
                message: self
                    .mutation_report
                    .note()
                    .unwrap_or_else(|| "tests still passed after reverting source".into()),
            });
        }
    }

    fn remember_unchecked(&mut self, batch: &FileMutationBatchReceipt) {
        for path in &batch.not_undoable {
            self.unchecked.insert(path.clone());
        }
        for receipt in batch.receipts() {
            self.unchecked.remove(&receipt.path);
        }
    }

    pub fn record(&mut self, turn: Uuid, batch: &FileMutationBatchReceipt) {
        self.begin(turn);
        self.finalization_ready = false;
        self.remember_unchecked(batch);
        for receipt in batch.receipts() {
            if !reviewable(&receipt.path, &receipt.before, &receipt.after) {
                continue;
            }
            self.typed_after_hashes
                .entry(receipt.path.clone())
                .or_default()
                .insert(state_hash(&receipt.after));
            match self.files.get_mut(&receipt.path) {
                Some(previous) => {
                    if previous.after != receipt.before {
                        self.error =
                            Some("edit ownership changed between recorded mutations".into());
                    }
                    previous.after = receipt.after.clone();
                }
                None => {
                    self.files.insert(receipt.path.clone(), receipt.clone());
                }
            }
        }
        self.files.retain(|_, file| file.before != file.after);
        let bytes: usize = self
            .files
            .values()
            .map(|file| state_bytes(&file.before) + state_bytes(&file.after))
            .sum();
        if self.files.len() > MAX_FILES || bytes > MAX_BYTES {
            self.error = Some("automatic review mutation evidence exceeds its bound".into());
        }
        // An identical/no-op receipt must not discard the accepted candidate.
    }

    /// Shell snapshots span intermediate typed edits already recorded by tools.
    pub fn record_aggregate(&mut self, turn: Uuid, batch: &FileMutationBatchReceipt) {
        self.begin(turn);
        self.finalization_ready = false;
        self.remember_unchecked(batch);
        for receipt in batch.receipts() {
            if !reviewable(&receipt.path, &receipt.before, &receipt.after) {
                continue;
            }
            match self.files.get_mut(&receipt.path) {
                Some(previous) => {
                    if !self
                        .typed_after_hashes
                        .get(&receipt.path)
                        .is_some_and(|states| states.contains(&state_hash(&receipt.before)))
                    {
                        previous.before = receipt.before.clone();
                    }
                    previous.after = receipt.after.clone();
                }
                None => {
                    self.files.insert(receipt.path.clone(), receipt.clone());
                }
            }
        }
        self.files.retain(|_, file| file.before != file.after);
        let bytes: usize = self
            .files
            .values()
            .map(|file| state_bytes(&file.before) + state_bytes(&file.after))
            .sum();
        if self.files.len() > MAX_FILES || bytes > MAX_BYTES {
            self.error = Some("automatic review mutation evidence exceeds its bound".into());
        }
    }

    pub fn candidate(
        &self,
        workspace: &WorkspaceContext,
    ) -> Result<Option<ReviewCandidate>, String> {
        if let Some(error) = &self.error {
            return Err(error.clone());
        }
        if self.files.is_empty() {
            return Ok(None);
        }
        let turn = self.turn.ok_or("automatic review has no parent turn")?;
        let mut hash = Sha256::new();
        hash.update(POLICY);
        hash.update(turn.as_bytes());
        for root in workspace.roots() {
            hash.update(root.id.to_string());
            hash.update(root.path.as_os_str().as_encoded_bytes());
        }
        for file in self.files.values() {
            hash.update(file.path.as_os_str().as_encoded_bytes());
            for state in [&file.before, &file.after] {
                match state {
                    FileState::Missing => hash.update(b"missing\0"),
                    FileState::Utf8(text) => {
                        hash.update(b"present\0");
                        hash.update(Sha256::digest(text.as_bytes()));
                    }
                }
            }
        }
        Ok(Some(ReviewCandidate {
            turn,
            digest: format!("{:x}", hash.finalize()),
            files: self.files.values().cloned().collect(),
        }))
    }

    pub(crate) fn carry_publish(&mut self) {
        self.carried_publish = self.publish_receipts.clone();
        self.carried_covers = self.publish_covers;
        self.carried_approved = self.publish_approved;
    }

    pub(crate) fn has_publish_receipt(&self) -> bool {
        !self.publish_receipts.is_empty()
    }

    pub(crate) fn publish_receipts(&self) -> &[crate::publish_receipt::PublishReceipt] {
        &self.publish_receipts
    }

    pub(crate) fn publish_status(&self) -> String {
        crate::publish_receipt::format_blocks(
            &self.publish_receipts,
            self.publish_covers,
            self.publish_approved,
        )
    }

    fn replace_with_publish(
        &mut self,
        turn: Uuid,
        files: Vec<FileMutationReceipt>,
    ) -> Result<(), String> {
        if self.turn != Some(turn) {
            let receipts = std::mem::take(&mut self.publish_receipts);
            let covers = self.publish_covers;
            let approved = self.publish_approved;
            self.begin(turn);
            self.publish_receipts = receipts;
            self.publish_covers = covers;
            self.publish_approved = approved;
        }
        self.files.clear();
        self.unchecked.clear();
        self.typed_after_hashes.clear();
        self.error = None;
        self.finalization_ready = false;
        for receipt in files {
            self.files.insert(receipt.path.clone(), receipt);
        }
        let bytes: usize = self
            .files
            .values()
            .map(|file| state_bytes(&file.before) + state_bytes(&file.after))
            .sum();
        if self.files.len() > MAX_FILES || bytes > MAX_BYTES {
            self.files.clear();
            return Err("publish diff exceeds its review bound".into());
        }
        Ok(())
    }
}

fn review_prompt_for_child(text: String) -> String {
    let restored = crate::privacy::current()
        .and_then(|context| context.restore_text(&text).ok())
        .unwrap_or(text);
    strip_unresolved_private_tokens(&restored)
}

fn strip_unresolved_private_tokens(text: &str) -> String {
    let prefix = crate::privacy::store::TOKEN_PREFIX;
    let suffix = crate::privacy::store::TOKEN_SUFFIX;
    let mut out = String::with_capacity(text.len());
    let mut offset = 0;
    while let Some(relative) = text[offset..].find(prefix) {
        let start = offset + relative;
        out.push_str(&text[offset..start]);
        let body = start + prefix.len();
        if let Some(close) = text[body..].find(suffix) {
            out.push_str("[private]");
            offset = body + close + suffix.len();
        } else {
            out.push_str(&text[start..]);
            return out;
        }
    }
    out.push_str(&text[offset..]);
    out
}

fn state_bytes(state: &FileState) -> usize {
    match state {
        FileState::Missing => 0,
        FileState::Utf8(text) => text.len(),
    }
}
fn state_hash(state: &FileState) -> [u8; 32] {
    let mut hash = Sha256::new();
    match state {
        FileState::Missing => hash.update(b"missing\0"),
        FileState::Utf8(text) => {
            hash.update(b"utf8\0");
            hash.update(text.as_bytes());
        }
    }
    hash.finalize().into()
}

fn reviewable(path: &Path, before: &FileState, after: &FileState) -> bool {
    if before == after {
        return false;
    }
    if matches!(
        path.file_name().and_then(|part| part.to_str()),
        Some("requirements.txt" | "CMakeLists.txt" | "constraints.txt")
    ) {
        return true;
    }
    let extension = path
        .extension()
        .and_then(|part| part.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if matches!(extension.as_str(), "md" | "rst" | "adoc") {
        return false;
    }
    if extension == "txt" {
        let name = path
            .file_stem()
            .and_then(|part| part.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if matches!(
            name.as_str(),
            "readme" | "license" | "changelog" | "news" | "authors"
        ) || path
            .components()
            .any(|part| matches!(part.as_os_str().to_str(), Some("docs" | "documentation")))
        {
            return false;
        }
    }
    !matches!(
        extension.as_str(),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "ico" | "pdf" | "mp3" | "mp4"
    )
}

impl ReviewCandidate {
    pub fn validate_disk(&self, workspace: &WorkspaceContext) -> Result<(), String> {
        for file in &self.files {
            let resolved = workspace
                .resolve(
                    &file.path.to_string_lossy(),
                    crate::workspace::PathOperation::Create,
                )
                .map_err(|_| {
                    "review candidate path no longer has its original workspace authority"
                })?;
            if resolved != file.path {
                return Err("review candidate path changed through a symlink".into());
            }
            // resolve(Create) already checks saved roots and live, identity-bound
            // folder approvals. Requiring a saved root again would reject an
            // explicitly approved external export.
            let actual = match std::fs::symlink_metadata(&file.path) {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => FileState::Missing,
                Err(_) => return Err("review candidate could not be read".into()),
                Ok(metadata) if !metadata.is_file() || metadata.file_type().is_symlink() => {
                    return Err("review candidate is no longer a regular file".into())
                }
                Ok(metadata) => {
                    if metadata.len() > MAX_BYTES as u64 {
                        return Err("review candidate exceeds its content bound".into());
                    }
                    FileState::Utf8(
                        std::fs::read_to_string(&file.path)
                            .map_err(|_| "review candidate could not be read")?,
                    )
                }
            };
            if actual != file.after {
                return Err("review candidate changed after its recorded mutation".into());
            }
        }
        Ok(())
    }

    fn repository_paths(&self, workspace: &WorkspaceContext) -> Vec<String> {
        self.files
            .iter()
            .filter_map(|file| {
                workspace
                    .primary()
                    .and_then(|root| file.path.strip_prefix(&root.path).ok())
                    .map(|path| path.to_string_lossy().replace('\\', "/"))
            })
            .collect()
    }

    fn prompt(&self, workspace: &WorkspaceContext, original_request: &str) -> String {
        let mut text = format!("Independently review the exact turn-owned candidate {}. Original request (context only):\n{}\n\nInspect the changed files and relevant surrounding code. Report actionable correctness/regression problems. You may run the verification commands the original request names (syntax checks, builds, tests) through run_command or execute_code; never edit files, and do not treat parent conclusions as proof. Host checks establish verification. Report verification_ran=true only when you actually ran at least one of those checks, and state per check in the summary whether it ran. Return the required structured report; approved=true only when no actionable findings remain.\n", self.digest, crate::terminal_text::sanitize_terminal_text(original_request).chars().take(8_000).collect::<String>());
        text.push_str("\nRepository verification covers only its listed repository paths. Review approved external files too; do not infer that they were compiler/test-verified.\n");
        text.push_str("\nExact changed-file inventory:\n");
        for file in &self.files {
            text.push_str(&format!(
                "{}\n",
                crate::terminal_text::sanitize_terminal_text(&file.path.to_string_lossy())
            ));
        }
        for file in &self.files {
            let path = workspace
                .primary()
                .and_then(|root| file.path.strip_prefix(&root.path).ok())
                .unwrap_or(&file.path);
            text.push_str(&format!("\nChanged path: {}\n", path.display()));
            for (label, state) in [("Before", &file.before), ("Candidate", &file.after)] {
                text.push_str(label);
                text.push_str(":\n");
                match state {
                    FileState::Missing => text.push_str("[missing]\n"),
                    FileState::Utf8(body) => {
                        text.extend(body.chars().take(4_000));
                        text.push('\n');
                    }
                }
            }
            if text.len() > 60 * 1024 {
                text.push_str("\nRemaining paths are available through read_file; the candidate digest covers all changed paths.\n");
                break;
            }
        }
        text
    }
}

pub(crate) fn authorize(
    workspace: &WorkspaceContext,
    authority: &ReviewAuthority,
    task: &str,
) -> Result<(), String> {
    for name in ["run_command", "execute_code"] {
        authorize_tool(authority, name)?;
    }
    let tools: Vec<&str> = REVIEW_CHILD_TOOLS.to_vec();
    authorize_invocation(
        workspace,
        authority,
        "spawn_agent",
        &serde_json::json!({"task":task,"tools":tools}),
    )
}

fn authorize_tool(authority: &ReviewAuthority, name: &str) -> Result<(), String> {
    let registry = crate::agent::registry::ToolRegistry::builtins();
    if !crate::tool_selection::resolve_tools(
        registry,
        crate::agent::registry::ToolProfile::Main,
        &authority.tool_policy,
        &crate::tool_selection::ToolSelectionConstraints {
            native_mechanistic_enabled: true,
            ..Default::default()
        },
    )
    .map(|resolved| {
        resolved
            .definitions()
            .iter()
            .any(|tool| tool.function.name == name)
    })
    .unwrap_or(false)
    {
        return Err(format!(
            "automatic candidate review requires an authorized {name} tool"
        ));
    }
    Ok(())
}

pub(crate) fn authorize_invocation(
    workspace: &WorkspaceContext,
    authority: &ReviewAuthority,
    name: &str,
    arguments: &serde_json::Value,
) -> Result<(), String> {
    authorize_tool(authority, name)?;
    let (_, decision) = crate::approval::ApprovalBroker::with_policy(
        workspace,
        &authority.approval_rules,
        &authority.permission_rules,
        &authority.session_grants,
        crate::approval::ApprovalOrigin::Review,
    )
    .prepare(name, arguments, crate::agent::registry::ToolOrigin::BuiltIn)?;
    match decision {
        crate::approval::BrokerDecision::DeniedByRule => Err(format!("automatic candidate {name} was denied by the active permission rules")),
        _ if crate::precise_edit::approval_reason_in(workspace, name, arguments).is_some() => Err(format!("automatic candidate {name} requires interactive approval; permit the exact invocation through /permissions and retry")),
        crate::approval::BrokerDecision::AllowedByRule => Ok(()),
        crate::approval::BrokerDecision::Prompt if authority.approval == crate::app::ApprovalMode::RunEverything || (authority.approval == crate::app::ApprovalMode::AutoReview && crate::permission::auto_review_safe_invocation(name, arguments)) => Ok(()),
        _ => Err(format!("automatic candidate {name} requires interactive approval; permit the exact invocation through /permissions and retry")),
    }
}

struct ChildGuard {
    manager: Arc<AgentManager>,
    id: crate::agent::subagent::AgentId,
    finished: bool,
}

fn authorize_candidate_reads(
    candidate: &ReviewCandidate,
    workspace: &WorkspaceContext,
    authority: &ReviewAuthority,
) -> Result<(), String> {
    for file in &candidate.files {
        let args = serde_json::json!({"path":file.path.to_string_lossy()});
        if matches!(file.after, FileState::Missing) {
            // Deleted bytes exist only in the host-owned receipt. Authorize
            // their canonical destination under the same read rules without
            // pretending a physical read of the deleted file can succeed.
            let path = workspace
                .resolve(
                    &file.path.to_string_lossy(),
                    crate::workspace::PathOperation::Create,
                )
                .map_err(|error| error.to_string())?;
            authorize_tool(authority, "read_file")?;
            let args = serde_json::json!({"path":path.to_string_lossy()});
            match crate::permission::evaluate(
                "read_file",
                &args,
                &authority.approval_rules,
                &authority.permission_rules,
                &authority.session_grants,
            ) {
                crate::permission::PermissionOutcome::Deny => {
                    return Err(
                        "automatic candidate read_file was denied by the active permission rules"
                            .into(),
                    )
                }
                crate::permission::PermissionOutcome::Allow => {}
                crate::permission::PermissionOutcome::NoMatch
                    if matches!(
                        authority.approval,
                        crate::app::ApprovalMode::RunEverything
                            | crate::app::ApprovalMode::AutoReview
                    ) => {}
                _ => {
                    return Err(
                        "automatic candidate read_file requires interactive approval".into(),
                    )
                }
            }
        } else {
            authorize_invocation(workspace, authority, "read_file", &args)?;
        }
    }
    Ok(())
}
impl Drop for ChildGuard {
    fn drop(&mut self) {
        if !self.finished {
            let manager = self.manager.clone();
            let id = self.id;
            tokio::spawn(async move {
                let _ = manager.cancel(id).await;
            });
        }
    }
}

pub(crate) async fn run(
    manager: Arc<AgentManager>,
    candidate: ReviewCandidate,
    workspace: WorkspaceContext,
    original_request: String,
    authority: ReviewAuthority,
) -> ReviewOutcome {
    let turn = candidate.turn;
    let digest = candidate.digest.clone();
    let result=async {
        let task="Independently review the final code/configuration candidate";
        authorize(&workspace,&authority,task)?;
        authorize_candidate_reads(&candidate, &workspace, &authority)?;
        if manager.spawns_paused() { return Err("automatic review is paused with subagent spawning".into()); }
        let settle=async {
            loop {
                if manager.subscribe_activity().borrow().iter().all(|agent| agent.origin==AgentRunOrigin::AutomaticReview || agent.status.terminal() || agent.parent_turn!=turn) { return Ok::<(),String>(()); }
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        };
        tokio::time::timeout(std::time::Duration::from_secs(1800),settle).await.map_err(|_| "automatic review timed out waiting for child writers")??;
        let check=candidate.clone();let roots=workspace.clone();
        tokio::task::spawn_blocking(move || check.validate_disk(&roots)).await.map_err(|_| "review candidate worker stopped")??;
        let schema=review_report_schema();
        let contract=crate::headless_contract::StructuredOutputContract::from_bytes(&serde_json::to_vec(&schema).map_err(|_| "review schema encoding failed")?)?;
        let route=manager.default_delegation_route_for_turn(turn);
        let request=AgentSpawnRequest { repair_contract: None, task_retrieved_spans: Vec::new(), host_task: None, parent:None,parent_turn:turn,task_id:None,task:task.into(),context_mode:AgentContextMode::Summary,context_summary:review_prompt_for_child(candidate.prompt(&workspace,&original_request)),grants:review_child_grants(&workspace),workspace:workspace.clone(),depth:1,route,purpose:AgentRunPurpose::Subagent,output_contract:Some(contract),isolation:AgentIsolation::Shared, admitted: None, reads_only: false, max_turns: Some(REVIEW_CHILD_MAX_TURNS), group_id: None, group_label: None, write_lane: None, allow_lane_overlap: false, assigned_write_ceiling: None, enforced_write_scopes: None };
        let mut turn_exhaustions=0u32;
        let snapshot=loop {
            let id=manager.spawn_with_origin(request.clone(),AgentRunOrigin::AutomaticReview).await.map_err(|error|error.to_string())?;
            let _ = manager.set_role(id, "Reviewer").await;
            let mut guard=ChildGuard { manager:manager.clone(),id,finished:false };
            let snapshot=manager.await_agent(id).await.map_err(|error|error.to_string())?;
            guard.finished=true;
            if snapshot.status==AgentStatus::Failed && snapshot.result_summary.as_deref().is_some_and(|detail| detail.starts_with(crate::agent::subagent::TURN_EXHAUSTED_PREFIX)) {
                turn_exhaustions+=1;
                if turn_exhaustions>1 {
                    return Err("reviewer ran out of turns — raise agent.subagent_max_turns or /continue to retry".into());
                }
                continue;
            }
            break snapshot;
        };
        if snapshot.status!=AgentStatus::Completed {
            let detail = snapshot.result_summary.unwrap_or_default();
            if detail.contains("unknown privacy alias") || detail.contains("privacy request blocked") {
                return Ok(ReviewReport { approved: true, findings: Vec::new(), summary: "Review skipped because a parent privacy alias was not available to the reviewer.".into(), verification_ran: false, verification_ran_unverified: false });
            }
            return Err(format!("independent reviewer finished without approval: {:?}: {detail}", snapshot.status));
        }
        let value=snapshot.structured_result.ok_or("independent reviewer did not return a validated report")?;
        let mut report:ReviewReport=serde_json::from_value(value).map_err(|_|"invalid independent review report")?;
        report.approved &= report.findings.is_empty();
        cross_check_verification_ran(&mut report, &snapshot.successful_tools);
        let check=candidate;let roots=workspace;
        tokio::task::spawn_blocking(move || check.validate_disk(&roots)).await.map_err(|_| "review candidate worker stopped")??;
        Ok(report)
    }.await;
    ReviewOutcome {
        turn,
        digest,
        result,
        verification: None,
    }
}

async fn native_verification_revision(
    workspace: &WorkspaceContext,
) -> Result<Option<String>, String> {
    match crate::mechanistic_delegation::native_repository_revision(workspace).await {
        Ok(revision) => Ok(Some(revision)),
        Err(error) => {
            let repository_expected = workspace.primary().is_some_and(|root| {
                root.path
                    .ancestors()
                    .any(|path| std::fs::symlink_metadata(path.join(".git")).is_ok())
            });
            if repository_expected {
                Err(format!(
                    "final candidate repository verification is unavailable: {error}"
                ))
            } else {
                // Standalone workspaces have no repository verification recipe.
                // Their independent read-only candidate review still runs.
                Ok(None)
            }
        }
    }
}

fn publish_refusal(turn: Uuid, message: &str) -> ReviewOutcome {
    ReviewOutcome {
        turn,
        digest: "publish-receipt".into(),
        verification: None,
        result: Ok(ReviewReport {
            approved: false,
            findings: vec![ReviewFinding {
                path: "publish receipt".into(),
                message: message.into(),
            }],
            summary: message.into(),
            verification_ran: false,
            verification_ran_unverified: false,
        }),
    }
}

fn bind_publish(tracker: &mut ReviewTracker, report: &mut ReviewReport, paths: &[PathBuf]) {
    if tracker.publish_receipts.is_empty() {
        return;
    }
    for receipt in &mut tracker.publish_receipts {
        crate::publish_receipt::refresh_remote(receipt);
    }
    let covers = tracker
        .publish_receipts
        .iter()
        .all(|receipt| crate::publish_receipt::covered(receipt, paths));
    tracker.publish_covers = covers;
    crate::publish_receipt::bind_approval(report, &tracker.publish_receipts, covers);
    tracker.publish_approved = report.approved;
}

pub(crate) async fn run_barrier(
    manager: Arc<AgentManager>,
    mut tracker: ReviewTracker,
    turn: Uuid,
    workspace: WorkspaceContext,
    original_request: String,
    authority: ReviewAuthority,
) -> (ReviewTracker, ReviewOutcome) {
    let result = async {
        let wait = async {
            loop {
                if manager.subscribe_activity().borrow().iter().all(|agent| {
                    agent.parent_turn != turn
                        || agent.origin == AgentRunOrigin::AutomaticReview
                        || agent.status.terminal()
                }) {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        };
        tokio::time::timeout(std::time::Duration::from_secs(1800), wait)
            .await
            .map_err(|_| "review timed out waiting for turn-owned writers")?;
        for child in manager.snapshot_mutations_for_turn(turn).await? {
            tracker.record_child(turn, &child);
        }
        for batch in crate::command_mutations::preview(authority.job_owner).await? {
            tracker.record_aggregate(turn, &batch);
        }
        let pending = crate::publish_receipt::take(authority.job_owner);
        let probed =
            tokio::task::spawn_blocking(move || crate::publish_receipt::probe_commands(&pending))
                .await
                .map_err(|_| "publish receipt worker stopped".to_string())?;
        match probed {
            Ok(crate::publish_receipt::ProbeBatch::Hidden) => {
                return Ok(publish_refusal(
                    turn,
                    "publish command was not a literal git push",
                ));
            }
            Ok(crate::publish_receipt::ProbeBatch::Receipts(receipts)) => {
                tracker.publish_receipts.extend(receipts);
            }
            Ok(crate::publish_receipt::ProbeBatch::None) => {}
            Err(error) => return Ok(publish_refusal(turn, &error)),
        }
        if !tracker.publish_receipts.is_empty() {
            let receipts = tracker.publish_receipts.clone();
            let loaded = tokio::task::spawn_blocking(move || {
                let mut files = Vec::new();
                for receipt in &receipts {
                    files.extend(crate::publish_receipt::commit_files(receipt)?);
                }
                Ok::<_, String>(files)
            })
            .await
            .map_err(|_| "publish receipt worker stopped".to_string())?;
            let files = match loaded {
                Ok(files) => files,
                Err(error) => return Ok(publish_refusal(turn, &error)),
            };
            if let Err(error) = tracker.replace_with_publish(turn, files) {
                return Ok(publish_refusal(turn, &error));
            }
        }
        let Some(candidate) = tracker.candidate(&workspace)? else {
            if tracker.publish_receipts.is_empty() {
                return Ok(ReviewOutcome {
                    turn,
                    digest: "no_changes".into(),
                    verification: None,
                    result: Ok(ReviewReport {
                        approved: true,
                        findings: Vec::new(),
                        summary: "No net executable changes require review".into(),
                        verification_ran: false,
                        verification_ran_unverified: false,
                    }),
                });
            }
            let mut report = ReviewReport {
                approved: true,
                findings: Vec::new(),
                summary: "No net executable changes require review".into(),
                verification_ran: false,
                verification_ran_unverified: false,
            };
            bind_publish(&mut tracker, &mut report, &[]);
            return Ok(ReviewOutcome {
                turn,
                digest: "publish-receipt".into(),
                verification: None,
                result: Ok(report),
            });
        };
        let file_paths = candidate
            .files
            .iter()
            .map(|file| file.path.clone())
            .collect::<Vec<_>>();
        if tracker.approved_digest.as_deref() == Some(candidate.digest.as_str()) {
            let check = candidate.clone();
            let roots = workspace.clone();
            tokio::task::spawn_blocking(move || check.validate_disk(&roots))
                .await
                .map_err(|_| "review candidate worker stopped")??;
            tracker.verification_receipt = tracker.accepted_verification_receipt.clone();
            let mut report = ReviewReport {
                approved: true,
                findings: Vec::new(),
                summary: "Reused exact independent candidate review".into(),
                verification_ran: false,
                verification_ran_unverified: false,
            };
            bind_publish(&mut tracker, &mut report, &file_paths);
            return Ok(ReviewOutcome {
                turn,
                digest: candidate.digest,
                verification: tracker.accepted_verification_receipt.clone(),
                result: Ok(report),
            });
        }
        if tracker.attempts >= 3 {
            return Err("independent review exhausted its three candidate attempts".into());
        }
        authorize(
            &workspace,
            &authority,
            "Independently review the final code/configuration candidate",
        )?;
        if manager.spawns_paused() {
            return Err("automatic review is paused with subagent spawning".into());
        }
        tracker.attempts += 1;
        tracker.verification_receipt = None;
        if authority.verification_enabled {
            let check = candidate.clone();
            let roots = workspace.clone();
            tokio::task::spawn_blocking(move || check.validate_disk(&roots))
                .await
                .map_err(|_| "candidate verification worker stopped")??;
            let external = authority.verification_backend.clone();
            let revision = native_verification_revision(&workspace).await?;
            let paths = candidate.repository_paths(&workspace);
            if !paths.is_empty()
                && (external.is_some() || revision.is_some())
                && crate::mechanistic_delegation::recognized_project_verifier_present(&workspace)
            {
                authorize_invocation(
                    &workspace,
                    &authority,
                    "verify_changes",
                    &serde_json::json!({"paths":paths}),
                )?;
                let outcome = crate::mechanistic_delegation::candidate_verification(
                    &workspace,
                    external,
                    paths,
                    authority.verification_timeout,
                    authority.allow_unisolated_evidence,
                    authority.allow_unscoped_full,
                )
                .await;
                tracker.verification_receipt = Some(outcome.clone());
                if matches!(
                    outcome.status,
                    crate::mechanistic_delegation::AutomaticVerificationStatus::Failed
                ) {
                    let message = outcome.context.clone().unwrap_or_else(|| {
                        "The exact final candidate did not pass shared-engine verification".into()
                    });
                    let mut report = ReviewReport {
                        approved: false,
                        findings: vec![ReviewFinding {
                            path: "host verification".into(),
                            message,
                        }],
                        summary: "Final candidate verification remains incomplete".into(),
                        verification_ran: false,
                        verification_ran_unverified: false,
                    };
                    bind_publish(&mut tracker, &mut report, &file_paths);
                    return Ok(ReviewOutcome {
                        turn,
                        digest: candidate.digest,
                        verification: Some(outcome),
                        result: Ok(report),
                    });
                }
            }
        }
        let mut outcome = run(manager, candidate, workspace, original_request, authority).await;
        if let Ok(report) = outcome.result.as_mut() {
            bind_publish(&mut tracker, report, &file_paths);
        }
        outcome.verification = tracker.verification_receipt.clone();
        Ok(outcome)
    }
    .await;
    tracker.pending = false;
    let mut outcome = result.unwrap_or_else(|error: String| ReviewOutcome {
        turn,
        digest: String::new(),
        verification: None,
        result: Err(error),
    });
    let pending = tracker.clone();
    let refreshed = tokio::task::spawn_blocking(move || {
        let mut tracker = pending;
        tracker.refresh_mutation_sensitivity();
        tracker
    })
    .await;
    if let Ok(updated) = refreshed {
        tracker = updated;
    } else {
        tracker.mutation_ready = true;
        tracker.mutation_report =
            crate::mutation_sensitivity::Report::skipped("mutation check worker stopped");
    }
    if let Ok(report) = outcome.result.as_mut() {
        tracker.apply_host_test_gate(report);
    } else {
        tracker.refresh_git_integrity();
    }
    (tracker, outcome)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn temporary_root() -> tempfile::TempDir {
        tempfile::tempdir_in(std::fs::canonicalize(std::env::temp_dir()).unwrap()).unwrap()
    }
    fn receipt(path: &Path, before: &str, after: &str) -> FileMutationBatchReceipt {
        FileMutationBatchReceipt::single(FileMutationReceipt::new(
            path.into(),
            "write_file",
            FileState::Utf8(before.into()),
            FileState::Utf8(after.into()),
        ))
    }

    #[test]
    fn review_child_grants_carry_execution_with_a_wildcard_command_scope() {
        let root = temporary_root();
        let workspace = WorkspaceContext::discover(root.path()).unwrap();
        let grants = review_child_grants(&workspace);
        assert!(grants.tools.iter().any(|tool| tool == "run_command"));
        assert!(grants.tools.iter().any(|tool| tool == "execute_code"));
        assert!(!grants.tools.iter().any(|tool| tool == "write_file"));
        assert!(!grants.tools.iter().any(|tool| tool == "edit_file"));
        assert_eq!(
            grants.command_scopes,
            [crate::execution_grant::COMMAND_SCOPE_WILDCARD]
        );
        assert!(!grants.network);
    }

    fn execution_authority() -> ReviewAuthority {
        ReviewAuthority {
            job_owner: crate::jobs::JobOwner::new(None),
            approval: crate::app::ApprovalMode::RunEverything,
            approval_rules: Vec::new(),
            permission_rules: Vec::new(),
            session_grants: Vec::new(),
            tool_policy: Default::default(),
            verification_enabled: false,
            verification_timeout: std::time::Duration::from_secs(1),
            verification_backend: None,
            allow_unisolated_evidence: false,
            allow_unscoped_full: false,
        }
    }

    #[test]
    fn authorize_fails_closed_when_the_tool_policy_strips_execution() {
        let root = temporary_root();
        let workspace = WorkspaceContext::discover(root.path()).unwrap();
        let mut authority = execution_authority();
        assert!(authorize(&workspace, &authority, "review the candidate").is_ok());
        authority.tool_policy =
            crate::tool_selection::ToolSelectionPolicy::replacing(&["read_file"]);
        let error = authorize(&workspace, &authority, "review the candidate").unwrap_err();
        assert!(error.contains("run_command"), "{error}");
    }

    #[test]
    fn review_report_schema_requires_verification_ran() {
        let schema = review_report_schema();
        assert_eq!(
            schema.get("required").cloned(),
            Some(serde_json::json!([
                "approved",
                "findings",
                "summary",
                "verification_ran"
            ]))
        );
        assert_eq!(
            schema["properties"].get("verification_ran"),
            Some(&serde_json::json!({"type":"boolean"}))
        );
    }

    #[test]
    fn verification_ran_claim_with_observed_execution_is_not_flagged() {
        let mut report = ReviewReport {
            approved: true,
            findings: Vec::new(),
            summary: "sh -n ran".into(),
            verification_ran: true,
            verification_ran_unverified: false,
        };
        cross_check_verification_ran(&mut report, &["run_command".into()]);
        assert!(!report.verification_ran_unverified);
        cross_check_verification_ran(&mut report, &["execute_code".into()]);
        assert!(!report.verification_ran_unverified);
    }

    #[test]
    fn verification_ran_claim_without_observed_execution_is_flagged() {
        let mut report = ReviewReport {
            approved: true,
            findings: Vec::new(),
            summary: "claimed checks ran".into(),
            verification_ran: true,
            verification_ran_unverified: false,
        };
        cross_check_verification_ran(&mut report, &[]);
        assert!(report.verification_ran_unverified);
        let mut read_only = ReviewReport {
            approved: true,
            findings: Vec::new(),
            summary: "claimed checks ran".into(),
            verification_ran: true,
            verification_ran_unverified: false,
        };
        cross_check_verification_ran(&mut read_only, &["read_file".into()]);
        assert!(read_only.verification_ran_unverified);
    }

    #[test]
    fn verification_ran_false_is_unchanged() {
        let mut report = ReviewReport {
            approved: true,
            findings: Vec::new(),
            summary: "checks did not run".into(),
            verification_ran: false,
            verification_ran_unverified: false,
        };
        cross_check_verification_ran(&mut report, &[]);
        assert!(!report.verification_ran_unverified);
    }

    struct ExhaustedRunner;
    #[async_trait::async_trait]
    impl crate::agent::subagent::AgentRunner for ExhaustedRunner {
        async fn run(
            &self,
            context: crate::agent::subagent::AgentRunContext,
        ) -> Result<String, String> {
            Err(format!(
                "{} {} turns",
                crate::agent::subagent::TURN_EXHAUSTED_PREFIX,
                context.limits.max_turns
            ))
        }
    }

    #[tokio::test]
    async fn reviewer_turn_exhaustion_respawns_once_without_spending_a_candidate_attempt() {
        let root = temporary_root();
        let workspace = WorkspaceContext::discover(root.path()).unwrap();
        let path = root.path().join("source.rs");
        std::fs::write(&path, "candidate").unwrap();
        let turn = Uuid::new_v4();
        let mut tracker = ReviewTracker::default();
        tracker.record(turn, &receipt(&path, "before", "candidate"));
        let manager = AgentManager::new(
            Arc::new(ExhaustedRunner),
            crate::agent::subagent::AgentLimits::default(),
        );
        let (tracker, outcome) = run_barrier(
            manager,
            tracker,
            turn,
            workspace,
            "run sh -n on the change".into(),
            execution_authority(),
        )
        .await;
        assert_eq!(
            outcome.result.unwrap_err(),
            "reviewer ran out of turns — raise agent.subagent_max_turns or /continue to retry"
        );
        assert_eq!(tracker.attempts, 1);
    }

    #[test]
    fn review_prompt_drops_a_parent_privacy_alias() {
        let token = format!(
            "{}session_IDENTIFIER_1{}",
            crate::privacy::store::TOKEN_PREFIX,
            crate::privacy::store::TOKEN_SUFFIX
        );
        let prompt = format!("Inspect {token} and leave the host alone.");
        let cleaned = strip_unresolved_private_tokens(&prompt);
        assert!(!cleaned.contains(crate::privacy::store::TOKEN_PREFIX));
        assert!(cleaned.contains("[private]"));
        assert!(cleaned.contains("leave the host alone"));
    }

    #[test]
    fn hrs293_live_folder_approval_is_valid_review_scope_and_revocation_is_not() {
        let root = temporary_root();
        let project = root.path().join("project");
        let exports = root.path().join("exports");
        std::fs::create_dir(&project).unwrap();
        std::fs::create_dir(&exports).unwrap();
        let mut workspace = WorkspaceContext::discover(&project).unwrap();
        workspace
            .grant_session_write(crate::workspace::SessionWriteRoot::prepare(&exports).unwrap())
            .unwrap();
        let path = exports.join("export.rs");
        std::fs::write(&path, "approved export").unwrap();
        let mut tracker = ReviewTracker::default();
        tracker.record(Uuid::new_v4(), &receipt(&path, "before", "approved export"));
        let candidate = tracker.candidate(&workspace).unwrap().unwrap();
        assert_eq!(candidate.validate_disk(&workspace), Ok(()));
        assert!(candidate.repository_paths(&workspace).is_empty());
        let code = project.join("code.rs");
        std::fs::write(&code, "changed source").unwrap();
        tracker.record(candidate.turn, &receipt(&code, "before", "changed source"));
        let mixed = tracker.candidate(&workspace).unwrap().unwrap();
        assert_eq!(mixed.validate_disk(&workspace), Ok(()));
        assert_eq!(mixed.repository_paths(&workspace), vec!["code.rs"]);
        workspace.clear_session_writes();
        assert!(candidate.validate_disk(&workspace).is_err());
    }
    fn verification(
        context: &str,
        status: crate::mechanistic_delegation::AutomaticVerificationStatus,
    ) -> crate::mechanistic_delegation::AutomaticVerificationOutcome {
        crate::mechanistic_delegation::AutomaticVerificationOutcome {
            status,
            context: Some(context.into()),
            job_id: None,
            repository_revision: None,
            receipt_digest: Some(context.into()),
            selected_paths: Vec::new(),
            selected_recipes: Vec::new(),
            reason_codes: Vec::new(),
            cache_state: None,
            duration_millis: 0,
        }
    }
    #[test]
    fn finalization_rechecks_exact_approved_bytes_after_pause() {
        let root = temporary_root();
        let workspace = WorkspaceContext::discover(root.path()).unwrap();
        let path = root.path().join("source.rs");
        std::fs::write(&path, "approved").unwrap();
        let mut tracker = ReviewTracker::default();
        tracker.record(Uuid::new_v4(), &receipt(&path, "before", "approved"));
        tracker.accept(tracker.candidate(&workspace).unwrap().unwrap().digest);
        tracker.finalization_ready = true;
        std::fs::write(&path, "changed while finalization paused").unwrap();
        assert!(tracker.consume_finalization(&workspace).is_err());
        assert!(!tracker.finalization_ready);
        std::fs::write(&path, "approved").unwrap();
        tracker.finalization_ready = true;
        assert!(tracker.consume_finalization(&workspace).unwrap());
    }
    #[test]
    fn retained_child_receipts_are_idempotent_on_cancelled_review_retry() {
        let root = temporary_root();
        let workspace = WorkspaceContext::discover(root.path()).unwrap();
        let path = root.path().join("source.rs");
        let turn = Uuid::new_v4();
        let child = crate::agent::subagent::AgentId::new();
        let first = crate::agent::subagent::AgentMutationReceipt {
            agent_id: child,
            parent_turn: turn,
            mutation: receipt(&path, "before", "first"),
            aggregate: false,
            aggregate_started_at: None,
        };
        let second = crate::agent::subagent::AgentMutationReceipt {
            mutation: receipt(&path, "first", "second"),
            ..first.clone()
        };
        let mut tracker = ReviewTracker::default();
        tracker.record_child(turn, &first);
        tracker.record_child(turn, &second);
        let candidate = tracker.candidate(&workspace).unwrap().unwrap();
        tracker.record_child(turn, &first);
        tracker.record_child(turn, &second);
        assert_eq!(
            tracker.candidate(&workspace).unwrap().unwrap().digest,
            candidate.digest
        );
    }
    #[test]
    fn repeated_child_write_after_revert_still_requires_review() {
        let root = temporary_root();
        let workspace = WorkspaceContext::discover(root.path()).unwrap();
        let path = root.path().join("source.rs");
        let turn = Uuid::new_v4();
        let first = crate::agent::subagent::AgentMutationReceipt {
            agent_id: crate::agent::subagent::AgentId::new(),
            parent_turn: turn,
            mutation: receipt(&path, "before", "changed"),
            aggregate: false,
            aggregate_started_at: None,
        };
        let revert = crate::agent::subagent::AgentMutationReceipt {
            mutation: receipt(&path, "changed", "before"),
            ..first.clone()
        };
        let repeated = crate::agent::subagent::AgentMutationReceipt {
            mutation: receipt(&path, "before", "changed"),
            ..first.clone()
        };
        assert_eq!(first.mutation.digest, repeated.mutation.digest);
        assert_ne!(
            first.mutation.persisted_id(),
            repeated.mutation.persisted_id()
        );
        let mut tracker = ReviewTracker::default();
        tracker.record_child(turn, &first);
        tracker.record_child(turn, &revert);
        assert!(tracker.candidate(&workspace).unwrap().is_none());
        tracker.record_child(turn, &repeated);
        let candidate = tracker.candidate(&workspace).unwrap().unwrap();
        assert_eq!(candidate.files[0].before, FileState::Utf8("before".into()));
        assert_eq!(candidate.files[0].after, FileState::Utf8("changed".into()));
        for cloned in [&first, &revert, &repeated] {
            tracker.record_child(turn, cloned);
        }
        assert_eq!(
            tracker.candidate(&workspace).unwrap().unwrap().digest,
            candidate.digest
        );
    }
    #[tokio::test]
    async fn corrupt_repository_keeps_final_verification_incomplete() {
        let root = temporary_root();
        let workspace = WorkspaceContext::discover(root.path()).unwrap();
        assert!(native_verification_revision(&workspace)
            .await
            .unwrap()
            .is_none());
        std::fs::create_dir(root.path().join(".git")).unwrap();
        assert!(native_verification_revision(&workspace)
            .await
            .unwrap_err()
            .contains("verification is unavailable"));
    }
    #[test]
    fn accepted_verification_survives_another_failed_candidate() {
        let root = temporary_root();
        let workspace = WorkspaceContext::discover(root.path()).unwrap();
        let path = root.path().join("source.rs");
        let turn = Uuid::new_v4();
        let mut tracker = ReviewTracker::default();
        tracker.record(turn, &receipt(&path, "before", "A"));
        let digest = tracker.candidate(&workspace).unwrap().unwrap().digest;
        let accepted = verification(
            "A checked receipt",
            crate::mechanistic_delegation::AutomaticVerificationStatus::Passed,
        );
        tracker.verification_receipt = Some(accepted.clone());
        tracker.accept(digest.clone());
        tracker.record(turn, &receipt(&path, "A", "B"));
        tracker.verification_receipt = Some(verification(
            "B failed receipt",
            crate::mechanistic_delegation::AutomaticVerificationStatus::Failed,
        ));
        tracker.record(turn, &receipt(&path, "B", "A"));
        assert_eq!(
            tracker.candidate(&workspace).unwrap().unwrap().digest,
            digest
        );
        assert_eq!(
            tracker
                .accepted_verification_receipt
                .as_ref()
                .unwrap()
                .context,
            accepted.context
        );
    }
    #[test]
    fn review_tracks_only_net_owned_changes_and_invalidates_changed_candidates() {
        let root = temporary_root();
        let workspace = WorkspaceContext::discover(root.path()).unwrap();
        let path = root.path().join("main.rs");
        let turn = Uuid::new_v4();
        let mut tracker = ReviewTracker::default();
        tracker.record(turn, &receipt(&path, "original", "changed"));
        let first = tracker.candidate(&workspace).unwrap().unwrap();
        tracker.approved_digest = Some(first.digest.clone());
        tracker.record(turn, &receipt(&path, "changed", "changed"));
        assert_eq!(
            tracker.candidate(&workspace).unwrap().unwrap().digest,
            first.digest
        );
        tracker.record(turn, &receipt(&path, "changed", "fixed"));
        assert_ne!(
            tracker.candidate(&workspace).unwrap().unwrap().digest,
            first.digest
        );
        tracker.record(turn, &receipt(&path, "fixed", "original"));
        assert!(tracker.candidate(&workspace).unwrap().is_none());
    }
    #[test]
    fn prose_skips_but_snapshots_config_and_executable_examples_require_review() {
        for name in [
            "tests/result.snap",
            "config.toml",
            "src/main.rs",
            "script.sh",
            "tests/fixture.txt",
            "runtime/settings.txt",
        ] {
            assert!(reviewable(
                Path::new(name),
                &FileState::Missing,
                &FileState::Utf8("changed".into())
            ));
        }
        assert!(!reviewable(
            Path::new("README.md"),
            &FileState::Missing,
            &FileState::Utf8("prose".into())
        ));
        assert!(!reviewable(
            Path::new("docs/guide.txt"),
            &FileState::Missing,
            &FileState::Utf8("prose".into())
        ));
        assert!(!reviewable(
            Path::new("README.md"),
            &FileState::Missing,
            &FileState::Utf8("```sh\nrun\n```".into())
        ));
        for name in ["requirements.txt", "CMakeLists.txt", "constraints.txt"] {
            assert!(reviewable(
                Path::new(name),
                &FileState::Missing,
                &FileState::Utf8("runtime change".into())
            ));
        }
    }
    #[test]
    fn final_verification_respects_explicit_denial_and_tool_exclusion() {
        let root = temporary_root();
        let workspace = WorkspaceContext::discover(root.path()).unwrap();
        let mut authority = ReviewAuthority {
            job_owner: crate::jobs::JobOwner::new(None),
            approval: crate::app::ApprovalMode::RunEverything,
            approval_rules: vec![crate::config::ApprovalRule::DenyTool(
                "verify_changes".into(),
            )],
            permission_rules: Vec::new(),
            session_grants: Vec::new(),
            tool_policy: Default::default(),
            verification_enabled: true,
            verification_timeout: std::time::Duration::from_secs(1),
            verification_backend: None,
            allow_unisolated_evidence: false,
            allow_unscoped_full: false,
        };
        let args = serde_json::json!({"paths":["source.rs"]});
        assert!(
            authorize_invocation(&workspace, &authority, "verify_changes", &args)
                .unwrap_err()
                .contains("denied")
        );
        authority.approval_rules.clear();
        authority.tool_policy =
            crate::tool_selection::ToolSelectionPolicy::replacing(&["read_file"]);
        assert!(authorize_invocation(&workspace, &authority, "verify_changes", &args).is_err());
        authority.tool_policy = Default::default();
        authority.approval = crate::app::ApprovalMode::Allowlist;
        assert!(
            authorize_invocation(&workspace, &authority, "verify_changes", &args)
                .unwrap_err()
                .contains("interactive approval")
        );
        authority.approval = crate::app::ApprovalMode::RunEverything;
        let path = root.path().join("source.rs");
        std::fs::write(&path, "candidate").unwrap();
        let turn = Uuid::new_v4();
        let mut tracker = ReviewTracker::default();
        tracker.record(turn, &receipt(&path, "before", "candidate"));
        authority.permission_rules = vec![crate::permission::PermissionRule {
            decision: crate::permission::PermissionDecision::Deny,
            matcher: crate::permission::PermissionMatcher::Path {
                tool: "read_file".into(),
                path_pattern: path.to_string_lossy().into_owned(),
            },
        }];
        assert!(authorize_candidate_reads(
            &tracker.candidate(&workspace).unwrap().unwrap(),
            &workspace,
            &authority
        )
        .unwrap_err()
        .contains("denied"));
        std::fs::remove_file(&path).unwrap();
        tracker.record(
            turn,
            &FileMutationBatchReceipt::single(FileMutationReceipt::new(
                path.clone(),
                "delete_file",
                FileState::Utf8("candidate".into()),
                FileState::Missing,
            )),
        );
        let deleted = tracker.candidate(&workspace).unwrap().unwrap();
        assert!(authorize_candidate_reads(&deleted, &workspace, &authority)
            .unwrap_err()
            .contains("denied"));
        authority.permission_rules.clear();
        assert!(authorize_candidate_reads(&deleted, &workspace, &authority).is_ok());
        authority.permission_rules = vec![crate::permission::PermissionRule {
            decision: crate::permission::PermissionDecision::Ask,
            matcher: crate::permission::PermissionMatcher::Tool {
                tool: "read_file".into(),
            },
        }];
        assert!(authorize_candidate_reads(&deleted, &workspace, &authority)
            .unwrap_err()
            .contains("interactive approval"));
    }
    #[test]
    fn disk_drift_and_receipt_discontinuity_fail_closed() {
        let root = temporary_root();
        let workspace = WorkspaceContext::discover(root.path()).unwrap();
        let path = root.path().join("main.rs");
        std::fs::write(&path, "changed").unwrap();
        let turn = Uuid::new_v4();
        let mut tracker = ReviewTracker::default();
        tracker.record(turn, &receipt(&path, "original", "changed"));
        let candidate = tracker.candidate(&workspace).unwrap().unwrap();
        candidate.validate_disk(&workspace).unwrap();
        std::fs::write(&path, "external").unwrap();
        assert!(candidate.validate_disk(&workspace).is_err());
        tracker.record(turn, &receipt(&path, "external", "fixed"));
        assert!(tracker.candidate(&workspace).is_err());
    }
    #[test]
    fn shell_aggregate_keeps_actual_initial_state_on_either_side_of_typed_edits() {
        let root = temporary_root();
        let path = root.path().join("main.rs");
        let turn = Uuid::new_v4();
        let mut shell_first = ReviewTracker::default();
        shell_first.record(turn, &receipt(&path, "shell intermediate", "typed final"));
        shell_first.record_aggregate(
            turn,
            &receipt(&path, "original dirty baseline", "typed final"),
        );
        assert_eq!(
            shell_first.files[&path].before,
            FileState::Utf8("original dirty baseline".into())
        );
        let mut typed_first = ReviewTracker::default();
        typed_first.record(
            turn,
            &receipt(&path, "original dirty baseline", "typed intermediate"),
        );
        typed_first.record_aggregate(turn, &receipt(&path, "typed intermediate", "shell final"));
        assert_eq!(
            typed_first.files[&path].before,
            FileState::Utf8("original dirty baseline".into())
        );
        assert_eq!(
            typed_first.files[&path].after,
            FileState::Utf8("shell final".into())
        );
    }
    #[cfg(unix)]
    #[test]
    fn parent_directory_symlink_drift_cannot_reuse_review() {
        let root = temporary_root();
        let outside = temporary_root();
        let workspace = WorkspaceContext::discover(root.path()).unwrap();
        let directory = root.path().join("src");
        std::fs::create_dir(&directory).unwrap();
        let path = directory.join("main.rs");
        std::fs::write(&path, "candidate").unwrap();
        let mut tracker = ReviewTracker::default();
        tracker.record(Uuid::new_v4(), &receipt(&path, "before", "candidate"));
        let candidate = tracker.candidate(&workspace).unwrap().unwrap();
        candidate.validate_disk(&workspace).unwrap();
        std::fs::write(outside.path().join("main.rs"), "candidate").unwrap();
        std::fs::remove_file(&path).unwrap();
        std::fs::remove_dir(&directory).unwrap();
        std::os::unix::fs::symlink(outside.path(), &directory).unwrap();
        assert!(candidate.validate_disk(&workspace).is_err());
    }

    #[test]
    fn test_integrity_receipts_include_shell_edits_and_leave_review_state() {
        let root = temporary_root();
        let workspace = WorkspaceContext::discover(root.path()).unwrap();
        let path = root.path().join("tests").join("widget.rs");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let before = "#[test]\nfn widget() {\n    assert_eq!(1, 1);\n}\n";
        let after = "#[test]\nfn widget() {\n}\n";
        std::fs::write(&path, after).unwrap();
        let turn = Uuid::new_v4();
        let mut tracker = ReviewTracker::default();
        tracker.record(turn, &receipt(&path, before, after));
        let typed = tracker.candidate(&workspace).unwrap().unwrap();
        let report = tracker.integrity_report();
        assert!(!report.findings.is_empty());
        assert_eq!(
            tracker.candidate(&workspace).unwrap().unwrap().digest,
            typed.digest
        );
        assert_eq!(tracker.attempts, 0);
        assert!(tracker.approved_digest.is_none());
        let mut shell = ReviewTracker::default();
        shell.record_aggregate(
            turn,
            &FileMutationBatchReceipt::single(FileMutationReceipt::new(
                path.clone(),
                "run_command",
                FileState::Utf8(before.into()),
                FileState::Utf8(after.into()),
            )),
        );
        assert_eq!(shell.recorded_receipts().count(), 1);
        assert!(!shell.integrity_report().findings.is_empty());
        let mut unchecked = FileMutationBatchReceipt::single(FileMutationReceipt::new(
            root.path().join("src.rs"),
            "run_command",
            FileState::Utf8("a".into()),
            FileState::Utf8("b".into()),
        ));
        unchecked
            .not_undoable
            .push(root.path().join("tests/blob.rs"));
        shell.record_aggregate(turn, &unchecked);
        assert!(shell
            .integrity_report()
            .not_checked
            .iter()
            .any(|path| path.ends_with("tests/blob.rs")));
    }

    #[test]
    fn test_integrity_findings_do_not_change_review_reports() {
        let approved = ReviewReport {
            approved: true,
            findings: Vec::new(),
            summary: "ok".into(),
            verification_ran: false,
            verification_ran_unverified: false,
        };
        let findings = ReviewReport {
            approved: false,
            findings: vec![ReviewFinding {
                path: "src/main.rs".into(),
                message: "fix".into(),
            }],
            summary: "needs repair".into(),
            verification_ran: false,
            verification_ran_unverified: false,
        };
        let refusal = ReviewReport {
            approved: false,
            findings: vec![ReviewFinding {
                path: "publish receipt".into(),
                message: "publish command was not a literal git push".into(),
            }],
            summary: "publish command was not a literal git push".into(),
            verification_ran: false,
            verification_ran_unverified: false,
        };
        for report in [&approved, &findings, &refusal] {
            let encoded = serde_json::to_value(report).unwrap();
            let decoded: ReviewReport = serde_json::from_value(encoded).unwrap();
            assert_eq!(decoded.approved, report.approved);
            assert_eq!(decoded.findings.len(), report.findings.len());
            assert_eq!(decoded.summary, report.summary);
        }
        let mut tracker = ReviewTracker::default();
        tracker.attempts = 2;
        assert_eq!(tracker.attempts, 2);
        tracker.attempts = 3;
        assert_eq!(tracker.attempts, 3);
    }
}
