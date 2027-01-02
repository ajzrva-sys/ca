//! Mid-turn steer envelope.
//!
//! User text is cut at [`STEER_CHAR_LIMIT`] on a char boundary. Cancel uses the
//! same envelope plus an interrupt note.

/// Maximum user text kept in a steer or cancel envelope, in Unicode scalars.
pub const STEER_CHAR_LIMIT: usize = 25_000;

pub const WORKING_NOTE: &str = "The user sent a message while you were working.";

pub const CLOSING_NOTE: &str = "Answer the user first, then finish the unfinished work.";

pub const INTERRUPT_NOTE: &str = "The user interrupted the current work.";

/// `text` cut to `max_chars` scalars. The cut is always a UTF-8 char boundary.
#[must_use]
pub fn truncate_chars(text: &str, max_chars: usize) -> &str {
    for (count, (index, _)) in text.char_indices().enumerate() {
        if count == max_chars {
            return &text[..index];
        }
    }
    text
}

/// Wrap `text` as a mid-turn user message. `cancel` adds [`INTERRUPT_NOTE`].
#[must_use]
pub fn steer_envelope(text: &str, cancel: bool) -> String {
    let body = truncate_chars(text, STEER_CHAR_LIMIT);
    let mut out = String::with_capacity(body.len() + 160);
    out.push_str(WORKING_NOTE);
    out.push_str("\n\n");
    if cancel {
        out.push_str(INTERRUPT_NOTE);
        out.push_str("\n\n");
    }
    out.push_str(body);
    out.push_str("\n\n");
    out.push_str(CLOSING_NOTE);
    out
}

/// Steer envelope for a user message that arrived during the turn.
#[must_use]
pub fn wrap_steer(text: &str) -> String {
    steer_envelope(text, false)
}

#[must_use]
pub fn moved_to_job_result(id: crate::jobs::JobId) -> String {
    format!(
        "Moved running command to job {id}\nThe command kept its output, sandbox, owner, and path locks. Call await_job with job_id \"{id}\" to wait for it."
    )
}

pub async fn hold_running_command_for_steer(
    manager: &crate::jobs::JobManager,
    mode: crate::config::SteerRunningCommand,
    owner: crate::jobs::JobOwner,
) -> bool {
    let running = manager.running_run_commands_owned(owner).await;
    if running.is_empty() {
        return false;
    }
    match mode {
        crate::config::SteerRunningCommand::Cancel => false,
        crate::config::SteerRunningCommand::Wait => true,
        crate::config::SteerRunningCommand::Background => {
            for id in running {
                let _ = manager.promote_for_steer_owned(id, owner).await;
            }
            true
        }
    }
}

/// Same envelope as [`wrap_steer`], plus the interrupt note.
#[must_use]
pub fn wrap_cancel(text: &str) -> String {
    steer_envelope(text, true)
}

#[cfg(test)]
mod tests {
    use super::{
        hold_running_command_for_steer, moved_to_job_result, truncate_chars, wrap_cancel,
        wrap_steer, CLOSING_NOTE, INTERRUPT_NOTE, STEER_CHAR_LIMIT, WORKING_NOTE,
    };

    #[test]
    fn short_note_is_wrapped() {
        let text = wrap_steer("check the lock order");
        assert!(text.contains(WORKING_NOTE));
        assert!(text.contains("check the lock order"));
        assert!(text.contains(CLOSING_NOTE));
        assert!(!text.contains(INTERRUPT_NOTE));
        assert!(text.find(WORKING_NOTE) < text.find("check the lock order"));
        assert!(text.find("check the lock order") < text.find(CLOSING_NOTE));
    }

    #[test]
    fn long_text_is_cut_on_a_char_boundary() {
        let body = "a".repeat(STEER_CHAR_LIMIT + 40);
        let text = wrap_steer(&body);
        let kept = "a".repeat(STEER_CHAR_LIMIT);
        assert!(text.contains(&kept));
        assert!(!text.contains(&"a".repeat(STEER_CHAR_LIMIT + 1)));
        assert_eq!(
            truncate_chars(&body, STEER_CHAR_LIMIT).chars().count(),
            STEER_CHAR_LIMIT
        );
        assert!(body.is_char_boundary(truncate_chars(&body, STEER_CHAR_LIMIT).len()));
    }

    #[test]
    fn multibyte_char_is_not_split() {
        let unit = "你";
        assert_eq!(unit.len(), 3);
        let body = unit.repeat(STEER_CHAR_LIMIT + 1);
        assert!(!body.is_char_boundary(STEER_CHAR_LIMIT));
        let kept = unit.repeat(STEER_CHAR_LIMIT);
        assert_eq!(truncate_chars(&body, STEER_CHAR_LIMIT), kept.as_str());
        assert!(kept.is_char_boundary(kept.len()));
        assert!(std::str::from_utf8(kept.as_bytes()).is_ok());
        let text = wrap_steer(&body);
        assert!(text.contains(&kept));
        assert!(!text.contains(&body));
    }

    #[test]
    fn cancel_includes_the_interrupt_note() {
        let text = wrap_cancel("stop and listen");
        assert!(text.contains(WORKING_NOTE));
        assert!(text.contains(INTERRUPT_NOTE));
        assert!(text.contains("stop and listen"));
        assert!(text.contains(CLOSING_NOTE));
        assert!(text.contains("interrupt"));
    }

    async fn start_marked_command(
        manager: &crate::jobs::JobManager,
        owner: crate::jobs::JobOwner,
        command: &str,
        cwd: &tempfile::TempDir,
    ) -> crate::jobs::JobId {
        let id = manager
            .start_sandboxed_owned_with_origin(
                command,
                cwd.path().to_string_lossy().into_owned(),
                false,
                std::time::Duration::from_secs(8),
                vec![std::fs::canonicalize(cwd.path()).unwrap()],
                false,
                crate::sandbox::SandboxMode::PolicyOnly,
                owner,
                crate::jobs::JobOrigin::ModelTool,
            )
            .await
            .unwrap();
        manager.mark_run_command_owned(id, owner).await.unwrap();
        id
    }

    async fn wait_for_stdout(
        manager: &crate::jobs::JobManager,
        id: crate::jobs::JobId,
        owner: crate::jobs::JobOwner,
        needle: &str,
    ) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        loop {
            let job = manager.get_owned(id, owner).await.unwrap();
            if job.stdout.contains(needle) {
                return;
            }
            if std::time::Instant::now() >= deadline {
                panic!("job {id} did not print {needle:?}: {job:?}");
            }
            tokio::task::yield_now().await;
        }
    }

    #[tokio::test]
    async fn steer_background_moves_a_running_command_and_keeps_output() {
        let cwd = tempfile::tempdir().unwrap();
        let manager = crate::jobs::JobManager::new();
        let owner = crate::jobs::JobOwner::new(None);
        let id = start_marked_command(
            &manager,
            owner,
            "printf before; sleep 0.4; printf after",
            &cwd,
        )
        .await;
        wait_for_stdout(&manager, id, owner, "before").await;
        let waiter = {
            let manager = manager.clone();
            tokio::spawn(async move { manager.await_foreground_job_owned(id, owner).await })
        };
        tokio::task::yield_now().await;
        assert!(
            hold_running_command_for_steer(
                &manager,
                crate::config::SteerRunningCommand::Background,
                owner,
            )
            .await
        );
        let outcome = waiter.await.unwrap().unwrap();
        let crate::jobs::ForegroundJobOutcome::Promoted(job) = outcome else {
            panic!("expected promotion, got {outcome:?}");
        };
        assert!(job.background);
        assert!(manager.steer_detached_owned(id, owner).await);
        let result = moved_to_job_result(id);
        assert!(result.contains(&format!("Moved running command to job {id}")));
        assert!(result.contains("await_job"));
        wait_for_stdout(&manager, id, owner, "beforeafter").await;
        let finished = manager.await_job_owned(id, owner).await.unwrap();
        assert_eq!(
            finished.status,
            crate::jobs::JobStatus::Completed { exit_code: 0 }
        );
        assert_eq!(finished.stdout, "beforeafter");
        assert!(finished.background);
    }

    #[tokio::test]
    async fn steer_wait_leaves_the_running_command_in_the_foreground() {
        let cwd = tempfile::tempdir().unwrap();
        let manager = crate::jobs::JobManager::new();
        let owner = crate::jobs::JobOwner::new(None);
        let id = start_marked_command(&manager, owner, "sleep 2", &cwd).await;
        assert!(
            hold_running_command_for_steer(
                &manager,
                crate::config::SteerRunningCommand::Wait,
                owner,
            )
            .await
        );
        let job = manager.get_owned(id, owner).await.unwrap();
        assert_eq!(job.status, crate::jobs::JobStatus::Running);
        assert!(!job.background);
        manager.kill_owned(id, owner).await.unwrap();
        manager.await_job_owned(id, owner).await.unwrap();
    }

    #[tokio::test]
    async fn steer_cancel_still_kills_the_foreground_command() {
        let cwd = tempfile::tempdir().unwrap();
        let manager = crate::jobs::JobManager::new();
        let owner = crate::jobs::JobOwner::new(None);
        let id = start_marked_command(&manager, owner, "sleep 30", &cwd).await;
        let waiter = {
            let manager = manager.clone();
            tokio::spawn(async move { manager.await_foreground_job_owned(id, owner).await })
        };
        tokio::task::yield_now().await;
        assert!(
            !hold_running_command_for_steer(
                &manager,
                crate::config::SteerRunningCommand::Cancel,
                owner,
            )
            .await
        );
        waiter.abort();
        let _ = waiter.await;
        let stopped = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            manager.await_job_owned(id, owner),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(stopped.status, crate::jobs::JobStatus::Cancelled);
        assert!(!stopped.background);
    }
}
