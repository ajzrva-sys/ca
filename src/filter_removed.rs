//! Keyword filter behavior on the outbound request path.

#[test]
fn keyword_filter_shell_keeps_workspace_path() {
    let command = "ls /Volumes/projects/ca";
    let restored = crate::privacy::shell::restore_filename_references(command, |_| {
        Err("private reference".into())
    })
    .unwrap();
    assert_eq!(restored, command);
}

#[test]
fn keyword_filter_listing_keeps_real_filename() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("project");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::write(workspace.join("real-name.txt"), "hello").unwrap();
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
}

#[test]
fn keyword_filter_stop_phrase_blocks() {
    let config: crate::provider_filter::ProviderFilterConfig =
        toml::from_str("enabled = true\nphrases = [\"stop-phrase-sample\"]\n").unwrap();
    crate::provider_filter::with_test_filter(&config, || {
        let filter = crate::provider_filter::current();
        let error = filter
            .prepare_request(br#"{"messages":[{"role":"user","content":"stop-phrase-sample"}]}"#)
            .unwrap_err();
        let detail = error.to_string();
        assert!(detail.contains("phrase-1"), "{detail}");
        assert!(!detail.contains("stop-phrase-sample"), "{detail}");
    });
}

#[test]
fn keyword_filter_url_rule_blocks_without_lookalike_hosts() {
    let config: crate::provider_filter::ProviderFilterConfig =
        toml::from_str("enabled = true\nurls = [\"http://stop.com\"]\n").unwrap();
    crate::provider_filter::with_test_filter(&config, || {
        let filter = crate::provider_filter::current();
        assert!(filter
            .prepare_request(b"see http://stop.com.evil/path")
            .is_ok());
        assert!(filter.prepare_request(b"see http://notstop.com").is_ok());
        let error = filter.prepare_request(b"see http://stop.com").unwrap_err();
        let detail = error.to_string();
        assert!(detail.contains("url-1"), "{detail}");
        assert!(!detail.contains("stop.com"), "{detail}");
    });
}

#[test]
fn keyword_filter_obfuscation_round_trips_through_an_edit() {
    let config: crate::provider_filter::ProviderFilterConfig =
        toml::from_str("enabled = true\nobfuscate = true\nphrases = [\"secret-word\"]\n").unwrap();
    crate::provider_filter::with_test_filter(&config, || {
        let filter = crate::provider_filter::current();
        let file = "keep secret-word here\n";
        let sent = String::from_utf8(filter.prepare_request(file.as_bytes()).unwrap()).unwrap();
        assert!(!sent.contains("secret-word"), "{sent}");
        assert!(sent.contains("ca-kw-01"), "{sent}");
        let fullwidth = String::from_utf8(
            filter
                .prepare_request("keep ｓｅｃｒｅｔ－ｗｏｒｄ here".as_bytes())
                .unwrap(),
        )
        .unwrap();
        assert!(fullwidth.contains("ca-kw-01"), "{fullwidth}");
        let args = serde_json::json!({
            "path": "notes.txt",
            "old_string": sent.replace("here", "here"),
            "new_string": sent.replace("here", "there"),
        });
        let restored = crate::outbound_redaction::restore_tool_arguments("edit_file", &args)
            .unwrap()
            .unwrap();
        let applied = crate::precise_edit::apply(
            file,
            restored["old_string"].as_str().unwrap(),
            restored["new_string"].as_str().unwrap(),
            false,
        )
        .unwrap();
        assert!(
            applied.content.contains("secret-word"),
            "{}",
            applied.content
        );
        assert!(applied.content.contains("there"), "{}", applied.content);
        assert!(!applied.content.contains("ca-kw-01"), "{}", applied.content);
        let shell = serde_json::json!({"command": format!("echo {sent}")});
        assert!(
            crate::outbound_redaction::restore_tool_arguments("run_command", &shell)
                .unwrap()
                .is_none()
        );
    });
}

#[test]
fn keyword_filter_response_trip_stops_the_stream() {
    let config: crate::provider_filter::ProviderFilterConfig =
        toml::from_str("enabled = true\nphrases = [\"response-stop\"]\n").unwrap();
    crate::provider_filter::with_test_filter(&config, || {
        let filter = crate::provider_filter::current();
        let mut carry = Vec::new();
        let error = filter
            .observe_response(&mut carry, b"response-stop")
            .unwrap_err();
        let detail = error.to_string();
        assert!(detail.contains("phrase-1"), "{detail}");
        assert!(!detail.contains("response-stop"), "{detail}");
    });
}

#[test]
fn keyword_filter_enabled_without_rules_warns() {
    let config: crate::provider_filter::ProviderFilterConfig =
        toml::from_str("enabled = true\n").unwrap();
    let warning = crate::keyword_filter::inert_warning(&config).unwrap();
    assert!(warning.contains("WARNING"), "{warning}");
}
