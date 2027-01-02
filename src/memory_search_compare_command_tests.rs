use super::*;

#[test]
fn memory_search_compare_command_opens_pager_and_keeps_other_memory_routes() {
    let temp = tempfile::tempdir().unwrap();
    let config_path = temp.path().join("config.toml");
    std::fs::write(&config_path, "# memory search compare command test\n").unwrap();
    let config_store = ConfigStore::new(&config_path);
    let config = config_store.load().unwrap();
    let sessions = session::SessionStore::new(temp.path().join("sessions"));
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.workspace = workspace::WorkspaceContext::discover(temp.path()).unwrap();
    state.user_memory_records = vec![memory::MemoryRecord::new(
        memory::MemoryScope::User,
        memory::MemoryKind::UserPreference,
        "Keep final answers concise and outcome-first.",
        memory::MemoryProvenance::Manual,
    )
    .unwrap()];
    state.workspace_memory_records = vec![memory::MemoryRecord::new(
        memory::MemoryScope::Workspace,
        memory::MemoryKind::ExternalFact,
        "Provider retry uses hermetic loopback transport.",
        memory::MemoryProvenance::Manual,
    )
    .unwrap()];
    state.memory_recall = memory::MemoryRecall::from_records(
        true,
        true,
        &state.user_memory_records,
        &state.workspace_memory_records,
    );
    let before_user = state.user_memory_records.clone();
    let before_workspace = state.workspace_memory_records.clone();

    execute_command_action(
        &mut state,
        tui::commands::CommandAction {
            id: tui::commands::CommandId::Memory,
            args: "search provider retry --compare".into(),
        },
        &sessions,
        &config,
        &config_store,
    );
    assert!(state.pager_open);
    assert!(state.memory_manager.is_none());
    assert!(state.pager_content.contains("Memory search compare"));
    assert!(state.pager_content.contains("Query: provider retry"));
    assert!(state
        .pager_content
        .contains("unavailable: embeddings are not configured"));
    assert!(state.pager_content.contains("BM25"));
    assert!(state.pager_content.contains("Hybrid"));
    assert_eq!(state.user_memory_records, before_user);
    assert_eq!(state.workspace_memory_records, before_workspace);
    assert!(state.pending_input_action.is_none());

    state.pager_open = false;
    execute_command_action(
        &mut state,
        tui::commands::CommandAction {
            id: tui::commands::CommandId::Memory,
            args: "search provider retry".into(),
        },
        &sessions,
        &config,
        &config_store,
    );
    assert!(!state.pager_open);
    assert_eq!(
        state.status_message.as_deref(),
        Some("Usage: /memory search <query> --compare [--k N]")
    );

    execute_command_action(
        &mut state,
        tui::commands::CommandAction {
            id: tui::commands::CommandId::Memory,
            args: "recall provider".into(),
        },
        &sessions,
        &config,
        &config_store,
    );
    assert!(state.pager_open);
    assert!(state.pager_content.contains("Memory recall manifest"));
}
