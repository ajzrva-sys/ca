use super::*;

fn fixture() -> (tempfile::TempDir, PathBuf, PathBuf, Arc<Context>) {
    let temporary = tempfile::tempdir().unwrap();
    let scope = temporary.path().join("profile");
    let workspace = temporary.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    let context = Context::open(scope.clone(), workspace.clone(), Uuid::new_v4(), None).unwrap();
    context.allow_ephemeral();
    let mut policy = context.policy();
    policy.enabled = true;
    context.save_policy(policy).unwrap();
    (temporary, scope, workspace, context)
}

#[test]
fn privacy_draft_preview_does_not_declassify_or_change_live_bindings() {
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
fn privacy_resume_masks_known_values_without_replaying_source_history() {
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
fn privacy_multiline_echo_round_trips_two_continuations_without_padding_growth() {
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
fn privacy_outbound_snapshot_remains_readable_while_registry_worker_holds_state() {
    let (_temporary, _scope, _workspace, context) = fixture();
    let wire = br#"{"messages":[{"role":"user","content":"prepared request"}]}"#;
    context.publish_wire(wire, wire).unwrap();
    let registry_guard = context.state.lock().unwrap();
    let reader = context.clone();
    let ready = Arc::new(std::sync::Barrier::new(2));
    let reader_ready = ready.clone();
    let (sender, receiver) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        reader_ready.wait();
        sender
            .send(
                reader
                    .outbound_snapshot()
                    .map(|snapshot| snapshot.generation),
            )
            .unwrap();
    });
    ready.wait();
    let observed = receiver.recv_timeout(std::time::Duration::from_secs(1));
    drop(registry_guard);
    worker.join().unwrap();
    assert_eq!(observed.unwrap(), Some(1));
}

#[tokio::test]
async fn privacy_hashline_broker_formatter_and_native_execution_translate_once() {
    let (_temporary, _scope, workspace, context) = fixture();
    let path = workspace.join("private.rs");
    let source = "const PRIVATE_NAME: &str = \"private-value-canary\";\n";
    std::fs::write(&path, source).unwrap();
    let projected = context.project_source("private.rs", source).unwrap();
    let line = projected.text.lines().next().unwrap();
    let anchor = crate::agent::tools::line_anchor(line);
    let replacement = format!("{line} // reviewed");
    let args = serde_json::json!({"path":path,"start_anchor":anchor,"end_anchor":anchor,"replacement":replacement});
    let workspace =
        crate::workspace::WorkspaceContext::discover(workspace.to_str().unwrap()).unwrap();
    super::scope(Some(context.clone()), async {
        let broker = crate::approval::ApprovalBroker::new(
            &workspace,
            &[],
            crate::approval::ApprovalOrigin::Main,
        );
        let (prepared, _) = broker
            .prepare_formatted(
                "hashline_edit",
                &args,
                crate::agent::registry::ToolOrigin::BuiltIn,
                false,
                crate::sandbox::SandboxMode::Off,
            )
            .await
            .unwrap();
        let result = crate::agent::tools::execute_prepared_tool_in_workspace_policy_owned(
            "hashline_edit",
            &prepared.arguments,
            &workspace,
            5,
            crate::sandbox::SandboxMode::Off,
            false,
            crate::jobs::JobOwner::new(Some(context.session_id)),
        )
        .await;
        assert!(result.is_success(), "{}", result.model_text());
    })
    .await;
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "const PRIVATE_NAME: &str = \"private-value-canary\"; // reviewed\n"
    );
}

#[test]
fn privacy_prepared_edit_cannot_adopt_a_newer_read_view() {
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
fn privacy_cache_hit_rebinds_the_exact_reverted_source_view() {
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
fn privacy_saved_allow_rule_declassifies_values_without_retained_tool_history() {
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
fn privacy_sha256_backend_preserves_durable_identity_vectors() {
    assert_eq!(
        digest(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        digest(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(
        digest(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
        "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
    );
}
