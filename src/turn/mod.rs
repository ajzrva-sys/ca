use crate::app::{AppState, ToolStatus};
use crate::config::CaConfig;

pub(crate) struct TurnCx {
    pub(crate) stream: Option<tokio::task::JoinHandle<()>>,
    pub(crate) tools: Option<tokio::task::JoinHandle<()>>,
    pub(crate) approval: Option<tokio::task::JoinHandle<()>>,
    pub(crate) goal: Option<tokio::task::JoinHandle<()>>,
}

impl TurnCx {
    pub(crate) fn new() -> Self {
        Self {
            stream: None,
            tools: None,
            approval: None,
            goal: None,
        }
    }

    pub(crate) fn handles(&mut self) -> TurnTaskHandles<'_> {
        TurnTaskHandles {
            stream: &mut self.stream,
            tools: &mut self.tools,
            approval: &mut self.approval,
            goal: &mut self.goal,
        }
    }

    pub(crate) fn lifecycle_active(state: &AppState) -> bool {
        state.turn_lifecycle.is_active()
    }
}

pub(crate) struct ApprovalCx;

impl ApprovalCx {
    pub(crate) fn bind_to_current_turn(state: &mut AppState) {
        state.approval_queue.bind_turn(state.stream_generation);
    }

    pub(crate) fn answer_is_live(state: &AppState) -> bool {
        approval_answer_is_live(state)
    }

    pub(crate) fn reject_stale_answer(state: &mut AppState) {
        reject_stale_approval_answer(state);
    }
}

pub(crate) struct TurnTaskHandles<'a> {
    pub(crate) stream: &'a mut Option<tokio::task::JoinHandle<()>>,
    pub(crate) tools: &'a mut Option<tokio::task::JoinHandle<()>>,
    pub(crate) approval: &'a mut Option<tokio::task::JoinHandle<()>>,
    pub(crate) goal: &'a mut Option<tokio::task::JoinHandle<()>>,
}

/// Cancel the old turn before validating or starting a replacement. Already
/// queued stream/tool events are invalid as soon as the user interrupts.
pub(crate) fn interrupt_active_turn(
    state: &mut AppState,
    tasks: TurnTaskHandles<'_>,
) -> Option<String> {
    let mut journal_warning = None;
    state.task_filter_send_authorized = false;
    state
        .work_state
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .cancel_automatic_task_execution();
    state.automatic_review.pending = false;
    state.automatic_review.finalization_ready = false;
    crate::plan_workflow_runtime::finish_implementation(
        state,
        false,
        "Implementation was interrupted; completed work was retained.",
    );
    {
        let mut work = state
            .work_state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if !work.pending_plan_workflow.as_ref().is_some_and(|pending| {
            matches!(pending.args, crate::plan_workflow::PlanWorkflowArgs::Cancel)
        }) {
            work.pending_plan_workflow = None;
        }
    }
    crate::cancel_context_checkpoint(state);
    // Retire the pane-owned hook before invalidating its response. A stale
    // completion cannot clear submission's busy flag after the generation changes.
    if let Some(runner) = state.hook_runner.clone() {
        crate::discard_active_hook_lifecycle(state, &runner);
        runner.discard_owner(&crate::interactive_hook_owner(state));
    } else {
        if let Some(abort) = state.active_hook_abort.take() {
            abort.abort();
        }
        state.active_hook_lifecycle = None;
    }
    state.hook_running = false;
    state.session_access_generation = state.session_access_generation.wrapping_add(1);
    state.session_access_in_flight = false;
    state.session_load_busy = false;
    state.memory_turn_generation = state.memory_turn_generation.wrapping_add(1);
    state.memory_turn_in_flight = false;
    if let Some(task) = state.memory_turn_abort.take() {
        task.abort();
    }
    state.prepared_memory_query = None;
    state.discovery_batch = None;
    state.tool_batch_in_flight = false;
    if let Some(cancel) = state.tool_batch_cancel.take() {
        let _ = cancel.send(true);
    }
    if state
        .turn_recovery
        .context
        .as_ref()
        .is_some_and(|context| context.attempt == 1)
    {
        state.runtime_diagnostics.provider_event(
            crate::runtime_diagnostics::RuntimeEvent::RecoveryCancelled,
            None,
        );
    }
    state.turn_recovery.cancel();
    for handle in [tasks.stream, tasks.tools, tasks.approval, tasks.goal] {
        if let Some(handle) = handle.take() {
            handle.abort();
        }
    }
    if let Some(session_id) = state.current_session.as_ref().map(|session| session.id) {
        let pending = crate::interrupted_unfinished_tools(state);
        let pending_refs = pending
            .iter()
            .map(|(id, name, arguments)| (id.as_str(), name.as_str(), arguments.as_str()))
            .collect::<Vec<_>>();
        if let Err(error) = crate::turn_journal::cancel_unfinished_tools(session_id, &pending_refs)
        {
            let warning = crate::turn_journal_persist_warning("cancel", &error);
            eprintln!("ca: {warning}");
            state.status_message = Some(warning.clone());
            journal_warning = Some(warning);
        }
    }
    state.plan_execute_requested = None;
    state.plan_execute_route = None;
    state.plan_proposal = None;
    state.plan_turn_start_revision = None;
    state.stream_generation = state.stream_generation.wrapping_add(1);
    crate::observe_goal_turn_usage(state);
    crate::finish_active_usage(state, crate::usage::UsageOutcome::Cancelled);
    crate::record_active_skill_outcome(state, crate::learning_journey::SkillOutcome::Cancelled);
    crate::preserve_interrupted_assistant(state);
    state.active_turn_route = None;
    state.approval_queue.clear();
    state.manual_resolutions.clear();
    state.interaction = None;
    state.pending_privilege_secret = None;
    state.pending_key_chord = None;
    state.soft_pause.clear();
    crate::reset_loop_guard_state(state);
    state.turn_lifecycle.cancel();
    state.outcome_tracker.record_interrupt();
    crate::finish_active_prompt_epoch(state);
    state.active_attachment_context = None;
    state.active_turn_start_message_count = None;
    state.turn_start = None;
    state.active_tool_names.clear();
    crate::pause_active_goal(state, crate::goal::GoalPauseReason::UserInput);
    state.goal_generation = state.goal_generation.wrapping_add(1);
    state.goal_evaluating = false;
    state.goal_continuation_prompt = None;
    state.goal_resume_requested = false;
    crate::pause_active_workflow(state, crate::workflow::WorkflowPauseReason::Interrupted);
    // Queueing may already have paused the workflow while its tool was running.
    state.workflow_execution = None;
    state.workflow_next_requested = false;
    state.workflow_start_requested = false;
    state.workflow_control_prompt = None;
    state.workflow_pause_requested = false;
    // Retain pending drafts, but do not replay them after a replacement turn.
    state
        .restored_queue_ids
        .extend(state.input_queue.items().map(|item| item.id));
    journal_warning
}

pub(crate) fn apply_requested_workflow_pause(
    state: &mut AppState,
    session_store: &crate::session::SessionStore,
    tasks: TurnTaskHandles<'_>,
) {
    if !state.workflow_pause_requested {
        return;
    }
    interrupt_active_turn(state, tasks);
    state.status_message = Some("Workflow paused".into());
    let _ = crate::save_current_session(state, session_store);
}

pub(crate) fn approval_answer_is_live(state: &AppState) -> bool {
    state
        .approval_queue
        .accepts_answer_for_turn(state.stream_generation)
}

pub(crate) fn reject_stale_approval_answer(state: &mut AppState) {
    if let Some(approval) = state.approval_queue.current().cloned() {
        crate::apply_tool_result(state, &approval.tool_id, "Cancelled", ToolStatus::Error);
    }
    state.approval_queue.clear();
    state.manual_resolutions.clear();
    state.status_message = Some("Late approval rejected; the turn is no longer active".into());
}

pub(crate) fn finish_tool_batch(
    state: &mut AppState,
    config: &CaConfig,
    session_store: &crate::session::SessionStore,
    stream_tx: &tokio::sync::mpsc::UnboundedSender<crate::StreamMsg>,
    hook_runner: &crate::hooks::HookRunner,
    turn: &mut TurnCx,
    outcome: crate::interaction::ToolBatchOutcome,
) -> bool {
    turn.tools = None;
    state.tool_batch_in_flight = false;
    state.tool_batch_cancel = None;
    if !TurnCx::lifecycle_active(state) {
        return false;
    }
    if let Some(routed) = outcome.routed_capsule.as_ref() {
        state
            .mechanistic_capsules
            .entries
            .push(crate::session::MechanisticCapsuleIndexEntryV1 {
                capsule_digest: routed.capsule.digest.clone(),
                revision: routed.capsule.revision.clone(),
                call_ids: routed.call_ids.clone(),
                action_mapping: routed.action_mapping.clone(),
                consumption_boundary: None,
            });
        state.mechanistic_pending_capsule = Some(routed.capsule.clone());
        if state.mechanistic_capsules.entries.len() > 100 {
            let excess = state.mechanistic_capsules.entries.len() - 100;
            state.mechanistic_capsules.entries.drain(..excess);
        }
        let mut evidence = crate::mechanistic_delegation::EvidenceLedgerEntry::simple(
            "transparent_route",
            "completed",
            "ordinary_tools_shared_one_evidence_capsule",
        );
        evidence.repository_revision = Some(routed.capsule.revision.clone());
        evidence.receipt_digest = Some(routed.capsule.source_receipt_digest.clone());
        evidence.action_digest = Some(routed.capsule.action_digest.clone());
        evidence.selected_paths = routed.capsule.selected_paths.clone();
        evidence.selected_recipes = routed.capsule.selected_recipes.clone();
        crate::record_mechanistic_evidence(state, evidence);
    }
    if state.mechanistic_preflight_pending_assessment {
        let repeated = outcome.results.iter().any(|result| {
            crate::resolved_tool_name(&state.messages, &result.tool_id)
                .is_some_and(crate::is_mechanical_exploration_tool)
        });
        state.mechanistic_preflight_pending_assessment = false;
        let mut evidence = crate::mechanistic_delegation::EvidenceLedgerEntry::simple(
            "preflight_quality",
            if repeated { "repeated" } else { "useful" },
            if repeated {
                "model_repeated_normalized_mechanical_category"
            } else {
                "model_advanced_without_repeated_exploration"
            },
        );
        evidence.avoided_provider_calls = u16::from(!repeated);
        crate::record_mechanistic_evidence(state, evidence);
    }
    if state.mechanistic_repository_revision_before.is_none() {
        state.mechanistic_repository_revision_before = outcome.repository_revision_before.clone();
    }
    state
        .hook_context
        .extend(hook_runner.take_contexts(&crate::interactive_hook_owner(state)));
    let hook_failure = hook_runner.take_blocking_failure(&crate::interactive_hook_owner(state));
    for result in &outcome.results {
        crate::observe_resolved_for_loop_guard(state, result);
        crate::retain_command_presentation(
            state,
            &result.tool_id,
            result.command_observation.as_ref(),
        );
        if let Some(mutation) = &result.mutation {
            crate::retain_file_mutation_receipt(state, &result.tool_id, mutation);
        }
        crate::retain_successful_file_read(
            state,
            &result.tool_id,
            matches!(result.status, crate::app::ResolvedToolStatus::Done),
            config.sessions.track_reads,
        );
        if let Some(proposal) = &result.memory_proposal {
            if !state
                .memory_proposals
                .iter()
                .any(|existing| existing.id == proposal.id)
            {
                state.memory_proposals.push(proposal.clone());
                state.status_message = Some("Memory proposal queued; review it in /memory".into());
            }
        }
        if let Some(image) = &result.image {
            state
                .transient_tool_images
                .insert(result.tool_id.clone(), image.clone());
        }
        let status = match result.status {
            crate::app::ResolvedToolStatus::Done => ToolStatus::Done,
            crate::app::ResolvedToolStatus::Error => ToolStatus::Error,
        };
        crate::apply_tool_result(state, &result.tool_id, &result.output, status);
        crate::set_tool_output_source(state, &result.tool_id, result.output_source.clone());
    }
    if crate::settle_goal_after_tool_batch(state, &outcome.pending) {
        let _ = crate::save_current_session(state, session_store);
    }
    if let Some((event, reason)) = hook_failure {
        if crate::apply_tool_hook_block(state, event, reason) {
            let _ = crate::save_current_session(state, session_store);
        }
    } else {
        state.manual_resolutions.begin(outcome.pending);
        crate::activate_next_manual_resolution(state, config, stream_tx, &mut turn.stream);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::PendingApproval;
    use crate::context::ShellHistory;

    fn pending_command(tool_id: &str) -> PendingApproval {
        PendingApproval {
            tool_name: "run_command".into(),
            tool_args: r#"{"command":"echo turn-cx"}"#.into(),
            tool_id: tool_id.into(),
            network_requested: false,
            email_preview: None,
            email_draft_ref: None,
        }
    }

    #[test]
    fn turn_cx_handles_borrow_the_four_task_slots() {
        let mut turn = TurnCx::new();
        {
            let handles = turn.handles();
            assert!(handles.stream.is_none());
            assert!(handles.tools.is_none());
            assert!(handles.approval.is_none());
            assert!(handles.goal.is_none());
        }
        assert!(turn.stream.is_none());
        assert!(turn.tools.is_none());
        assert!(turn.approval.is_none());
        assert!(turn.goal.is_none());
    }

    #[test]
    fn approval_cx_binds_the_queue_to_the_current_stream_generation() {
        let mut state = AppState::new(ShellHistory::in_memory());
        state.turn_lifecycle.begin();
        state.stream_generation = 4;
        state
            .approval_queue
            .begin_batch(vec![pending_command("live-yes")]);
        ApprovalCx::bind_to_current_turn(&mut state);
        assert!(ApprovalCx::answer_is_live(&state));
        assert!(TurnCx::lifecycle_active(&state));
        state.stream_generation = 5;
        assert!(
            !ApprovalCx::answer_is_live(&state),
            "an answer must match the live turn generation"
        );
    }
}
