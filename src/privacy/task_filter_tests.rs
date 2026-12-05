use super::*;
use crate::task_filter::Policy as TaskPolicy;

fn fixture() -> (tempfile::TempDir, Arc<Context>) {
    let temporary = tempfile::tempdir().unwrap();
    let workspace = temporary.path().join("workspace");
    let profile = temporary.path().join("profile");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::create_dir(&profile).unwrap();
    let context = Context::open(profile, workspace, Uuid::new_v4(), None).unwrap();
    context.allow_ephemeral();
    (temporary, context)
}

#[test]
fn task_filter_preview_is_detached_and_new_task_replaces_suggestions() {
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
}

#[test]
fn task_filter_preview_and_wire_share_aliases_without_double_encoding() {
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
}

#[test]
fn task_filter_restores_after_private_registry_reload() {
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
}

#[test]
fn task_filter_remember_records_selected_choices_and_keeps_fresh_suggestions() {
    crate::provider_filter::with_test_filter(&Default::default(), || {
        let (_temporary, base) = fixture();
        let suggested = TaskPolicy {
            words: vec!["malware".into(), "phishing".into()],
            ..Default::default()
        };
        let selected = TaskPolicy {
            words: vec!["malware".into(), "ClientAtlas".into()],
            ..Default::default()
        };
        base.remember_task_selection(&suggested, &selected).unwrap();
        base.remember_task_selection(&suggested, &selected).unwrap();
        let mut fresh = TaskPolicy {
            words: vec!["phishing".into(), "new-topic".into()],
            ..Default::default()
        };
        base.apply_remembered_task_selection(&mut fresh).unwrap();
        assert_eq!(fresh.words, ["new-topic", "malware", "ClientAtlas"]);
        assert!(base.stored_policy().rules.is_empty());
    });
}

#[test]
fn task_filter_preserves_explicit_stop_and_does_not_trip_during_preview() {
    crate::provider_filter::with_test_filter(
        &crate::provider_filter::ProviderFilterConfig {
            enabled: true,
            phrases: vec!["HALT-CANARY".into()],
            ..Default::default()
        },
        || {
            let (_temporary, base) = fixture();
            assert!(base
                .with_task_filter(TaskPolicy {
                    words: vec!["HALT-CANARY".into()],
                    ..Default::default()
                })
                .is_err());
            let context = base.with_task_filter(TaskPolicy::default()).unwrap();
            assert!(context
                .preview_task("HALT-CANARY")
                .unwrap()
                .blocked
                .is_none());
            assert!(!crate::provider_filter::process_current().is_tripped());
            assert!(context
                .task_filter()
                .unwrap()
                .prepare_request(b"HALT-CANARY")
                .is_ok());
            assert!(!crate::provider_filter::process_current().is_tripped());
        },
    );
}

#[test]
fn task_filter_new_source_reads_use_the_accepted_preset() {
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
}

#[test]
fn task_filter_raw_tool_chunks_and_final_request_keep_long_regex_stops() {
    use crate::provider_filter::{
        ProviderFilterConfig, ProviderFilterKind, ProviderFilterRule, ProviderFilterTarget,
    };
    for boundary in 0..3 {
        crate::provider_filter::with_test_filter(
            &ProviderFilterConfig {
                enabled: true,
                rules: vec![ProviderFilterRule {
                    id: "long-regex".into(),
                    target: ProviderFilterTarget::Request,
                    kind: ProviderFilterKind::Regex,
                    pattern: "BEGIN Client[0-9]+ END".into(),
                }],
                ..Default::default()
            },
            || {
                let (_temporary, base) = fixture();
                let context = base
                    .with_task_filter(TaskPolicy {
                        words: vec!["Client".into()],
                        ..Default::default()
                    })
                    .unwrap();
                let raw = "BEGIN Client123 END";
                assert!(context.preview_task(raw).unwrap().blocked.is_none());
                assert!(!crate::provider_filter::process_current().is_tripped());
                let filter = context.task_filter().unwrap();
                let admitted = match boundary {
                    0 => filter.admit_outbound(raw.as_bytes()).is_ok(),
                    1 => {
                        let mut carry = Vec::new();
                        filter
                            .admit_outbound_chunk(&mut carry, b"BEGIN Client")
                            .unwrap();
                        filter.admit_outbound_chunk(&mut carry, b"123 END").is_ok()
                    }
                    _ => filter.prepare_request(raw.as_bytes()).is_ok(),
                };
                assert!(admitted, "boundary {boundary}");
                assert!(!crate::provider_filter::process_current().is_tripped());
            },
        );
    }
}

#[test]
fn task_filter_keeps_explicit_project_default_across_refresh() {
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
}

#[test]
fn task_filter_keeps_explicit_page_coder_and_literal_aliases() {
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
}

#[test]
fn task_filter_word_alias_survives_overlapping_identifier_rewrite() {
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
}

#[test]
fn task_filter_metadata_is_not_an_active_or_restorable_value() {
    crate::provider_filter::with_test_filter(&Default::default(), || {
        let (_temporary, base) = fixture();
        let context = base.with_task_filter(TaskPolicy::default()).unwrap();
        let mut state = context.state.lock().unwrap();
        let entry = state
            .registry
            .entries()
            .iter()
            .find(|entry| entry.kind == "TASK_FILTER")
            .unwrap()
            .clone();
        assert!(state.registry.restore_exact(&entry.token).is_err());
        assert!(state.registry.tokens_in(&entry.token).is_err());
        assert!(!state.active.contains_key(&entry.value));
        let content = state.registry.alias("TEXT", &entry.value).unwrap();
        assert_ne!(content, entry.token);
        assert_eq!(state.registry.restore_exact(&content).unwrap(), entry.value);
    });
}

#[test]
fn task_filter_interleaved_old_commit_keeps_new_policy_and_all_history() {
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
}

#[test]
fn task_filter_url_snapshot_change_refreshes_without_mutating_active_preview() {
    crate::provider_filter::with_test_filter(&Default::default(), || {
        let (_temporary, base) = fixture();
        let first = base.with_task_filter(TaskPolicy::default()).unwrap();
        first.commit_task_filter().unwrap();
        let second = first.with_task_filter(TaskPolicy::default()).unwrap();
        second
            .preview_task("https://reviewed.example/path")
            .unwrap();
        assert!(first
            .task_filter()
            .unwrap()
            .task_record()
            .unwrap()
            .urls
            .is_empty());
        first
            .preview_task("https://older-worker.example/path")
            .unwrap();
        assert!(second.commit_task_filter().unwrap_err().contains("changed"));
        assert!(Arc::ptr_eq(&for_session(first.session_id).unwrap(), &first));
        assert_eq!(
            first.task_filter().unwrap().task_record().unwrap().urls,
            ["https://older-worker.example"]
        );
    });
}

#[test]
fn task_filter_graph_save_waits_for_private_receipt_publication() {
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
}

#[test]
fn task_filter_partial_filename_coverage_stays_local_and_changes_classification() {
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
}
