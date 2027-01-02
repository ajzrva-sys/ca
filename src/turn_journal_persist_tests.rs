use super::*;
use crate::app::AppState;
use crate::session::{SessionStore, SessionV2};

#[cfg(unix)]
struct RestoreDirPerms {
    path: std::path::PathBuf,
    original: std::fs::Permissions,
}

#[cfg(unix)]
impl Drop for RestoreDirPerms {
    fn drop(&mut self) {
        let _ = std::fs::set_permissions(&self.path, self.original.clone());
    }
}

#[cfg(unix)]
fn make_journal_dir_readonly(scope: &std::path::Path) -> RestoreDirPerms {
    use std::os::unix::fs::PermissionsExt;
    let path = scope.join("turn-journal");
    let original = std::fs::metadata(&path).unwrap().permissions();
    let mut readonly = original.clone();
    readonly.set_mode(0o555);
    std::fs::set_permissions(&path, readonly).unwrap();
    RestoreDirPerms { path, original }
}

#[cfg(unix)]
#[test]
fn interrupt_reports_turn_journal_cancel_persist_failure() {
    let temp = tempfile::tempdir().unwrap();
    let store = SessionStore::new(temp.path());
    let session = SessionV2::new("Interrupt", "/workspace", "p", "m", Vec::new());
    let session_id = session.id;
    turn_journal::begin(
        store.access_coordinator().scope(),
        session_id,
        "0:interrupt",
    )
    .unwrap();
    turn_journal::before_tool(
        Some(&session_id.to_string()),
        "cmd-1",
        "run_command",
        r#"{"command":"sleep 1"}"#,
        turn_journal::ApprovalDecision::UserApproved,
    )
    .unwrap();
    let restore = make_journal_dir_readonly(store.access_coordinator().scope());
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.turn_lifecycle.begin();
    state.current_session = Some(session);
    state.session_store = Some(store.clone());
    let mut stream = None;
    let mut tools = None;
    let mut approval = None;
    let mut goal = None;
    let warning = interrupt_active_turn(
        &mut state,
        TurnTaskHandles {
            stream: &mut stream,
            tools: &mut tools,
            approval: &mut approval,
            goal: &mut goal,
        },
    )
    .expect("cancel persist failure must be returned");
    assert!(warning.contains("In-flight turn journal cancel failed"));
    assert_eq!(state.status_message.as_deref(), Some(warning.as_str()));
    drop(restore);
    turn_journal::close(session_id).unwrap();
}

#[test]
fn close_persist_warning_is_appended_to_status() {
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.status_message = Some("Done".into());
    append_turn_journal_persist_warning(
        &mut state,
        "In-flight turn journal close failed: permission denied",
    );
    assert_eq!(
        state.status_message.as_deref(),
        Some("Done · In-flight turn journal close failed: permission denied")
    );
}
