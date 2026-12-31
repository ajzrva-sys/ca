use crate::agent::subagent::{AgentId, AgentStatus};
use crate::app::ModelInfo;
use crate::undo::{FileMutationBatchReceipt, FileMutationReceipt, FileState};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use uuid::Uuid;

pub const DEFAULT_CANDIDATES: usize = 2;
pub const MAX_CANDIDATES: usize = 5;
pub const MAX_REQUEST_BYTES: usize = 64 * 1024;
const MAX_SUMMARY_BYTES: usize = 32 * 1024;
const MAX_RATIONALE_BYTES: usize = 16 * 1024;
const MAX_PLAN_BYTES: usize = 32 * 1024;
const MAX_DIFF_PREVIEW_BYTES: usize = 8 * 1024;
const MAX_APPLY_FILES: usize = crate::undo::MAX_MUTATION_BATCH_FILES;
const MAX_APPLY_FILE_BYTES: usize = crate::undo::MAX_UNDO_FILE_BYTES;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CandidateRoute {
    pub provider: String,
    pub model: String,
}

impl CandidateRoute {
    pub fn label(&self) -> String {
        format!("{}/{}", self.provider, self.model)
    }
}

impl From<&ModelInfo> for CandidateRoute {
    fn from(model: &ModelInfo) -> Self {
        Self {
            provider: model.provider.clone(),
            model: model.id.clone(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CandidateId(pub u8);

impl CandidateId {
    pub fn label(self) -> String {
        format!("candidate-{}", self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MultiRunDefinition {
    pub request: String,
    pub candidates: Vec<CandidateDefinition>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CandidateDefinition {
    pub id: CandidateId,
    pub route: CandidateRoute,
    pub worktree_label: String,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum MultiRunError {
    #[error("multi-run requires a non-empty request")]
    EmptyRequest,
    #[error("multi-run request exceeds {MAX_REQUEST_BYTES} bytes")]
    RequestTooLarge,
    #[error("multi-run requires 2-{MAX_CANDIDATES} candidates")]
    CandidateCount,
    #[error("multi-run requires at least one available provider/model route")]
    NoRoutes,
    #[error("unknown multi-run candidate")]
    UnknownCandidate,
    #[error("candidate result is incomplete")]
    IncompleteResult,
    #[error("multi-run structured result is invalid: {0}")]
    InvalidReport(String),
    #[error("select a completed candidate before applying a draft")]
    NoHumanWinner,
    #[error("only a completed candidate with local evidence can be picked")]
    CandidateNotPickable,
    #[error("this multi-run draft was already applied")]
    AlreadyApplied,
}

impl MultiRunDefinition {
    pub fn build(
        request: impl Into<String>,
        count: usize,
        current: Option<&ModelInfo>,
        available: &[ModelInfo],
    ) -> Result<Self, MultiRunError> {
        let request = request.into();
        if request.trim().is_empty() {
            return Err(MultiRunError::EmptyRequest);
        }
        if request.len() > MAX_REQUEST_BYTES {
            return Err(MultiRunError::RequestTooLarge);
        }
        if !(2..=MAX_CANDIDATES).contains(&count) {
            return Err(MultiRunError::CandidateCount);
        }
        let routes = ordered_routes(current, available);
        if routes.is_empty() {
            return Err(MultiRunError::NoRoutes);
        }
        let candidates = (0..count)
            .map(|index| CandidateDefinition {
                id: CandidateId((index + 1) as u8),
                route: routes[index % routes.len()].clone(),
                worktree_label: format!("multi-run-{}", index + 1),
            })
            .collect();
        Ok(Self {
            request: request.trim().to_string(),
            candidates,
        })
    }

    pub fn set_route(
        &mut self,
        id: CandidateId,
        route: CandidateRoute,
    ) -> Result<(), MultiRunError> {
        let candidate = self
            .candidates
            .iter_mut()
            .find(|candidate| candidate.id == id)
            .ok_or(MultiRunError::UnknownCandidate)?;
        candidate.route = route;
        Ok(())
    }
}

pub fn ordered_routes(current: Option<&ModelInfo>, available: &[ModelInfo]) -> Vec<CandidateRoute> {
    let mut routes = Vec::new();
    let mut seen = HashSet::new();
    if let Some(current) = current {
        let route = CandidateRoute::from(current);
        if seen.insert(route.clone()) {
            routes.push(route);
        }
    }
    let mut remaining = available
        .iter()
        .map(CandidateRoute::from)
        .collect::<Vec<_>>();
    remaining.sort_by(|left, right| {
        left.provider
            .cmp(&right.provider)
            .then_with(|| left.model.cmp(&right.model))
    });
    for route in remaining {
        if seen.insert(route.clone()) {
            routes.push(route);
        }
    }
    routes
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MultiRunStatus {
    Preview,
    CreatingWorktrees,
    Running,
    ReadyToJudge,
    Judging,
    Judged,
    Fusing,
    Applying,
    Applied,
    Complete,
    Cancelled,
    Failed,
}

impl MultiRunStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Preview => "preview",
            Self::CreatingWorktrees => "creating worktrees",
            Self::Running => "running",
            Self::ReadyToJudge => "ready to judge",
            Self::Judging => "judging",
            Self::Judged => "judged",
            Self::Fusing => "creating proposal",
            Self::Applying => "applying selected draft",
            Self::Applied => "applied",
            Self::Complete => "complete",
            Self::Cancelled => "cancelled",
            Self::Failed => "failed",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CandidateStatus {
    Planned,
    WorktreeReady,
    Queued,
    Running,
    WaitingApproval,
    Completed,
    Failed,
    Cancelled,
    TimedOut,
}

impl CandidateStatus {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Planned => "planned",
            Self::WorktreeReady => "worktree ready",
            Self::Queued => "queued",
            Self::Running => "running",
            Self::WaitingApproval => "waiting approval",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::TimedOut => "timed out",
        }
    }

    pub fn terminal(&self) -> bool {
        matches!(
            self,
            Self::Completed | Self::Failed | Self::Cancelled | Self::TimedOut
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CandidateState {
    pub definition: CandidateDefinition,
    pub worktree_id: Option<Uuid>,
    pub agent_id: Option<AgentId>,
    pub status: CandidateStatus,
    pub summary: Option<String>,
    pub successful_tools: Vec<String>,
    pub evidence: Option<CandidateEvidence>,
    pub diff_preview: Option<String>,
    pub estimated_cost: String,
    pub actual_usage: Option<crate::agent::subagent::AgentUsageTotal>,
    pub actual_cost: Option<crate::usage::DecimalUsd>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CostPerAccepted {
    pub total: Option<crate::usage::DecimalUsd>,
    pub partial: bool,
    pub accepted: u32,
    pub per_accepted: Option<crate::usage::DecimalUsd>,
    pub candidates_only: bool,
    pub candidate_count: usize,
}

pub fn cost_per_accepted(run: &MultiRunState) -> CostPerAccepted {
    let mut total = crate::usage::DecimalUsd::ZERO;
    let mut known = false;
    let mut partial = false;
    for candidate in &run.candidates {
        match candidate.actual_cost {
            Some(cost) => match total.checked_add(cost) {
                Some(sum) => {
                    total = sum;
                    known = true;
                }
                None => partial = true,
            },
            None => partial = true,
        }
    }
    let accepted =
        u32::from(matches!(run.status, MultiRunStatus::Applied) && run.human_winner.is_some());
    let total = known.then_some(total);
    CostPerAccepted {
        per_accepted: (accepted == 1).then_some(total).flatten(),
        total,
        partial,
        accepted,
        candidates_only: true,
        candidate_count: run.candidates.len(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CandidateEvidence {
    pub digest: String,
    pub changed_entries: usize,
    pub omitted_bytes: usize,
}

impl CandidateEvidence {
    pub fn from_bounded_diff(text: &str, changed_entries: usize, omitted_bytes: usize) -> Self {
        let digest = Sha256::digest(text.as_bytes())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        Self {
            digest,
            changed_entries,
            omitted_bytes,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MultiRunJudgment {
    pub winner: CandidateId,
    pub rationale: String,
    pub evidence_digests: HashMap<CandidateId, String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FusionProposal {
    pub source: CandidateId,
    pub worktree_id: Uuid,
    pub plan: String,
    pub evidence_digest: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MultiRunState {
    pub id: Uuid,
    pub status: MultiRunStatus,
    pub request: String,
    pub context_summary: String,
    pub candidates: Vec<CandidateState>,
    pub selected_idx: usize,
    pub error: Option<String>,
    pub judgment: Option<MultiRunJudgment>,
    pub fusion: Option<FusionProposal>,
    pub human_winner: Option<CandidateId>,
}

impl MultiRunState {
    pub fn preview(definition: MultiRunDefinition, context_summary: String) -> Self {
        Self {
            id: Uuid::new_v4(),
            status: MultiRunStatus::Preview,
            request: definition.request,
            context_summary: bound_text(context_summary, MAX_SUMMARY_BYTES),
            candidates: definition
                .candidates
                .into_iter()
                .map(|definition| CandidateState {
                    definition,
                    worktree_id: None,
                    agent_id: None,
                    status: CandidateStatus::Planned,
                    summary: None,
                    successful_tools: Vec::new(),
                    evidence: None,
                    diff_preview: None,
                    estimated_cost: "unknown".into(),
                    actual_usage: None,
                    actual_cost: None,
                })
                .collect(),
            selected_idx: 0,
            error: None,
            judgment: None,
            fusion: None,
            human_winner: None,
        }
    }

    pub fn set_worktree(
        &mut self,
        id: CandidateId,
        worktree_id: Uuid,
    ) -> Result<(), MultiRunError> {
        let candidate = self.candidate_mut(id)?;
        candidate.worktree_id = Some(worktree_id);
        candidate.status = CandidateStatus::WorktreeReady;
        Ok(())
    }

    pub fn apply_cost_estimates(&mut self, pricing: &HashMap<String, crate::usage::UsagePricing>) {
        let estimated_input = crate::context::estimate_text_tokens(&format!(
            "{}\n{}",
            self.request, self.context_summary
        ));
        for candidate in &mut self.candidates {
            let key = candidate.definition.route.label();
            candidate.estimated_cost = pricing
                .get(&key)
                .and_then(|pricing| {
                    let prompt_tokens = u32::try_from(estimated_input).ok()?;
                    crate::usage::cost_for(
                        pricing,
                        &crate::agent::stream::UsageInfo {
                            prompt_tokens,
                            completion_tokens: 4_096,
                            total_tokens: prompt_tokens.saturating_add(4_096),
                            cached_prompt_tokens: None,
                            cache_write_tokens: None,
                            reasoning_tokens: None,
                            response_metadata: None,
                            cache_usage_override: None,
                        },
                    )
                })
                .map_or_else(|| "unknown".into(), |cost| format!("~${cost}"));
        }
    }

    pub fn mark_spawned(
        &mut self,
        id: CandidateId,
        agent_id: AgentId,
    ) -> Result<(), MultiRunError> {
        let candidate = self.candidate_mut(id)?;
        candidate.agent_id = Some(agent_id);
        candidate.status = CandidateStatus::Queued;
        Ok(())
    }

    pub fn observe_agent(
        &mut self,
        id: CandidateId,
        snapshot: &crate::agent::subagent::AgentSnapshot,
        pricing: &HashMap<String, crate::usage::UsagePricing>,
    ) -> Result<(), MultiRunError> {
        let candidate = self.candidate_mut(id)?;
        if candidate.agent_id != Some(snapshot.id) {
            return Err(MultiRunError::UnknownCandidate);
        }
        candidate.status = match snapshot.status {
            AgentStatus::Queued => CandidateStatus::Queued,
            AgentStatus::Running => CandidateStatus::Running,
            AgentStatus::WaitingApproval => CandidateStatus::WaitingApproval,
            AgentStatus::Completed => CandidateStatus::Completed,
            AgentStatus::Failed | AgentStatus::Interrupted => CandidateStatus::Failed,
            AgentStatus::Cancelled => CandidateStatus::Cancelled,
            AgentStatus::TimedOut => CandidateStatus::TimedOut,
        };
        candidate.summary = snapshot
            .result_summary
            .as_deref()
            .map(|value| bound_text(value.to_string(), MAX_SUMMARY_BYTES));
        candidate.successful_tools = snapshot.successful_tools.clone();
        candidate.successful_tools.sort();
        candidate.successful_tools.dedup();
        candidate.actual_usage = snapshot.provider_usage.clone();
        candidate.actual_cost = candidate.actual_usage.as_ref().and_then(|usage| {
            let info = usage.complete_usage()?;
            pricing
                .get(&candidate.definition.route.label())
                .and_then(|pricing| crate::usage::cost_for(pricing, &info))
        });
        if self
            .candidates
            .iter()
            .all(|candidate| candidate.status.terminal())
        {
            self.status = MultiRunStatus::ReadyToJudge;
        } else if self
            .candidates
            .iter()
            .any(|candidate| matches!(candidate.status, CandidateStatus::Running))
        {
            self.status = MultiRunStatus::Running;
        }
        Ok(())
    }

    pub fn set_evidence(
        &mut self,
        id: CandidateId,
        evidence: CandidateEvidence,
    ) -> Result<(), MultiRunError> {
        let candidate = self.candidate_mut(id)?;
        let changed = candidate.evidence.as_ref() != Some(&evidence);
        candidate.evidence = Some(evidence);
        if changed {
            let invalidated_judgment = self.judgment.take().is_some();
            self.fusion = None;
            self.human_winner = None;
            if invalidated_judgment
                && self
                    .candidates
                    .iter()
                    .all(|candidate| candidate.evidence.is_some())
            {
                self.status = MultiRunStatus::ReadyToJudge;
            }
        }
        Ok(())
    }

    pub fn set_diff_preview(
        &mut self,
        id: CandidateId,
        preview: String,
    ) -> Result<(), MultiRunError> {
        let candidate = self.candidate_mut(id)?;
        candidate.diff_preview = Some(bound_text(preview, MAX_DIFF_PREVIEW_BYTES));
        Ok(())
    }

    pub fn candidate_is_pickable(&self, id: CandidateId) -> bool {
        self.candidates.iter().any(|candidate| {
            candidate.definition.id == id
                && candidate.status == CandidateStatus::Completed
                && candidate.evidence.is_some()
                && candidate.worktree_id.is_some()
        })
    }

    pub fn pick_candidate(&mut self, id: CandidateId) -> Result<(), MultiRunError> {
        if matches!(
            self.status,
            MultiRunStatus::Applied | MultiRunStatus::Applying
        ) {
            return Err(MultiRunError::AlreadyApplied);
        }
        if !matches!(
            self.status,
            MultiRunStatus::ReadyToJudge | MultiRunStatus::Judged | MultiRunStatus::Complete
        ) {
            return Err(MultiRunError::CandidateNotPickable);
        }
        if !self.candidate_is_pickable(id) {
            return Err(MultiRunError::CandidateNotPickable);
        }
        self.human_winner = Some(id);
        Ok(())
    }

    pub fn selected_candidate_id(&self) -> Option<CandidateId> {
        self.candidates
            .get(self.selected_idx)
            .map(|candidate| candidate.definition.id)
    }

    pub fn apply_judgment(&mut self, report: JudgmentReport) -> Result<(), MultiRunError> {
        let winner = CandidateId(report.winner);
        if !self
            .candidates
            .iter()
            .any(|candidate| candidate.definition.id == winner)
        {
            return Err(MultiRunError::InvalidReport("unknown winner".into()));
        }
        let evidence_digests = self
            .candidates
            .iter()
            .map(|candidate| {
                candidate
                    .evidence
                    .as_ref()
                    .map(|evidence| (candidate.definition.id, evidence.digest.clone()))
                    .ok_or(MultiRunError::IncompleteResult)
            })
            .collect::<Result<HashMap<_, _>, _>>()?;
        let rationale = checked_text(report.rationale, MAX_RATIONALE_BYTES, "rationale")?;
        self.judgment = Some(MultiRunJudgment {
            winner,
            rationale,
            evidence_digests,
        });
        self.fusion = None;
        self.status = MultiRunStatus::Judged;
        Ok(())
    }

    pub fn apply_fusion(&mut self, report: FusionReport) -> Result<(), MultiRunError> {
        let source = CandidateId(report.source);
        let candidate = self
            .candidates
            .iter()
            .find(|candidate| candidate.definition.id == source)
            .ok_or_else(|| MultiRunError::InvalidReport("unknown fusion source".into()))?;
        let worktree_id = candidate
            .worktree_id
            .ok_or(MultiRunError::IncompleteResult)?;
        let evidence_digest = candidate
            .evidence
            .as_ref()
            .map(|evidence| evidence.digest.clone())
            .ok_or(MultiRunError::IncompleteResult)?;
        let plan = checked_text(report.plan, MAX_PLAN_BYTES, "fusion plan")?;
        self.fusion = Some(FusionProposal {
            source,
            worktree_id,
            plan,
            evidence_digest,
        });
        self.status = MultiRunStatus::Complete;
        Ok(())
    }

    pub fn judgment_is_fresh(&self) -> bool {
        let Some(judgment) = &self.judgment else {
            return false;
        };
        self.candidates.iter().all(|candidate| {
            candidate.evidence.as_ref().is_some_and(|evidence| {
                judgment.evidence_digests.get(&candidate.definition.id) == Some(&evidence.digest)
            })
        })
    }

    fn candidate_mut(&mut self, id: CandidateId) -> Result<&mut CandidateState, MultiRunError> {
        self.candidates
            .iter_mut()
            .find(|candidate| candidate.definition.id == id)
            .ok_or(MultiRunError::UnknownCandidate)
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JudgmentReport {
    pub winner: u8,
    pub rationale: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FusionReport {
    pub source: u8,
    pub plan: String,
}

pub fn parse_judgment(raw: &str) -> Result<JudgmentReport, MultiRunError> {
    serde_json::from_str(raw).map_err(|_| MultiRunError::InvalidReport("malformed JSON".into()))
}

pub fn parse_fusion(raw: &str) -> Result<FusionReport, MultiRunError> {
    serde_json::from_str(raw).map_err(|_| MultiRunError::InvalidReport("malformed JSON".into()))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppliedDraft {
    pub winner: CandidateId,
    pub batch: FileMutationBatchReceipt,
}

pub fn apply_selected_draft(
    run: &MultiRunState,
    parent: &Path,
    winner_worktree: &Path,
    base_commit: &str,
) -> Result<AppliedDraft, String> {
    let winner = run
        .human_winner
        .ok_or_else(|| MultiRunError::NoHumanWinner.to_string())?;
    if matches!(run.status, MultiRunStatus::Applied) {
        return Err(MultiRunError::AlreadyApplied.to_string());
    }
    if !run.candidate_is_pickable(winner) {
        return Err(MultiRunError::CandidateNotPickable.to_string());
    }
    let files = apply_worktree_files(parent, winner_worktree, base_commit)?;
    if files.is_empty() {
        return Err("selected candidate has no file changes to apply".into());
    }
    let receipts = files
        .into_iter()
        .map(|file| FileMutationReceipt::new(file.path, "multi_run_apply", file.before, file.after))
        .collect::<Vec<_>>();
    let batch = FileMutationBatchReceipt::new(receipts)?;
    Ok(AppliedDraft { winner, batch })
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct AppliedFile {
    path: PathBuf,
    before: FileState,
    after: FileState,
}

fn apply_worktree_files(
    parent: &Path,
    worktree: &Path,
    base_commit: &str,
) -> Result<Vec<AppliedFile>, String> {
    let parent = canonical_dir(parent)?;
    let worktree = canonical_dir(worktree)?;
    if parent == worktree {
        return Err("candidate worktree cannot be the parent workspace".into());
    }
    let changed = changed_relative_paths(&worktree, base_commit)?;
    if changed.len() > MAX_APPLY_FILES {
        return Err(format!(
            "selected draft changes {} files; apply is limited to {MAX_APPLY_FILES}",
            changed.len()
        ));
    }
    let mut applied = Vec::new();
    for relative in changed {
        match apply_one_path(&parent, &worktree, base_commit, &relative) {
            Ok(Some(file)) => applied.push(file),
            Ok(None) => {}
            Err(error) => {
                restore_applied(&applied);
                return Err(error);
            }
        }
    }
    Ok(applied)
}

fn apply_one_path(
    parent: &Path,
    worktree: &Path,
    base_commit: &str,
    relative: &Path,
) -> Result<Option<AppliedFile>, String> {
    let parent_path = parent.join(relative);
    let worktree_path = worktree.join(relative);
    reject_escape(parent, &parent_path)?;
    reject_escape(worktree, &worktree_path)?;
    let before = read_file_state(&parent_path)?;
    let base = read_base_state(parent, base_commit, relative)?;
    if before != base {
        return Err(format!(
            "parent path {} changed since the candidate base",
            relative.display()
        ));
    }
    let after = read_file_state(&worktree_path)?;
    if before == after {
        return Ok(None);
    }
    write_file_state(&parent_path, &after)?;
    Ok(Some(AppliedFile {
        path: parent_path,
        before,
        after,
    }))
}

fn restore_applied(applied: &[AppliedFile]) {
    for file in applied.iter().rev() {
        let _ = write_file_state(&file.path, &file.before);
    }
}

#[cfg(test)]
pub fn restore_applied_draft(batch: &FileMutationBatchReceipt) -> Result<(), String> {
    for receipt in batch.receipts().iter().rev() {
        write_file_state(&receipt.path, &receipt.before)?;
    }
    Ok(())
}

fn changed_relative_paths(worktree: &Path, base_commit: &str) -> Result<Vec<PathBuf>, String> {
    let mut names = BTreeSet::new();
    for line in git_stdout(
        worktree,
        &[
            "diff",
            "--name-only",
            "--no-renames",
            "--diff-filter=ACDMRTUXB",
            base_commit,
            "--",
        ],
    )?
    .lines()
    {
        insert_relative(&mut names, line)?;
    }
    for line in git_stdout(worktree, &["ls-files", "--others", "--exclude-standard"])?.lines() {
        insert_relative(&mut names, line)?;
    }
    Ok(names.into_iter().collect())
}

fn insert_relative(names: &mut BTreeSet<PathBuf>, raw: &str) -> Result<(), String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(());
    }
    names.insert(safe_relative(raw)?);
    Ok(())
}

fn safe_relative(raw: &str) -> Result<PathBuf, String> {
    let path = PathBuf::from(raw);
    if path.is_absolute()
        || path.components().any(|component| {
            matches!(
                component,
                std::path::Component::ParentDir
                    | std::path::Component::RootDir
                    | std::path::Component::Prefix(_)
            )
        })
        || raw
            .split(['/', '\\'])
            .any(|part| part == ".git" || part.is_empty())
    {
        return Err(format!("refusing unsafe draft path {raw}"));
    }
    Ok(path)
}

fn canonical_dir(path: &Path) -> Result<PathBuf, String> {
    let canonical = path
        .canonicalize()
        .map_err(|error| format!("{}: {error}", path.display()))?;
    if !canonical.is_dir() {
        return Err(format!("{} is not a directory", canonical.display()));
    }
    Ok(canonical)
}

fn reject_escape(root: &Path, path: &Path) -> Result<(), String> {
    let mut current = path.to_path_buf();
    while !current.exists() {
        if !current.pop() {
            break;
        }
    }
    let canonical = current
        .canonicalize()
        .map_err(|error| format!("{}: {error}", path.display()))?;
    if !canonical.starts_with(root) {
        return Err(format!("draft path escaped {}", root.display()));
    }
    Ok(())
}

fn read_file_state(path: &Path) -> Result<FileState, String> {
    match std::fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(FileState::Missing),
        Err(error) => Err(format!("{}: {error}", path.display())),
        Ok(metadata) => {
            if metadata.file_type().is_symlink() {
                return Err(format!("refusing symlink {}", path.display()));
            }
            if !metadata.is_file() {
                return Err(format!("{} is not a regular file", path.display()));
            }
            if metadata.len() > MAX_APPLY_FILE_BYTES as u64 {
                return Err(format!(
                    "{} exceeds the {MAX_APPLY_FILE_BYTES} byte apply limit",
                    path.display()
                ));
            }
            let text = std::fs::read_to_string(path)
                .map_err(|_| format!("{} is not valid UTF-8", path.display()))?;
            FileState::utf8(text)
        }
    }
}

fn read_base_state(repo: &Path, base_commit: &str, relative: &Path) -> Result<FileState, String> {
    let spec = format!(
        "{base_commit}:{}",
        relative.to_string_lossy().replace('\\', "/")
    );
    match git_stdout_allow_fail(repo, &["show", &spec]) {
        Ok(text) => FileState::utf8(text),
        Err(_) => Ok(FileState::Missing),
    }
}

fn write_file_state(path: &Path, state: &FileState) -> Result<(), String> {
    match state {
        FileState::Missing => {
            if path.exists() {
                std::fs::remove_file(path)
                    .map_err(|error| format!("{}: {error}", path.display()))?;
            }
            Ok(())
        }
        FileState::Utf8(text) => {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|error| format!("{}: {error}", parent.display()))?;
            }
            std::fs::write(path, text).map_err(|error| format!("{}: {error}", path.display()))
        }
    }
}

fn git_stdout(cwd: &Path, args: &[&str]) -> Result<String, String> {
    let output = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .map_err(|error| error.to_string())?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    String::from_utf8(output.stdout).map_err(|_| "git output is not UTF-8".into())
}

fn git_stdout_allow_fail(cwd: &Path, args: &[&str]) -> Result<String, String> {
    git_stdout(cwd, args)
}

pub fn unpicked_worktree_ids(run: &MultiRunState) -> Result<Vec<Uuid>, String> {
    let winner = run
        .human_winner
        .ok_or_else(|| MultiRunError::NoHumanWinner.to_string())?;
    Ok(run
        .candidates
        .iter()
        .filter(|candidate| candidate.definition.id != winner)
        .filter_map(|candidate| candidate.worktree_id)
        .collect())
}

fn checked_text(value: String, max: usize, label: &str) -> Result<String, MultiRunError> {
    let value = crate::terminal_text::sanitize_terminal_text(value.trim());
    if value.is_empty() || value.len() > max {
        return Err(MultiRunError::InvalidReport(format!(
            "{label} must be 1-{max} bytes"
        )));
    }
    Ok(value)
}

fn bound_text(mut value: String, max: usize) -> String {
    if value.len() <= max {
        return value;
    }
    let mut split = max;
    while !value.is_char_boundary(split) {
        split -= 1;
    }
    value.truncate(split);
    value.push_str("\n[older content omitted]");
    value
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model(provider: &str, id: &str) -> ModelInfo {
        ModelInfo {
            provider: provider.into(),
            id: id.into(),
            display_name: id.into(),
        }
    }

    #[test]
    fn definition_defaults_current_then_sorted_and_reuses_routes_without_identity_collision() {
        let current = model("z", "current");
        let available = vec![model("b", "two"), model("a", "one"), current.clone()];
        let definition = MultiRunDefinition::build("same task", 5, Some(&current), &available)
            .expect("valid definition");
        let labels = definition
            .candidates
            .iter()
            .map(|candidate| candidate.route.label())
            .collect::<Vec<_>>();
        assert_eq!(
            labels,
            ["z/current", "a/one", "b/two", "z/current", "a/one"]
        );
        assert_eq!(
            definition
                .candidates
                .iter()
                .map(|candidate| candidate.worktree_label.as_str())
                .collect::<HashSet<_>>()
                .len(),
            5
        );
    }

    #[test]
    fn definition_rejects_invalid_counts_empty_requests_and_missing_routes() {
        assert_eq!(
            MultiRunDefinition::build("", 2, None, &[model("p", "m")]),
            Err(MultiRunError::EmptyRequest)
        );
        assert_eq!(
            MultiRunDefinition::build("task", 1, None, &[model("p", "m")]),
            Err(MultiRunError::CandidateCount)
        );
        assert_eq!(
            MultiRunDefinition::build("task", 2, None, &[]),
            Err(MultiRunError::NoRoutes)
        );
    }

    #[test]
    fn judgment_and_fusion_accept_only_existing_candidates_with_evidence() {
        let definition = MultiRunDefinition::build("task", 2, None, &[model("p", "m")]).unwrap();
        let mut run = MultiRunState::preview(definition, "context".into());
        for candidate in run.candidates.clone() {
            run.set_worktree(candidate.definition.id, Uuid::new_v4())
                .unwrap();
            run.set_evidence(
                candidate.definition.id,
                CandidateEvidence::from_bounded_diff(&candidate.definition.id.label(), 1, 0),
            )
            .unwrap();
        }
        run.apply_judgment(JudgmentReport {
            winner: 1,
            rationale: "Candidate 1 has the strongest bounded diff evidence".into(),
        })
        .unwrap();
        assert!(run.judgment_is_fresh());
        run.apply_fusion(FusionReport {
            source: 1,
            plan: "Inspect the proposed source worktree, then integrate deliberately.".into(),
        })
        .unwrap();
        assert_eq!(run.status, MultiRunStatus::Complete);
        assert_eq!(run.fusion.unwrap().source, CandidateId(1));
    }

    #[test]
    fn changed_evidence_invalidates_judgment_and_fusion() {
        let definition = MultiRunDefinition::build("task", 2, None, &[model("p", "m")]).unwrap();
        let mut run = MultiRunState::preview(definition, String::new());
        for candidate in run.candidates.clone() {
            run.set_worktree(candidate.definition.id, Uuid::new_v4())
                .unwrap();
            run.set_evidence(
                candidate.definition.id,
                CandidateEvidence::from_bounded_diff("old", 1, 0),
            )
            .unwrap();
        }
        run.apply_judgment(JudgmentReport {
            winner: 1,
            rationale: "bounded reason".into(),
        })
        .unwrap();
        run.set_evidence(
            CandidateId(2),
            CandidateEvidence::from_bounded_diff("new", 1, 0),
        )
        .unwrap();
        assert!(run.judgment.is_none());
        assert_eq!(run.status, MultiRunStatus::ReadyToJudge);
        assert!(run.human_winner.is_none());
    }

    #[test]
    fn human_draft_pick_requires_completed_evidence_and_is_not_set_by_the_judge() {
        let definition = MultiRunDefinition::build("task", 2, None, &[model("p", "m")]).unwrap();
        let mut run = MultiRunState::preview(definition, String::new());
        assert_eq!(
            run.pick_candidate(CandidateId(1)),
            Err(MultiRunError::CandidateNotPickable)
        );
        for candidate in run.candidates.clone() {
            run.set_worktree(candidate.definition.id, Uuid::new_v4())
                .unwrap();
            run.candidates
                .iter_mut()
                .find(|entry| entry.definition.id == candidate.definition.id)
                .unwrap()
                .status = CandidateStatus::Completed;
            run.set_evidence(
                candidate.definition.id,
                CandidateEvidence::from_bounded_diff(&candidate.definition.id.label(), 1, 0),
            )
            .unwrap();
        }
        run.status = MultiRunStatus::ReadyToJudge;
        run.apply_judgment(JudgmentReport {
            winner: 1,
            rationale: "advisory only".into(),
        })
        .unwrap();
        assert!(run.human_winner.is_none());
        run.pick_candidate(CandidateId(2)).unwrap();
        assert_eq!(run.human_winner, Some(CandidateId(2)));
        assert_eq!(
            run.pick_candidate(CandidateId(9)),
            Err(MultiRunError::CandidateNotPickable)
        );
    }

    #[test]
    fn cost_estimates_are_route_specific_and_unknown_without_pricing() {
        let definition = MultiRunDefinition::build(
            "bounded task",
            2,
            None,
            &[model("priced", "model"), model("unknown", "model")],
        )
        .unwrap();
        let mut run = MultiRunState::preview(definition, "frozen completed context".into());
        let pricing = HashMap::from([(
            "priced/model".into(),
            crate::usage::UsagePricing {
                input_per_million_usd: "1".parse().unwrap(),
                output_per_million_usd: "2".parse().unwrap(),
                cached_input_per_million_usd: None,
                cache_write_input_per_million_usd: None,
                reasoning_output_per_million_usd: None,
            },
        )]);
        run.apply_cost_estimates(&pricing);
        assert!(run.candidates[0].estimated_cost.starts_with("~$"));
        assert_ne!(run.candidates[0].estimated_cost, "~$0");
        assert_eq!(run.candidates[1].estimated_cost, "unknown");
    }

    fn route_pricing(input: &str, output: &str) -> crate::usage::UsagePricing {
        crate::usage::UsagePricing {
            input_per_million_usd: input.parse().unwrap(),
            output_per_million_usd: output.parse().unwrap(),
            cached_input_per_million_usd: None,
            cache_write_input_per_million_usd: None,
            reasoning_output_per_million_usd: None,
        }
    }

    fn recorded_usage(
        prompt_tokens: u32,
        completion_tokens: u32,
    ) -> crate::agent::subagent::AgentUsageTotal {
        crate::agent::subagent::AgentUsageTotal {
            requests: 1,
            prompt_tokens,
            completion_tokens,
            cached_prompt_tokens: 0,
            cache_write_tokens: 0,
            missing_usage: false,
            cached_prompt_unreported: false,
            cache_write_unreported: false,
        }
    }

    fn observe_completed_usage(
        run: &mut MultiRunState,
        id: CandidateId,
        usage: crate::agent::subagent::AgentUsageTotal,
        pricing: &HashMap<String, crate::usage::UsagePricing>,
    ) {
        let agent_id = crate::agent::subagent::AgentId::new();
        run.mark_spawned(id, agent_id).unwrap();
        let mut snapshot = crate::agent::subagent::AgentSnapshot::test_stub(
            agent_id,
            crate::agent::subagent::AgentStatus::Completed,
        );
        snapshot.provider_usage = Some(usage);
        run.observe_agent(id, &snapshot, pricing).unwrap();
    }

    #[test]
    fn recorded_candidate_usage_prices_distinct_actual_costs_and_unknown_without_pricing() {
        let definition = MultiRunDefinition::build(
            "bounded task",
            2,
            None,
            &[model("priced", "fast"), model("unpriced", "slow")],
        )
        .unwrap();
        let mut run = MultiRunState::preview(definition, String::new());
        let pricing = HashMap::from([
            ("priced/fast".into(), route_pricing("1", "2")),
            ("other/model".into(), route_pricing("9", "9")),
        ]);
        observe_completed_usage(
            &mut run,
            CandidateId(1),
            recorded_usage(1_000_000, 500_000),
            &pricing,
        );
        observe_completed_usage(
            &mut run,
            CandidateId(2),
            recorded_usage(2_000_000, 0),
            &pricing,
        );
        assert_eq!(
            run.candidates[0]
                .actual_usage
                .as_ref()
                .unwrap()
                .prompt_tokens,
            1_000_000
        );
        assert_eq!(run.candidates[0].actual_cost.unwrap().to_string(), "2");
        assert!(run.candidates[1].actual_usage.is_some());
        assert!(run.candidates[1].actual_cost.is_none());
        assert_ne!(run.candidates[0].actual_cost, run.candidates[1].actual_cost);
    }

    #[test]
    fn cost_per_accepted_reports_total_then_spend_per_applied_human_draft() {
        let definition = MultiRunDefinition::build(
            "bounded task",
            2,
            None,
            &[model("priced", "fast"), model("priced", "slow")],
        )
        .unwrap();
        let mut run = MultiRunState::preview(definition, String::new());
        let pricing = HashMap::from([
            ("priced/fast".into(), route_pricing("1", "2")),
            ("priced/slow".into(), route_pricing("1", "2")),
        ]);
        for candidate in run.candidates.clone() {
            run.set_worktree(candidate.definition.id, Uuid::new_v4())
                .unwrap();
        }
        observe_completed_usage(
            &mut run,
            CandidateId(1),
            recorded_usage(1_000_000, 0),
            &pricing,
        );
        observe_completed_usage(
            &mut run,
            CandidateId(2),
            recorded_usage(2_000_000, 0),
            &pricing,
        );
        for candidate in run.candidates.clone() {
            run.set_evidence(
                candidate.definition.id,
                CandidateEvidence::from_bounded_diff(&candidate.definition.id.label(), 1, 0),
            )
            .unwrap();
        }
        run.status = MultiRunStatus::ReadyToJudge;
        let before = cost_per_accepted(&run);
        assert_eq!(before.accepted, 0);
        assert_eq!(before.total.unwrap().to_string(), "3");
        assert!(before.per_accepted.is_none());
        assert!(!before.partial);
        assert!(before.candidates_only);
        run.pick_candidate(CandidateId(2)).unwrap();
        run.status = MultiRunStatus::Applied;
        let after = cost_per_accepted(&run);
        assert_eq!(after.accepted, 1);
        assert_eq!(after.total.unwrap().to_string(), "3");
        assert_eq!(after.per_accepted.unwrap().to_string(), "3");
        assert!(!after.partial);
    }

    #[test]
    fn unknown_candidate_cost_marks_the_total_partial() {
        let definition = MultiRunDefinition::build(
            "bounded task",
            2,
            None,
            &[model("priced", "fast"), model("unpriced", "slow")],
        )
        .unwrap();
        let mut run = MultiRunState::preview(definition, String::new());
        let pricing = HashMap::from([("priced/fast".into(), route_pricing("1", "2"))]);
        observe_completed_usage(
            &mut run,
            CandidateId(1),
            recorded_usage(1_000_000, 0),
            &pricing,
        );
        observe_completed_usage(
            &mut run,
            CandidateId(2),
            recorded_usage(1_000_000, 0),
            &pricing,
        );
        let report = cost_per_accepted(&run);
        assert_eq!(report.total.unwrap().to_string(), "1");
        assert!(report.partial);
        assert_eq!(report.accepted, 0);
        assert!(report.per_accepted.is_none());
    }

    fn git(cwd: &Path, args: &[&str]) {
        let output = Command::new("git")
            .args(args)
            .current_dir(cwd)
            .env("GIT_AUTHOR_NAME", "CA Test")
            .env("GIT_AUTHOR_EMAIL", "ca@example.invalid")
            .env("GIT_COMMITTER_NAME", "CA Test")
            .env("GIT_COMMITTER_EMAIL", "ca@example.invalid")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {:?}: {}",
            args,
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn repository() -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        git(root.path(), &["init", "-q"]);
        std::fs::write(root.path().join("tracked.txt"), "base\n").unwrap();
        git(root.path(), &["add", "tracked.txt"]);
        git(root.path(), &["commit", "-q", "-m", "base"]);
        root
    }

    async fn two_candidate_worktrees() -> (
        tempfile::TempDir,
        tempfile::TempDir,
        crate::worktree::WorktreeStore,
        crate::worktree::WorktreeRecord,
        crate::worktree::WorktreeRecord,
        String,
    ) {
        let repository = repository();
        let data = tempfile::tempdir().unwrap();
        let store = crate::worktree::WorktreeStore::new(data.path().join("worktrees"), true);
        let first = store
            .create(repository.path(), "multi-run-1", Some("HEAD"))
            .await
            .unwrap();
        let second = store
            .create(repository.path(), "multi-run-2", Some("HEAD"))
            .await
            .unwrap();
        let base = first.base_commit.clone();
        (repository, data, store, first, second, base)
    }

    fn ready_run(
        first: &crate::worktree::WorktreeRecord,
        second: &crate::worktree::WorktreeRecord,
    ) -> MultiRunState {
        let definition = MultiRunDefinition::build(
            "same task",
            2,
            Some(&model("alpha", "one")),
            &[model("alpha", "one"), model("beta", "two")],
        )
        .unwrap();
        let mut run = MultiRunState::preview(definition, "frozen".into());
        run.set_worktree(CandidateId(1), first.id).unwrap();
        run.set_worktree(CandidateId(2), second.id).unwrap();
        for candidate in run.candidates.iter_mut() {
            candidate.status = CandidateStatus::Completed;
        }
        run.set_evidence(
            CandidateId(1),
            CandidateEvidence::from_bounded_diff("winner", 1, 0),
        )
        .unwrap();
        run.set_evidence(
            CandidateId(2),
            CandidateEvidence::from_bounded_diff("loser", 1, 0),
        )
        .unwrap();
        run.status = MultiRunStatus::ReadyToJudge;
        run
    }

    #[tokio::test]
    async fn human_draft_candidates_share_base_and_keep_isolated_edits() {
        let (repository, _data, _store, first, second, base) = two_candidate_worktrees().await;
        assert_eq!(first.base_commit, second.base_commit);
        assert_eq!(first.base_commit, base);
        assert_ne!(first.path, second.path);
        std::fs::write(first.path.join("tracked.txt"), "from-one\n").unwrap();
        std::fs::write(second.path.join("tracked.txt"), "from-two\n").unwrap();
        std::fs::write(first.path.join("only-one.txt"), "one\n").unwrap();
        assert_eq!(
            std::fs::read_to_string(repository.path().join("tracked.txt")).unwrap(),
            "base\n"
        );
        assert!(!repository.path().join("only-one.txt").exists());
        assert_eq!(
            std::fs::read_to_string(second.path.join("tracked.txt")).unwrap(),
            "from-two\n"
        );
        assert!(!second.path.join("only-one.txt").exists());
        assert_eq!(
            std::fs::read_to_string(first.path.join("tracked.txt")).unwrap(),
            "from-one\n"
        );
    }

    #[tokio::test]
    async fn human_draft_apply_requires_pick_and_copies_only_the_winner() {
        let (repository, _data, store, first, second, base) = two_candidate_worktrees().await;
        std::fs::write(first.path.join("tracked.txt"), "winner\n").unwrap();
        std::fs::write(second.path.join("tracked.txt"), "loser\n").unwrap();
        let mut run = ready_run(&first, &second);
        run.apply_judgment(JudgmentReport {
            winner: 2,
            rationale: "judge prefers the other draft".into(),
        })
        .unwrap();
        assert_eq!(
            apply_selected_draft(&run, repository.path(), &first.path, &base).unwrap_err(),
            MultiRunError::NoHumanWinner.to_string()
        );
        assert_eq!(
            std::fs::read_to_string(repository.path().join("tracked.txt")).unwrap(),
            "base\n"
        );
        run.pick_candidate(CandidateId(1)).unwrap();
        let applied = apply_selected_draft(&run, repository.path(), &first.path, &base).unwrap();
        assert_eq!(applied.winner, CandidateId(1));
        assert_eq!(
            std::fs::read_to_string(repository.path().join("tracked.txt")).unwrap(),
            "winner\n"
        );
        restore_applied_draft(&applied.batch).unwrap();
        assert_eq!(
            std::fs::read_to_string(repository.path().join("tracked.txt")).unwrap(),
            "base\n"
        );
        let _ = store;
    }

    #[tokio::test]
    async fn human_draft_apply_refuses_a_diverged_parent_path() {
        let (repository, _data, _store, first, second, base) = two_candidate_worktrees().await;
        std::fs::write(first.path.join("tracked.txt"), "winner\n").unwrap();
        std::fs::write(repository.path().join("tracked.txt"), "parent-edit\n").unwrap();
        let mut run = ready_run(&first, &second);
        run.pick_candidate(CandidateId(1)).unwrap();
        let error = apply_selected_draft(&run, repository.path(), &first.path, &base).unwrap_err();
        assert!(error.contains("changed since the candidate base"));
        assert_eq!(
            std::fs::read_to_string(repository.path().join("tracked.txt")).unwrap(),
            "parent-edit\n"
        );
    }

    #[tokio::test]
    async fn human_draft_discard_removes_unpicked_dirty_worktrees_and_keeps_the_winner() {
        let (_repository, _data, store, first, second, _base) = two_candidate_worktrees().await;
        std::fs::write(first.path.join("tracked.txt"), "winner\n").unwrap();
        std::fs::write(second.path.join("tracked.txt"), "loser\n").unwrap();
        let mut run = ready_run(&first, &second);
        run.pick_candidate(CandidateId(1)).unwrap();
        let unpicked = unpicked_worktree_ids(&run).unwrap();
        assert_eq!(unpicked, vec![second.id]);
        assert!(matches!(
            store.cleanup(&second.id.to_string(), None).await,
            Err(crate::worktree::WorktreeError::Dirty)
        ));
        store
            .discard_dirty(&second.id.to_string(), None)
            .await
            .unwrap();
        assert!(!second.path.exists());
        assert!(first.path.exists());
        assert_eq!(
            std::fs::read_to_string(first.path.join("tracked.txt")).unwrap(),
            "winner\n"
        );
        assert!(store.record(&first.id.to_string()).is_ok());
        assert!(store.record(&second.id.to_string()).is_err());
    }
}
