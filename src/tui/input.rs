use crate::app::ModelInfo;
use crate::tui::event::{Event, MouseSelectionEvent, MouseSelectionPhase};
use crossterm::event::{KeyCode, KeyModifiers};

#[cfg(test)]
mod composer_undo_regressions {
    use super::*;

    #[test]
    fn composer_vim_undo_restores_draft_instead_of_submitted_history() {
        let mut state = crate::app::AppState::new(crate::context::ShellHistory::in_memory());
        state.input = "keep draft".into();
        state.input_cursor = state.input.len();
        state.input_history.push("previously submitted".into());
        handle_event(&mut state, &Event::Paste(" added".into()), "/workspace/ca");
        state.vim_mode = true;
        state.vim_state = crate::app::VimMode::Normal;
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Char('u'), KeyModifiers::NONE),
            "/workspace/ca",
        );
        assert_eq!(state.input, "keep draft");
        assert_eq!(state.input_cursor, "keep draft".len());
        assert_eq!(state.input_history, ["previously submitted"]);
    }

    fn key(state: &mut crate::app::AppState, code: KeyCode, modifiers: KeyModifiers) {
        handle_event(state, &Event::Key(code, modifiers), "/workspace/ca");
    }

    #[test]
    fn composer_undo_redo_shortcuts_preserve_yank_and_session_bindings() {
        let mut state = crate::app::AppState::new(crate::context::ShellHistory::in_memory());
        handle_event(
            &mut state,
            &Event::Paste("draft 🙂".into()),
            "/workspace/ca",
        );
        key(&mut state, KeyCode::Char('x'), KeyModifiers::CONTROL);
        key(&mut state, KeyCode::Char('u'), KeyModifiers::NONE);
        assert!(state.input.is_empty());
        key(&mut state, KeyCode::Char('x'), KeyModifiers::CONTROL);
        key(&mut state, KeyCode::Char('y'), KeyModifiers::NONE);
        assert_eq!(state.input, "draft 🙂");
        state.kill_ring = vec![" kept".into()];
        key(&mut state, KeyCode::Char('y'), KeyModifiers::CONTROL);
        assert_eq!(state.input, "draft 🙂 kept");
        key(&mut state, KeyCode::Char('r'), KeyModifiers::CONTROL);
        assert_eq!(
            state.pending_input_action,
            Some(crate::tui::commands::InputAction::Command(
                crate::tui::commands::CommandAction {
                    id: crate::tui::commands::CommandId::Resume,
                    args: String::new(),
                }
            ))
        );
        assert_eq!(state.input, "draft 🙂 kept");
    }

    #[test]
    fn composer_undo_restores_atomic_ranges_attachment_metadata_and_shared_images() {
        let mut state = crate::app::AppState::new(crate::context::ShellHistory::in_memory());
        state.input = "@kept ".into();
        state.input_cursor = state.input.len();
        state
            .composer_attachments
            .push(crate::attachments::ComposerAttachment {
                reference: "kept".into(),
                kind: crate::attachments::ComposerAttachmentKind::Mcp {
                    server: "local".into(),
                    uri: "fixture://kept".into(),
                    name: "kept".into(),
                },
            });
        state
            .composer_ui
            .register_atomic(crate::tui::composer::AtomicElement {
                range: 0..5,
                kind: crate::tui::composer::AtomicKind::Reference,
            });
        let image = crate::image_content::normalize_rgba(1, 1, vec![1, 2, 3, 255]).unwrap();
        state.pasted_images.push(image.clone());
        let payload = "large private paste\n".repeat(100);
        handle_event(&mut state, &Event::Paste(payload.clone()), "/workspace/ca");
        let expected = state.capture_composer_draft();
        let expected_payload = match &expected.atomic_elements[1].kind {
            crate::tui::composer::AtomicKind::LargePaste { payload } => payload.clone(),
            _ => panic!("large paste must be registered"),
        };
        key(&mut state, KeyCode::Char('u'), KeyModifiers::CONTROL);
        state.undo_composer();
        assert_eq!(state.capture_composer_draft(), expected);
        assert_eq!(
            state.pasted_images[0].png_bytes().as_ptr(),
            image.png_bytes().as_ptr()
        );
        let restored = match &state.composer_ui.atomic_elements[1].kind {
            crate::tui::composer::AtomicKind::LargePaste { payload } => payload,
            _ => panic!("large paste must be restored"),
        };
        assert!(std::sync::Arc::ptr_eq(restored, &expected_payload));
        assert_eq!(state.expanded_composer_text(), format!("@kept {payload}"));
        key(&mut state, KeyCode::Char('x'), KeyModifiers::CONTROL);
        key(&mut state, KeyCode::Char('a'), KeyModifiers::NONE);
        assert!(state.pasted_images.is_empty());
        state.undo_composer();
        assert_eq!(
            state.pasted_images[0].png_bytes().as_ptr(),
            image.png_bytes().as_ptr()
        );
    }

    #[test]
    fn composer_undo_restores_image_path_format_and_byte_count() {
        let mut state = crate::app::AppState::new(crate::context::ShellHistory::in_memory());
        let before = state.capture_composer_draft();
        let image = crate::image_content::normalize_rgba(2, 2, [1, 2, 3, 255].repeat(4)).unwrap();
        insert_image_chip(
            &mut state,
            image,
            crate::tui::composer::ImageChipSource::File {
                path: "/tmp/shot.png".into(),
                format: crate::tui::composer::ImageFormatLabel::Png,
                bytes: 64_205,
            },
        );
        state.record_composer_edit(before);
        key(&mut state, KeyCode::Backspace, KeyModifiers::NONE);
        assert!(state.pasted_images.is_empty());
        state.undo_composer();
        let frame = state.composer_image_frame().expect("restored image frame");
        assert_eq!(frame.path.as_deref(), Some("/tmp/shot.png"));
        assert!(frame.caption.contains("PNG"));
        assert!(frame.caption.contains("62.7 KB"));
        assert!(frame.caption.contains("shot.png"));
        match &state.composer_ui.atomic_elements[0].kind {
            crate::tui::composer::AtomicKind::Image {
                source:
                    crate::tui::composer::ImageChipSource::File {
                        path,
                        format,
                        bytes,
                    },
            } => {
                assert_eq!(path, "/tmp/shot.png");
                assert_eq!(*format, crate::tui::composer::ImageFormatLabel::Png);
                assert_eq!(*bytes, 64_205);
            }
            other => panic!("file image chip, got {other:?}"),
        }
    }

    #[test]
    fn composer_undo_external_replacement_redo_and_new_edit_are_separate_actions() {
        let mut state = crate::app::AppState::new(crate::context::ShellHistory::in_memory());
        key(&mut state, KeyCode::Char('a'), KeyModifiers::NONE);
        key(&mut state, KeyCode::Char('b'), KeyModifiers::NONE);
        key(&mut state, KeyCode::Left, KeyModifiers::NONE);
        key(&mut state, KeyCode::Char('🙂'), KeyModifiers::NONE);
        state.undo_composer();
        assert_eq!((state.input.as_str(), state.input_cursor), ("ab", 1));
        state.redo_composer();
        assert_eq!((state.input.as_str(), state.input_cursor), ("a🙂b", 5));
        state.image_attachment_generation = 7;
        state.image_attachment_busy = true;
        state.replace_composer_text("external replacement".into());
        assert_eq!(state.image_attachment_generation, 8);
        assert!(!state.image_attachment_busy);
        state.undo_composer();
        assert_eq!(state.image_attachment_generation, 9);
        assert_eq!((state.input.as_str(), state.input_cursor), ("a🙂b", 5));
        key(&mut state, KeyCode::Char('!'), KeyModifiers::NONE);
        let edited = state.input.clone();
        state.redo_composer();
        assert_eq!(state.input, edited);
    }

    #[test]
    fn composer_undo_does_not_cross_submission_queue_or_untracked_replacement() {
        let mut state = crate::app::AppState::new(crate::context::ShellHistory::in_memory());
        handle_event(
            &mut state,
            &Event::Paste("sent draft".into()),
            "/workspace/ca",
        );
        assert_eq!(state.take_composer_text(), "sent draft");
        state.undo_composer();
        assert!(state.input.is_empty());
        handle_event(
            &mut state,
            &Event::Paste("old draft".into()),
            "/workspace/ca",
        );
        key(&mut state, KeyCode::Char('u'), KeyModifiers::CONTROL);
        state.input_queue.enqueue("queued draft");
        key(&mut state, KeyCode::Up, KeyModifiers::ALT);
        state.undo_composer();
        assert_eq!(state.input, "queued draft");
        state.replace_composer_text("tracked replacement".into());
        state.input = "untracked replacement".into();
        state.input_cursor = state.input.len();
        state.undo_composer();
        assert_eq!(state.input, "untracked replacement");
    }
}

pub fn handle_event(state: &mut crate::app::AppState, event: &Event, cwd: &str) -> bool {
    if !matches!(event, Event::Key(_, _) | Event::Paste(_)) {
        if matches!(event, Event::MouseSelection(_) | Event::MouseScroll(_)) {
            state.composer_history.separate_actions();
        }
        return handle_event_inner(state, event, cwd);
    }
    let before = state.capture_composer_draft();
    state.composer_history.observe(&before);
    let revision = state.composer_history.revision();
    let context = (state.input_queue.editing_id, state.history_idx);
    let kind = match event {
        Event::Key(KeyCode::Char(_), modifiers)
            if (*modifiers == KeyModifiers::NONE || *modifiers == KeyModifiers::SHIFT)
                && !(state.vim_mode && state.vim_state != crate::app::VimMode::Insert) =>
        {
            crate::tui::composer::EditKind::Typing
        }
        Event::Key(KeyCode::Backspace, KeyModifiers::NONE) => {
            crate::tui::composer::EditKind::Backspace
        }
        Event::Key(KeyCode::Delete, KeyModifiers::NONE) => crate::tui::composer::EditKind::Delete,
        _ => crate::tui::composer::EditKind::Discrete,
    };
    let handled = handle_event_inner(state, event, cwd);
    if state.composer_history.revision() == revision {
        if context != (state.input_queue.editing_id, state.history_idx) {
            state.reset_composer_history();
        } else {
            let after = state.capture_composer_draft();
            state.composer_history.record(before, &after, kind);
        }
    }
    handled
}

fn handle_event_inner(state: &mut crate::app::AppState, event: &Event, cwd: &str) -> bool {
    // Reset status fade timer on any keypress — new status messages will restart the clock
    state.status_set_at = None;
    if let Some(editor) = state.privacy_editor.as_mut() {
        editor.handle(event);
        return !matches!(event, Event::Tick | Event::Redraw);
    }
    if let Some(editor) = state.personality_editor.as_mut() {
        let action = editor.handle(event);
        match action {
            crate::tui::personality::Action::None => {}
            crate::tui::personality::Action::Close => {
                state.personality_editor = None;
                state.personality_operation = None;
                state.personality_editor_generation =
                    state.personality_editor_generation.wrapping_add(1);
                state.status_message = Some("Questionnaire closed".into());
            }
            crate::tui::personality::Action::Save {
                revision,
                preferences,
            } => {
                state.pending_input_action =
                    Some(crate::tui::commands::InputAction::SavePersonality {
                        revision,
                        preferences,
                    });
            }
        }
        return !matches!(event, Event::Tick | Event::Redraw);
    }
    if state.input.is_empty()
        && state
            .inflight_resume
            .as_ref()
            .is_some_and(|plan| plan.needs_confirmation())
    {
        if let Event::Key(key, KeyModifiers::NONE) = event {
            let session_id = state.current_session.as_ref().map(|session| session.id);
            match key {
                KeyCode::Char('y') => {
                    if let Some(session_id) = session_id {
                        match crate::turn_journal::confirm_repeat(session_id) {
                            crate::turn_journal::ConfirmRepeat::QuarantineRetired => {
                                state.inflight_resume = None;
                                state.status_message = Some(
                                    "Unreadable in-flight journal retired. The next provider request is prepared from the saved session."
                                        .into(),
                                );
                            }
                            crate::turn_journal::ConfirmRepeat::Allowed => {
                                if let Some(plan) = state.inflight_resume.as_mut() {
                                    plan.repeat_confirmed = true;
                                }
                                state.status_message = Some(
                                    "Non-idempotent commands may repeat. The next provider request is prepared from the saved session."
                                        .into(),
                                );
                            }
                            crate::turn_journal::ConfirmRepeat::Absent => {
                                state.inflight_resume = None;
                            }
                        }
                    }
                    return true;
                }
                KeyCode::Char('n') | KeyCode::Esc => {
                    state.status_message = Some(
                        "Non-idempotent commands stay held. The next provider request is prepared from the saved session."
                            .into(),
                    );
                    return true;
                }
                _ => {}
            }
        }
    }
    if let Event::MouseSelection(selection) = event {
        return handle_mouse_selection(state, *selection, copy_text_to_clipboard_or_osc52);
    }
    if let Event::MouseScroll(scroll) = event {
        let dragging = if state.pager_open {
            state.pager_selection.is_dragging()
        } else {
            state.transcript_scroll.is_dragging()
        };
        if dragging {
            let selection = if state.pager_open {
                &mut state.pager_selection
            } else {
                &mut state.transcript_scroll
            };
            selection.update_selection(scroll.column, scroll.row);
        } else {
            state.transcript_scroll.clear_selection();
            state.pager_selection.clear_selection();
        }
        let point = if dragging {
            None
        } else {
            Some((scroll.column, scroll.row))
        };
        return handle_mouse_scroll(
            state,
            scroll.direction,
            point,
            cwd,
            if dragging { 1 } else { 3 },
        );
    }
    if matches!(event, Event::Tick) {
        let edge = if state.pager_open {
            state.pager_selection.drag_edge()
        } else {
            state.transcript_scroll.drag_edge()
        };
        if let Some(edge) = edge {
            let direction = match edge {
                crate::tui::transcript::SelectionEdge::Up => crate::tui::event::ScrollDirection::Up,
                crate::tui::transcript::SelectionEdge::Down => {
                    crate::tui::event::ScrollDirection::Down
                }
            };
            return handle_mouse_scroll(state, direction, None, cwd, 1);
        }
    }
    if !matches!(event, Event::Tick) {
        state.transcript_scroll.clear_selection();
        let copy_all = state.pager_open && matches!(event, Event::Key(KeyCode::Char('c' | 'C'), _));
        let comment_selection = state.pager_open
            && state.plan_reader.is_some()
            && matches!(event, Event::Key(KeyCode::Char('n' | 'N'), _));
        if !copy_all && !comment_selection {
            state.pager_selection.clear_selection();
        }
    }
    if let Event::Paste(pasted) = event {
        if state.transcript_search.is_some() {
            insert_transcript_search_text(state, pasted);
            return true;
        }
        if state.transcript_link_mode.is_some() {
            return true;
        }
        if state.plan_workflow_graph.is_some() && !state.model_picker_open && !state.pager_open {
            return true;
        }
        if let Some(focus) = state.agent_activity_focus.as_mut() {
            if let Some(draft) = focus.message_draft.as_mut() {
                let pasted = crate::terminal_text::sanitize_terminal_text(pasted);
                let remaining = 4096_usize.saturating_sub(draft.len());
                let mut end = pasted.len().min(remaining);
                while !pasted.is_char_boundary(end) {
                    end = end.saturating_sub(1);
                }
                draft.insert_str(focus.message_cursor, &pasted[..end]);
                focus.message_cursor += end;
            }
            return true;
        }
        if state.prompt_stash.is_some() {
            return true;
        }
    }
    match event {
        Event::Key(code, mods) => {
            if (*code == KeyCode::Esc || (*code == KeyCode::Char('x') && mods.is_empty()))
                && (state
                    .toast
                    .as_ref()
                    .is_some_and(|toast| toast.is_sticky() && toast.is_visible())
                    || state
                        .status_message
                        .as_deref()
                        .is_some_and(status_notice_is_error))
            {
                state.toast = None;
                if state
                    .status_message
                    .as_deref()
                    .is_some_and(status_notice_is_error)
                {
                    state.status_message = None;
                    state.status_notice_at.set(None);
                }
                return true;
            }
            if state.loop_guard_interaction.is_some() {
                return handle_loop_guard_interaction(state, *code);
            }
            if state.mcp_task_active && *code == KeyCode::Esc {
                state.mcp_cancel_requested = true;
                state.pager_open = false;
                state.status_message = Some("Cancelling MCP authorization…".into());
                return true;
            }
            if state.workspace_trust_prompt {
                return handle_workspace_trust_prompt(state, *code);
            }
            if state.worktree_setup_confirmation.is_some() {
                return handle_worktree_setup_confirmation(state, *code);
            }
            if state.support_bundle_confirmation.is_some() {
                return handle_support_bundle_confirmation(state, *code);
            }
            if state.setup_import_confirmation.is_some() {
                return handle_setup_import_confirmation(state, *code);
            }
            if state.trace_delete_confirmation.is_some() {
                return handle_trace_delete_confirmation(state, *code);
            }
            if state.project_init.is_some() {
                return handle_project_init(state, *code, *mods);
            }
            if state.output_full_confirmation.is_some() {
                return handle_output_full_confirmation(state, *code);
            }
            if state.scratch_delete_confirmation.is_some() {
                return handle_scratch_delete_confirmation(state, *code);
            }
            if state.route_preset_overwrite.is_some() {
                return handle_route_preset_overwrite(state, *code);
            }
            if state.route_preset_picker.is_some() {
                return handle_route_preset_picker(state, *code);
            }
            if state.reasoning_picker.is_some() {
                return handle_reasoning_picker(state, *code);
            }
            if state.worktree_cleanup_confirmation.is_some() {
                return handle_worktree_cleanup_confirmation(state, *code);
            }
            if state.model_picker_open {
                return handle_model_picker(state, *code, *mods);
            }
            if state.multi_run_manager.is_some() {
                return handle_multi_run_manager(state, *code, *mods);
            }
            if state.task_graph_manager.is_some() {
                return handle_task_graph_manager(state, *code, *mods);
            }
            if state.workflow_clear_confirmation.is_some() {
                return handle_workflow_clear_confirmation(state, *code);
            }
            if state.workflow_preview.is_some() {
                return handle_workflow_preview(state, *code);
            }
            if state.btw.is_some() {
                return handle_btw(state, *code);
            }
            if state.voice.is_some() {
                return handle_voice(state, *code, *mods);
            }
            if state.keymap_hub.is_some() {
                return handle_keymap_hub(state, *code, *mods);
            }
            if state.history_search.is_some() {
                return handle_history_search(state, *code);
            }
            if state.transcript_search.is_some() {
                return handle_transcript_search(state, *code, *mods);
            }
            if state.transcript_link_mode.is_some() {
                return crate::tui::link_hints::handle_transcript_link_mode(state, *code, *mods);
            }
            if state.prompt_stash.is_some() {
                return handle_prompt_stash(state, *code);
            }
            if state.hook_manager.is_some() {
                return handle_hook_manager(state, *code, *mods);
            }
            if state.permission_manager.is_some() {
                return handle_permission_manager(state, *code, *mods);
            }
            if state.memory_manager.is_some() {
                return handle_memory_manager(state, *code, *mods);
            }
            if state.context_limit_editor.is_some() {
                return handle_context_limit_editor(state, *code);
            }
            if state.model_prompt_cache_editor.is_some() {
                return handle_model_prompt_cache_editor(state, *code);
            }
            if state.theme_manager.is_some() {
                return handle_theme_manager(state, *code, *mods);
            }
            if state.copy_picker.is_some() {
                return handle_copy_picker(state, *code, *mods);
            }
            if state.notification_picker.is_some() {
                return handle_notification_picker(state, *code);
            }
            if state.command_output_picker.is_some() {
                return handle_command_output_picker(state, *code);
            }
            if state.statusline_manager.is_some() {
                return handle_statusline_manager(state, *code, *mods);
            }
            if state.sandbox_hub.is_some() {
                return handle_sandbox_hub(state, *code);
            }
            if state.config_hub.is_some() {
                return handle_config_hub(state, *code);
            }
            if state.provider_editor.is_some() {
                return handle_provider_editor(state, *code, *mods);
            }
            if state.provider_auth.is_some() {
                return handle_provider_auth(state, *code, *mods);
            }
            if state.provider_discovery.is_some() {
                return handle_provider_discovery(state, *code, *mods);
            }
            if state.provider_manager.is_some() {
                return handle_provider_manager(state, *code, *mods);
            }
            if state.composer_ui.path_completion.open && handle_path_completion(state, *code, *mods)
            {
                return true;
            }
            if state.slash_palette_open {
                return handle_slash_palette(state, *code, *mods);
            }
            if state.session_portability.is_some() {
                return handle_session_portability(state, *code);
            }
            if state.session_retention.is_some() {
                return handle_session_retention(state, *code, *mods);
            }
            if state.usage_modal.is_some() {
                return crate::tui::dashboard::handle_usage_modal(state, *code, *mods);
            }
            if state.dashboard.open {
                if state.session_picker_open {
                    return handle_session_picker(state, *code, *mods);
                }
                if state.pager_open {
                    return handle_pager(state, *code);
                }
                if *mods == KeyModifiers::CONTROL
                    && matches!(*code, KeyCode::Char('.') | KeyCode::Char('?'))
                    || (*mods == KeyModifiers::NONE
                        && *code == KeyCode::Char('?')
                        && state.input.is_empty())
                {
                    state.pager_content = shortcut_help(state);
                    state.pager_scroll = 0;
                    state.pager_open = true;
                    return true;
                }
                return crate::tui::dashboard::handle(state, *code, *mods);
            }
            if state.session_picker_open {
                return handle_session_picker(state, *code, *mods);
            }
            if state.timeline_open {
                return handle_timeline(state, *code);
            }
            if state.queue_view_open {
                return handle_queue_view(state, *code, *mods);
            }
            if state.change_review.open {
                return handle_change_review(state, *code, *mods);
            }
            if state.change_walkthrough.is_some() {
                return handle_change_walkthrough(state, *code, *mods);
            }
            if state.terminal_manager.is_some() {
                return handle_terminal_manager(state, *code, *mods);
            }
            if state.jobs_view_open {
                return handle_jobs_view(state, *code);
            }
            if state.pager_open {
                return handle_pager(state, *code);
            }
            if state.plan_workflow_graph.is_some() {
                return handle_plan_workflow_graph(state, *code);
            }
            if state.file_picker_open {
                return handle_file_picker(state, *code, *mods, cwd);
            }
            if state.plan_proposal.is_some() && !state.turn_lifecycle.is_active() {
                if *code == KeyCode::Enter
                    && mods.is_empty()
                    && state.input.is_empty()
                    && state.pasted_images.is_empty()
                {
                    state.pending_input_action = Some(crate::tui::commands::InputAction::Command(
                        crate::tui::commands::CommandAction {
                            id: crate::tui::commands::CommandId::Plan,
                            args: "execute".into(),
                        },
                    ));
                    return true;
                }
                if *code == KeyCode::Esc && mods.is_empty() {
                    crate::plan::dismiss(state);
                    return true;
                }
            }
            // Emergency process controls remain authoritative even while a configurable
            // two-stroke chord is pending. They are deliberately outside the keymap.
            if *mods == KeyModifiers::CONTROL && *code == KeyCode::Char('\\') {
                state.pending_key_chord = None;
                state.pending_input_action = Some(crate::tui::commands::InputAction::Command(
                    crate::tui::commands::CommandAction {
                        id: crate::tui::commands::CommandId::Dashboard,
                        args: String::new(),
                    },
                ));
                return true;
            }
            if *mods == KeyModifiers::CONTROL && *code == KeyCode::Char('c') {
                state.pending_key_chord = None;
                state.should_quit = true;
                return true;
            }
            if *mods == KeyModifiers::CONTROL && *code == KeyCode::Char('d') {
                state.pending_key_chord = None;
                if state.input.is_empty() {
                    state.should_quit = true;
                }
                return true;
            }
            if *code == KeyCode::Esc
                && state.turn_lifecycle.is_active()
                && state.pending_key_chord.is_some()
            {
                state.pending_key_chord = None;
                state.pending_input_action = Some(crate::tui::commands::InputAction::StopTurn);
                return true;
            }
            if state.agent_activity_focus.is_some() {
                return handle_agent_activity_focus(state, *code, *mods);
            }
            if child_approval_card_owns_key(state, *code, *mods) {
                if let Some(request) = handle_child_approval_card_key(state, *code) {
                    queue_inline_agent_action(state, request);
                }
                return true;
            }
            if let Some(pending) = state.pending_key_chord.take() {
                // Modifier-only events (Control going down or up) are not the
                // second stroke. Keep waiting so the chord can still complete.
                if matches!(*code, KeyCode::Modifier(_)) {
                    state.pending_key_chord = Some(pending);
                    return true;
                }
                let second = crate::keymap::KeyStroke::from_event(*code, *mods);
                return match state.keymap.resolve(pending.first, Some(second)) {
                    crate::keymap::KeyResolution::Action(action) => {
                        state.status_message = None;
                        dispatch_key_action(state, action);
                        true
                    }
                    _ if second.modifiers == KeyModifiers::CONTROL
                        && second.code == KeyCode::Char('r') =>
                    {
                        queue_previous_sessions(state);
                        true
                    }
                    _ => {
                        state.status_message =
                            Some(format!("No binding for {} {}", pending.first, second));
                        true
                    }
                };
            }
            if state.vim_mode
                && state.vim_state != crate::app::VimMode::Insert
                && *mods == KeyModifiers::CONTROL
                && *code == KeyCode::Char('r')
            {
                return handle_vim(state, *code, *mods);
            }
            if *mods == KeyModifiers::CONTROL && *code == KeyCode::Char('r') {
                queue_previous_sessions(state);
                return true;
            }
            if *mods == KeyModifiers::CONTROL
                && !mods.contains(KeyModifiers::ALT)
                && matches!(*code, KeyCode::Char('n') | KeyCode::Char('N'))
            {
                let stroke = crate::keymap::KeyStroke::from_event(*code, *mods);
                if matches!(
                    state.keymap.resolve(stroke, None),
                    crate::keymap::KeyResolution::NoMatch
                ) {
                    crate::tui::dashboard::jump_to_next_attention(state);
                    return true;
                }
            }
            if *mods == KeyModifiers::NONE && *code == KeyCode::F(2) {
                state.pending_input_action = Some(crate::tui::commands::InputAction::Command(
                    crate::tui::commands::CommandAction {
                        id: crate::tui::commands::CommandId::Config,
                        args: String::new(),
                    },
                ));
                return true;
            }
            if is_mode_cycle_key(*code, *mods) && state.plan_proposal.is_none() {
                state.pending_key_chord = None;
                cycle_session_mode(state);
                return true;
            }
            let stroke = crate::keymap::KeyStroke::from_event(*code, *mods);
            match state.keymap.resolve(stroke, None) {
                crate::keymap::KeyResolution::Action(action) => {
                    dispatch_key_action(state, action);
                    return true;
                }
                crate::keymap::KeyResolution::Prefix => {
                    state.pending_key_chord = Some(crate::app::PendingKeyChord {
                        first: stroke,
                        started_at: std::time::Instant::now(),
                    });
                    state.status_message = Some(format!("{} …", stroke));
                    return true;
                }
                crate::keymap::KeyResolution::NoMatch => {}
            }
            if state.composer_focus == crate::app::ComposerFocus::Scrollback
                && handle_scrollback_key(state, *code, *mods)
            {
                return true;
            }
            if composer_enter_inserts_newline(*code, *mods) {
                insert_char(state, '\n');
                return true;
            }
            // Turn controls work in both Vim modes; modal/completion handling
            // above still owns its keys before the composer gets them.
            if *mods == KeyModifiers::ALT
                && matches!(*code, KeyCode::Char('s') | KeyCode::Char('S'))
                && state.turn_lifecycle.is_active()
            {
                state.busy_submit_mode = state.busy_submit_mode.cycle();
                state.status_message =
                    Some(format!("Submit mode: {}", state.busy_submit_mode.label()));
                return true;
            }
            if *mods == KeyModifiers::NONE {
                if *code == KeyCode::Esc && state.turn_lifecycle.is_active() {
                    state.pending_input_action = Some(crate::tui::commands::InputAction::StopTurn);
                    return true;
                }
                if *code == KeyCode::Enter && state.input_queue.editing_id.is_some() {
                    request_interrupt_submission(state);
                    return true;
                }
                if *code == KeyCode::Enter
                    && state.turn_lifecycle.is_active()
                    && !composer_is_command(state)
                {
                    queue_or_send_follow_up(state);
                    return true;
                }
            }
            if state.vim_mode && state.vim_state != crate::app::VimMode::Insert {
                return handle_vim(state, *code, *mods);
            }
            match (*mods, *code) {
                (KeyModifiers::NONE, KeyCode::Char('?')) if state.input.is_empty() => {
                    state.pager_content = shortcut_help(state);
                    state.pager_scroll = 0;
                    state.pager_open = true;
                    true
                }
                // Slash completion is an inline composer token.
                (KeyModifiers::NONE, KeyCode::Char('/')) if state.input.is_empty() => {
                    insert_char(state, '/');
                    state.slash_palette_open = true;
                    state.slash_filter.clear();
                    state.selected_slash_idx = 0;
                    true
                }
                (KeyModifiers::CONTROL, KeyCode::Char('y')) => {
                    // Yank from kill ring
                    if let Some(text) = state.kill_ring.first().cloned() {
                        state.kill_ring_idx = Some(0);
                        state
                            .composer_ui
                            .apply_edit(state.input_cursor..state.input_cursor, text.len());
                        state.input.insert_str(state.input_cursor, &text);
                        state.input_cursor += text.len();
                    }
                    true
                }
                (KeyModifiers::ALT, KeyCode::Char('Y'))
                | (KeyModifiers::ALT, KeyCode::Char('y')) => {
                    // Cycle kill ring
                    if let Some(idx) = state.kill_ring_idx {
                        // Remove old yanked text before cursor
                        if let Some(old) = state.kill_ring.get(idx).cloned() {
                            let start = state.input_cursor.saturating_sub(old.len());
                            state.composer_ui.apply_edit(start..state.input_cursor, 0);
                            state.input.replace_range(start..state.input_cursor, "");
                            state.input_cursor = start;
                        }
                        let next = (idx + 1) % state.kill_ring.len();
                        if let Some(text) = state.kill_ring.get(next).cloned() {
                            state.kill_ring_idx = Some(next);
                            state
                                .composer_ui
                                .apply_edit(state.input_cursor..state.input_cursor, text.len());
                            state.input.insert_str(state.input_cursor, &text);
                            state.input_cursor += text.len();
                        }
                    }
                    true
                }
                (KeyModifiers::NONE, KeyCode::Enter) if state.input.starts_with('/') => {
                    let Some(action) = crate::tui::commands::parse_command_line_with_model_alias(
                        &state.input,
                        state
                            .model_list
                            .iter()
                            .map(|model| model.id.as_str())
                            .collect::<Vec<_>>(),
                    ) else {
                        return false;
                    };
                    if action.id.selection_behavior()
                        == crate::tui::commands::CommandSelectionBehavior::CompleteArguments
                        && action.args.trim().is_empty()
                    {
                        let name = crate::tui::commands::COMMANDS
                            .iter()
                            .find(|spec| spec.id == action.id)
                            .map_or("command", |spec| spec.name);
                        state.status_message = Some(format!("/{} needs an argument", name));
                        return true;
                    }
                    let busy = state.turn_lifecycle.is_active() || state.review_in_flight;
                    state.take_composer_text();
                    queue_command(state, action, busy);
                    true
                }
                // Normal typing
                (KeyModifiers::NONE, KeyCode::Char(c)) => {
                    // @ trigger for file picker
                    if c == '@' && should_open_file_picker(&state.input, state.input_cursor) {
                        insert_char(state, '@');
                        open_inline_file_picker(state, true);
                        return true;
                    }
                    insert_char(state, c);
                    refresh_inline_completion(state);
                    update_ghost(state);
                    true
                }
                (KeyModifiers::SHIFT, KeyCode::Char(c)) => {
                    insert_char(state, c.to_ascii_uppercase());
                    refresh_inline_completion(state);
                    update_ghost(state);
                    true
                }
                (KeyModifiers::NONE, KeyCode::Backspace) => {
                    delete_previous_char(state);
                    refresh_inline_completion(state);
                    true
                }
                (KeyModifiers::ALT, KeyCode::Backspace) => {
                    delete_previous_word(state);
                    refresh_inline_completion(state);
                    true
                }
                (modifiers, KeyCode::Backspace) if is_command_modifier(modifiers) => {
                    delete_to_hard_line_start(state);
                    refresh_inline_completion(state);
                    true
                }
                (KeyModifiers::NONE, KeyCode::Delete) => {
                    delete_current_char(state);
                    refresh_inline_completion(state);
                    true
                }
                (modifiers, KeyCode::Char('v')) if is_clipboard_paste(modifiers) => {
                    paste_clipboard(state);
                    true
                }
                (KeyModifiers::NONE, KeyCode::Up) => composer_move_vertical(state, -1),
                (KeyModifiers::NONE, KeyCode::Down) => composer_move_vertical(state, 1),
                (KeyModifiers::ALT, KeyCode::Left) => {
                    move_to_previous_word(state);
                    true
                }
                (KeyModifiers::ALT, KeyCode::Right) => {
                    move_to_next_word_end(state);
                    true
                }
                (modifiers, KeyCode::Left) if is_command_modifier(modifiers) => {
                    move_to_hard_line_start(state);
                    true
                }
                (modifiers, KeyCode::Right) if is_command_modifier(modifiers) => {
                    move_to_hard_line_end(state);
                    true
                }
                (KeyModifiers::NONE, KeyCode::Left) => {
                    if state.input_cursor > 0 {
                        state.input_cursor = state
                            .composer_ui
                            .previous_boundary(&state.input, state.input_cursor);
                    }
                    state.composer_ui.preferred_column = None;
                    true
                }
                (KeyModifiers::NONE, KeyCode::Right) => {
                    if state.input_cursor < state.input.len() {
                        state.input_cursor = state
                            .composer_ui
                            .next_boundary(&state.input, state.input_cursor);
                    }
                    state.composer_ui.preferred_column = None;
                    true
                }
                (KeyModifiers::NONE, KeyCode::Home) => {
                    state.input_cursor =
                        crate::tui::composer::hard_line_bounds(&state.input, state.input_cursor)
                            .start;
                    state.composer_ui.preferred_column = None;
                    true
                }
                (KeyModifiers::NONE, KeyCode::End) => {
                    state.input_cursor =
                        crate::tui::composer::hard_line_bounds(&state.input, state.input_cursor)
                            .end;
                    state.composer_ui.preferred_column = None;
                    true
                }
                (KeyModifiers::NONE, KeyCode::Esc) => {
                    if state.vim_mode && state.vim_state == crate::app::VimMode::Insert {
                        state.vim_editor.finish_insert(&state.input);
                        state.vim_state = crate::app::VimMode::Normal;
                        state.status_message = Some("-- NORMAL --".into());
                        true
                    } else {
                        state.model_picker_open = false;
                        state.slash_palette_open = false;
                        state.status_message = None;
                        true
                    }
                }
                (KeyModifiers::NONE, KeyCode::Tab) => {
                    if state.interaction_parked {
                        state.interaction_parked = false;
                        state.composer_focus = crate::app::ComposerFocus::Composer;
                        return true;
                    }
                    // Accept ghost text if present
                    if let Some(ref ghost) = state.ghost_text.clone() {
                        state
                            .composer_ui
                            .apply_edit(state.input_cursor..state.input_cursor, ghost.len());
                        state.input.push_str(ghost);
                        state.input_cursor = state.input.len();
                        state.ghost_text = None;
                        state.status_message = Some("Accepted".into());
                        true
                    } else {
                        // Try path completion
                        if let Some((suffix, matches)) =
                            complete_path(&state.input, state.input_cursor, cwd)
                        {
                            if !suffix.is_empty() {
                                state.composer_ui.apply_edit(
                                    state.input_cursor..state.input_cursor,
                                    suffix.len(),
                                );
                                state.input.insert_str(state.input_cursor, &suffix);
                                state.input_cursor += suffix.len();
                            }
                            if matches.len() > 1 {
                                state.status_message =
                                    Some(format!("Matches: {}", matches.join(", ")));
                            } else {
                                state.status_message = Some("Completed".into());
                            }
                            true
                        } else if scrollback_focus_allowed(state) {
                            state.composer_focus = crate::app::ComposerFocus::Scrollback;
                            state.transcript_selection = 0;
                            true
                        } else {
                            false
                        }
                    }
                }
                (KeyModifiers::NONE, KeyCode::PageUp) => {
                    let page = state
                        .viewport_height
                        .saturating_sub(state.input_height)
                        .saturating_sub(2)
                        .max(1);
                    state.transcript_scroll.page_up(page);
                    if let Some(history) = state
                        .session_history
                        .as_mut()
                        .filter(|history| !history.is_complete() && !history.busy)
                    {
                        history.request_older = true;
                        history.error = None;
                    }
                    true
                }
                (KeyModifiers::NONE, KeyCode::PageDown) => {
                    let page = state
                        .viewport_height
                        .saturating_sub(state.input_height)
                        .saturating_sub(2)
                        .max(1);
                    state.transcript_scroll.page_down(page);
                    true
                }
                (KeyModifiers::SHIFT, KeyCode::PageUp) => {
                    state.provider_pane.scroll_page(-1);
                    true
                }
                (KeyModifiers::SHIFT, KeyCode::PageDown) => {
                    state.provider_pane.scroll_page(1);
                    true
                }
                _ => false,
            }
        }
        Event::Resize(w, h) => {
            state.viewport_width = *w;
            state.viewport_height = *h;
            true
        }
        Event::Paste(text) => {
            if state.voice.is_some() {
                return true;
            }
            if state.change_review.open && state.change_review.comment_editor.is_some() {
                let pasted = crate::terminal_text::sanitize_terminal_text(text);
                state.change_review.insert_comment_text(&pasted);
                return true;
            }
            if state.file_picker_open {
                let pasted = crate::terminal_text::sanitize_terminal_text(text);
                for character in pasted.chars().filter(|character| !character.is_control()) {
                    if state.file_picker_filter.len() + character.len_utf8()
                        > crate::attachments::MAX_PICKER_QUERY_BYTES
                    {
                        break;
                    }
                    insert_char(state, character);
                }
                if !active_composer_token(&state.input, state.input_cursor)
                    .is_some_and(|(_, token)| token.starts_with('@'))
                {
                    close_file_picker(state);
                    return true;
                }
                sync_file_picker_filter(state);
                state.selected_file_idx = 0;
                state.file_picker_generation = state.file_picker_generation.wrapping_add(1);
                state.file_picker_phase = crate::attachments::PickerPhase::Matching;
                state.pending_input_action =
                    Some(crate::tui::commands::InputAction::RefreshFilePicker);
                return true;
            }
            if state.workflow_preview.is_some()
                || state.workflow_clear_confirmation.is_some()
                || state.worktree_cleanup_confirmation.is_some()
                || state.worktree_setup_confirmation.is_some()
                || state.support_bundle_confirmation.is_some()
                || state.setup_import_confirmation.is_some()
            {
                return true;
            }
            if let Some(manager) = state.multi_run_manager.as_mut() {
                if manager.editing && !manager.busy && manager.confirmation.is_none() {
                    for character in text.chars().filter(|character| !character.is_control()) {
                        manager.draft_request.insert(manager.cursor, character);
                        manager.cursor += character.len_utf8();
                    }
                    manager.error = None;
                }
                return true;
            }
            if state.session_portability.is_some() {
                return true;
            }
            if let Some(retention) = state.session_retention.as_mut() {
                if retention.busy.is_none()
                    && retention.mode == crate::app::SessionRetentionMode::Edit
                {
                    let had_invalid = text
                        .chars()
                        .any(|character| !character.is_ascii_digit() && !character.is_control());
                    for character in text.chars().filter(char::is_ascii_digit) {
                        insert_retention_char(retention, character);
                    }
                    retention.error = had_invalid.then(|| "Use decimal digits only".into());
                }
                return true;
            }
            if let Some(btw) = state.btw.as_mut() {
                if btw.status == crate::app::BtwStatus::Editing {
                    for character in text.chars().filter(|character| !character.is_control()) {
                        btw.question.insert(btw.cursor, character);
                        btw.cursor += character.len_utf8();
                    }
                }
                return true;
            }
            if let Some(hub) = state.keymap_hub.as_mut() {
                if hub.capture.is_none() && !hub.saving {
                    hub.filter
                        .extend(text.chars().filter(|character| !character.is_control()));
                    hub.selected_idx = 0;
                    hub.error = None;
                }
                return true;
            }
            if let Some(history) = state.history_search.as_mut() {
                history
                    .filter
                    .extend(text.chars().filter(|character| !character.is_control()));
                history.selected_idx = 0;
                return true;
            }
            if let Some(manager) = state.hook_manager.as_mut() {
                if !manager.busy {
                    manager
                        .filter
                        .extend(text.chars().filter(|character| !character.is_control()));
                    manager.selected_idx = 0;
                    manager.error = None;
                }
                return true;
            }
            if let Some(manager) = state.permission_manager.as_mut() {
                if !manager.busy && manager.confirmation.is_none() {
                    manager
                        .filter
                        .extend(text.chars().filter(|character| !character.is_control()));
                    manager.selected_idx = 0;
                    manager.error = None;
                }
                return true;
            }
            if let Some(manager) = state.task_graph_manager.as_mut() {
                if manager.confirmation.is_none() && !state.agent_graph_busy {
                    manager
                        .filter
                        .extend(text.chars().filter(|character| !character.is_control()));
                    manager.selected_idx = 0;
                    manager.error = None;
                }
                return true;
            }
            if let Some(editor) = state.context_limit_editor.as_mut() {
                if editor.saving {
                    return true;
                }
                let had_invalid = text
                    .chars()
                    .any(|character| !character.is_ascii_digit() && !character.is_control());
                for character in text.chars().filter(char::is_ascii_digit) {
                    insert_context_limit_char(editor, character);
                }
                editor.error = had_invalid.then(|| "Use decimal digits only".into());
                return true;
            }
            if let Some(manager) = state.theme_manager.as_mut() {
                if !manager.busy {
                    manager
                        .filter
                        .extend(text.chars().filter(|character| !character.is_control()));
                    manager.selected_idx = 0;
                    manager.error = None;
                }
                return true;
            }
            if state.notification_picker.is_some() {
                return true;
            }
            if state.reasoning_picker.is_some()
                || state.route_preset_picker.is_some()
                || state.route_preset_overwrite.is_some()
            {
                return true;
            }
            if state.statusline_manager.is_some() {
                return true;
            }
            if state.sandbox_hub.is_some() {
                return true;
            }
            if let Some(hub) = state.config_hub.as_mut() {
                hub.search_focused = true;
                hub.filter
                    .extend(text.chars().filter(|character| !character.is_control()));
                hub.selected_idx = 0;
                return true;
            }
            if let Some(editor) = state.provider_editor.as_mut() {
                if editor.saving {
                    return true;
                }
                editor.error = None;
                for character in text.chars().filter(|character| !character.is_control()) {
                    insert_provider_editor_char(editor, character);
                }
                return true;
            }
            if let Some(auth) = state.provider_auth.as_mut() {
                if auth.stage == crate::app::ProviderAuthStage::SecretInput {
                    for character in text.chars().filter(|character| !character.is_control()) {
                        if auth.input.len() >= 96 * 1024 {
                            break;
                        }
                        auth.cursor = auth.input.insert_char(auth.cursor, character);
                    }
                    auth.error = None;
                }
                return true;
            }
            if state.provider_discovery.is_some() {
                return true;
            }
            if let Some(manager) = state.provider_manager.as_mut() {
                if manager.busy || manager.delete_confirmation.is_some() {
                    return true;
                }
                manager.error = None;
                let filter = match manager.view {
                    crate::app::ProviderManagerView::Providers
                    | crate::app::ProviderManagerView::SetupProviders => {
                        &mut manager.provider_filter
                    }
                    crate::app::ProviderManagerView::Models { .. } => &mut manager.model_filter,
                    crate::app::ProviderManagerView::Templates { .. } => {
                        &mut manager.template_filter
                    }
                    crate::app::ProviderManagerView::SetupProvider { .. }
                    | crate::app::ProviderManagerView::SetupFinish => return true,
                };
                filter.extend(text.chars().filter(|character| !character.is_control()));
                match manager.view {
                    crate::app::ProviderManagerView::Providers
                    | crate::app::ProviderManagerView::SetupProviders => {
                        manager.selected_provider_idx = 0
                    }
                    crate::app::ProviderManagerView::Models { .. } => {
                        manager.selected_model_idx = 0
                    }
                    crate::app::ProviderManagerView::Templates { .. } => {
                        manager.selected_template_idx = 0
                    }
                    crate::app::ProviderManagerView::SetupProvider { .. }
                    | crate::app::ProviderManagerView::SetupFinish => {}
                }
                return true;
            }
            if state.model_picker_open {
                state
                    .model_filter
                    .extend(text.chars().filter(|character| !character.is_control()));
                state.selected_model_idx = 0;
                return true;
            }
            if let Some(manager) = state.terminal_manager.as_mut() {
                if manager.busy || manager.kill_confirmation.is_some() {
                    return true;
                }
                match &mut manager.mode {
                    crate::app::TerminalManagerMode::List => {
                        manager
                            .filter
                            .extend(text.chars().filter(|character| !character.is_control()));
                        manager.selected_idx = 0;
                    }
                    crate::app::TerminalManagerMode::Create { name, cursor } => {
                        for character in text.chars().filter(|character| !character.is_control()) {
                            name.insert(*cursor, character);
                            *cursor += character.len_utf8();
                        }
                    }
                }
                manager.error = None;
                return true;
            }
            if state.session_picker_open {
                if let Some(rename) = state.session_rename.as_mut() {
                    if !rename.busy {
                        insert_session_rename_text(rename, text);
                    }
                } else if state.session_delete_confirmation.is_none()
                    && state.session_archive_confirmation.is_none()
                    && !state.session_picker_busy
                {
                    state
                        .session_filter
                        .extend(text.chars().filter(|character| !character.is_control()));
                    state.selected_session_idx = 0;
                    state.session_picker_error = None;
                }
                return true;
            }
            if let Some(path) = sole_image_path(text, cwd) {
                begin_image_file(state, path);
                return true;
            }
            if text.chars().count() > crate::tui::composer::LARGE_PASTE_THRESHOLD {
                insert_large_paste(state, text);
            } else {
                let start = state.input_cursor;
                insert_pasted_chars(state, text);
                register_pasted_path(state, start, state.input_cursor, cwd);
            }
            true
        }
        Event::Tick | Event::Redraw => {
            if state.pending_key_chord.as_ref().is_some_and(|pending| {
                pending.started_at.elapsed() >= std::time::Duration::from_millis(1500)
            }) {
                state.pending_key_chord = None;
                state.status_message = Some("Key chord timed out".into());
                true
            } else {
                false
            }
        }
        Event::MouseScroll(_) => unreachable!("mouse scroll is routed before key handling"),
        Event::MouseSelection(_) => {
            unreachable!("mouse selection is routed before key handling")
        }
        Event::Focus(_) | Event::ThemeDetected(_) => {
            unreachable!("terminal-awareness events are routed by the TUI loop")
        }
    }
}

fn shortcut_help(state: &crate::app::AppState) -> String {
    let mut lines = vec![
        "Keyboard shortcuts".to_string(),
        String::new(),
        "Enter                 send / queue / steer / interrupt while working".into(),
        "Alt+S                cycle queue, steer, interrupt while working".into(),
        "Enter (empty, busy)  send the oldest queued follow-up now".into(),
        "Shift+Enter / Ctrl+J   insert newline".into(),
        "Up / Down             move visual rows, then browse history".into(),
        "Home / End            current hard-line bounds".into(),
        "Ctrl+A / Ctrl+E       whole draft bounds".into(),
        "PageUp / PageDown     transcript page".into(),
        "Shift+PageUp / Down   provider copy".into(),
        "Ctrl+Home / Ctrl+End  oldest / latest transcript".into(),
        "/ · @ · path          inline completion".into(),
        "Esc                   stop current turn / dismiss active popup".into(),
        "Ctrl+C                stop current turn, even with a popup open".into(),
        "Ctrl+Z                suspend ca and restore the terminal".into(),
        "Ctrl+N                next session that needs attention".into(),
        "Shift+Tab             cycle Normal / Plan / Auto-review / Yolo".into(),
        String::new(),
        "Configured actions".into(),
    ];
    lines.extend(crate::keymap::KeyAction::ALL.into_iter().map(|action| {
        format!(
            "{:<24} {}",
            state.keymap.display_binding(action),
            action.label()
        )
    }));
    lines.push(String::new());
    lines.push(
        "Mouse: wheel/trackpad scrolls the transcript; over the input box, paste preview, or a long user message it scrolls that box. Click the input box to place the caret; left-drag selects visible transcript text and copies it on release. Double-click selects a word; triple-click selects the wrapped line."
            .into(),
    );
    lines.join("\n")
}

pub(crate) fn copy_text_to_clipboard(text: &str) -> Result<(), ()> {
    let mut clipboard = arboard::Clipboard::new().map_err(|_| ())?;
    clipboard.set_text(text.to_owned()).map_err(|_| ())
}

const MAX_OSC52_CLIPBOARD_BYTES: usize = 256 * 1024;

pub(crate) enum ClipboardCopy {
    Local,
    Terminal(String),
}

pub(crate) fn osc52_clipboard_sequence(text: &str, tmux: bool) -> Result<String, ()> {
    if text.is_empty() || text.len() > MAX_OSC52_CLIPBOARD_BYTES {
        return Err(());
    }
    use base64::Engine as _;
    let encoded = base64::engine::general_purpose::STANDARD.encode(text);
    let osc52 = format!("\u{1b}]52;c;{encoded}\u{7}");
    Ok(if tmux {
        format!("\u{1b}Ptmux;\u{1b}{osc52}\u{1b}\\")
    } else {
        osc52
    })
}

pub(crate) fn clipboard_copy_plan<F>(text: &str, tmux: bool, local: F) -> Result<ClipboardCopy, ()>
where
    F: FnOnce(&str) -> Result<(), ()>,
{
    if local(text).is_ok() {
        return Ok(ClipboardCopy::Local);
    }
    osc52_clipboard_sequence(text, tmux).map(ClipboardCopy::Terminal)
}

pub(crate) fn copy_text_to_clipboard_or_osc52(text: &str) -> Result<(), ()> {
    let tmux = std::env::var_os("TMUX").is_some();
    match clipboard_copy_plan(text, tmux, copy_text_to_clipboard)? {
        ClipboardCopy::Local => Ok(()),
        ClipboardCopy::Terminal(sequence) => write_terminal_clipboard(&sequence),
    }
}

fn write_terminal_clipboard(sequence: &str) -> Result<(), ()> {
    use std::io::IsTerminal;
    if !std::io::stdout().is_terminal() {
        return Err(());
    }
    use std::io::Write as _;
    let mut stdout = std::io::stdout().lock();
    stdout.write_all(sequence.as_bytes()).map_err(|_| ())?;
    stdout.flush().map_err(|_| ())
}

fn composer_click_blocked(state: &crate::app::AppState) -> bool {
    state.pager_open
        || state.slash_palette_open
        || state.file_picker_open
        || state.composer_ui.path_completion.open
        || state.model_picker_open
        || state.reasoning_picker.is_some()
        || state.session_picker_open
        || state.provider_manager.is_some()
        || state.permission_manager.is_some()
        || state.plan_workflow_graph.is_some()
        || state.transcript_link_mode.is_some()
        || !crate::tui::render::composer_has_focus(state)
}

/// Place the composer caret at the clicked text cell. Returns true when the
/// gesture belongs to the composer and must not start a transcript selection.
fn place_composer_cursor(state: &mut crate::app::AppState, column: u16, row: u16) -> bool {
    if composer_click_blocked(state) {
        return false;
    }
    let Some(byte) = state
        .composer_ui
        .hit_map
        .borrow()
        .cursor_for_click(&state.input, column, row)
    else {
        return false;
    };
    let byte = state.composer_ui.snap_click_cursor(byte);
    state.input_cursor = byte.min(state.input.len());
    state.composer_ui.preferred_column = None;
    true
}

fn handle_mouse_selection<F>(
    state: &mut crate::app::AppState,
    event: MouseSelectionEvent,
    copy: F,
) -> bool
where
    F: FnOnce(&str) -> Result<(), ()>,
{
    if state.config_hub.is_some() {
        if event.phase == MouseSelectionPhase::Start {
            handle_config_hub_click(state, event.column, event.row);
        }
        return true;
    }
    if handle_queue_chip_click(state, event) {
        return true;
    }
    if state.composer_ui.mouse_capture_active {
        match event.phase {
            MouseSelectionPhase::Start => {}
            MouseSelectionPhase::Drag => {
                place_composer_cursor(state, event.column, event.row);
            }
            MouseSelectionPhase::End => {
                place_composer_cursor(state, event.column, event.row);
                state.composer_ui.mouse_capture_active = false;
            }
        }
        return true;
    }
    if event.phase == MouseSelectionPhase::Start
        && place_composer_cursor(state, event.column, event.row)
    {
        state.composer_ui.mouse_capture_active = true;
        state.transcript_scroll.clear_selection();
        state.pager_selection.clear_selection();
        return true;
    }
    let selection = if state.pager_open {
        &mut state.pager_selection
    } else {
        &mut state.transcript_scroll
    };
    match event.phase {
        MouseSelectionPhase::Start => {
            let count = selection.note_click(event.column, event.row);
            match count {
                2 => {
                    selection.select_word_at(event.column, event.row);
                }
                3 => {
                    selection.select_line_at(event.column, event.row);
                }
                _ => {
                    selection.begin_selection(event.column, event.row);
                }
            }
        }
        MouseSelectionPhase::Drag => {
            if !selection.unit_holds_on_drag(event.column, event.row) {
                if let Some((press_x, press_y)) = selection.break_unit_selection() {
                    selection.begin_selection(press_x, press_y);
                }
                selection.update_selection(event.column, event.row);
            }
        }
        MouseSelectionPhase::End => {
            let clicked_activity = if state.pager_open {
                None
            } else {
                selection.activity_key_for_click_release(event.column, event.row)
            };
            let copied = if selection.keeps_unit_on_release() {
                selection.finish_unit_selection()
            } else {
                selection.finish_selection(event.column, event.row)
            };
            if let Some(text) = copied {
                let characters = text.chars().count();
                state.status_message = Some(if copy(&text).is_ok() {
                    format!("Copied selection · {characters} chars")
                } else {
                    "Clipboard unavailable; selection retained".into()
                });
            } else if selection.selection_limit_exceeded() {
                state.status_message = Some(
                    "Selection exceeds the 200,000-cell limit; use /copy all for the complete transcript"
                        .into(),
                );
            } else if let Some(key) = clicked_activity {
                toggle_expanded_block(state, key, "activity block");
            }
        }
    }
    true
}

fn status_notice_is_error(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("error")
        || lower.contains("failed")
        || lower.contains("unable")
        || lower.contains("denied")
        || lower.contains("invalid")
        || lower.contains("could not")
}

fn scrollback_focus_allowed(state: &crate::app::AppState) -> bool {
    crate::tui::render::composer_has_focus(state)
        && state.interaction.is_none()
        && !state.approval_queue.is_active()
}

fn approval_shortcut(code: KeyCode) -> bool {
    matches!(
        code,
        KeyCode::Char('y' | 'n' | 'g' | 'a' | 's' | 'x' | 'e' | 'p' | 'v')
            | KeyCode::Char('1'..='8')
            | KeyCode::Enter
            | KeyCode::Up
            | KeyCode::Down
            | KeyCode::Esc
    )
}

/// Enter always answers the card. It was a silent no-op while an approval was
/// pending, so reserving it cannot strand the composer. Esc still clears a
/// composer draft first and denies only when the composer is empty.
fn approval_always_owns(code: KeyCode) -> bool {
    matches!(code, KeyCode::Enter)
}

/// A composer draft, including an open path prompt, keeps ordinary keys.
pub(crate) fn composer_keeps_keys_during_approval(state: &crate::app::AppState) -> bool {
    !state.input.is_empty()
        || !state.pasted_images.is_empty()
        || state.composer_ui.path_completion.open
        || state.file_picker_open
        || state.slash_palette_open
}

/// Approval letters apply only while the composer is idle.
pub(crate) fn approval_card_owns_key(
    state: &crate::app::AppState,
    code: KeyCode,
    modifiers: KeyModifiers,
) -> bool {
    if state.interaction.is_some()
        || !state.approval_queue.is_active()
        || state.approval_queue.is_in_flight()
        || state.approval_queue.command_editor().is_some()
    {
        return false;
    }
    if modifiers != KeyModifiers::NONE {
        return false;
    }
    if approval_always_owns(code) {
        return true;
    }
    !composer_keeps_keys_during_approval(state) && approval_shortcut(code)
}

/// The parked-child card mirrors the main card's key ownership: `Enter` always
/// answers, letters and `Esc` only while the composer is idle. The main
/// approval queue keeps priority whenever it holds a card.
pub(crate) fn child_approval_card_owns_key(
    state: &crate::app::AppState,
    code: KeyCode,
    modifiers: KeyModifiers,
) -> bool {
    if state.interaction.is_some()
        || state.approval_queue.is_active()
        || state.child_approval_card.current().is_none()
    {
        return false;
    }
    if modifiers != KeyModifiers::NONE {
        return false;
    }
    if approval_always_owns(code) {
        return true;
    }
    !composer_keeps_keys_during_approval(state)
        && matches!(
            code,
            KeyCode::Char('y' | 'n' | '1' | '2') | KeyCode::Up | KeyCode::Down | KeyCode::Esc
        )
}

/// Answer the parked-child card. `Some(action)` is the `approve <id>` /
/// `deny <id>` request to stage; `None` means the key moved the cursor and
/// only needs a redraw.
pub(crate) fn handle_child_approval_card_key(
    state: &mut crate::app::AppState,
    code: KeyCode,
) -> Option<String> {
    match code {
        KeyCode::Up => {
            state.child_approval_card.move_selection(false);
            None
        }
        KeyCode::Down => {
            state.child_approval_card.move_selection(true);
            None
        }
        KeyCode::Esc => {
            let request = state.child_approval_card.take_current()?;
            Some(format!("deny {}", request.agent_id))
        }
        KeyCode::Enter => {
            let rows = crate::app::child_approval_rows();
            let mut draft = state.input.trim().chars();
            let typed = match (draft.next(), draft.next()) {
                (Some(one), None) => {
                    if one == 'y' || one == '1' {
                        Some(0)
                    } else if one == 'n' || one == '2' {
                        Some(1)
                    } else {
                        None
                    }
                }
                _ => None,
            };
            let selected = typed.unwrap_or_else(|| state.child_approval_card.selected_index());
            let action = rows.get(selected)?;
            if typed.is_some() {
                state.input.clear();
                state.input_cursor = 0;
            }
            let request = state.child_approval_card.take_current()?;
            Some(format!(
                "{} {}",
                if action.is_allow() { "approve" } else { "deny" },
                request.agent_id
            ))
        }
        KeyCode::Char(key) => {
            let rows = crate::app::child_approval_rows();
            let index = match key {
                'y' | '1' => 0,
                'n' | '2' => 1,
                _ => return None,
            };
            let action = rows.get(index)?;
            let request = state.child_approval_card.take_current()?;
            Some(format!(
                "{} {}",
                if action.is_allow() { "approve" } else { "deny" },
                request.agent_id
            ))
        }
        _ => None,
    }
}

pub(crate) fn steer_focused_interaction(
    state: &mut crate::app::AppState,
    code: KeyCode,
    modifiers: KeyModifiers,
) -> bool {
    let parks = state
        .interaction
        .as_ref()
        .is_some_and(|interaction| interaction.parks_on_escape());
    if !parks {
        return false;
    }
    if code == KeyCode::Esc && modifiers.is_empty() {
        state.interaction_parked = true;
        state.composer_focus = crate::app::ComposerFocus::Scrollback;
        return true;
    }
    if (code == KeyCode::Tab && modifiers.is_empty()) || code == KeyCode::BackTab {
        if let Some(interaction) = state.interaction.as_mut() {
            interaction.step_choice(code == KeyCode::Tab);
        }
        return true;
    }
    false
}

fn handle_scrollback_key(
    state: &mut crate::app::AppState,
    code: KeyCode,
    mods: KeyModifiers,
) -> bool {
    if state.interaction_parked && code == KeyCode::Tab && mods.is_empty() {
        state.interaction_parked = false;
        state.composer_focus = crate::app::ComposerFocus::Composer;
        return true;
    }
    match (mods, code) {
        (KeyModifiers::NONE, KeyCode::Esc | KeyCode::Tab) => {
            state.composer_focus = crate::app::ComposerFocus::Composer;
            true
        }
        (KeyModifiers::NONE, KeyCode::Up) => {
            move_transcript_selection(state, false);
            true
        }
        (KeyModifiers::NONE, KeyCode::Down) => {
            move_transcript_selection(state, true);
            true
        }
        (KeyModifiers::NONE, KeyCode::Left) => {
            fold_transcript_selection(state, false);
            true
        }
        (KeyModifiers::NONE, KeyCode::Right) => {
            fold_transcript_selection(state, true);
            true
        }
        (KeyModifiers::NONE, KeyCode::Enter) => {
            open_transcript_selection(state);
            true
        }
        (KeyModifiers::NONE, KeyCode::PageUp | KeyCode::PageDown) => false,
        (KeyModifiers::NONE | KeyModifiers::SHIFT, KeyCode::Char(character)) => {
            state.composer_focus = crate::app::ComposerFocus::Composer;
            insert_char(state, character);
            true
        }
        _ => false,
    }
}

fn move_transcript_selection(state: &mut crate::app::AppState, forward: bool) {
    let blocks = state.transcript_scroll.blocks();
    if blocks.is_empty() {
        return;
    }
    if forward {
        state.transcript_selection = (state.transcript_selection + 1).min(blocks.len() - 1);
    } else {
        state.transcript_selection = state.transcript_selection.saturating_sub(1);
    }
    if let Some(block) = blocks.get(state.transcript_selection) {
        let rows = state.viewport_height.saturating_sub(8).max(1);
        state
            .transcript_scroll
            .reveal_line(u32::try_from(block.first_line).unwrap_or(u32::MAX), rows);
    }
}

fn fold_transcript_selection(state: &mut crate::app::AppState, expand: bool) {
    let blocks = state.transcript_scroll.blocks();
    let Some(block) = blocks.get(state.transcript_selection) else {
        return;
    };
    let key = match &block.kind {
        crate::tui::transcript::SelectableKind::ToolRun(id) => {
            crate::app::TranscriptBlockKey::tool_calls(id)
        }
        crate::tui::transcript::SelectableKind::Thinking(index) => {
            Some(crate::app::TranscriptBlockKey::Thinking {
                message_index: *index,
            })
        }
        crate::tui::transcript::SelectableKind::User(_)
        | crate::tui::transcript::SelectableKind::Assistant(_) => None,
    };
    let Some(key) = key else {
        return;
    };
    let expanded = state.expanded_blocks.iter().any(|item| item == &key);
    if expanded != expand {
        let label = match &key {
            crate::app::TranscriptBlockKey::ToolCalls { .. } => "tool run",
            crate::app::TranscriptBlockKey::Thinking { .. } => "thought",
        };
        toggle_expanded_block(state, key, label);
    }
}

fn open_transcript_selection(state: &mut crate::app::AppState) {
    let blocks = state.transcript_scroll.blocks();
    let Some(block) = blocks.get(state.transcript_selection) else {
        return;
    };
    state.pager_content = block.text.clone();
    state.pager_scroll = 0;
    state.pager_open = true;
}

fn quote_selection(state: &mut crate::app::AppState) {
    if state.composer_focus != crate::app::ComposerFocus::Scrollback {
        return;
    }
    let blocks = state.transcript_scroll.blocks();
    let Some(block) = blocks.get(state.transcript_selection) else {
        return;
    };
    let paragraph = block.text.split_whitespace().collect::<Vec<_>>().join(" ");
    let quoted = format!("> {paragraph}");
    state.input_cursor = crate::tui::composer::normalize_boundary(&state.input, state.input_cursor);
    let start = state.input_cursor;
    state.composer_ui.apply_edit(start..start, quoted.len());
    state.input.insert_str(start, &quoted);
    state.input_cursor += quoted.len();
    state.composer_focus = crate::app::ComposerFocus::Composer;
}

fn toggle_expanded_block(
    state: &mut crate::app::AppState,
    key: crate::app::TranscriptBlockKey,
    label: &str,
) {
    if let Some(position) = state
        .expanded_blocks
        .iter()
        .position(|expanded| expanded == &key)
    {
        state.expanded_blocks.remove(position);
        state.status_message = Some(format!("Collapsed {label}"));
    } else {
        state.expanded_blocks.push(key.clone());
        state.status_message = Some(format!("Expanded {label}"));
    }
    if let crate::app::TranscriptBlockKey::ToolCalls { first_call_id } = &key {
        if state
            .expanded_blocks
            .iter()
            .any(|expanded| expanded == &key)
        {
            state.transcript_scroll.expand_run(first_call_id);
        } else {
            state.transcript_scroll.collapse_run(first_call_id);
        }
    }
}

fn handle_mouse_scroll(
    state: &mut crate::app::AppState,
    direction: crate::tui::event::ScrollDirection,
    point: Option<(u16, u16)>,
    cwd: &str,
    rows: u16,
) -> bool {
    if state.config_hub.is_some() {
        return scroll_settings_sheet(state, direction, rows);
    }
    if let Some((column, row)) = point {
        if state.provider_pane.contains(column, row) {
            let step = i32::from(rows.max(1));
            let delta = match direction {
                crate::tui::event::ScrollDirection::Up => -step,
                crate::tui::event::ScrollDirection::Down => step,
            };
            state.provider_pane.scroll_by(delta);
            return true;
        }
    }
    let key = match direction {
        crate::tui::event::ScrollDirection::Up => KeyCode::Up,
        crate::tui::event::ScrollDirection::Down => KeyCode::Down,
    };
    if state.slash_palette_open {
        return handle_slash_palette(state, key, KeyModifiers::NONE);
    }
    if state.file_picker_open {
        return handle_file_picker(state, key, KeyModifiers::NONE, cwd);
    }
    if state.composer_ui.path_completion.open {
        return handle_path_completion(state, key, KeyModifiers::NONE);
    }
    if state.model_picker_open {
        return handle_model_picker(state, key, KeyModifiers::NONE);
    }
    if state.reasoning_picker.is_some() {
        return handle_reasoning_picker(state, key);
    }
    if state.session_picker_open {
        return handle_session_picker(state, key, KeyModifiers::NONE);
    }
    if state.provider_manager.is_some() {
        return handle_provider_manager(state, key, KeyModifiers::NONE);
    }
    if state.permission_manager.is_some() {
        return handle_permission_manager(state, key, KeyModifiers::NONE);
    }
    if state.pager_open {
        return handle_pager(state, key);
    }
    if state.plan_workflow_graph.is_some() {
        return handle_plan_workflow_graph(state, key);
    }
    if let Some((column, row)) = point {
        // 3. Composer draft viewport
        let hits_composer = state
            .composer_ui
            .hit_map
            .borrow()
            .text_area
            .map(|(x, y, w, h)| {
                column >= x && row >= y && column < x.saturating_add(w) && row < y.saturating_add(h)
            })
            .unwrap_or(false);
        if hits_composer && !state.input.is_empty() {
            let interior = state.viewport_width.saturating_sub(2) as usize;
            state.composer_ui.scroll_composer_viewport(
                &state.input,
                interior,
                direction,
                rows as usize,
            );
            return true;
        }
        // 4. Large-paste preview strip
        if state
            .composer_ui
            .paste_preview_hit
            .borrow()
            .contains(column, row)
        {
            state
                .composer_ui
                .scroll_paste_preview(state.input_cursor, direction, rows as usize);
            return true;
        }
        // 5. Sent user-prompt card
        if let Some(target) = state.transcript_scroll.user_prompt_target_at(column, row) {
            let current = state
                .user_prompt_scroll
                .get(&target.message_index)
                .copied()
                .unwrap_or(0);
            let next = match direction {
                crate::tui::event::ScrollDirection::Up => {
                    current.saturating_sub(rows.max(1) as usize)
                }
                crate::tui::event::ScrollDirection::Down => {
                    (current + rows.max(1) as usize).min(100_000)
                }
            };
            state.user_prompt_scroll.insert(target.message_index, next);
            return true;
        }
    }
    match direction {
        crate::tui::event::ScrollDirection::Up => state.transcript_scroll.page_up(rows),
        crate::tui::event::ScrollDirection::Down => state.transcript_scroll.page_down(rows),
    }
    true
}

fn handle_loop_guard_interaction(state: &mut crate::app::AppState, code: KeyCode) -> bool {
    let Some(snapshot) = state.loop_guard_interaction.as_ref().cloned() else {
        return false;
    };
    if snapshot.cancel_confirmation {
        match code {
            KeyCode::Esc => {
                if let Some(interaction) = state.loop_guard_interaction.as_mut() {
                    interaction.cancel_confirmation = false;
                    interaction.cancel_confirm_selected = false;
                }
            }
            KeyCode::Left | KeyCode::Right | KeyCode::Tab | KeyCode::BackTab => {
                if let Some(interaction) = state.loop_guard_interaction.as_mut() {
                    interaction.cancel_confirm_selected = !interaction.cancel_confirm_selected;
                }
            }
            KeyCode::Enter if snapshot.cancel_confirm_selected => {
                state
                    .stuck_shadow
                    .note_decision(crate::loop_guard::LoopGuardDecision::Cancel);
                state.loop_guard_interaction = None;
                state.pending_input_action = Some(crate::tui::commands::InputAction::StopTurn);
            }
            KeyCode::Enter => {
                if let Some(interaction) = state.loop_guard_interaction.as_mut() {
                    interaction.cancel_confirmation = false;
                    interaction.cancel_confirm_selected = false;
                }
            }
            _ => {}
        }
        return true;
    }

    match code {
        KeyCode::Left | KeyCode::Up | KeyCode::BackTab => {
            if let Some(interaction) = state.loop_guard_interaction.as_mut() {
                interaction.selected = interaction.selected.previous();
            }
        }
        KeyCode::Right | KeyCode::Down | KeyCode::Tab => {
            if let Some(interaction) = state.loop_guard_interaction.as_mut() {
                interaction.selected = interaction.selected.next();
            }
        }
        KeyCode::Char('r') => {
            resolve_loop_guard_decision(state, crate::loop_guard::LoopGuardDecision::Replan)
        }
        KeyCode::Char('o') => {
            resolve_loop_guard_decision(state, crate::loop_guard::LoopGuardDecision::Continue)
        }
        KeyCode::Char('c') => {
            resolve_loop_guard_decision(state, crate::loop_guard::LoopGuardDecision::Cancel)
        }
        KeyCode::Enter => resolve_loop_guard_decision(state, snapshot.selected),
        KeyCode::Esc => {
            state.status_message =
                Some("Low-yield loop remains paused; choose Replan, Continue, or Cancel".into());
        }
        _ => {}
    }
    true
}

fn resolve_loop_guard_decision(
    state: &mut crate::app::AppState,
    decision: crate::loop_guard::LoopGuardDecision,
) {
    match decision {
        crate::loop_guard::LoopGuardDecision::Replan => {
            state
                .stuck_shadow
                .note_decision(crate::loop_guard::LoopGuardDecision::Replan);
            state.loop_guard.replan();
            state.loop_guard_replan_prompt = Some(
                "A low-yield loop was detected. Replan now and use a materially different approach; do not repeat the same edit or command sequence."
                    .into(),
            );
            state.loop_guard_interaction = None;
            let _ = state.soft_pause.request_resume();
            state.pending_input_action = Some(crate::tui::commands::InputAction::ResumeLoopGuard);
            state.status_message = Some("Replanning with a different approach…".into());
        }
        crate::loop_guard::LoopGuardDecision::Continue => {
            state
                .stuck_shadow
                .note_decision(crate::loop_guard::LoopGuardDecision::Continue);
            state.loop_guard.suppress_for_turn();
            state.loop_guard_interaction = None;
            let _ = state.soft_pause.request_resume();
            state.pending_input_action = Some(crate::tui::commands::InputAction::ResumeLoopGuard);
            state.status_message = Some("Loop guard suppressed for this turn".into());
        }
        crate::loop_guard::LoopGuardDecision::Cancel => {
            if let Some(interaction) = state.loop_guard_interaction.as_mut() {
                interaction.cancel_confirmation = true;
                interaction.cancel_confirm_selected = false;
            }
        }
    }
}

fn handle_voice(state: &mut crate::app::AppState, code: KeyCode, modifiers: KeyModifiers) -> bool {
    let Some(voice) = state.voice.as_mut() else {
        return false;
    };
    match (voice.phase, code) {
        (
            crate::voice::VoicePhase::Ready | crate::voice::VoicePhase::Failed,
            KeyCode::Char(' '),
        ) => {
            voice.phase = crate::voice::VoicePhase::Recording;
            voice.error = None;
            state.pending_input_action = Some(crate::tui::commands::InputAction::StartVoice);
        }
        (crate::voice::VoicePhase::Recording, KeyCode::Char(' ') | KeyCode::Enter) => {
            state.pending_input_action = Some(crate::tui::commands::InputAction::StopVoice);
        }
        (_, KeyCode::Esc) => {
            state.voice_generation = state.voice_generation.wrapping_add(1);
            state.pending_input_action = Some(crate::tui::commands::InputAction::CancelVoice);
            state.voice = None;
        }
        (_, KeyCode::Char('c')) if modifiers == KeyModifiers::CONTROL => {
            state.voice_generation = state.voice_generation.wrapping_add(1);
            state.pending_input_action = Some(crate::tui::commands::InputAction::CancelVoice);
            state.voice = None;
        }
        _ => {}
    }
    true
}

#[cfg(test)]
mod lazy_session_history_input_tests {
    use super::*;
    use ratatui::buffer::Buffer;
    use ratatui::layout::Rect;
    use ratatui::style::Style;
    use std::cell::RefCell;

    fn selection_event(
        phase: crate::tui::event::MouseSelectionPhase,
        column: u16,
        row: u16,
    ) -> crate::tui::event::MouseSelectionEvent {
        crate::tui::event::MouseSelectionEvent { phase, column, row }
    }

    #[test]
    fn mouse_drag_copies_visible_text_and_retains_selection_when_clipboard_fails() {
        let mut buffer = Buffer::empty(Rect::new(0, 1, 12, 1));
        buffer.set_string(0, 1, "select me", Style::default());
        let mut state = crate::app::AppState::new(crate::context::ShellHistory::in_memory());
        state
            .transcript_scroll
            .capture_selectable_frame(&buffer, Rect::new(0, 1, 12, 1));

        assert!(handle_mouse_selection(
            &mut state,
            selection_event(MouseSelectionPhase::Start, 0, 1),
            |_| Ok(()),
        ));
        assert!(handle_mouse_selection(
            &mut state,
            selection_event(MouseSelectionPhase::Drag, 5, 1),
            |_| Ok(()),
        ));
        let copied = RefCell::new(None);
        assert!(handle_mouse_selection(
            &mut state,
            selection_event(MouseSelectionPhase::End, 5, 1),
            |text| {
                *copied.borrow_mut() = Some(text.to_string());
                Ok(())
            },
        ));
        assert_eq!(copied.into_inner().as_deref(), Some("select"));
        assert_eq!(
            state.status_message.as_deref(),
            Some("Copied selection · 6 chars")
        );
        assert!(state.transcript_scroll.has_selection());

        assert!(handle_mouse_selection(
            &mut state,
            selection_event(MouseSelectionPhase::Start, 7, 1),
            |_| Ok(()),
        ));
        assert!(handle_mouse_selection(
            &mut state,
            selection_event(MouseSelectionPhase::End, 8, 1),
            |_| Err(()),
        ));
        assert_eq!(
            state.status_message.as_deref(),
            Some("Clipboard unavailable; selection retained")
        );
        assert!(state.transcript_scroll.has_selection());
    }

    fn click_transcript(
        state: &mut crate::app::AppState,
        column: u16,
        row: u16,
        copied: &RefCell<Option<String>>,
    ) {
        assert!(handle_mouse_selection(
            state,
            selection_event(MouseSelectionPhase::Start, column, row),
            |_| Ok(()),
        ));
        assert!(handle_mouse_selection(
            state,
            selection_event(MouseSelectionPhase::End, column, row),
            |text| {
                *copied.borrow_mut() = Some(text.to_string());
                Ok(())
            },
        ));
    }

    #[test]
    fn double_click_selects_a_word_and_copies_with_injected_timing() {
        let mut buffer = Buffer::empty(Rect::new(0, 1, 16, 1));
        buffer.set_string(0, 1, "select me now", Style::default());
        let mut state = crate::app::AppState::new(crate::context::ShellHistory::in_memory());
        state
            .transcript_scroll
            .capture_selectable_frame(&buffer, Rect::new(0, 1, 16, 1));
        let t0 = std::time::Instant::now();
        state.transcript_scroll.set_click_now(t0);
        let copied = RefCell::new(None);
        click_transcript(&mut state, 2, 1, &copied);
        assert!(copied.borrow().is_none());
        assert!(!state.transcript_scroll.has_selection());

        state
            .transcript_scroll
            .set_click_now(t0 + std::time::Duration::from_millis(120));
        click_transcript(&mut state, 2, 1, &copied);
        assert_eq!(copied.borrow().as_deref(), Some("select"));
        assert_eq!(
            state.status_message.as_deref(),
            Some("Copied selection · 6 chars")
        );
        assert!(state.transcript_scroll.has_selection());
    }

    #[test]
    fn triple_click_selects_the_wrapped_line_and_copies() {
        let mut buffer = Buffer::empty(Rect::new(0, 1, 8, 2));
        buffer.set_string(0, 1, "hello wo", Style::default());
        buffer.set_string(0, 2, "rld next", Style::default());
        let mut state = crate::app::AppState::new(crate::context::ShellHistory::in_memory());
        state
            .transcript_scroll
            .capture_selectable_frame(&buffer, Rect::new(0, 1, 8, 2));
        let t0 = std::time::Instant::now();
        let copied = RefCell::new(None);
        state.transcript_scroll.set_click_now(t0);
        click_transcript(&mut state, 1, 1, &copied);
        state
            .transcript_scroll
            .set_click_now(t0 + std::time::Duration::from_millis(80));
        click_transcript(&mut state, 1, 1, &copied);
        assert_eq!(copied.borrow().as_deref(), Some("hello"));
        state
            .transcript_scroll
            .set_click_now(t0 + std::time::Duration::from_millis(160));
        click_transcript(&mut state, 1, 1, &copied);
        assert_eq!(copied.borrow().as_deref(), Some("hello wo"));
        assert!(state.transcript_scroll.has_selection());
    }

    #[test]
    fn multi_click_expires_after_the_interval_and_respects_position_tolerance() {
        let mut buffer = Buffer::empty(Rect::new(0, 1, 16, 1));
        buffer.set_string(0, 1, "select me now", Style::default());
        let mut state = crate::app::AppState::new(crate::context::ShellHistory::in_memory());
        state
            .transcript_scroll
            .capture_selectable_frame(&buffer, Rect::new(0, 1, 16, 1));
        let t0 = std::time::Instant::now();
        let copied = RefCell::new(None);
        state.transcript_scroll.set_click_now(t0);
        click_transcript(&mut state, 2, 1, &copied);
        state
            .transcript_scroll
            .set_click_now(t0 + std::time::Duration::from_millis(501));
        click_transcript(&mut state, 2, 1, &copied);
        assert!(copied.borrow().is_none());
        assert!(!state.transcript_scroll.has_selection());

        *copied.borrow_mut() = None;
        state
            .transcript_scroll
            .set_click_now(t0 + std::time::Duration::from_millis(1100));
        click_transcript(&mut state, 2, 1, &copied);
        state
            .transcript_scroll
            .set_click_now(t0 + std::time::Duration::from_millis(1190));
        click_transcript(&mut state, 3, 1, &copied);
        assert_eq!(copied.borrow().as_deref(), Some("select"));

        *copied.borrow_mut() = None;
        state.transcript_scroll.clear_selection();
        state
            .transcript_scroll
            .set_click_now(t0 + std::time::Duration::from_millis(1800));
        click_transcript(&mut state, 2, 1, &copied);
        state
            .transcript_scroll
            .set_click_now(t0 + std::time::Duration::from_millis(1890));
        click_transcript(&mut state, 8, 1, &copied);
        assert!(copied.borrow().is_none());
        assert!(!state.transcript_scroll.has_selection());
    }

    #[test]
    fn double_click_selects_cjk_and_osc8_visible_text() {
        let mut buffer = Buffer::empty(Rect::new(0, 1, 20, 2));
        buffer.set_string(0, 1, "ab 世界 cd", Style::default());
        let destination = "https://example.test/path";
        for (index, symbol) in ["d", "o", "c", "s"].into_iter().enumerate() {
            buffer[(index as u16, 2)]
                .set_symbol(&crate::terminal_awareness::osc8_cell(symbol, destination));
        }
        let mut state = crate::app::AppState::new(crate::context::ShellHistory::in_memory());
        state
            .transcript_scroll
            .capture_selectable_frame(&buffer, Rect::new(0, 1, 20, 2));
        let t0 = std::time::Instant::now();
        let copied = RefCell::new(None);

        state.transcript_scroll.set_click_now(t0);
        click_transcript(&mut state, 4, 1, &copied);
        state
            .transcript_scroll
            .set_click_now(t0 + std::time::Duration::from_millis(70));
        click_transcript(&mut state, 4, 1, &copied);
        assert_eq!(copied.borrow().as_deref(), Some("世界"));

        *copied.borrow_mut() = None;
        state.transcript_scroll.set_click_now(t0);
        click_transcript(&mut state, 1, 2, &copied);
        state
            .transcript_scroll
            .set_click_now(t0 + std::time::Duration::from_millis(70));
        click_transcript(&mut state, 1, 2, &copied);
        assert_eq!(copied.borrow().as_deref(), Some("docs"));
        assert!(!copied.borrow().as_deref().unwrap_or("").contains('\u{1b}'));
    }

    fn install_empty_composer_hit(state: &mut crate::app::AppState) {
        *state.composer_ui.hit_map.borrow_mut() = crate::tui::composer::ComposerHitMap {
            text_area: Some((2, 10, 20, 3)),
            rows: Vec::new(),
            empty_placeholder: true,
        };
    }

    fn install_text_composer_hit(
        state: &mut crate::app::AppState,
        rows: Vec<crate::tui::composer::ComposerRowHit>,
    ) {
        *state.composer_ui.hit_map.borrow_mut() = crate::tui::composer::ComposerHitMap {
            text_area: Some((2, 10, 20, 3)),
            rows,
            empty_placeholder: false,
        };
    }

    #[test]
    fn click_empty_composer_places_caret_without_transcript_selection() {
        let mut buffer = Buffer::empty(Rect::new(0, 1, 12, 1));
        buffer.set_string(0, 1, "transcript", Style::default());
        let mut state = crate::app::AppState::new(crate::context::ShellHistory::in_memory());
        state
            .transcript_scroll
            .capture_selectable_frame(&buffer, Rect::new(0, 1, 12, 1));
        install_empty_composer_hit(&mut state);
        state.input_cursor = 0;

        assert!(handle_mouse_selection(
            &mut state,
            selection_event(MouseSelectionPhase::Start, 5, 11),
            |_| Ok(()),
        ));
        assert!(state.composer_ui.mouse_capture_active);
        assert_eq!(state.input_cursor, 0);
        assert!(!state.transcript_scroll.has_selection());
        assert!(!state.transcript_scroll.is_dragging());

        assert!(handle_mouse_selection(
            &mut state,
            selection_event(MouseSelectionPhase::End, 5, 11),
            |_| Ok(()),
        ));
        assert!(!state.composer_ui.mouse_capture_active);
        assert!(!state.transcript_scroll.has_selection());
    }

    #[test]
    fn click_places_caret_at_nearest_grapheme_on_matching_row() {
        let mut state = crate::app::AppState::new(crate::context::ShellHistory::in_memory());
        state.input = "hello\nworld".into();
        state.input_cursor = state.input.len();
        // Row 0: "hello" at y=10 with prompt width 2 → cells x=2..7 for h,e,l,l,o
        // boundaries: (0,0) (1,1) (2,2) (3,3) (4,4) (5,5) then newline row starts at 6
        // Actually "hello\nworld" is two hard lines. Row 0 is "hello", row 1 is "world".
        install_text_composer_hit(
            &mut state,
            vec![
                crate::tui::composer::ComposerRowHit {
                    y: 10,
                    prefix_width: 2,
                    boundaries: vec![(0, 0), (1, 1), (2, 2), (3, 3), (4, 4), (5, 5)],
                },
                crate::tui::composer::ComposerRowHit {
                    y: 11,
                    prefix_width: 2,
                    boundaries: vec![(6, 0), (7, 1), (8, 2), (9, 3), (10, 4), (11, 5)],
                },
            ],
        );

        // Click just after "he" on the first row: content_x = 2+2 = 4, x=4 → column 0
        // Wait: area_x=2, prefix=2, content starts at x=4. x=5 → column 1 → byte 1? No:
        // "hello" boundaries: byte0 col0, byte1 col1, ... Click at x=6 → desired=6-4=2 → byte 2 ("l" of hello).
        assert!(place_composer_cursor(&mut state, 6, 10));
        assert_eq!(state.input_cursor, 2);

        // Second row: content starts at x=4, click x=7 → desired 3 → byte 9 ("l" of world)
        assert!(place_composer_cursor(&mut state, 7, 11));
        assert_eq!(state.input_cursor, 9);
    }

    #[test]
    fn click_snaps_into_atomic_element_edges() {
        let mut state = crate::app::AppState::new(crate::context::ShellHistory::in_memory());
        state.input = "ab[large]cd".into();
        state.input_cursor = 0;
        let input_len = state.input.len();
        install_text_composer_hit(
            &mut state,
            vec![crate::tui::composer::ComposerRowHit {
                y: 10,
                prefix_width: 2,
                boundaries: (0..=input_len).map(|byte| (byte, byte)).collect(),
            }],
        );
        state
            .composer_ui
            .register_atomic(crate::tui::composer::AtomicElement {
                range: 2..9,
                kind: crate::tui::composer::AtomicKind::LargePaste {
                    payload: "payload".into(),
                },
            });

        // Click mid-atomic (byte 5) snaps to nearer start (2)
        assert!(place_composer_cursor(&mut state, 4 + 5, 10));
        assert_eq!(state.input_cursor, 2);
        // Click nearer the end (byte 8) snaps to end (9)
        assert!(place_composer_cursor(&mut state, 4 + 8, 10));
        assert_eq!(state.input_cursor, 9);
    }

    #[test]
    fn wheel_over_composer_scrolls_draft_not_caret_or_transcript() {
        let mut state = crate::app::AppState::new(crate::context::ShellHistory::in_memory());
        state.input = (0..20)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        state.input_cursor = state.input.len();
        state.viewport_width = 40;
        install_text_composer_hit(
            &mut state,
            vec![crate::tui::composer::ComposerRowHit {
                y: 10,
                prefix_width: 2,
                boundaries: vec![(0, 0), (1, 1)],
            }],
        );
        let cursor_before = state.input_cursor;
        assert!(handle_mouse_scroll(
            &mut state,
            crate::tui::event::ScrollDirection::Down,
            Some((5, 10)),
            "/tmp",
            3,
        ));
        assert_eq!(state.input_cursor, cursor_before);
        assert!(state.composer_ui.viewport_top > 0);
        assert!(handle_mouse_scroll(
            &mut state,
            crate::tui::event::ScrollDirection::Up,
            Some((5, 10)),
            "/tmp",
            3,
        ));
    }

    #[test]
    fn wheel_over_paste_preview_scrolls_payload_window() {
        let mut state = crate::app::AppState::new(crate::context::ShellHistory::in_memory());
        let payload = (0..20)
            .map(|i| format!("payload {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let marker = crate::tui::composer::large_paste_placeholder(payload.chars().count());
        state.input = format!("look {marker}");
        state.input_cursor = 5;
        state
            .composer_ui
            .register_large_paste(5..5 + marker.len(), payload);
        *state.composer_ui.paste_preview_hit.borrow_mut() = crate::tui::composer::PastePreviewHit {
            x: 2,
            y: 8,
            width: 20,
            height: 5,
        };
        assert!(handle_mouse_scroll(
            &mut state,
            crate::tui::event::ScrollDirection::Down,
            Some((4, 9)),
            "/tmp",
            3,
        ));
        let index = state
            .composer_ui
            .active_large_paste_index(state.input_cursor)
            .unwrap();
        assert_eq!(
            state.composer_ui.paste_preview_scroll.get(&index).copied(),
            Some(3)
        );
    }

    #[test]
    fn wheel_over_user_prompt_card_scrolls_only_that_card() {
        let mut state = crate::app::AppState::new(crate::context::ShellHistory::in_memory());
        state.transcript_scroll.set_user_prompt_hit_targets(vec![
            crate::tui::transcript::UserPromptHitTarget {
                message_index: 2,
                x: 0,
                y: 4,
                width: 40,
                height: 6,
            },
        ]);
        let transcript_before = state.transcript_scroll.bottom_offset();
        assert!(handle_mouse_scroll(
            &mut state,
            crate::tui::event::ScrollDirection::Down,
            Some((10, 5)),
            "/tmp",
            3,
        ));
        assert_eq!(state.user_prompt_scroll.get(&2).copied(), Some(3));
        assert_eq!(state.transcript_scroll.bottom_offset(), transcript_before);
    }

    #[test]
    fn click_outside_composer_text_keeps_selection_path() {
        let mut buffer = Buffer::empty(Rect::new(0, 1, 12, 1));
        buffer.set_string(0, 1, "select me", Style::default());
        let mut state = crate::app::AppState::new(crate::context::ShellHistory::in_memory());
        state
            .transcript_scroll
            .capture_selectable_frame(&buffer, Rect::new(0, 1, 12, 1));
        install_empty_composer_hit(&mut state);
        state.input_cursor = 0;

        assert!(handle_mouse_selection(
            &mut state,
            selection_event(MouseSelectionPhase::Start, 0, 1),
            |_| Ok(()),
        ));
        assert!(!state.composer_ui.mouse_capture_active);
        assert!(handle_mouse_selection(
            &mut state,
            selection_event(MouseSelectionPhase::Drag, 5, 1),
            |_| Ok(()),
        ));
        assert!(handle_mouse_selection(
            &mut state,
            selection_event(MouseSelectionPhase::End, 5, 1),
            |_| Ok(()),
        ));
        assert_eq!(
            state.status_message.as_deref(),
            Some("Copied selection · 6 chars")
        );
    }

    #[test]
    fn pager_drag_targets_visible_pager_not_hidden_conversation() {
        let mut conversation = Buffer::empty(Rect::new(0, 1, 16, 2));
        conversation.set_string(0, 1, "hidden transcript", Style::default());
        let mut pager = Buffer::empty(Rect::new(0, 1, 16, 2));
        pager.set_string(0, 1, "pager evidence", Style::default());
        pager.set_string(0, 2, "界 second", Style::default());
        let mut state = crate::app::AppState::new(crate::context::ShellHistory::in_memory());
        state
            .transcript_scroll
            .capture_selectable_frame(&conversation, Rect::new(0, 1, 16, 2));
        state
            .pager_selection
            .capture_selectable_frame(&pager, Rect::new(0, 1, 16, 2));
        state.pager_open = true;

        assert!(handle_mouse_selection(
            &mut state,
            selection_event(MouseSelectionPhase::Start, 0, 1),
            |_| Ok(()),
        ));
        assert!(handle_mouse_selection(
            &mut state,
            selection_event(MouseSelectionPhase::Drag, 1, 2),
            |_| Ok(()),
        ));
        let copied = RefCell::new(None);
        assert!(handle_mouse_selection(
            &mut state,
            selection_event(MouseSelectionPhase::End, 1, 2),
            |text| {
                *copied.borrow_mut() = Some(text.to_string());
                Ok(())
            },
        ));

        assert_eq!(copied.into_inner().as_deref(), Some("pager evidence\n界"));
        assert!(state.pager_selection.has_selection());
        assert!(!state.transcript_scroll.has_selection());

        assert!(handle_mouse_selection(
            &mut state,
            selection_event(MouseSelectionPhase::Start, 1, 2),
            |_| Ok(()),
        ));
        assert!(handle_mouse_selection(
            &mut state,
            selection_event(MouseSelectionPhase::Drag, 0, 1),
            |_| Ok(()),
        ));
        let reverse = RefCell::new(None);
        assert!(handle_mouse_selection(
            &mut state,
            selection_event(MouseSelectionPhase::End, 0, 1),
            |text| {
                *reverse.borrow_mut() = Some(text.to_string());
                Ok(())
            },
        ));
        assert_eq!(reverse.into_inner().as_deref(), Some("pager evidence\n界"));
    }

    #[test]
    fn pager_copy_all_includes_offscreen_content_and_reports_failure() {
        let mut state = crate::app::AppState::new(crate::context::ShellHistory::in_memory());
        state.pager_content = "visible\nfar below\n界".into();
        state.pager_scroll = 2;
        let mut pager = Buffer::empty(Rect::new(0, 0, 16, 1));
        pager.set_string(0, 0, "visible", Style::default());
        state
            .pager_selection
            .capture_selectable_frame(&pager, Rect::new(0, 0, 16, 1));
        state.pager_selection.begin_selection(0, 0);
        assert!(state.pager_selection.finish_selection(6, 0).is_some());
        let copied = RefCell::new(None);

        copy_pager_content(&mut state, |text| {
            *copied.borrow_mut() = Some(text.to_string());
            Ok(())
        });
        assert_eq!(
            copied.into_inner().as_deref(),
            Some("visible\nfar below\n界")
        );
        assert!(state.status_message.is_none());
        assert!(!state.pager_selection.has_selection());

        state.pager_selection.begin_selection(0, 0);
        assert!(state.pager_selection.finish_selection(6, 0).is_some());
        copy_pager_content(&mut state, |_| Err(()));
        assert_eq!(
            state.status_message.as_deref(),
            Some("Clipboard unavailable; page was not copied")
        );
        assert!(state.pager_selection.has_selection());
    }

    #[test]
    fn learning_pager_enter_and_refresh_emit_contextual_actions() {
        let mut state = crate::app::AppState::new(crate::context::ShellHistory::in_memory());
        state.pager_open = true;
        state.learning_review_pager_open = true;

        assert!(handle_pager(&mut state, KeyCode::Enter));
        assert_eq!(
            state.pending_input_action,
            Some(crate::tui::commands::InputAction::OpenLearningReviewActions)
        );
        state.pending_input_action = None;
        assert!(handle_pager(&mut state, KeyCode::Char('R')));
        assert_eq!(
            state.pending_input_action,
            Some(crate::tui::commands::InputAction::RefreshLearningReview)
        );
        assert!(handle_pager(&mut state, KeyCode::Esc));
        assert!(!state.pager_open);
        assert!(!state.learning_review_pager_open);
    }

    #[test]
    fn learning_proposal_pager_answers_with_y_and_n() {
        let mut state = crate::app::AppState::new(crate::context::ShellHistory::in_memory());
        state.pager_open = true;
        state.learning_review_pager_open = true;
        state.learning_review_view = Some(crate::codex_learning::TuiLearningView {
            kind: crate::codex_learning::TuiLearningViewKind::Proposal,
            content: "proposal".into(),
            evidence: None,
            proposal: Some(crate::codex_learning::TuiProposalBinding {
                digest: "c".repeat(64),
                memory_items: 2,
                skill_items: 0,
            }),
        });

        assert!(handle_pager(&mut state, KeyCode::Char('y')));
        assert_eq!(
            state.pending_input_action,
            Some(crate::tui::commands::InputAction::ConfirmLearningProposal)
        );
        state.pending_input_action = None;
        assert!(handle_pager(&mut state, KeyCode::Char('N')));
        assert_eq!(
            state.pending_input_action,
            Some(crate::tui::commands::InputAction::DeclineLearningProposal)
        );

        state.pending_input_action = None;
        state.learning_review_view = Some(crate::codex_learning::TuiLearningView {
            kind: crate::codex_learning::TuiLearningViewKind::Evidence,
            content: "evidence".into(),
            evidence: None,
            proposal: None,
        });
        assert!(!handle_pager(&mut state, KeyCode::Char('y')));
        assert!(state.pending_input_action.is_none());
    }

    #[test]
    fn page_up_requests_one_older_page_without_touching_the_composer() {
        let mut state = crate::app::AppState::new(crate::context::ShellHistory::in_memory());
        state.input = "draft remains".into();
        state.input_cursor = state.input.len();
        state.session_history = Some(crate::app::SessionHistoryState {
            storage_key: "saved".into(),
            session_id: uuid::Uuid::nil(),
            storage_generation: uuid::Uuid::nil(),
            start_index: 64,
            total_messages: 128,
            busy: false,
            request_older: false,
            request_full: false,
            resume_submit: false,
            generation: 1,
            error: Some("old error".into()),
        });

        state.transcript_scroll.observe_rendered_maximum(20);
        assert!(handle_event(
            &mut state,
            &Event::Key(KeyCode::PageUp, KeyModifiers::NONE),
            "/workspace"
        ));

        let history = state.session_history.unwrap();
        assert!(history.request_older);
        assert!(history.error.is_none());
        assert_eq!(state.transcript_scroll.bottom_offset(), 1);
        assert!(!state.transcript_scroll.following());
        assert_eq!(state.input, "draft remains");
    }

    #[test]
    fn mouse_wheel_routes_to_popup_before_transcript() {
        let mut state = crate::app::AppState::new(crate::context::ShellHistory::in_memory());
        let mut buffer = Buffer::empty(Rect::new(0, 1, 8, 1));
        buffer.set_string(0, 1, "selected", Style::default());
        state
            .transcript_scroll
            .capture_selectable_frame(&buffer, Rect::new(0, 1, 8, 1));
        assert!(state.transcript_scroll.begin_selection(0, 1));
        assert!(state.transcript_scroll.update_selection(3, 1));
        assert!(state.transcript_scroll.has_selection());
        state.transcript_scroll.observe_rendered_maximum(30);
        assert!(handle_event(
            &mut state,
            &Event::MouseScroll(crate::tui::event::MouseScrollEvent {
                direction: crate::tui::event::ScrollDirection::Up,
                column: 3,
                row: 1,
            }),
            "/workspace",
        ));
        assert_eq!(state.transcript_scroll.bottom_offset(), 1);
        assert!(state.transcript_scroll.has_selection());
        assert!(state.transcript_scroll.finish_selection(3, 1).is_some());

        state.input = "/".into();
        state.input_cursor = 1;
        state.slash_palette_open = true;
        state.slash_filter.clear();
        state.selected_slash_idx = 0;
        assert!(handle_event(
            &mut state,
            &Event::MouseScroll(crate::tui::event::MouseScrollEvent {
                direction: crate::tui::event::ScrollDirection::Down,
                column: 3,
                row: 1,
            }),
            "/workspace",
        ));
        assert_eq!(state.selected_slash_idx, 1);
        assert_eq!(state.transcript_scroll.bottom_offset(), 1);
        assert!(!state.transcript_scroll.has_selection());
    }

    #[test]
    fn copy_transcript_chord_remains_available_during_active_turn() {
        let mut state = crate::app::AppState::new(crate::context::ShellHistory::in_memory());
        state.turn_lifecycle.begin();
        assert!(handle_event(
            &mut state,
            &Event::Key(KeyCode::Char('x'), KeyModifiers::CONTROL),
            "/workspace",
        ));
        assert!(handle_event(
            &mut state,
            &Event::Key(KeyCode::Char('c'), KeyModifiers::NONE),
            "/workspace",
        ));
        assert_eq!(
            state.pending_input_action,
            Some(crate::tui::commands::InputAction::Command(
                crate::tui::commands::CommandAction {
                    id: crate::tui::commands::CommandId::Copy,
                    args: "all".into(),
                }
            ))
        );
    }
}

fn handle_workflow_preview(state: &mut crate::app::AppState, code: KeyCode) -> bool {
    match code {
        KeyCode::Esc => {
            state.workflow_preview = None;
            state.status_message = Some("Workflow cancelled".into());
        }
        KeyCode::Left | KeyCode::Right | KeyCode::Up | KeyCode::Down | KeyCode::Tab => {
            if let Some(preview) = state.workflow_preview.as_mut() {
                preview.run_selected = !preview.run_selected;
            }
        }
        KeyCode::Enter => {
            let Some(preview) = state.workflow_preview.take() else {
                return true;
            };
            if preview.run_selected {
                state.workflow_loaded = Some(preview.loaded);
                state.workflow_start_requested = true;
                state.status_message = Some(if preview.resume_existing {
                    "Resuming workflow…".into()
                } else {
                    "Starting workflow…".into()
                });
            } else {
                state.status_message = Some("Workflow cancelled".into());
            }
        }
        _ => {}
    }
    true
}

fn handle_workflow_clear_confirmation(state: &mut crate::app::AppState, code: KeyCode) -> bool {
    match code {
        KeyCode::Esc => {
            state.workflow_clear_confirmation = None;
            state.status_message = Some("Workflow clear cancelled".into());
        }
        KeyCode::Left | KeyCode::Right | KeyCode::Up | KeyCode::Down | KeyCode::Tab => {
            if let Some(confirm) = state.workflow_clear_confirmation.as_mut() {
                *confirm = !*confirm;
            }
        }
        KeyCode::Enter => {
            let confirmed = state.workflow_clear_confirmation.take().unwrap_or(false);
            if confirmed {
                state.workflow_clear_requested = true;
                state.status_message = Some("Clearing workflow…".into());
            } else {
                state.status_message = Some("Workflow clear cancelled".into());
            }
        }
        _ => {}
    }
    true
}

fn handle_worktree_cleanup_confirmation(state: &mut crate::app::AppState, code: KeyCode) -> bool {
    let Some(confirmation) = state.worktree_cleanup_confirmation.as_mut() else {
        return true;
    };
    if confirmation.busy {
        return true;
    }
    match code {
        KeyCode::Esc => {
            state.worktree_cleanup_confirmation = None;
            state.status_message = Some("Worktree cleanup cancelled".into());
        }
        KeyCode::Left
        | KeyCode::Right
        | KeyCode::Up
        | KeyCode::Down
        | KeyCode::Tab
        | KeyCode::BackTab => {
            confirmation.remove_selected = !confirmation.remove_selected;
        }
        KeyCode::Enter if confirmation.remove_selected => {
            confirmation.busy = true;
            confirmation.error = None;
            state.worktree_busy = true;
            state.worktree_generation = state.worktree_generation.wrapping_add(1);
            state.worktree_request = Some(crate::worktree::WorktreeActionRequest {
                generation: state.worktree_generation,
                action: crate::worktree::WorktreeAction::ConfirmCleanup {
                    id: confirmation.id.to_string(),
                },
            });
            state.status_message = Some("Cleaning up worktree…".into());
        }
        KeyCode::Enter => {
            state.worktree_cleanup_confirmation = None;
            state.status_message = Some("Worktree cleanup cancelled".into());
        }
        _ => {}
    }
    true
}

fn handle_worktree_setup_confirmation(state: &mut crate::app::AppState, code: KeyCode) -> bool {
    let Some(confirmation) = state.worktree_setup_confirmation.as_mut() else {
        return true;
    };
    if confirmation.busy {
        return true;
    }
    match code {
        KeyCode::Esc => {
            state.worktree_setup_confirmation = None;
            state.status_message =
                Some("Worktree setup skipped; the created worktree was retained".into());
        }
        KeyCode::Left
        | KeyCode::Right
        | KeyCode::Up
        | KeyCode::Down
        | KeyCode::Tab
        | KeyCode::BackTab => {
            confirmation.run_selected = !confirmation.run_selected;
        }
        KeyCode::Enter if confirmation.run_selected => {
            confirmation.busy = true;
            confirmation.error = None;
            state.pending_input_action =
                Some(crate::tui::commands::InputAction::RunLaunchWorktreeSetup);
            state.status_message = Some("Running worktree setup…".into());
        }
        KeyCode::Enter => {
            state.worktree_setup_confirmation = None;
            state.status_message =
                Some("Worktree setup skipped; the created worktree was retained".into());
        }
        _ => {}
    }
    true
}

fn handle_support_bundle_confirmation(state: &mut crate::app::AppState, code: KeyCode) -> bool {
    let Some(confirmation) = state.support_bundle_confirmation.as_mut() else {
        return true;
    };
    if confirmation.busy {
        return true;
    }
    match code {
        KeyCode::Esc => {
            state.support_bundle_confirmation = None;
            state.status_message = Some("Support bundle cancelled; no archive was written".into());
        }
        KeyCode::Left
        | KeyCode::Right
        | KeyCode::Up
        | KeyCode::Down
        | KeyCode::Tab
        | KeyCode::BackTab => {
            confirmation.create_selected = !confirmation.create_selected;
        }
        KeyCode::Enter if confirmation.create_selected => {
            confirmation.busy = true;
            confirmation.error = None;
            state.pending_input_action =
                Some(crate::tui::commands::InputAction::CreateSupportBundle);
            state.status_message = Some("Creating support bundle…".into());
        }
        KeyCode::Enter => {
            state.support_bundle_confirmation = None;
            state.status_message = Some("Support bundle cancelled; no archive was written".into());
        }
        _ => {}
    }
    true
}

fn handle_setup_import_confirmation(state: &mut crate::app::AppState, code: KeyCode) -> bool {
    let Some(confirmation) = state.setup_import_confirmation.as_mut() else {
        return true;
    };
    if confirmation.busy {
        return true;
    }
    match code {
        KeyCode::Esc => {
            state.setup_import_confirmation = None;
            state.status_message =
                Some("Claude setup import cancelled; no files were written".into());
        }
        KeyCode::Left | KeyCode::Right | KeyCode::Tab | KeyCode::BackTab => {
            confirmation.apply_selected = !confirmation.apply_selected;
        }
        KeyCode::Up | KeyCode::PageUp => {
            confirmation.scroll = confirmation.scroll.saturating_sub(1);
        }
        KeyCode::Down | KeyCode::PageDown => {
            let maximum = confirmation.preview.files.len().saturating_sub(1);
            confirmation.scroll = confirmation.scroll.saturating_add(1).min(maximum);
        }
        KeyCode::Enter
            if confirmation.apply_selected && !confirmation.preview.collisions.is_empty() =>
        {
            confirmation.error = Some("resolve every target collision and preview again".into());
            confirmation.apply_selected = false;
        }
        KeyCode::Enter if confirmation.apply_selected => {
            confirmation.busy = true;
            confirmation.error = None;
            state.pending_input_action = Some(crate::tui::commands::InputAction::ApplySetupImport);
            state.status_message = Some("Applying exact Claude setup preview…".into());
        }
        KeyCode::Enter => {
            state.setup_import_confirmation = None;
            state.status_message =
                Some("Claude setup import cancelled; no files were written".into());
        }
        _ => {}
    }
    true
}

fn handle_plan_workflow_graph(state: &mut crate::app::AppState, code: KeyCode) -> bool {
    let (count, paused, participant, document) = {
        let work = state
            .work_state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let graph = state.plan_workflow_graph.as_ref().expect("graph open");
        let workflow = work.plan_workflow.as_ref();
        let count = workflow.map_or(0, |workflow| {
            if graph.participants {
                workflow.participants.len()
            } else {
                workflow.steps.len()
            }
        });
        let selected = graph.selected_idx.min(count.saturating_sub(1));
        let participant = workflow
            .and_then(|workflow| workflow.participants.get(selected))
            .map(|participant| participant.id.clone());
        let document = workflow.and_then(|workflow| {
            workflow.steps.get(selected).map(|stage| {
                let mut text = format!(
                    "# {:?} · {}\n\nRoute: {}/{}\nStatus: {:?}\n",
                    stage.role,
                    stage.participant,
                    stage.route.provider,
                    stage.route.model,
                    stage.status
                );
                if let Some(snapshot) = stage
                    .result_snapshot
                    .and_then(|index| workflow.snapshots.get(index))
                    .or_else(|| {
                        stage.source_plan.as_ref().and_then(|binding| {
                            workflow
                                .snapshots
                                .iter()
                                .find(|snapshot| snapshot.sha256 == binding.sha256)
                        })
                    })
                {
                    text.push_str(&format!("\n{}\n", snapshot.markdown));
                }
                if let Some(feedback) = &stage.feedback {
                    text.push_str(&format!("\n## Feedback\n\n{feedback}\n"));
                }
                if let Some(summary) = &stage.result_summary {
                    text.push_str(&format!("\n## Result\n\n{summary}\n"));
                }
                text
            })
        });
        (
            count,
            workflow.is_some_and(|workflow| {
                workflow.status == crate::plan_workflow::WorkflowStatus::Paused
            }),
            participant,
            document,
        )
    };
    match code {
        KeyCode::Esc | KeyCode::Char('q') => state.plan_workflow_graph = None,
        KeyCode::Tab | KeyCode::BackTab => {
            if let Some(graph) = state.plan_workflow_graph.as_mut() {
                graph.participants = !graph.participants;
                graph.selected_idx = 0;
            }
        }
        KeyCode::Up | KeyCode::Char('k') => {
            if let Some(graph) = state.plan_workflow_graph.as_mut() {
                graph.selected_idx = graph.selected_idx.saturating_sub(1);
            }
        }
        KeyCode::Down | KeyCode::Char('j') => {
            if let Some(graph) = state.plan_workflow_graph.as_mut() {
                graph.selected_idx = graph
                    .selected_idx
                    .saturating_add(1)
                    .min(count.saturating_sub(1));
            }
        }
        KeyCode::Home => {
            if let Some(graph) = state.plan_workflow_graph.as_mut() {
                graph.selected_idx = 0;
            }
        }
        KeyCode::End => {
            if let Some(graph) = state.plan_workflow_graph.as_mut() {
                graph.selected_idx = count.saturating_sub(1);
            }
        }
        KeyCode::PageUp | KeyCode::PageDown => {
            if let Some(graph) = state.plan_workflow_graph.as_mut() {
                graph.selected_idx = if code == KeyCode::PageUp {
                    graph.selected_idx.saturating_sub(4)
                } else {
                    graph
                        .selected_idx
                        .saturating_add(4)
                        .min(count.saturating_sub(1))
                };
            }
        }
        KeyCode::Enter
            if state
                .plan_workflow_graph
                .as_ref()
                .is_some_and(|graph| graph.participants) =>
        {
            if let Some(participant) = participant {
                state.plan_workflow_graph = None;
                state.input = format!("/plan send revise {participant} ");
                state.input_cursor = state.input.len();
                state.slash_palette_open = false;
                state.status_message = Some(
                    "Add instructions or change revise/review, then press Enter to send.".into(),
                );
            }
        }
        KeyCode::Enter => {
            if let Some(document) = document {
                state.plan_reader = None;
                state.pager_content = document;
                state.pager_scroll = 0;
                state.pager_selection.clear_selection();
                state.learning_review_pager_open = false;
                state.pager_open = true;
            }
        }
        KeyCode::Char('s' | 'S' | 'e' | 'E' | 'p' | 'P' | 'c' | 'C') => {
            let command = match code {
                KeyCode::Char('s' | 'S') => "send",
                KeyCode::Char('e' | 'E') => "execute choose",
                KeyCode::Char('p' | 'P') => {
                    if paused {
                        "resume"
                    } else {
                        "pause"
                    }
                }
                _ => "cancel",
            };
            if let Err(error) = crate::plan::manage_command(state, command) {
                state.status_message = Some(error);
            }
        }
        _ => {}
    }
    true
}

fn handle_task_graph_manager(
    state: &mut crate::app::AppState,
    code: KeyCode,
    modifiers: KeyModifiers,
) -> bool {
    let confirmation = state
        .task_graph_manager
        .as_ref()
        .and_then(|manager| manager.confirmation.clone());
    if let Some(confirmation) = confirmation {
        match code {
            KeyCode::Esc => {
                if let Some(manager) = state.task_graph_manager.as_mut() {
                    manager.confirmation = None;
                    manager.notice = Some("Graph action cancelled".into());
                }
            }
            KeyCode::Left
            | KeyCode::Right
            | KeyCode::Up
            | KeyCode::Down
            | KeyCode::Tab
            | KeyCode::BackTab => {
                if let Some(manager) = state.task_graph_manager.as_mut() {
                    if let Some(confirmation) = manager.confirmation.as_mut() {
                        confirmation.confirm_selected = !confirmation.confirm_selected;
                    }
                }
            }
            KeyCode::Enter => {
                if confirmation.confirm_selected {
                    if state.agent_graph_busy {
                        if let Some(manager) = state.task_graph_manager.as_mut() {
                            manager.error = Some(
                                "Agent graph update in progress; wait for it to finish".into(),
                            );
                        }
                        return true;
                    }
                    state.pending_input_action = Some(match confirmation.action {
                        crate::app::TaskGraphConfirmationAction::Start => {
                            crate::tui::commands::InputAction::StartAgentGraph
                        }
                        crate::app::TaskGraphConfirmationAction::Cancel => {
                            crate::tui::commands::InputAction::CancelAgentGraph
                        }
                        crate::app::TaskGraphConfirmationAction::Retry(task_id) => {
                            crate::tui::commands::InputAction::RetryAgentTask(task_id)
                        }
                        crate::app::TaskGraphConfirmationAction::Review(task_id) => {
                            crate::tui::commands::InputAction::ReviewAgentTask(task_id)
                        }
                    });
                } else if let Some(manager) = state.task_graph_manager.as_mut() {
                    manager.confirmation = None;
                    manager.notice = Some("Graph action cancelled".into());
                }
            }
            _ => {}
        }
        return true;
    }

    let visible = visible_task_graph_ids(state);
    match code {
        KeyCode::Enter => {
            if let Some(manager) = state.task_graph_manager.as_mut() {
                manager.detail_open = !manager.detail_open;
            }
        }
        KeyCode::Esc => {
            if state
                .task_graph_manager
                .as_ref()
                .is_some_and(|manager| manager.detail_open)
            {
                state
                    .task_graph_manager
                    .as_mut()
                    .expect("manager")
                    .detail_open = false;
            } else {
                state.task_graph_manager = None;
            }
        }
        KeyCode::Up => {
            if let Some(manager) = state.task_graph_manager.as_mut() {
                manager.selected_idx = manager.selected_idx.saturating_sub(1);
            }
        }
        KeyCode::Down => {
            if let Some(manager) = state.task_graph_manager.as_mut() {
                manager.selected_idx =
                    (manager.selected_idx + 1).min(visible.len().saturating_sub(1));
            }
        }
        KeyCode::Home => {
            if let Some(manager) = state.task_graph_manager.as_mut() {
                manager.selected_idx = 0;
            }
        }
        KeyCode::End => {
            if let Some(manager) = state.task_graph_manager.as_mut() {
                manager.selected_idx = visible.len().saturating_sub(1);
            }
        }
        KeyCode::PageUp => {
            if let Some(manager) = state.task_graph_manager.as_mut() {
                manager.selected_idx = manager.selected_idx.saturating_sub(8);
            }
        }
        KeyCode::PageDown => {
            if let Some(manager) = state.task_graph_manager.as_mut() {
                manager.selected_idx =
                    (manager.selected_idx + 8).min(visible.len().saturating_sub(1));
            }
        }
        KeyCode::Char('S' | 's') if modifiers.contains(KeyModifiers::SHIFT) => {
            if state.agent_graph_busy {
                return true;
            }
            if let Some(manager) = state.task_graph_manager.as_mut() {
                manager.confirmation = Some(crate::app::TaskGraphConfirmation {
                    action: crate::app::TaskGraphConfirmationAction::Start,
                    confirm_selected: false,
                });
                manager.error = None;
            }
        }
        KeyCode::Char('P' | 'p') if modifiers.contains(KeyModifiers::SHIFT) => {
            if !state.agent_graph_busy {
                state.pending_input_action =
                    Some(crate::tui::commands::InputAction::PauseAgentGraph);
            }
        }
        KeyCode::Char('C' | 'c') if modifiers.contains(KeyModifiers::SHIFT) => {
            if state.agent_graph_busy {
                return true;
            }
            if let Some(manager) = state.task_graph_manager.as_mut() {
                manager.confirmation = Some(crate::app::TaskGraphConfirmation {
                    action: crate::app::TaskGraphConfirmationAction::Cancel,
                    confirm_selected: false,
                });
                manager.error = None;
            }
        }
        KeyCode::Char('R' | 'r') if modifiers.contains(KeyModifiers::SHIFT) => {
            if state.agent_graph_busy {
                return true;
            }
            if let Some(task_id) = visible.get(
                state
                    .task_graph_manager
                    .as_ref()
                    .map_or(0, |manager| manager.selected_idx),
            ) {
                if let Some(manager) = state.task_graph_manager.as_mut() {
                    manager.confirmation = Some(crate::app::TaskGraphConfirmation {
                        action: crate::app::TaskGraphConfirmationAction::Retry(*task_id),
                        confirm_selected: false,
                    });
                    manager.error = None;
                }
            }
        }
        KeyCode::Char('H' | 'h') if modifiers.contains(KeyModifiers::SHIFT) => {
            if state.agent_graph_busy {
                return true;
            }
            if let Some(task_id) = visible.get(
                state
                    .task_graph_manager
                    .as_ref()
                    .map_or(0, |manager| manager.selected_idx),
            ) {
                if let Some(manager) = state.task_graph_manager.as_mut() {
                    manager.confirmation = Some(crate::app::TaskGraphConfirmation {
                        action: crate::app::TaskGraphConfirmationAction::Review(*task_id),
                        confirm_selected: false,
                    });
                    manager.error = None;
                }
            }
        }
        KeyCode::Backspace => {
            if let Some(manager) = state.task_graph_manager.as_mut() {
                manager.filter.pop();
                manager.selected_idx = 0;
            }
        }
        KeyCode::Char(character)
            if !modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
        {
            if let Some(manager) = state.task_graph_manager.as_mut() {
                manager.filter.push(character);
                manager.selected_idx = 0;
            }
        }
        _ => {}
    }
    true
}

fn visible_task_graph_ids(state: &crate::app::AppState) -> Vec<crate::work::TaskId> {
    let filter = state
        .task_graph_manager
        .as_ref()
        .map(|manager| manager.filter.trim().to_ascii_lowercase())
        .unwrap_or_default();
    state
        .work_state
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .plan
        .as_ref()
        .map(|plan| {
            plan.tasks
                .iter()
                .filter(|task| {
                    filter.is_empty()
                        || task.title.to_ascii_lowercase().contains(&filter)
                        || task.id.to_string().contains(&filter)
                })
                .map(|task| task.id)
                .collect()
        })
        .unwrap_or_default()
}

fn handle_session_portability(state: &mut crate::app::AppState, code: KeyCode) -> bool {
    let Some(portability) = state.session_portability.as_mut() else {
        return true;
    };
    if portability.busy {
        return true;
    }
    if portability.awaiting_overwrite {
        match code {
            KeyCode::Left | KeyCode::Right | KeyCode::Tab | KeyCode::BackTab => {
                portability.overwrite_selected = !portability.overwrite_selected;
            }
            KeyCode::Esc => {
                state.session_portability = None;
                state.status_message = Some("Session export cancelled".into());
            }
            KeyCode::Enter if !portability.overwrite_selected => {
                state.session_portability = None;
                state.status_message = Some("Session export cancelled".into());
            }
            KeyCode::Enter => {
                let format = match portability.operation {
                    crate::app::SessionPortabilityOperation::Export { format, .. } => format,
                    crate::app::SessionPortabilityOperation::Import
                    | crate::app::SessionPortabilityOperation::ForeignImport { .. } => return true,
                };
                portability.busy = true;
                portability.awaiting_overwrite = false;
                portability.error = None;
                portability.operation = crate::app::SessionPortabilityOperation::Export {
                    format,
                    overwrite: true,
                };
                state.session_portability_request = Some(crate::app::SessionPortabilityRequest {
                    operation: portability.operation,
                    path: portability.path.clone(),
                    generation: portability.generation,
                });
            }
            _ => {}
        }
        return true;
    }
    if portability.error.is_some() {
        if matches!(code, KeyCode::Esc | KeyCode::Enter) {
            state.session_portability = None;
        }
        return true;
    }
    if let Some(preview) = portability.import_preview.as_mut() {
        match code {
            KeyCode::Left | KeyCode::Right | KeyCode::Tab | KeyCode::BackTab
                if preview.sessions > 0 =>
            {
                portability.import_selected = !portability.import_selected;
            }
            KeyCode::Char('l') | KeyCode::Char('L') => {
                portability.import_learning_eligible = !portability.import_learning_eligible;
                preview.learning_eligible = portability.import_learning_eligible;
            }
            KeyCode::Esc => {
                state.session_portability = None;
                state.status_message = Some("Foreign session import cancelled".into());
            }
            KeyCode::Enter if !portability.import_selected || preview.sessions == 0 => {
                state.session_portability = None;
                state.status_message = Some("Foreign session import cancelled".into());
            }
            KeyCode::Enter => {
                let source = match portability.operation {
                    crate::app::SessionPortabilityOperation::ForeignImport { source, .. } => source,
                    _ => return true,
                };
                let operation = crate::app::SessionPortabilityOperation::ForeignImport {
                    source,
                    commit: true,
                    learning_eligible: portability.import_learning_eligible,
                };
                portability.busy = true;
                portability.operation = operation;
                portability.import_preview = None;
                portability.error = None;
                state.session_portability_request = Some(crate::app::SessionPortabilityRequest {
                    operation,
                    path: portability.path.clone(),
                    generation: portability.generation,
                });
            }
            _ => {}
        }
        return true;
    }
    if code == KeyCode::Esc {
        state.session_portability = None;
    }
    true
}

fn handle_session_retention(
    state: &mut crate::app::AppState,
    code: KeyCode,
    modifiers: KeyModifiers,
) -> bool {
    let Some(retention) = state.session_retention.as_mut() else {
        return true;
    };
    if retention.busy.is_some() {
        return true;
    }
    match retention.mode {
        crate::app::SessionRetentionMode::Overview => match code {
            KeyCode::Esc => state.session_retention = None,
            KeyCode::Char('E') | KeyCode::Char('e') if modifiers.contains(KeyModifiers::SHIFT) => {
                if retention.writes_enabled {
                    retention.mode = crate::app::SessionRetentionMode::Edit;
                    retention.field = crate::app::SessionRetentionField::Days;
                    retention.days_input = retention
                        .settings
                        .days
                        .map_or_else(String::new, |value| value.to_string());
                    retention.count_input = retention
                        .settings
                        .count
                        .map_or_else(String::new, |value| value.to_string());
                    retention.cursor = retention.days_input.len();
                    retention.error = None;
                    retention.notice = None;
                } else {
                    retention.error = Some(
                        "Persistent retention settings are unavailable in bare mode; rerun without --profile bare"
                            .into(),
                    );
                }
            }
            KeyCode::Enter => {
                if !retention.sessions_enabled {
                    retention.error = Some(
                        "This run has no persistent session store; rerun without --no-session"
                            .into(),
                    );
                } else {
                    match crate::session_retention::build_preview(
                        &state.session_list,
                        state.current_session.as_ref().map(|session| session.id),
                        retention.settings,
                        chrono::Utc::now(),
                    ) {
                        Ok(preview) => {
                            retention.preview = Some(preview);
                            retention.preview_selected_idx = 0;
                            retention.delete_selected = false;
                            retention.mode = crate::app::SessionRetentionMode::Preview;
                            retention.error = None;
                            retention.notice = None;
                        }
                        Err(error) => retention.error = Some(error),
                    }
                }
            }
            _ => {}
        },
        crate::app::SessionRetentionMode::Edit => match code {
            KeyCode::Esc => {
                retention.mode = crate::app::SessionRetentionMode::Overview;
                retention.error = None;
                retention.days_input = retention
                    .settings
                    .days
                    .map_or_else(String::new, |value| value.to_string());
                retention.count_input = retention
                    .settings
                    .count
                    .map_or_else(String::new, |value| value.to_string());
            }
            KeyCode::Tab | KeyCode::BackTab | KeyCode::Up | KeyCode::Down => {
                retention.field = match retention.field {
                    crate::app::SessionRetentionField::Days => {
                        crate::app::SessionRetentionField::Count
                    }
                    crate::app::SessionRetentionField::Count => {
                        crate::app::SessionRetentionField::Days
                    }
                };
                retention.cursor = retention_input(retention).len();
                retention.error = None;
            }
            KeyCode::Left => {
                retention.cursor = retention.cursor.saturating_sub(1);
            }
            KeyCode::Right => {
                retention.cursor = retention
                    .cursor
                    .saturating_add(1)
                    .min(retention_input(retention).len());
            }
            KeyCode::Home => retention.cursor = 0,
            KeyCode::End => retention.cursor = retention_input(retention).len(),
            KeyCode::Backspace => {
                if retention.cursor > 0 {
                    retention.cursor -= 1;
                    let cursor = retention.cursor;
                    retention_input_mut(retention).remove(cursor);
                }
                retention.error = None;
            }
            KeyCode::Delete => {
                let cursor = retention.cursor;
                if cursor < retention_input(retention).len() {
                    retention_input_mut(retention).remove(cursor);
                }
                retention.error = None;
            }
            KeyCode::Enter => match retention_settings_from_editor(retention) {
                Ok(settings) => {
                    retention.generation = retention.generation.wrapping_add(1);
                    let generation = retention.generation;
                    retention.busy = Some(crate::app::SessionRetentionBusy::Saving);
                    retention.error = None;
                    state.session_retention_generation = generation;
                    state.session_retention_request = Some(crate::app::SessionRetentionRequest {
                        generation,
                        operation: crate::app::SessionRetentionOperation::Save(settings),
                    });
                }
                Err(error) => retention.error = Some(error),
            },
            KeyCode::Char(character) if character.is_ascii_digit() => {
                insert_retention_char(retention, character);
                retention.error = None;
            }
            KeyCode::Char(_) => retention.error = Some("Use decimal digits only".into()),
            _ => {}
        },
        crate::app::SessionRetentionMode::Preview => match code {
            KeyCode::Esc => {
                retention.mode = crate::app::SessionRetentionMode::Overview;
                retention.preview = None;
                retention.delete_selected = false;
                retention.notice = Some("Retention deletion cancelled".into());
                retention.error = None;
            }
            KeyCode::Left | KeyCode::Right | KeyCode::Tab | KeyCode::BackTab => {
                if retention
                    .preview
                    .as_ref()
                    .is_some_and(|preview| !preview.candidates.is_empty())
                {
                    retention.delete_selected = !retention.delete_selected;
                }
                retention.error = None;
            }
            KeyCode::Up => {
                retention.preview_selected_idx = retention.preview_selected_idx.saturating_sub(1)
            }
            KeyCode::Down => {
                if let Some(preview) = &retention.preview {
                    retention.preview_selected_idx = retention
                        .preview_selected_idx
                        .saturating_add(1)
                        .min(preview.candidates.len().saturating_sub(1));
                }
            }
            KeyCode::PageUp => {
                retention.preview_selected_idx = retention.preview_selected_idx.saturating_sub(8)
            }
            KeyCode::PageDown => {
                if let Some(preview) = &retention.preview {
                    retention.preview_selected_idx = retention
                        .preview_selected_idx
                        .saturating_add(8)
                        .min(preview.candidates.len().saturating_sub(1));
                }
            }
            KeyCode::Enter => {
                let Some(preview) = retention.preview.clone() else {
                    return true;
                };
                if !retention.delete_selected || preview.candidates.is_empty() {
                    retention.mode = crate::app::SessionRetentionMode::Overview;
                    retention.preview = None;
                    retention.delete_selected = false;
                    retention.notice = Some("Retention deletion cancelled".into());
                    retention.error = None;
                } else {
                    retention.generation = retention.generation.wrapping_add(1);
                    let generation = retention.generation;
                    retention.busy = Some(crate::app::SessionRetentionBusy::Deleting);
                    retention.error = None;
                    state.session_retention_generation = generation;
                    state.session_retention_request = Some(crate::app::SessionRetentionRequest {
                        generation,
                        operation: crate::app::SessionRetentionOperation::Delete {
                            preview,
                            current_id: state.current_session.as_ref().map(|session| session.id),
                        },
                    });
                }
            }
            _ => {}
        },
    }
    true
}

fn retention_input(retention: &crate::app::SessionRetentionState) -> &String {
    match retention.field {
        crate::app::SessionRetentionField::Days => &retention.days_input,
        crate::app::SessionRetentionField::Count => &retention.count_input,
    }
}

fn retention_input_mut(retention: &mut crate::app::SessionRetentionState) -> &mut String {
    match retention.field {
        crate::app::SessionRetentionField::Days => &mut retention.days_input,
        crate::app::SessionRetentionField::Count => &mut retention.count_input,
    }
}

fn insert_retention_char(retention: &mut crate::app::SessionRetentionState, character: char) {
    let cursor = retention.cursor.min(retention_input(retention).len());
    retention_input_mut(retention).insert(cursor, character);
    retention.cursor = cursor + character.len_utf8();
}

fn retention_settings_from_editor(
    retention: &crate::app::SessionRetentionState,
) -> Result<crate::session_retention::RetentionSettings, String> {
    fn parse_optional(value: &str, label: &str) -> Result<Option<u64>, String> {
        if value.is_empty() {
            Ok(None)
        } else {
            value
                .parse::<u64>()
                .map(Some)
                .map_err(|_| format!("{label} must be a positive decimal integer or blank"))
        }
    }
    let count = parse_optional(&retention.count_input, "Retention count")?
        .map(usize::try_from)
        .transpose()
        .map_err(|_| "Retention count is too large".to_string())?;
    crate::session_retention::RetentionSettings {
        days: parse_optional(&retention.days_input, "Retention days")?,
        count,
    }
    .validate()
}

fn composer_is_command(state: &crate::app::AppState) -> bool {
    state.input.starts_with('/')
        && (crate::tui::commands::parse_command_line_with_model_alias(
            &state.input,
            state.model_list.iter().map(|model| model.id.as_str()),
        )
        .is_some()
            || state
                .input
                .trim()
                .trim_start_matches('/')
                .split_whitespace()
                .next()
                .is_some_and(|name| state.prompt_commands.find(name).is_some()))
}

fn follow_up_refused(state: &mut crate::app::AppState) -> bool {
    let queue_list_only = state.queue_view_open && !crate::any_overlay_open_except_queue(state);
    if !queue_list_only && !crate::queue_composer_available(state) {
        return true;
    }
    if queue_list_only
        && (state.interaction.is_some()
            || state.plan_proposal.is_some()
            || state.approval_queue.is_active())
    {
        return true;
    }
    if state.hook_blocked {
        state.status_message = Some("Resolve the blocked hook in /hooks before sending".into());
        return true;
    }
    if state.hook_running || state.review_in_flight || state.attachment_resolution_busy {
        state.status_message = Some("Press Esc to stop the current preparation first".into());
        return true;
    }
    false
}

fn composer_enter_inserts_newline(code: KeyCode, mods: KeyModifiers) -> bool {
    if code == KeyCode::Enter {
        let shifted = mods.contains(KeyModifiers::SHIFT)
            && !mods.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        return shifted || (mods.is_empty() && crate::tui::modifiers::physical_shift_held());
    }
    mods == KeyModifiers::CONTROL && matches!(code, KeyCode::Char('j') | KeyCode::Char('J'))
}

fn request_interrupt_submission(state: &mut crate::app::AppState) {
    if state.input.trim().is_empty() || follow_up_refused(state) {
        return;
    }
    let text = state.take_composer_text();
    state.pending_input_action = Some(crate::tui::commands::InputAction::Steer {
        text,
        queued_id: state.input_queue.editing_id,
    });
}

/// While a turn is running, Enter queues a typed follow-up. A later Enter on
/// an empty composer sends the oldest queued follow-up now.
fn queue_or_send_follow_up(state: &mut crate::app::AppState) {
    if !state.input.trim().is_empty() {
        if follow_up_refused(state) {
            return;
        }
        if !state.pasted_images.is_empty() {
            state.status_message = Some("Remove pasted images before queueing this draft".into());
            return;
        }
        match state.busy_submit_mode {
            crate::app::BusySubmitMode::Interrupt => request_interrupt_submission(state),
            crate::app::BusySubmitMode::Steer => request_interrupt_submission(state),
            crate::app::BusySubmitMode::Queue => {
                if crate::queue_composer_draft(state) {
                    state.pending_input_action =
                        Some(crate::tui::commands::InputAction::PersistSessionQueue);
                }
            }
        }
        return;
    }
    if state.input.is_empty() {
        if let Some(id) = state.input_queue.front().map(|item| item.id) {
            steer_queued_id(state, id);
        }
    }
}

fn steer_queued_id(state: &mut crate::app::AppState, id: uuid::Uuid) {
    if follow_up_refused(state) {
        return;
    }
    let Some(text) = state
        .input_queue
        .items()
        .find(|item| item.id == id)
        .map(|item| item.text.clone())
    else {
        return;
    };
    if text.trim().is_empty() {
        return;
    }
    state.pending_input_action = Some(crate::tui::commands::InputAction::Steer {
        text,
        queued_id: Some(id),
    });
}

fn load_queued_edit(state: &mut crate::app::AppState, id: uuid::Uuid) -> bool {
    if !state.queue_view_open && !state.input.trim().is_empty() {
        state.status_message = Some("Clear the composer before editing a queued input".into());
        return false;
    }
    if !state.input_queue.select_id(id) {
        return false;
    }
    let Some(text) = state.input_queue.begin_edit_selected() else {
        return false;
    };
    state.input = text;
    state.input_cursor = state.input.len();
    state.composer_ui.clear_for_new_draft();
    state.composer_attachments.clear();
    state.pasted_images.clear();
    state.queue_view_open = false;
    state.status_message = Some(format!(
        "Editing queued message · Enter sends now · {} saves to queue",
        state
            .keymap
            .display_binding(crate::keymap::KeyAction::QueueInput)
    ));
    true
}

fn cancel_queued_id(state: &mut crate::app::AppState, id: uuid::Uuid) {
    if !state.input_queue.select_id(id) {
        return;
    }
    if state.input_queue.delete_selected().is_some() {
        state.pending_input_action = Some(crate::tui::commands::InputAction::PersistSessionQueue);
    }
    if state.input_queue.is_empty() {
        state.queue_view_open = false;
    }
}

fn activate_queue_hit(state: &mut crate::app::AppState, hit: crate::tui::composer::QueueActionHit) {
    use crate::tui::composer::QueueRowAction;
    match hit.action {
        QueueRowAction::SendNow => {
            steer_queued_id(state, hit.id);
            if matches!(
                state.pending_input_action,
                Some(crate::tui::commands::InputAction::Steer { .. })
            ) {
                state.queue_view_open = false;
            }
        }
        QueueRowAction::Edit => {
            load_queued_edit(state, hit.id);
        }
        QueueRowAction::Cancel => cancel_queued_id(state, hit.id),
    }
}

fn handle_queue_chip_click(state: &mut crate::app::AppState, event: MouseSelectionEvent) -> bool {
    let hit_at = |state: &crate::app::AppState| {
        crate::tui::render::queue_action_at(state, event.column, event.row)
    };
    match event.phase {
        MouseSelectionPhase::Start => {
            if let Some(hit) = hit_at(state) {
                state.composer_ui.queue_click = Some(hit);
                state.composer_ui.mouse_capture_active = false;
                state.transcript_scroll.clear_selection();
                state.pager_selection.clear_selection();
                return true;
            }
            state.composer_ui.queue_click = None;
            false
        }
        MouseSelectionPhase::Drag => state.composer_ui.queue_click.is_some(),
        MouseSelectionPhase::End => {
            let Some(armed) = state.composer_ui.queue_click.take() else {
                return false;
            };
            if hit_at(state).is_some_and(|hit| hit.id == armed.id && hit.action == armed.action) {
                activate_queue_hit(state, armed);
            }
            true
        }
    }
}

fn is_mode_cycle_key(code: KeyCode, mods: KeyModifiers) -> bool {
    code == KeyCode::BackTab || (code == KeyCode::Tab && mods.contains(KeyModifiers::SHIFT))
}

fn cycle_session_mode(state: &mut crate::app::AppState) {
    use crate::app::{AgentMode, ApprovalMode};
    if matches!(state.mode, AgentMode::Plan) {
        state.mode = AgentMode::Agent;
        state.approval = ApprovalMode::AutoReview;
        state.status_message = Some("Auto-review".into());
        return;
    }
    match state.approval {
        ApprovalMode::AutoReview => {
            state.mode = AgentMode::Agent;
            state.approval = ApprovalMode::RunEverything;
            state.status_message = Some("Yolo".into());
        }
        ApprovalMode::RunEverything => {
            state.mode = AgentMode::Agent;
            state.approval = ApprovalMode::Allowlist;
            state.status_message = Some("Normal".into());
        }
        ApprovalMode::Allowlist => {
            state.mode = AgentMode::Plan;
            state.status_message = Some("Plan mode".into());
        }
    }
}

fn dispatch_key_action(state: &mut crate::app::AppState, action: crate::keymap::KeyAction) {
    use crate::keymap::KeyAction;
    match action {
        KeyAction::ComposerUndo => state.undo_composer(),
        KeyAction::ComposerRedo => state.redo_composer(),
        KeyAction::ModelPicker => open_model_picker(state),
        KeyAction::ToggleTaskMap => {
            state.task_map_collapsed = !state.task_map_collapsed;
        }
        KeyAction::OpenEditor => {
            state.pending_input_action = Some(crate::tui::commands::InputAction::OpenEditor)
        }
        KeyAction::CycleModel => {
            if !state.model_list.is_empty() {
                let current_idx = state
                    .model_list
                    .iter()
                    .position(|model| Some(model) == state.current_model.as_ref())
                    .unwrap_or(0);
                let next = (current_idx + 1) % state.model_list.len();
                state.pending_input_action = Some(crate::tui::commands::InputAction::SelectModel(
                    state.model_list[next].clone(),
                ));
            }
        }
        KeyAction::CycleRecentModel => {
            let models = crate::model_preferences::available_recent_models(
                &state.model_list,
                &state.model_preferences,
            );
            queue_scoped_model_cycle(state, &models, "No recent models are available");
        }
        KeyAction::CycleFavoriteModel => {
            let models = crate::model_preferences::available_favorite_models(
                &state.model_list,
                &state.model_preferences,
            );
            queue_scoped_model_cycle(state, &models, "No favorite models are available");
        }
        KeyAction::CycleReasoning => {
            state.pending_input_action = Some(crate::tui::commands::InputAction::CycleReasoning)
        }
        KeyAction::QueueInput => {
            if crate::queue_composer_draft(state) {
                state.pending_input_action =
                    Some(crate::tui::commands::InputAction::PersistSessionQueue);
            }
        }
        KeyAction::SaveOrSteer => {
            let editing = state.input_queue.editing_id.is_some();
            let turn = state.turn_lifecycle.is_active();
            let draft = !state.input.trim().is_empty();
            if editing || (turn && draft) {
                request_interrupt_submission(state);
            } else if turn {
                if let Some(id) = state.input_queue.selected().map(|item| item.id) {
                    steer_queued_id(state, id);
                }
            } else {
                let busy = state.turn_lifecycle.is_active() || state.review_in_flight;
                queue_command(
                    state,
                    crate::tui::commands::CommandAction {
                        id: crate::tui::commands::CommandId::Save,
                        args: String::new(),
                    },
                    busy,
                );
            }
        }
        KeyAction::ToggleExpand => {
            if state.plan_proposal.is_some() && !state.turn_lifecycle.is_active() {
                if let Err(error) = crate::plan::open_reader(state) {
                    state.status_message = Some(error);
                }
            } else if let Some(key) = crate::tui::render::latest_expandable_block_key(state) {
                toggle_expanded_block(state, key, "latest block");
            } else {
                state.status_message = Some("Nothing to expand".into());
            }
        }
        KeyAction::HistorySearch => open_history_search(state, String::new()),
        KeyAction::TranscriptSearch => open_transcript_search(state),
        KeyAction::StashDraft => {
            if state.input.trim().is_empty() {
                state.status_message = Some("Nothing to stash".into());
            } else if !state.pasted_images.is_empty() {
                state.status_message =
                    Some("Remove pasted images before stashing this draft".into());
            } else {
                state.pending_input_action =
                    Some(crate::tui::commands::InputAction::SavePromptDraft);
                state.status_message = Some("Saving prompt draft…".into());
            }
        }
        KeyAction::FocusAgentActivity => focus_latest_agent_activity(state),
        KeyAction::RemoveLastAttachment => {
            if let Some(range) = state
                .composer_ui
                .atomic_elements
                .iter()
                .rev()
                .find(|element| {
                    matches!(element.kind, crate::tui::composer::AtomicKind::Image { .. })
                })
                .map(|element| element.range.clone())
            {
                remove_images_in_range(state, &range);
                if range.end <= state.input.len() {
                    state.input.replace_range(range.clone(), "");
                    state.input_cursor = range.start.min(state.input.len());
                    state.composer_ui.apply_edit(range, 0);
                    renumber_image_chips(state);
                }
                state.status_message = Some("Removed last image attachment".into());
            } else if state.pasted_images.pop().is_some() {
                state.status_message = Some("Removed last image attachment".into());
            } else if let Some(element) = state.composer_ui.atomic_elements.last().cloned() {
                if element.range.end <= state.input.len() {
                    state.input.replace_range(element.range.clone(), "");
                    state.input_cursor = element.range.start.min(state.input.len());
                    state.composer_ui.apply_edit(element.range, 0);
                    state
                        .composer_attachments
                        .retain(|attachment| attachment.is_referenced_by(&state.input));
                    state.status_message = Some("Removed last composer attachment".into());
                }
            } else {
                state.status_message = Some("No attachment to remove".into());
            }
        }
        KeyAction::EditLastQueued => {
            if !state.input.is_empty() {
                state.status_message =
                    Some("Clear the composer before editing a queued input".into());
            } else if let Some(text) = state.input_queue.begin_edit_last() {
                state.input = text;
                state.input_cursor = state.input.len();
                state.composer_ui.clear_for_new_draft();
                state.composer_attachments.clear();
                state.pasted_images.clear();
                state.status_message = Some("Editing last queued input".into());
            } else {
                state.status_message = Some("No queued input to edit".into());
            }
        }
        KeyAction::TranscriptTop => {
            state.transcript_scroll.oldest();
        }
        KeyAction::TranscriptBottom => {
            state.transcript_scroll.latest();
        }
        KeyAction::CopyTranscript => {
            let busy = state.turn_lifecycle.is_active() || state.review_in_flight;
            queue_command(
                state,
                crate::tui::commands::CommandAction {
                    id: crate::tui::commands::CommandId::Copy,
                    args: "all".into(),
                },
                busy,
            );
        }
        KeyAction::QuoteSelection => quote_selection(state),
        KeyAction::SplitHorizontal => {
            state.pane_request = Some(crate::panes::PaneRequest::Split {
                axis: crate::panes::SplitAxis::Horizontal,
                session: None,
            });
        }
        KeyAction::SplitVertical => {
            state.pane_request = Some(crate::panes::PaneRequest::Split {
                axis: crate::panes::SplitAxis::Vertical,
                session: None,
            });
        }
        KeyAction::NextPane => {
            state.pane_request = Some(crate::panes::PaneRequest::FocusNext);
        }
        KeyAction::PreviousPane => {
            state.pane_request = Some(crate::panes::PaneRequest::FocusPrevious);
        }
        KeyAction::ClosePane => {
            state.pane_request = Some(crate::panes::PaneRequest::Close);
        }
        KeyAction::ComposerDraftStart => {
            state.input_cursor = 0;
            state.composer_ui.preferred_column = None;
        }
        KeyAction::ComposerDraftEnd => {
            state.input_cursor = state.input.len();
            state.composer_ui.preferred_column = None;
        }
        KeyAction::ComposerKillWord => delete_previous_word(state),
        KeyAction::ComposerKillToStart => delete_to_hard_line_start(state),
        KeyAction::ComposerKillToEnd => delete_to_hard_line_end(state),
    }
}

fn handle_prompt_stash(state: &mut crate::app::AppState, code: KeyCode) -> bool {
    let Some(picker) = state.prompt_stash.as_mut() else {
        return false;
    };
    if picker.busy {
        return true;
    }
    match code {
        KeyCode::Esc => state.prompt_stash = None,
        KeyCode::Up => {
            picker.selected_idx = picker.selected_idx.saturating_sub(1);
            picker.delete_confirmation = None;
        }
        KeyCode::Down => {
            picker.selected_idx =
                (picker.selected_idx + 1).min(picker.entries.len().saturating_sub(1));
            picker.delete_confirmation = None;
        }
        KeyCode::Home => {
            picker.selected_idx = 0;
            picker.delete_confirmation = None;
        }
        KeyCode::End => {
            picker.selected_idx = picker.entries.len().saturating_sub(1);
            picker.delete_confirmation = None;
        }
        KeyCode::Enter => {
            if !picker.writes_enabled {
                picker.error = Some("Prompt stash persistence is unavailable in bare mode".into());
            } else if !state.pasted_images.is_empty() {
                picker.error = Some("Remove pasted images before restoring a draft".into());
            } else if let Some(id) = picker.selected().map(|entry| entry.id) {
                picker.busy = true;
                picker.error = None;
                picker.notice = Some(if state.input.trim().is_empty() {
                    "Restoring draft…".into()
                } else {
                    "Swapping composer and stashed draft…".into()
                });
                state.pending_input_action =
                    Some(crate::tui::commands::InputAction::RestorePromptDraft(id));
            }
        }
        KeyCode::Char('d') => {
            if !picker.writes_enabled {
                picker.error = Some("Prompt stash persistence is unavailable in bare mode".into());
            } else if let Some(id) = picker.selected().map(|entry| entry.id) {
                if picker.delete_confirmation == Some(id) {
                    picker.busy = true;
                    picker.error = None;
                    picker.notice = Some("Deleting draft…".into());
                    state.pending_input_action =
                        Some(crate::tui::commands::InputAction::DeletePromptDraft(id));
                } else {
                    picker.delete_confirmation = Some(id);
                    picker.notice = Some("Press d again to delete this draft".into());
                    picker.error = None;
                }
            }
        }
        _ => {
            picker.delete_confirmation = None;
        }
    }
    true
}

fn focus_latest_agent_activity(state: &mut crate::app::AppState) {
    let live = state
        .live_agent_activity
        .iter()
        .filter(|agent| {
            matches!(
                agent.origin,
                crate::agent::subagent::AgentRunOrigin::Conversation
                    | crate::agent::subagent::AgentRunOrigin::AutomaticReview
            )
        })
        .max_by_key(|agent| agent.updated_at);
    let persisted = state
        .transcript_agent_summaries
        .iter()
        .max_by_key(|summary| summary.updated_at);
    let (turn_id, selected_agent) = match (live, persisted) {
        (Some(agent), Some(summary)) if summary.updated_at > agent.updated_at => {
            (summary.turn_id, Some(summary.agent_id))
        }
        (Some(agent), _) => (agent.parent_turn, Some(agent.id)),
        (None, Some(summary)) => (summary.turn_id, Some(summary.agent_id)),
        (None, None) => {
            state.status_message = Some("No conversation-agent activity".into());
            return;
        }
    };
    state.agent_activity_focus = Some(crate::app::AgentActivityFocusState {
        turn_id,
        selected_agent,
        detail_open: true,
        ..crate::app::AgentActivityFocusState::default()
    });
    state.transcript_scroll.latest();
    state.status_message = Some("Agent activity focused · Esc to return".into());
}

#[derive(Clone)]
struct FocusAgentRow {
    id: crate::agent::subagent::AgentId,
    status: crate::agent::subagent::AgentStatus,
    live: bool,
    order_at: chrono::DateTime<chrono::Utc>,
}

fn focused_agent_rows(state: &crate::app::AppState, turn_id: uuid::Uuid) -> Vec<FocusAgentRow> {
    let mut rows = state
        .live_agent_activity
        .iter()
        .filter(|agent| {
            matches!(
                agent.origin,
                crate::agent::subagent::AgentRunOrigin::Conversation
                    | crate::agent::subagent::AgentRunOrigin::AutomaticReview
            ) && agent.parent_turn == turn_id
        })
        .map(|agent| FocusAgentRow {
            id: agent.id,
            status: agent.status.clone(),
            live: true,
            order_at: agent.created_at,
        })
        .collect::<Vec<_>>();
    let live_ids = rows
        .iter()
        .map(|row| row.id)
        .collect::<std::collections::HashSet<_>>();
    rows.extend(
        state
            .transcript_agent_summaries
            .iter()
            .filter(|summary| summary.turn_id == turn_id && !live_ids.contains(&summary.agent_id))
            .map(|summary| FocusAgentRow {
                id: summary.agent_id,
                status: summary.status.clone(),
                live: false,
                order_at: summary.created_at.unwrap_or(summary.updated_at),
            }),
    );
    rows.sort_by_key(|row| (row.order_at, row.id.0));
    rows
}

fn queue_inline_agent_action(state: &mut crate::app::AppState, request: String) {
    state.agents_request = Some(request);
    state.agent_activity_action_pending = true;
    state.status_message = Some("Applying agent action…".into());
}

fn handle_agent_activity_focus(
    state: &mut crate::app::AppState,
    code: KeyCode,
    modifiers: KeyModifiers,
) -> bool {
    let Some(snapshot) = state.agent_activity_focus.as_ref().cloned() else {
        return false;
    };
    let rows = focused_agent_rows(state, snapshot.turn_id);
    let selected = snapshot
        .selected_agent
        .and_then(|id| rows.iter().position(|row| row.id == id))
        .unwrap_or_else(|| rows.len().saturating_sub(1));
    let selected_row = rows.get(selected).cloned();

    if snapshot.message_draft.is_some() {
        match (modifiers, code) {
            (_, KeyCode::Esc) => {
                if let Some(focus) = state.agent_activity_focus.as_mut() {
                    focus.message_draft = None;
                    focus.message_cursor = 0;
                }
            }
            (_, KeyCode::Enter) => {
                let submission = state.agent_activity_focus.as_ref().and_then(|focus| {
                    focus
                        .message_draft
                        .as_deref()
                        .map(str::trim)
                        .filter(|message| !message.is_empty())
                        .zip(focus.selected_agent)
                        .map(|(message, id)| (message.to_string(), id))
                });
                if let Some((message, id)) = submission {
                    queue_inline_agent_action(state, format!("message {id} {message}"));
                }
                if let Some(focus) = state.agent_activity_focus.as_mut() {
                    focus.message_draft = None;
                    focus.message_cursor = 0;
                }
            }
            (_, KeyCode::Backspace) => {
                if let Some(focus) = state.agent_activity_focus.as_mut() {
                    if let Some(draft) = focus.message_draft.as_mut() {
                        let previous = previous_char_boundary(draft, focus.message_cursor);
                        draft.drain(previous..focus.message_cursor);
                        focus.message_cursor = previous;
                    }
                }
            }
            (_, KeyCode::Delete) => {
                if let Some(focus) = state.agent_activity_focus.as_mut() {
                    if let Some(draft) = focus.message_draft.as_mut() {
                        let next = next_char_boundary(draft, focus.message_cursor);
                        draft.drain(focus.message_cursor..next);
                    }
                }
            }
            (_, KeyCode::Left) => {
                if let Some(focus) = state.agent_activity_focus.as_mut() {
                    if let Some(draft) = focus.message_draft.as_ref() {
                        focus.message_cursor = previous_char_boundary(draft, focus.message_cursor);
                    }
                }
            }
            (_, KeyCode::Right) => {
                if let Some(focus) = state.agent_activity_focus.as_mut() {
                    if let Some(draft) = focus.message_draft.as_ref() {
                        focus.message_cursor = next_char_boundary(draft, focus.message_cursor);
                    }
                }
            }
            (KeyModifiers::NONE | KeyModifiers::SHIFT, KeyCode::Char(character)) => {
                if let Some(focus) = state.agent_activity_focus.as_mut() {
                    if let Some(draft) = focus.message_draft.as_mut() {
                        if draft.len().saturating_add(character.len_utf8()) <= 4096 {
                            draft.insert(focus.message_cursor, character);
                            focus.message_cursor += character.len_utf8();
                        }
                    }
                }
            }
            _ => {}
        }
        return true;
    }

    if snapshot.cancel_confirmation {
        match code {
            KeyCode::Esc => {
                if let Some(focus) = state.agent_activity_focus.as_mut() {
                    focus.cancel_confirmation = false;
                    focus.cancel_confirm_selected = false;
                }
            }
            KeyCode::Left | KeyCode::Right | KeyCode::Tab | KeyCode::BackTab => {
                if let Some(focus) = state.agent_activity_focus.as_mut() {
                    focus.cancel_confirm_selected = !focus.cancel_confirm_selected;
                }
            }
            KeyCode::Enter => {
                if snapshot.cancel_confirm_selected {
                    if let Some(id) = snapshot.selected_agent {
                        let command = if snapshot.cancel_subtree {
                            crate::agent::subagent::subtree_ids(&state.live_agent_activity, id)
                                .into_iter()
                                .map(|agent_id| format!("cancel {agent_id}"))
                                .collect::<Vec<_>>()
                                .join("\n")
                        } else {
                            format!("cancel {id}")
                        };
                        queue_inline_agent_action(state, command);
                    }
                }
                if let Some(focus) = state.agent_activity_focus.as_mut() {
                    focus.cancel_confirmation = false;
                    focus.cancel_confirm_selected = false;
                }
            }
            _ => {}
        }
        return true;
    }

    match (modifiers, code) {
        (_, KeyCode::Esc) => {
            state.agent_activity_focus = None;
            state.status_message = Some("Agent activity unfocused".into());
        }
        (_, KeyCode::Up | KeyCode::Down) if !rows.is_empty() => {
            let next = if code == KeyCode::Up {
                selected.checked_sub(1).unwrap_or(rows.len() - 1)
            } else {
                (selected + 1) % rows.len()
            };
            if let Some(focus) = state.agent_activity_focus.as_mut() {
                focus.selected_agent = Some(rows[next].id);
                focus.detail_scroll = 0;
            }
        }
        (_, KeyCode::Enter) => {
            if let Some(focus) = state.agent_activity_focus.as_mut() {
                focus.detail_open = !focus.detail_open;
            }
        }
        (_, KeyCode::PageUp) => {
            if let Some(focus) = state.agent_activity_focus.as_mut() {
                focus.detail_scroll = focus.detail_scroll.saturating_add(8);
            }
        }
        (_, KeyCode::PageDown) => {
            if let Some(focus) = state.agent_activity_focus.as_mut() {
                focus.detail_scroll = focus.detail_scroll.saturating_sub(8);
            }
        }
        (KeyModifiers::NONE, KeyCode::Char('m'))
            if selected_row
                .as_ref()
                .is_some_and(|row| row.live && !row.status.terminal()) =>
        {
            if let Some(focus) = state.agent_activity_focus.as_mut() {
                focus.message_draft = Some(String::new());
                focus.message_cursor = 0;
            }
        }
        (KeyModifiers::NONE, KeyCode::Char('y'))
            if selected_row.as_ref().is_some_and(|row| {
                row.live && row.status == crate::agent::subagent::AgentStatus::WaitingApproval
            }) =>
        {
            if let Some(id) = snapshot.selected_agent {
                queue_inline_agent_action(state, format!("approve {id}"));
            }
        }
        (KeyModifiers::NONE, KeyCode::Char('n'))
            if selected_row.as_ref().is_some_and(|row| {
                row.live && row.status == crate::agent::subagent::AgentStatus::WaitingApproval
            }) =>
        {
            if let Some(id) = snapshot.selected_agent {
                queue_inline_agent_action(state, format!("deny {id}"));
            }
        }
        (KeyModifiers::NONE, KeyCode::Char('c'))
            if selected_row
                .as_ref()
                .is_some_and(|row| row.live && !row.status.terminal()) =>
        {
            if let Some(focus) = state.agent_activity_focus.as_mut() {
                focus.cancel_confirmation = true;
                focus.cancel_confirm_selected = false;
                focus.cancel_subtree = false;
            }
        }
        (KeyModifiers::SHIFT, KeyCode::Char('x') | KeyCode::Char('X'))
        | (KeyModifiers::NONE, KeyCode::Char('X'))
            if selected_row
                .as_ref()
                .is_some_and(|row| row.live && !row.status.terminal()) =>
        {
            if let Some(focus) = state.agent_activity_focus.as_mut() {
                focus.cancel_confirmation = true;
                focus.cancel_confirm_selected = false;
                focus.cancel_subtree = true;
            }
        }
        _ => {}
    }
    true
}

pub fn open_keymap_hub(state: &mut crate::app::AppState, filter: String) {
    state.pending_key_chord = None;
    state.keymap_hub = Some(crate::app::KeymapHubState {
        filter,
        selected_idx: 0,
        capture: None,
        saving: false,
        writes_enabled: state.run_capabilities.config_writes,
        error: None,
        notice: None,
    });
}

fn open_transcript_search(state: &mut crate::app::AppState) {
    if state.transcript_search.is_some() {
        return;
    }
    state.pending_key_chord = None;
    let scroll_epoch = state
        .transcript_scroll
        .applied_search_epoch()
        .wrapping_add(1);
    state.transcript_search = Some(crate::app::TranscriptSearchState {
        query: String::new(),
        cursor: 0,
        current: 0,
        navigating: false,
        scroll_epoch,
    });
}

fn transcript_search_cursor(query: &str, cursor: usize) -> usize {
    let cursor = cursor.min(query.len());
    if query.is_char_boundary(cursor) {
        cursor
    } else {
        query.floor_char_boundary(cursor)
    }
}

fn mark_transcript_query_edited(state: &mut crate::app::AppState) {
    if let Some(search) = state.transcript_search.as_mut() {
        search.navigating = false;
        search.current = 0;
        search.scroll_epoch = search.scroll_epoch.wrapping_add(1);
    }
    focus_transcript_search(state);
}

fn focus_transcript_search(state: &mut crate::app::AppState) {
    let Some(query) = state
        .transcript_search
        .as_ref()
        .map(|search| search.query.clone())
    else {
        return;
    };
    let current = state
        .transcript_search
        .as_ref()
        .map(|search| search.current)
        .unwrap_or(0);
    let lines = crate::tui::render::transcript_search_lines(state);
    let matches = crate::tui::transcript::find_transcript_matches(&lines, &query);
    if matches.is_empty() {
        return;
    }
    let current = current % matches.len();
    if let Some(search) = state.transcript_search.as_mut() {
        search.current = current;
    }
    let line = matches[current].line;
    let total = u32::try_from(lines.len()).unwrap_or(u32::MAX);
    let rows = state.transcript_scroll.viewport_rows();
    state
        .transcript_scroll
        .reveal_search_line(line, total, rows);
}

fn step_transcript_search(state: &mut crate::app::AppState, forward: bool) {
    let Some(query) = state
        .transcript_search
        .as_ref()
        .map(|search| search.query.clone())
    else {
        return;
    };
    let current = state
        .transcript_search
        .as_ref()
        .map(|search| search.current)
        .unwrap_or(0);
    let lines = crate::tui::render::transcript_search_lines(state);
    let matches = crate::tui::transcript::find_transcript_matches(&lines, &query);
    let line = {
        let Some(search) = state.transcript_search.as_mut() else {
            return;
        };
        search.scroll_epoch = search.scroll_epoch.wrapping_add(1);
        if matches.is_empty() {
            return;
        }
        search.navigating = true;
        let next = if forward {
            (current + 1) % matches.len()
        } else {
            (current + matches.len() - 1) % matches.len()
        };
        search.current = next;
        matches[next].line
    };
    let total = u32::try_from(lines.len()).unwrap_or(u32::MAX);
    let rows = state.transcript_scroll.viewport_rows();
    state
        .transcript_scroll
        .reveal_search_line(line, total, rows);
}

fn insert_transcript_search_text(state: &mut crate::app::AppState, text: &str) {
    let changed = {
        let Some(search) = state.transcript_search.as_mut() else {
            return;
        };
        let mut changed = false;
        for character in text.chars().filter(|character| !character.is_control()) {
            if search.query.chars().count() >= 256 {
                break;
            }
            let cursor = transcript_search_cursor(&search.query, search.cursor);
            search.query.insert(cursor, character);
            search.cursor = cursor + character.len_utf8();
            changed = true;
        }
        changed
    };
    if changed {
        mark_transcript_query_edited(state);
    }
}

fn insert_transcript_search_char(state: &mut crate::app::AppState, character: char) {
    insert_transcript_search_text(state, &character.to_string());
}

fn delete_transcript_search_char(state: &mut crate::app::AppState, backward: bool) {
    let changed = {
        let Some(search) = state.transcript_search.as_mut() else {
            return;
        };
        let cursor = transcript_search_cursor(&search.query, search.cursor);
        search.cursor = cursor;
        if backward {
            if cursor == 0 {
                return;
            }
            let previous = search.query[..cursor]
                .char_indices()
                .next_back()
                .map(|(index, _)| index)
                .unwrap_or(0);
            search.query.replace_range(previous..cursor, "");
            search.cursor = previous;
        } else if cursor >= search.query.len() {
            return;
        } else {
            let next = search.query[cursor..]
                .chars()
                .next()
                .map(|character| cursor + character.len_utf8())
                .unwrap_or(cursor);
            search.query.replace_range(cursor..next, "");
        }
        true
    };
    if changed {
        mark_transcript_query_edited(state);
    }
}

fn move_transcript_search_cursor(state: &mut crate::app::AppState, forward: bool) {
    let Some(search) = state.transcript_search.as_mut() else {
        return;
    };
    let cursor = transcript_search_cursor(&search.query, search.cursor);
    if forward {
        search.cursor = search.query[cursor..]
            .chars()
            .next()
            .map(|character| cursor + character.len_utf8())
            .unwrap_or(cursor);
    } else {
        search.cursor = search.query[..cursor]
            .char_indices()
            .next_back()
            .map(|(index, _)| index)
            .unwrap_or(0);
    }
}

fn handle_transcript_search(
    state: &mut crate::app::AppState,
    code: KeyCode,
    mods: KeyModifiers,
) -> bool {
    if mods == KeyModifiers::CONTROL && matches!(code, KeyCode::Char('c' | 'C')) {
        state.pending_key_chord = None;
        state.should_quit = true;
        return true;
    }
    if code == KeyCode::Esc && mods.is_empty() {
        state.transcript_search = None;
        return true;
    }
    let navigating = state
        .transcript_search
        .as_ref()
        .is_some_and(|search| search.navigating);
    let shift = mods.contains(KeyModifiers::SHIFT)
        && !mods.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
    match code {
        KeyCode::Enter if mods.is_empty() || shift => step_transcript_search(state, !shift),
        KeyCode::Backspace if mods.is_empty() => delete_transcript_search_char(state, true),
        KeyCode::Delete if mods.is_empty() => delete_transcript_search_char(state, false),
        KeyCode::Left if mods.is_empty() => move_transcript_search_cursor(state, false),
        KeyCode::Right if mods.is_empty() => move_transcript_search_cursor(state, true),
        KeyCode::Home if mods.is_empty() => {
            if let Some(search) = state.transcript_search.as_mut() {
                search.cursor = 0;
            }
        }
        KeyCode::End if mods.is_empty() => {
            if let Some(search) = state.transcript_search.as_mut() {
                search.cursor = search.query.len();
            }
        }
        KeyCode::Char(character)
            if !character.is_control()
                && !mods.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
        {
            let next = character == 'n' && mods.is_empty();
            let previous = matches!(character, 'n' | 'N') && (shift || character == 'N');
            if navigating && next && !previous {
                step_transcript_search(state, true);
            } else if navigating && previous {
                step_transcript_search(state, false);
            } else {
                insert_transcript_search_char(state, character);
            }
        }
        _ => {}
    }
    true
}

pub fn open_history_search(state: &mut crate::app::AppState, filter: String) {
    state.pending_key_chord = None;
    state.history_search = Some(crate::app::HistorySearchState {
        filter,
        selected_idx: 0,
    });
}

fn visible_keymap_actions(state: &crate::app::AppState) -> Vec<crate::keymap::KeyAction> {
    let filter = state
        .keymap_hub
        .as_ref()
        .map(|hub| hub.filter.trim().to_ascii_lowercase())
        .unwrap_or_default();
    crate::keymap::KeyAction::ALL
        .into_iter()
        .filter(|action| {
            filter.is_empty()
                || action.label().to_ascii_lowercase().contains(&filter)
                || action.config_key().contains(&filter)
                || state
                    .keymap
                    .display_binding(*action)
                    .to_ascii_lowercase()
                    .contains(&filter)
        })
        .collect()
}

fn handle_keymap_hub(
    state: &mut crate::app::AppState,
    code: KeyCode,
    modifiers: KeyModifiers,
) -> bool {
    if state.keymap_hub.as_ref().is_some_and(|hub| hub.saving) {
        return true;
    }
    if state
        .keymap_hub
        .as_ref()
        .and_then(|hub| hub.capture.as_ref())
        .is_some()
    {
        if code == KeyCode::Esc {
            if let Some(hub) = state.keymap_hub.as_mut() {
                hub.capture = None;
                hub.error = None;
            }
            return true;
        }
        let capture = state
            .keymap_hub
            .as_ref()
            .and_then(|hub| hub.capture.clone())
            .expect("capture exists");
        if code == KeyCode::Enter && modifiers.is_empty() {
            if let Some(first) = capture.first {
                match crate::keymap::KeyChord::new(vec![first]) {
                    Ok(chord) => {
                        if let Some(hub) = state.keymap_hub.as_mut() {
                            hub.saving = true;
                            hub.error = None;
                        }
                        state.pending_input_action =
                            Some(crate::tui::commands::InputAction::SaveKeymapBinding {
                                action: capture.action,
                                chord: Some(chord),
                            });
                    }
                    Err(error) => {
                        if let Some(hub) = state.keymap_hub.as_mut() {
                            hub.error = Some(error.to_string());
                        }
                    }
                }
            }
            return true;
        }
        let stroke = crate::keymap::KeyStroke::from_event(code, modifiers);
        if let Some(first) = capture.first {
            match crate::keymap::KeyChord::new(vec![first, stroke]) {
                Ok(chord) => {
                    if let Some(hub) = state.keymap_hub.as_mut() {
                        hub.saving = true;
                        hub.error = None;
                    }
                    state.pending_input_action =
                        Some(crate::tui::commands::InputAction::SaveKeymapBinding {
                            action: capture.action,
                            chord: Some(chord),
                        });
                }
                Err(error) => {
                    if let Some(hub) = state.keymap_hub.as_mut() {
                        hub.error = Some(error.to_string());
                    }
                }
            }
        } else {
            match crate::keymap::KeyChord::new(vec![stroke]) {
                Ok(_) => {
                    if let Some(hub) = state.keymap_hub.as_mut() {
                        if let Some(capture) = hub.capture.as_mut() {
                            capture.first = Some(stroke);
                        }
                        hub.error = None;
                    }
                }
                Err(error) => {
                    if let Some(hub) = state.keymap_hub.as_mut() {
                        hub.error = Some(error.to_string());
                    }
                }
            }
        }
        return true;
    }

    let visible = visible_keymap_actions(state);
    match (modifiers, code) {
        (_, KeyCode::Esc) => state.keymap_hub = None,
        (_, KeyCode::Up) => {
            if let Some(hub) = state.keymap_hub.as_mut() {
                hub.selected_idx = hub.selected_idx.saturating_sub(1);
            }
        }
        (_, KeyCode::Down) => {
            if let Some(hub) = state.keymap_hub.as_mut() {
                hub.selected_idx = hub
                    .selected_idx
                    .saturating_add(1)
                    .min(visible.len().saturating_sub(1));
            }
        }
        (_, KeyCode::Home) => {
            if let Some(hub) = state.keymap_hub.as_mut() {
                hub.selected_idx = 0;
            }
        }
        (_, KeyCode::End) => {
            if let Some(hub) = state.keymap_hub.as_mut() {
                hub.selected_idx = visible.len().saturating_sub(1);
            }
        }
        (_, KeyCode::PageUp) => {
            if let Some(hub) = state.keymap_hub.as_mut() {
                hub.selected_idx = hub.selected_idx.saturating_sub(6);
            }
        }
        (_, KeyCode::PageDown) => {
            if let Some(hub) = state.keymap_hub.as_mut() {
                hub.selected_idx = hub
                    .selected_idx
                    .saturating_add(6)
                    .min(visible.len().saturating_sub(1));
            }
        }
        (_, KeyCode::Backspace) => {
            if let Some(hub) = state.keymap_hub.as_mut() {
                hub.filter.pop();
                hub.selected_idx = 0;
                hub.error = None;
            }
        }
        (mods, KeyCode::Char('r' | 'R')) if mods.contains(KeyModifiers::SHIFT) => {
            let writes_enabled = state
                .keymap_hub
                .as_ref()
                .is_some_and(|hub| hub.writes_enabled);
            if !writes_enabled {
                if let Some(hub) = state.keymap_hub.as_mut() {
                    hub.error = Some(
                        "Keymap changes are unavailable in bare mode; rerun without --profile bare"
                            .into(),
                    );
                }
            } else if let Some(action) = visible
                .get(state.keymap_hub.as_ref().map_or(0, |hub| hub.selected_idx))
                .copied()
            {
                if let Some(hub) = state.keymap_hub.as_mut() {
                    hub.saving = true;
                    hub.error = None;
                }
                state.pending_input_action =
                    Some(crate::tui::commands::InputAction::SaveKeymapBinding {
                        action,
                        chord: None,
                    });
            }
        }
        (_, KeyCode::Enter) => {
            let writes_enabled = state
                .keymap_hub
                .as_ref()
                .is_some_and(|hub| hub.writes_enabled);
            if !writes_enabled {
                if let Some(hub) = state.keymap_hub.as_mut() {
                    hub.error = Some(
                        "Keymap changes are unavailable in bare mode; rerun without --profile bare"
                            .into(),
                    );
                }
            } else if let Some(action) = visible
                .get(state.keymap_hub.as_ref().map_or(0, |hub| hub.selected_idx))
                .copied()
            {
                if let Some(hub) = state.keymap_hub.as_mut() {
                    hub.capture = Some(crate::app::KeymapCaptureState {
                        action,
                        first: None,
                    });
                    hub.error = None;
                    hub.notice = None;
                }
            }
        }
        (mods, KeyCode::Char(character))
            if !mods.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
        {
            if let Some(hub) = state.keymap_hub.as_mut() {
                hub.filter.push(character);
                hub.selected_idx = 0;
                hub.error = None;
            }
        }
        _ => {}
    }
    true
}

fn visible_history_indices(state: &crate::app::AppState) -> Vec<usize> {
    let filter = state
        .history_search
        .as_ref()
        .map(|history| history.filter.to_ascii_lowercase())
        .unwrap_or_default();
    state
        .input_history
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, entry)| filter.is_empty() || entry.to_ascii_lowercase().contains(&filter))
        .map(|(index, _)| index)
        .collect()
}

fn handle_history_search(state: &mut crate::app::AppState, code: KeyCode) -> bool {
    let visible = visible_history_indices(state);
    match code {
        KeyCode::Esc => state.history_search = None,
        KeyCode::Enter => {
            let selected = state
                .history_search
                .as_ref()
                .map_or(0, |history| history.selected_idx);
            if let Some(index) = visible.get(selected).copied() {
                state.input = state.input_history[index].clone();
                state.input_cursor = state.input.len();
                state.composer_ui.clear_for_new_draft();
                state.composer_attachments.clear();
                state.pasted_images.clear();
                state.history_idx = Some(index);
                state.history_search = None;
                state.status_message = Some("Restored input history draft".into());
            }
        }
        KeyCode::Up => {
            if let Some(history) = state.history_search.as_mut() {
                history.selected_idx = history.selected_idx.saturating_sub(1);
            }
        }
        KeyCode::Down => {
            if let Some(history) = state.history_search.as_mut() {
                history.selected_idx = history
                    .selected_idx
                    .saturating_add(1)
                    .min(visible.len().saturating_sub(1));
            }
        }
        KeyCode::Home => {
            if let Some(history) = state.history_search.as_mut() {
                history.selected_idx = 0;
            }
        }
        KeyCode::End => {
            if let Some(history) = state.history_search.as_mut() {
                history.selected_idx = visible.len().saturating_sub(1);
            }
        }
        KeyCode::PageUp => {
            if let Some(history) = state.history_search.as_mut() {
                history.selected_idx = history.selected_idx.saturating_sub(8);
            }
        }
        KeyCode::PageDown => {
            if let Some(history) = state.history_search.as_mut() {
                history.selected_idx = history
                    .selected_idx
                    .saturating_add(8)
                    .min(visible.len().saturating_sub(1));
            }
        }
        KeyCode::Backspace => {
            if let Some(history) = state.history_search.as_mut() {
                history.filter.pop();
                history.selected_idx = 0;
            }
        }
        KeyCode::Char(character) if !character.is_control() => {
            if let Some(history) = state.history_search.as_mut() {
                history.filter.push(character);
                history.selected_idx = 0;
            }
        }
        _ => {}
    }
    true
}

pub fn open_btw(
    state: &mut crate::app::AppState,
    question: String,
    provider: String,
    model: String,
) {
    if state.btw.is_some() {
        state.status_message = Some("A side question is already open".into());
        return;
    }
    let question = question.trim().to_string();
    state.btw_generation = state.btw_generation.wrapping_add(1);
    let generation = state.btw_generation;
    state.btw_start_requested = !question.is_empty();
    state.btw = Some(crate::app::BtwState {
        cursor: question.len(),
        question,
        answer: String::new(),
        status: if state.btw_start_requested {
            crate::app::BtwStatus::Running
        } else {
            crate::app::BtwStatus::Editing
        },
        provider,
        model,
        scroll: 0,
        generation,
    });
}

fn handle_btw(state: &mut crate::app::AppState, code: KeyCode) -> bool {
    let Some(status) = state.btw.as_ref().map(|btw| btw.status.clone()) else {
        return false;
    };
    match status {
        crate::app::BtwStatus::Editing => match code {
            KeyCode::Esc => {
                state.btw = None;
                state.btw_generation = state.btw_generation.wrapping_add(1);
            }
            KeyCode::Enter => {
                let btw = state.btw.as_mut().expect("btw exists");
                if btw.question.trim().is_empty() {
                    state.status_message = Some("Enter a side question first".into());
                } else {
                    btw.question = btw.question.trim().to_string();
                    btw.cursor = btw.question.len();
                    btw.status = crate::app::BtwStatus::Running;
                    state.btw_start_requested = true;
                }
            }
            KeyCode::Char(character) => {
                let btw = state.btw.as_mut().expect("btw exists");
                btw.question.insert(btw.cursor, character);
                btw.cursor += character.len_utf8();
            }
            KeyCode::Backspace => {
                let btw = state.btw.as_mut().expect("btw exists");
                if btw.cursor > 0 {
                    let previous = previous_char_boundary(&btw.question, btw.cursor);
                    btw.question.replace_range(previous..btw.cursor, "");
                    btw.cursor = previous;
                }
            }
            KeyCode::Delete => {
                let btw = state.btw.as_mut().expect("btw exists");
                if btw.cursor < btw.question.len() {
                    let next = next_char_boundary(&btw.question, btw.cursor);
                    btw.question.replace_range(btw.cursor..next, "");
                }
            }
            KeyCode::Left => {
                let btw = state.btw.as_mut().expect("btw exists");
                btw.cursor = previous_char_boundary(&btw.question, btw.cursor);
            }
            KeyCode::Right => {
                let btw = state.btw.as_mut().expect("btw exists");
                btw.cursor = next_char_boundary(&btw.question, btw.cursor);
            }
            KeyCode::Home => state.btw.as_mut().expect("btw exists").cursor = 0,
            KeyCode::End => {
                let btw = state.btw.as_mut().expect("btw exists");
                btw.cursor = btw.question.len();
            }
            _ => {}
        },
        crate::app::BtwStatus::Running => match code {
            KeyCode::Esc => {
                state.btw_generation = state.btw_generation.wrapping_add(1);
                let generation = state.btw_generation;
                let btw = state.btw.as_mut().expect("btw exists");
                btw.status = crate::app::BtwStatus::Cancelled;
                btw.generation = generation;
                state.pending_input_action = Some(crate::tui::commands::InputAction::CancelBtw);
            }
            KeyCode::PageUp | KeyCode::Up => {
                let btw = state.btw.as_mut().expect("btw exists");
                btw.scroll =
                    btw.scroll
                        .saturating_sub(if code == KeyCode::PageUp { 10 } else { 1 });
            }
            KeyCode::PageDown | KeyCode::Down => {
                let btw = state.btw.as_mut().expect("btw exists");
                btw.scroll =
                    btw.scroll
                        .saturating_add(if code == KeyCode::PageDown { 10 } else { 1 });
            }
            _ => {}
        },
        crate::app::BtwStatus::Complete
        | crate::app::BtwStatus::Failed(_)
        | crate::app::BtwStatus::Cancelled => match code {
            KeyCode::Esc | KeyCode::Enter => {
                state.btw = None;
                state.btw_generation = state.btw_generation.wrapping_add(1);
            }
            KeyCode::PageUp | KeyCode::Up => {
                let btw = state.btw.as_mut().expect("btw exists");
                btw.scroll =
                    btw.scroll
                        .saturating_sub(if code == KeyCode::PageUp { 10 } else { 1 });
            }
            KeyCode::PageDown | KeyCode::Down => {
                let btw = state.btw.as_mut().expect("btw exists");
                btw.scroll =
                    btw.scroll
                        .saturating_add(if code == KeyCode::PageDown { 10 } else { 1 });
            }
            _ => {}
        },
    }
    true
}

fn floor_char_boundary(text: &str, cursor: usize) -> usize {
    let mut cursor = cursor.min(text.len());
    while !text.is_char_boundary(cursor) {
        cursor -= 1;
    }
    cursor
}

fn previous_char_boundary(text: &str, cursor: usize) -> usize {
    let cursor = floor_char_boundary(text, cursor);
    text[..cursor]
        .char_indices()
        .next_back()
        .map(|(index, _)| index)
        .unwrap_or(0)
}

/// Find the byte index of the start of the previous word from `cursor`.
/// Skips trailing Unicode whitespace, then skips back over a non-whitespace word.
fn previous_word_boundary(text: &str, cursor: usize) -> usize {
    crate::tui::vim::previous_word_boundary(text, cursor)
}

/// Find the byte index at the end of the next word from `cursor`.
/// This follows native Option+Right behavior: skip leading Unicode whitespace,
/// then advance across one non-whitespace word.
fn next_word_end_boundary(text: &str, cursor: usize) -> usize {
    let cursor = floor_char_boundary(text, cursor);
    let mut pos = cursor;
    while pos < text.len() {
        let next = next_char_boundary(text, pos);
        if !text[pos..next]
            .chars()
            .next()
            .is_some_and(char::is_whitespace)
        {
            break;
        }
        pos = next;
    }
    while pos < text.len() {
        let next = next_char_boundary(text, pos);
        if text[pos..next]
            .chars()
            .next()
            .is_none_or(char::is_whitespace)
        {
            break;
        }
        pos = next;
    }
    pos
}

fn is_command_modifier(modifiers: KeyModifiers) -> bool {
    modifiers == KeyModifiers::SUPER || modifiers == KeyModifiers::META
}

pub(crate) fn is_clipboard_paste(modifiers: KeyModifiers) -> bool {
    modifiers == KeyModifiers::CONTROL
        || modifiers == KeyModifiers::SUPER
        || modifiers == KeyModifiers::META
}

fn paste_clipboard(state: &mut crate::app::AppState) {
    if state.image_attachment_busy {
        state.status_message = Some("Clipboard image is still processing".into());
        return;
    }
    if let Ok(mut clipboard) = arboard::Clipboard::new() {
        if let Ok(img) = clipboard.get_image() {
            if state.pasted_images.len() >= crate::image_content::MAX_IMAGES_PER_REQUEST {
                state.status_message = Some(format!(
                    "At most {} images can be attached",
                    crate::image_content::MAX_IMAGES_PER_REQUEST
                ));
                return;
            }
            match crate::image_content::RawClipboardImage::new(
                img.width as u32,
                img.height as u32,
                img.bytes.into_owned(),
            ) {
                Ok(image) => {
                    state.image_attachment_generation =
                        state.image_attachment_generation.wrapping_add(1);
                    state.image_attachment_busy = true;
                    state.status_message = Some("Processing clipboard image…".into());
                    state.pending_input_action =
                        Some(crate::tui::commands::InputAction::AttachClipboardImage {
                            image,
                            generation: state.image_attachment_generation,
                        });
                }
                Err(error) => {
                    state.status_message = Some(format!("Could not attach image: {error}"));
                }
            }
            return;
        }
        if let Ok(text) = clipboard.get_text() {
            insert_pasted_chars(state, &text);
        }
    }
}

fn insert_pasted_chars(state: &mut crate::app::AppState, text: &str) {
    for ch in text.chars() {
        if ch == '\n' || ch == '\r' {
            insert_char(state, '\n');
        } else if !ch.is_control() {
            insert_char(state, ch);
        } else if ch == '\t' {
            insert_char(state, ' ');
        }
    }
}

pub(crate) fn insert_image_chip(
    state: &mut crate::app::AppState,
    image: crate::image_content::ModelImage,
    source: crate::tui::composer::ImageChipSource,
) {
    let label = crate::tui::composer::image_chip_label(state.pasted_images.len());
    state.input_cursor = crate::tui::composer::normalize_boundary(&state.input, state.input_cursor);
    let start = state.input_cursor;
    state.composer_ui.apply_edit(start..start, label.len());
    state.input.insert_str(start, &label);
    state.input_cursor = start + label.len();
    state
        .composer_ui
        .register_atomic(crate::tui::composer::AtomicElement {
            range: start..state.input_cursor,
            kind: crate::tui::composer::AtomicKind::Image { source },
        });
    state.pasted_images.push(image);
}

fn renumber_image_chips(state: &mut crate::app::AppState) {
    let ranges: Vec<std::ops::Range<usize>> = state
        .composer_ui
        .atomic_elements
        .iter()
        .filter(|element| matches!(element.kind, crate::tui::composer::AtomicKind::Image { .. }))
        .map(|element| element.range.clone())
        .collect();
    let mut shift: isize = 0;
    for (index, range) in ranges.iter().enumerate() {
        let start = shift_signed_cursor(range.start, shift);
        let end = shift_signed_cursor(range.end, shift);
        let label = crate::tui::composer::image_chip_label(index);
        if state.input.get(start..end) == Some(label.as_str()) {
            continue;
        }
        if end > state.input.len()
            || !state.input.is_char_boundary(start)
            || !state.input.is_char_boundary(end)
        {
            continue;
        }
        let old = start..end;
        state.input.replace_range(old.clone(), &label);
        state.composer_ui.retarget_element(&old, label.len());
        let delta = label.len() as isize - old.len() as isize;
        if state.input_cursor > start {
            state.input_cursor = shift_signed_cursor(state.input_cursor, delta);
        }
        shift += delta;
    }
}

fn shift_signed_cursor(offset: usize, delta: isize) -> usize {
    if delta >= 0 {
        offset.saturating_add(delta as usize)
    } else {
        offset.saturating_sub(delta.unsigned_abs())
    }
}

pub(crate) fn sole_image_path(text: &str, cwd: &str) -> Option<std::path::PathBuf> {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.contains('\n') || trimmed.contains('\r') {
        return None;
    }
    let decoded = decode_dropped_path(trimmed);
    let path = std::path::Path::new(&decoded);
    let resolved = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::path::Path::new(cwd).join(path)
    };
    let extension = resolved
        .extension()
        .and_then(|value| value.to_str())
        .map(|value| value.to_ascii_lowercase())?;
    if !matches!(
        extension.as_str(),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "tif" | "tiff"
    ) {
        return None;
    }
    resolved.is_file().then_some(resolved)
}

fn begin_image_file(state: &mut crate::app::AppState, path: std::path::PathBuf) {
    if state.image_attachment_busy {
        state.status_message = Some("Clipboard image is still processing".into());
        return;
    }
    if state.pasted_images.len() >= crate::image_content::MAX_IMAGES_PER_REQUEST {
        state.status_message = Some(format!(
            "At most {} images can be attached",
            crate::image_content::MAX_IMAGES_PER_REQUEST
        ));
        return;
    }
    state.image_attachment_generation = state.image_attachment_generation.wrapping_add(1);
    state.image_attachment_busy = true;
    state.status_message = Some("Processing clipboard image…".into());
    state.pending_input_action = Some(crate::tui::commands::InputAction::AttachImageFile {
        path,
        generation: state.image_attachment_generation,
    });
}

fn atomic_motion_target(
    state: &crate::app::AppState,
    target: usize,
    moving_forward: bool,
) -> usize {
    state
        .composer_ui
        .element_containing(target)
        .map_or(target, |range| {
            if moving_forward {
                range.end
            } else {
                range.start
            }
        })
}

fn move_to_previous_word(state: &mut crate::app::AppState) {
    let cursor = crate::tui::composer::normalize_boundary(&state.input, state.input_cursor);
    let target = previous_word_boundary(&state.input, cursor);
    state.input_cursor = atomic_motion_target(state, target, false);
    state.composer_ui.preferred_column = None;
}

fn move_to_next_word_end(state: &mut crate::app::AppState) {
    let cursor = crate::tui::composer::normalize_boundary(&state.input, state.input_cursor);
    let target = next_word_end_boundary(&state.input, cursor);
    state.input_cursor = atomic_motion_target(state, target, true);
    state.composer_ui.preferred_column = None;
}

fn move_to_hard_line_start(state: &mut crate::app::AppState) {
    let cursor = crate::tui::composer::normalize_boundary(&state.input, state.input_cursor);
    let target = crate::tui::composer::hard_line_bounds(&state.input, cursor).start;
    state.input_cursor = atomic_motion_target(state, target, false);
    state.composer_ui.preferred_column = None;
}

fn move_to_hard_line_end(state: &mut crate::app::AppState) {
    let cursor = crate::tui::composer::normalize_boundary(&state.input, state.input_cursor);
    let target = crate::tui::composer::hard_line_bounds(&state.input, cursor).end;
    state.input_cursor = atomic_motion_target(state, target, true);
    state.composer_ui.preferred_column = None;
}

fn expand_deletion_to_atomic_elements(
    state: &crate::app::AppState,
    mut range: std::ops::Range<usize>,
) -> std::ops::Range<usize> {
    loop {
        let previous = range.clone();
        for element in &state.composer_ui.atomic_elements {
            if element.range.start < range.end && range.start < element.range.end {
                range.start = range.start.min(element.range.start);
                range.end = range.end.max(element.range.end);
            }
        }
        if range == previous {
            return range;
        }
    }
}

fn delete_composer_range(state: &mut crate::app::AppState, range: std::ops::Range<usize>) {
    let range = expand_deletion_to_atomic_elements(state, range);
    if range.start >= range.end {
        state.input_cursor = range.start;
        state.composer_ui.preferred_column = None;
        return;
    }
    remove_images_in_range(state, &range);
    let deleted = state.input[range.clone()].to_string();
    state.composer_ui.apply_edit(range.clone(), 0);
    state.input.replace_range(range.clone(), "");
    state.input_cursor = range.start;
    state
        .composer_attachments
        .retain(|attachment| attachment.is_referenced_by(&state.input));
    state.kill_ring.insert(0, deleted);
    state.kill_ring.truncate(10);
    state.kill_ring_idx = None;
    renumber_image_chips(state);
}

fn remove_images_in_range(state: &mut crate::app::AppState, range: &std::ops::Range<usize>) {
    let mut ordinal = 0usize;
    let mut remove = Vec::new();
    for element in &state.composer_ui.atomic_elements {
        if !matches!(element.kind, crate::tui::composer::AtomicKind::Image { .. }) {
            continue;
        }
        if element.range.start < range.end && range.start < element.range.end {
            remove.push(ordinal);
        }
        ordinal += 1;
    }
    for index in remove.into_iter().rev() {
        state.pasted_images.remove(index);
    }
}

fn delete_previous_word(state: &mut crate::app::AppState) {
    let cursor = crate::tui::composer::normalize_boundary(&state.input, state.input_cursor);
    let boundary = previous_word_boundary(&state.input, cursor);
    delete_composer_range(state, boundary..cursor);
}

fn delete_to_hard_line_start(state: &mut crate::app::AppState) {
    let cursor = crate::tui::composer::normalize_boundary(&state.input, state.input_cursor);
    let boundary = crate::tui::composer::hard_line_bounds(&state.input, cursor).start;
    delete_composer_range(state, boundary..cursor);
}

fn delete_to_hard_line_end(state: &mut crate::app::AppState) {
    let cursor = crate::tui::composer::normalize_boundary(&state.input, state.input_cursor);
    let bounds = crate::tui::composer::hard_line_bounds(&state.input, cursor);
    if cursor < bounds.end {
        delete_composer_range(state, cursor..bounds.end);
        return;
    }
    if bounds.end < state.input.len() && state.input.as_bytes().get(bounds.end) == Some(&b'\n') {
        delete_composer_range(state, bounds.end..bounds.end + 1);
    }
}

/// Pure predicate: should `@` open the file picker?
/// Returns true when input is empty, cursor is at start, or the Unicode
/// scalar immediately before cursor is whitespace.
pub(crate) fn should_open_file_picker(input: &str, cursor: usize) -> bool {
    if input.is_empty() || cursor == 0 {
        return true;
    }
    let cursor = floor_char_boundary(input, cursor);
    let prev = previous_char_boundary(input, cursor);
    input[prev..cursor]
        .chars()
        .next()
        .is_none_or(|c| c.is_whitespace())
}

fn next_char_boundary(text: &str, cursor: usize) -> usize {
    let cursor = floor_char_boundary(text, cursor);
    match text[cursor..].chars().next() {
        Some(ch) => cursor + ch.len_utf8(),
        None => text.len(),
    }
}

fn delete_previous_char(state: &mut crate::app::AppState) {
    let cursor = crate::tui::composer::normalize_boundary(&state.input, state.input_cursor);
    let range = state
        .composer_ui
        .element_adjacent_to_backspace(cursor)
        .unwrap_or_else(|| state.composer_ui.previous_boundary(&state.input, cursor)..cursor);
    if range.start < range.end {
        remove_images_in_range(state, &range);
        state.input.replace_range(range.clone(), "");
        state.composer_ui.apply_edit(range.clone(), 0);
    }
    state.input_cursor = range.start.min(state.input.len());
    state
        .composer_attachments
        .retain(|attachment| attachment.is_referenced_by(&state.input));
    renumber_image_chips(state);
}

fn delete_current_char(state: &mut crate::app::AppState) {
    let cursor = crate::tui::composer::normalize_boundary(&state.input, state.input_cursor);
    let range = state
        .composer_ui
        .element_adjacent_to_delete(cursor)
        .unwrap_or_else(|| cursor..state.composer_ui.next_boundary(&state.input, cursor));
    if range.start < range.end {
        remove_images_in_range(state, &range);
        state.input.replace_range(range.clone(), "");
        state.composer_ui.apply_edit(range.clone(), 0);
    }
    state.input_cursor = range.start.min(state.input.len());
    state
        .composer_attachments
        .retain(|attachment| attachment.is_referenced_by(&state.input));
    renumber_image_chips(state);
}

fn insert_char(state: &mut crate::app::AppState, c: char) {
    state.input_cursor = crate::tui::composer::normalize_boundary(&state.input, state.input_cursor);
    let insertion = state.input_cursor..state.input_cursor;
    state.composer_ui.apply_edit(insertion, c.len_utf8());
    if state.input_cursor >= state.input.len() {
        state.input.push(c);
    } else {
        state.input.insert(state.input_cursor, c);
    }
    state.input_cursor += c.len_utf8();
}

fn insert_large_paste(state: &mut crate::app::AppState, payload: &str) {
    state.input_cursor = crate::tui::composer::normalize_boundary(&state.input, state.input_cursor);
    let marker = crate::tui::composer::large_paste_placeholder(payload.chars().count());
    let start = state.input_cursor;
    state.composer_ui.apply_edit(start..start, marker.len());
    state.input.insert_str(start, &marker);
    state.input_cursor += marker.len();
    state
        .composer_ui
        .register_large_paste(start..state.input_cursor, payload.to_string());
    state.status_message = Some(format!(
        "Collapsed pasted content ({} chars)",
        payload.chars().count()
    ));
}

fn register_pasted_path(state: &mut crate::app::AppState, start: usize, end: usize, cwd: &str) {
    if start >= end || end > state.input.len() {
        return;
    }
    let value = &state.input[start..end];
    if value.contains('\n') {
        return;
    }
    let candidates = [value, value.trim_end_matches(char::is_whitespace)];
    let Some((text, path, metadata)) = candidates.into_iter().find_map(|candidate| {
        if candidate.is_empty() {
            return None;
        }
        let decoded = decode_dropped_path(candidate);
        let path = std::path::Path::new(&decoded);
        let resolved = if path.is_absolute() {
            path.to_path_buf()
        } else {
            std::path::Path::new(cwd).join(path)
        };
        std::fs::symlink_metadata(&resolved)
            .ok()
            .map(|metadata| (candidate, resolved, metadata))
    }) else {
        return;
    };
    let chip_end = start + text.len();
    let kind = if metadata.file_type().is_file() {
        crate::tui::composer::AtomicKind::File
    } else if metadata.file_type().is_dir() {
        let workspace =
            std::fs::canonicalize(cwd).unwrap_or_else(|_| std::path::PathBuf::from(cwd));
        let resolved = std::fs::canonicalize(&path).unwrap_or(path);
        let outside_workspace = !resolved.starts_with(workspace);
        if outside_workspace {
            state.status_message =
                Some("Folder mentioned outside the workspace; use /add-dir to grant access".into());
        }
        crate::tui::composer::AtomicKind::Folder { outside_workspace }
    } else {
        return;
    };
    state
        .composer_ui
        .register_atomic(crate::tui::composer::AtomicElement {
            range: start..chip_end,
            kind,
        });
}

/// Finder and terminal emulators commonly paste a quoted or backslash-escaped
/// path. Decode only for metadata inspection; the composer keeps the exact
/// pasted spelling as its source text.
fn decode_dropped_path(value: &str) -> String {
    let value = if value.len() >= 2
        && ((value.starts_with('\'') && value.ends_with('\''))
            || (value.starts_with('"') && value.ends_with('"')))
    {
        &value[1..value.len() - 1]
    } else {
        value
    };
    let mut decoded = String::with_capacity(value.len());
    let mut characters = value.chars();
    while let Some(character) = characters.next() {
        if character == '\\' {
            if let Some(escaped) = characters.next() {
                decoded.push(escaped);
            } else {
                decoded.push(character);
            }
        } else {
            decoded.push(character);
        }
    }
    decoded
}

fn composer_move_vertical(state: &mut crate::app::AppState, direction: i8) -> bool {
    composer_move_rows(state, direction, true)
}

fn composer_move_rows(state: &mut crate::app::AppState, direction: i8, history: bool) -> bool {
    let layout = crate::tui::composer::ComposerLayout::new(
        &state.input,
        state.input_cursor,
        state.viewport_width.saturating_sub(2) as usize,
        2,
    );
    if let Some(cursor) = layout.move_vertical(direction, &mut state.composer_ui.preferred_column) {
        state.input_cursor = cursor;
        return true;
    }
    state.composer_ui.preferred_column = None;
    if !history {
        return false;
    }
    if direction < 0 {
        history_up(state)
    } else {
        history_down(state)
    }
}

fn history_up(state: &mut crate::app::AppState) -> bool {
    if state.input_history.is_empty() {
        return false;
    }
    if state.history_idx.is_none() {
        state.composer_ui.history_draft = Some(crate::tui::composer::HistoryDraft {
            text: state.input.clone(),
            cursor: state.input_cursor,
            atomic_elements: state.composer_ui.atomic_elements.clone(),
            attachments: state.composer_attachments.clone(),
            images: state.pasted_images.clone(),
        });
    }
    let idx = match state.history_idx {
        None => state.input_history.len().saturating_sub(1),
        Some(0) => 0,
        Some(i) => i - 1,
    };
    state.input = state.input_history[idx].clone();
    state.input_cursor = state.input.len();
    state.composer_ui.atomic_elements.clear();
    state.composer_attachments.clear();
    state.pasted_images.clear();
    state.history_idx = Some(idx);
    true
}

fn history_down(state: &mut crate::app::AppState) -> bool {
    match state.history_idx {
        Some(i) if i + 1 < state.input_history.len() => {
            state.input = state.input_history[i + 1].clone();
            state.input_cursor = state.input.len();
            state.composer_ui.atomic_elements.clear();
            state.composer_attachments.clear();
            state.pasted_images.clear();
            state.history_idx = Some(i + 1);
        }
        Some(_) => {
            if let Some(draft) = state.composer_ui.history_draft.take() {
                state.input = draft.text;
                state.input_cursor = draft.cursor.min(state.input.len());
                state.composer_ui.atomic_elements = draft.atomic_elements;
                state.composer_attachments = draft.attachments;
                state.pasted_images = draft.images;
            } else {
                state.input.clear();
                state.input_cursor = 0;
                state.composer_ui.atomic_elements.clear();
                state.composer_attachments.clear();
                state.pasted_images.clear();
            }
            state.history_idx = None;
        }
        None => {}
    }
    true
}

fn handle_workspace_trust_prompt(state: &mut crate::app::AppState, code: KeyCode) -> bool {
    match code {
        KeyCode::Char('y') | KeyCode::Char('Y') => {
            state.workspace_trust_prompt = false;
            state.pending_input_action = Some(crate::tui::commands::InputAction::TrustWorkspace);
            true
        }
        KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
            state.should_quit = true;
            true
        }
        _ => false,
    }
}

fn handle_model_picker(
    state: &mut crate::app::AppState,
    code: KeyCode,
    modifiers: KeyModifiers,
) -> bool {
    if state.model_picker_target == crate::app::ModelPickerTarget::PlanWorkflow
        && modifiers.contains(KeyModifiers::SHIFT)
        && matches!(code, KeyCode::Char('A' | 'a' | 'P' | 'p' | 'E' | 'e'))
    {
        state.status_message = Some("Use /provider to add or edit plan agent routes.".into());
        return true;
    }
    state.selected_model_idx = state
        .selected_model_idx
        .min(visible_model_count(state).saturating_sub(1));
    match code {
        KeyCode::Esc => {
            state.model_picker_open = false;
            state.plan_workflow_picker_action = None;
            state.model_picker_target = crate::app::ModelPickerTarget::Current;
        }
        KeyCode::Enter => {
            if matches!(
                state.model_picker_target,
                crate::app::ModelPickerTarget::Delegation
            ) && delegation_inherit_visible(state)
                && state.selected_model_idx == 0
            {
                state.pending_input_action =
                    Some(crate::tui::commands::InputAction::SaveDelegation(None));
                state.model_picker_open = false;
                state.model_picker_target = crate::app::ModelPickerTarget::Current;
                return true;
            }
            let visible = visible_model_rows(state);
            let model_index = state
                .selected_model_idx
                .saturating_sub(usize::from(delegation_inherit_visible(state)));
            if let Some(row) = visible.get(model_index) {
                let model = row.model.clone();
                state.pending_input_action = Some(match state.model_picker_target {
                    crate::app::ModelPickerTarget::Current => {
                        crate::tui::commands::InputAction::SelectModel(model)
                    }
                    crate::app::ModelPickerTarget::Review => {
                        crate::tui::commands::InputAction::SelectReviewModel(model)
                    }
                    crate::app::ModelPickerTarget::Delegation => {
                        crate::tui::commands::InputAction::SaveDelegation(Some(
                            crate::config::DelegationRoute {
                                provider: model.provider,
                                model: model.id,
                            },
                        ))
                    }
                    crate::app::ModelPickerTarget::MultiRun(candidate) => {
                        crate::tui::commands::InputAction::SelectMultiRunRoute { candidate, model }
                    }
                    crate::app::ModelPickerTarget::PlanWorkflow => {
                        crate::plan::select_workflow_model(state, model);
                        state.model_picker_open = false;
                        state.model_picker_target = crate::app::ModelPickerTarget::Current;
                        return true;
                    }
                });
                state.model_picker_open = false;
                state.model_picker_target = crate::app::ModelPickerTarget::Current;
            } else {
                state.status_message = Some("No matching models".into());
            }
        }
        KeyCode::Up => {
            state.selected_model_idx = crate::tui::selection::previous_wrap(
                state.selected_model_idx,
                visible_model_count(state),
            );
        }
        KeyCode::Down => {
            state.selected_model_idx = crate::tui::selection::next_wrap(
                state.selected_model_idx,
                visible_model_count(state),
            );
        }
        KeyCode::Home => {
            state.selected_model_idx = 0;
        }
        KeyCode::End => {
            state.selected_model_idx = visible_model_count(state).saturating_sub(1);
        }
        KeyCode::PageUp => {
            state.selected_model_idx = crate::tui::selection::page_up(state.selected_model_idx, 8);
        }
        KeyCode::PageDown => {
            state.selected_model_idx = crate::tui::selection::page_down(
                state.selected_model_idx,
                visible_model_count(state),
                8,
            );
        }
        KeyCode::Char('F') | KeyCode::Char('f') if modifiers.contains(KeyModifiers::SHIFT) => {
            if !matches!(
                state.model_picker_target,
                crate::app::ModelPickerTarget::Current
            ) {
                state.status_message =
                    Some("Favorites can be edited only in the current-model picker".into());
            } else if !state.model_preferences_store.writable() {
                state.status_message = Some("Model favorites are unavailable in bare mode".into());
            } else if let Some(model) = selected_picker_model(state) {
                state.pending_input_action = Some(
                    crate::tui::commands::InputAction::ToggleModelFavorite(model),
                );
            }
        }
        KeyCode::Char('A') | KeyCode::Char('a') if modifiers.contains(KeyModifiers::SHIFT) => {
            if matches!(
                state.model_picker_target,
                crate::app::ModelPickerTarget::Delegation
            ) {
                state.status_message = Some(
                    "Delegated routes use configured models. Use /provider to add one.".into(),
                );
                return true;
            }
            if matches!(
                state.model_picker_target,
                crate::app::ModelPickerTarget::MultiRun(_)
            ) {
                state.status_message = Some(
                    "Candidate routes are selection-only. Use /provider to edit models.".into(),
                );
                return true;
            }
            let request = selected_picker_model(state)
                .or_else(|| state.current_model.clone())
                .map_or(
                    crate::app::ProviderEditorRequest::AddProvider,
                    crate::app::ProviderEditorRequest::AddModel,
                );
            state.model_picker_open = false;
            state.pending_input_action = Some(
                crate::tui::commands::InputAction::OpenProviderEditor(request),
            );
        }
        KeyCode::Char('P') | KeyCode::Char('p') if modifiers.contains(KeyModifiers::SHIFT) => {
            if matches!(
                state.model_picker_target,
                crate::app::ModelPickerTarget::Delegation
            ) {
                state.status_message = Some(
                    "Delegated routes use configured providers. Use /provider to add one.".into(),
                );
                return true;
            }
            if matches!(
                state.model_picker_target,
                crate::app::ModelPickerTarget::MultiRun(_)
            ) {
                state.status_message = Some(
                    "Candidate routes are selection-only. Use /provider to edit providers.".into(),
                );
                return true;
            }
            state.model_picker_open = false;
            state.pending_input_action =
                Some(crate::tui::commands::InputAction::OpenProviderEditor(
                    crate::app::ProviderEditorRequest::AddProvider,
                ));
        }
        KeyCode::Char('E') | KeyCode::Char('e') if modifiers.contains(KeyModifiers::SHIFT) => {
            if matches!(
                state.model_picker_target,
                crate::app::ModelPickerTarget::Delegation
            ) {
                state.status_message =
                    Some("Use /provider to edit a delegated provider or model.".into());
                return true;
            }
            if matches!(
                state.model_picker_target,
                crate::app::ModelPickerTarget::MultiRun(_)
            ) {
                state.status_message = Some(
                    "Candidate routes are selection-only. Use /provider to edit models.".into(),
                );
                return true;
            }
            let selected = selected_picker_model(state);
            if let Some(model) = selected {
                state.model_picker_open = false;
                state.pending_input_action =
                    Some(crate::tui::commands::InputAction::OpenProviderEditor(
                        crate::app::ProviderEditorRequest::EditModel(model),
                    ));
            }
        }
        KeyCode::Char('R') | KeyCode::Char('r')
            if !modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                && (code == KeyCode::Char('R') || modifiers.contains(KeyModifiers::SHIFT)) =>
        {
            if !state.model_catalog_refreshing {
                state.model_catalog_refresh_provider = None;
                state.model_catalog_refresh_requested = true;
            }
        }
        KeyCode::Char(c) => {
            state.model_filter.push(c);
            state.selected_model_idx = 0;
        }
        KeyCode::Backspace => {
            state.model_filter.pop();
            state.selected_model_idx = 0;
        }
        _ => {}
    }
    true
}

fn handle_multi_run_manager(
    state: &mut crate::app::AppState,
    code: KeyCode,
    modifiers: KeyModifiers,
) -> bool {
    let confirmation = state
        .multi_run_manager
        .as_ref()
        .and_then(|manager| manager.confirmation.clone());
    if let Some(confirmation) = confirmation {
        match code {
            KeyCode::Esc => {
                if let Some(manager) = state.multi_run_manager.as_mut() {
                    manager.confirmation = None;
                    manager.notice = Some("Multi-run action cancelled".into());
                }
            }
            KeyCode::Left
            | KeyCode::Right
            | KeyCode::Up
            | KeyCode::Down
            | KeyCode::Tab
            | KeyCode::BackTab => {
                if let Some(manager) = state.multi_run_manager.as_mut() {
                    if let Some(confirmation) = manager.confirmation.as_mut() {
                        confirmation.confirm_selected = !confirmation.confirm_selected;
                    }
                }
            }
            KeyCode::Enter if confirmation.confirm_selected => {
                let action = match confirmation.action {
                    crate::app::MultiRunConfirmationAction::Start => {
                        crate::tui::commands::InputAction::StartMultiRun
                    }
                    crate::app::MultiRunConfirmationAction::Cancel => {
                        crate::tui::commands::InputAction::CancelMultiRun
                    }
                    crate::app::MultiRunConfirmationAction::Judge => {
                        crate::tui::commands::InputAction::JudgeMultiRun
                    }
                    crate::app::MultiRunConfirmationAction::Fuse => {
                        crate::tui::commands::InputAction::FuseMultiRun
                    }
                    crate::app::MultiRunConfirmationAction::Pick => {
                        let candidate = state
                            .multi_run_manager
                            .as_ref()
                            .and_then(|manager| manager.run.as_ref())
                            .and_then(|run| run.selected_candidate_id())
                            .unwrap_or(crate::multi_run::CandidateId(0));
                        crate::tui::commands::InputAction::PickMultiRun { candidate }
                    }
                };
                if let Some(manager) = state.multi_run_manager.as_mut() {
                    manager.confirmation = None;
                    manager.busy = true;
                    manager.error = None;
                }
                state.pending_input_action = Some(action);
            }
            KeyCode::Enter => {
                if let Some(manager) = state.multi_run_manager.as_mut() {
                    manager.confirmation = None;
                    manager.notice = Some("Multi-run action cancelled".into());
                }
            }
            _ => {}
        }
        return true;
    }
    let Some(manager) = state.multi_run_manager.as_mut() else {
        return true;
    };
    if manager.busy {
        return true;
    }
    manager.error = None;
    if manager.editing {
        match code {
            KeyCode::Esc => state.multi_run_manager = None,
            KeyCode::Up => {
                manager.candidate_count =
                    (manager.candidate_count + 1).min(crate::multi_run::MAX_CANDIDATES)
            }
            KeyCode::Down => {
                manager.candidate_count = manager
                    .candidate_count
                    .saturating_sub(1)
                    .max(crate::multi_run::DEFAULT_CANDIDATES)
            }
            KeyCode::Left if manager.cursor > 0 => {
                manager.cursor = previous_char_boundary(&manager.draft_request, manager.cursor)
            }
            KeyCode::Right if manager.cursor < manager.draft_request.len() => {
                manager.cursor = next_char_boundary(&manager.draft_request, manager.cursor)
            }
            KeyCode::Backspace if manager.cursor > 0 => {
                let previous = previous_char_boundary(&manager.draft_request, manager.cursor);
                manager
                    .draft_request
                    .replace_range(previous..manager.cursor, "");
                manager.cursor = previous;
            }
            KeyCode::Enter => {
                let request = manager.draft_request.clone();
                let count = manager.candidate_count;
                match crate::multi_run::MultiRunDefinition::build(
                    request,
                    count,
                    state.current_model.as_ref(),
                    &state.model_list,
                ) {
                    Ok(definition) => {
                        let mut run = crate::multi_run::MultiRunState::preview(
                            definition,
                            manager.context_snapshot.clone(),
                        );
                        run.apply_cost_estimates(&manager.pricing);
                        manager.run = Some(run);
                        manager.editing = false;
                        manager.notice = Some("Review routes, then press Shift+S".into());
                    }
                    Err(error) => manager.error = Some(error.to_string()),
                }
            }
            KeyCode::Char(character)
                if !modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                manager.draft_request.insert(manager.cursor, character);
                manager.cursor += character.len_utf8();
            }
            _ => {}
        }
        return true;
    }
    let Some(run) = manager.run.as_mut() else {
        manager.editing = true;
        return true;
    };
    match code {
        KeyCode::Esc => {
            if let Some(mut closed) = state.multi_run_manager.take() {
                state.multi_run_stashed = closed.run.take();
                state.status_message =
                    Some("Multi-run hidden; use /multi-run to reopen it in this process".into());
            }
        }
        KeyCode::Up => run.selected_idx = run.selected_idx.saturating_sub(1),
        KeyCode::Down => {
            run.selected_idx = run
                .selected_idx
                .saturating_add(1)
                .min(run.candidates.len().saturating_sub(1))
        }
        KeyCode::Enter if run.status == crate::multi_run::MultiRunStatus::Preview => {
            if let Some(candidate) = run.candidates.get(run.selected_idx) {
                state.model_picker_target =
                    crate::app::ModelPickerTarget::MultiRun(candidate.definition.id);
                state.model_picker_open = true;
                state.model_filter.clear();
                state.selected_model_idx = state
                    .model_list
                    .iter()
                    .position(|model| {
                        model.provider == candidate.definition.route.provider
                            && model.id == candidate.definition.route.model
                    })
                    .unwrap_or(0);
                if !state.model_catalog_loaded {
                    state.model_catalog_refresh_provider = None;
                    state.model_catalog_refresh_requested = true;
                }
            }
        }
        KeyCode::Enter
            if matches!(
                run.status,
                crate::multi_run::MultiRunStatus::ReadyToJudge
                    | crate::multi_run::MultiRunStatus::Judged
                    | crate::multi_run::MultiRunStatus::Complete
            ) && run
                .selected_candidate_id()
                .is_some_and(|id| run.candidate_is_pickable(id)) =>
        {
            manager.confirmation = Some(crate::app::MultiRunConfirmation {
                action: crate::app::MultiRunConfirmationAction::Pick,
                confirm_selected: false,
            });
        }
        KeyCode::Char('S' | 's')
            if modifiers.contains(KeyModifiers::SHIFT)
                && run.status == crate::multi_run::MultiRunStatus::Preview =>
        {
            manager.confirmation = Some(crate::app::MultiRunConfirmation {
                action: crate::app::MultiRunConfirmationAction::Start,
                confirm_selected: false,
            });
        }
        KeyCode::Char('C' | 'c')
            if modifiers.contains(KeyModifiers::SHIFT)
                && matches!(
                    run.status,
                    crate::multi_run::MultiRunStatus::CreatingWorktrees
                        | crate::multi_run::MultiRunStatus::Running
                ) =>
        {
            manager.confirmation = Some(crate::app::MultiRunConfirmation {
                action: crate::app::MultiRunConfirmationAction::Cancel,
                confirm_selected: false,
            });
        }
        KeyCode::Char('R' | 'r') if modifiers.contains(KeyModifiers::SHIFT) => {
            manager.busy = true;
            state.pending_input_action =
                Some(crate::tui::commands::InputAction::RefreshMultiRunEvidence);
        }
        KeyCode::Char('J' | 'j')
            if modifiers.contains(KeyModifiers::SHIFT)
                && run.status == crate::multi_run::MultiRunStatus::ReadyToJudge =>
        {
            manager.confirmation = Some(crate::app::MultiRunConfirmation {
                action: crate::app::MultiRunConfirmationAction::Judge,
                confirm_selected: false,
            });
        }
        KeyCode::Char('F' | 'f')
            if modifiers.contains(KeyModifiers::SHIFT)
                && run.status == crate::multi_run::MultiRunStatus::Judged
                && run.judgment_is_fresh() =>
        {
            manager.confirmation = Some(crate::app::MultiRunConfirmation {
                action: crate::app::MultiRunConfirmationAction::Fuse,
                confirm_selected: false,
            });
        }
        KeyCode::Char('A' | 'a')
            if modifiers.contains(KeyModifiers::SHIFT)
                && run
                    .candidates
                    .get(run.selected_idx)
                    .is_some_and(|candidate| {
                        candidate.status == crate::multi_run::CandidateStatus::WaitingApproval
                    }) =>
        {
            let candidate = run.candidates[run.selected_idx].definition.id;
            state.pending_input_action =
                Some(crate::tui::commands::InputAction::ResolveMultiRunApproval {
                    candidate,
                    approved: true,
                });
        }
        KeyCode::Char('D' | 'd')
            if modifiers.contains(KeyModifiers::SHIFT)
                && run
                    .candidates
                    .get(run.selected_idx)
                    .is_some_and(|candidate| {
                        candidate.status == crate::multi_run::CandidateStatus::WaitingApproval
                    }) =>
        {
            let candidate = run.candidates[run.selected_idx].definition.id;
            state.pending_input_action =
                Some(crate::tui::commands::InputAction::ResolveMultiRunApproval {
                    candidate,
                    approved: false,
                });
        }
        _ => {}
    }
    true
}

pub fn open_model_picker(state: &mut crate::app::AppState) {
    state.model_picker_target = crate::app::ModelPickerTarget::Current;
    state.model_picker_open = true;
    state.model_filter.clear();
    state.selected_model_idx = state
        .current_model
        .as_ref()
        .and_then(|current| {
            visible_model_rows(state)
                .iter()
                .position(|row| &row.model == current)
        })
        .unwrap_or(0);
    if !state.model_catalog_loaded {
        state.model_catalog_refresh_provider = None;
        state.model_catalog_refresh_requested = true;
    }
}

pub fn open_review_model_picker(state: &mut crate::app::AppState, selected: Option<&ModelInfo>) {
    state.model_picker_target = crate::app::ModelPickerTarget::Review;
    state.model_picker_open = true;
    state.model_filter.clear();
    state.selected_model_idx = selected
        .and_then(|selected| {
            visible_model_rows(state)
                .iter()
                .position(|row| &row.model == selected)
        })
        .unwrap_or(0);
    if !state.model_catalog_loaded {
        state.model_catalog_refresh_provider = None;
        state.model_catalog_refresh_requested = true;
    }
}

pub fn open_delegation_model_picker(
    state: &mut crate::app::AppState,
    selected: Option<&crate::config::DelegationRoute>,
    configured: &[crate::config::DelegationRoute],
) {
    state.model_picker_target = crate::app::ModelPickerTarget::Delegation;
    state.model_picker_open = true;
    state.model_filter.clear();
    state.delegation_model_routes = configured
        .iter()
        .map(|route| (route.provider.clone(), route.model.clone()))
        .collect();
    state.selected_model_idx = selected
        .and_then(|selected| {
            visible_model_rows(state).iter().position(|row| {
                row.model.provider == selected.provider && row.model.id == selected.model
            })
        })
        .map_or(0, |index| index + 1);
    if !state.model_catalog_loaded {
        state.model_catalog_refresh_provider = None;
        state.model_catalog_refresh_requested = true;
    }
}

pub fn model_matches_filter(model: &ModelInfo, filter_lower: &str) -> bool {
    crate::model_preferences::model_matches_filter(model, filter_lower)
}

pub fn visible_model_rows(
    state: &crate::app::AppState,
) -> Vec<crate::model_preferences::ModelPickerRow> {
    let mut rows = crate::model_preferences::picker_rows(
        &state.model_list,
        &state.model_preferences,
        &state.model_filter,
    );
    if matches!(
        state.model_picker_target,
        crate::app::ModelPickerTarget::Delegation
    ) {
        rows.retain(|row| {
            state
                .delegation_model_routes
                .contains(&(row.model.provider.clone(), row.model.id.clone()))
        });
    }
    rows
}

fn visible_model_count(state: &crate::app::AppState) -> usize {
    visible_model_rows(state).len() + usize::from(delegation_inherit_visible(state))
}

pub(crate) fn selected_picker_model(state: &crate::app::AppState) -> Option<ModelInfo> {
    let index = state
        .selected_model_idx
        .min(visible_model_count(state).saturating_sub(1))
        .checked_sub(usize::from(delegation_inherit_visible(state)))?;
    visible_model_rows(state)
        .get(index)
        .map(|row| row.model.clone())
}

pub fn delegation_inherit_visible(state: &crate::app::AppState) -> bool {
    if !matches!(
        state.model_picker_target,
        crate::app::ModelPickerTarget::Delegation
    ) {
        return false;
    }
    let filter = state.model_filter.trim().to_ascii_lowercase();
    filter.is_empty() || "same as current agent inherit parent default".contains(filter.as_str())
}

fn queue_scoped_model_cycle(
    state: &mut crate::app::AppState,
    models: &[ModelInfo],
    empty_message: &str,
) {
    if models.is_empty() {
        state.status_message = Some(empty_message.into());
        return;
    }
    let next = state
        .current_model
        .as_ref()
        .and_then(|current| models.iter().position(|model| model == current))
        .map_or(0, |index| (index + 1) % models.len());
    state.pending_input_action = Some(crate::tui::commands::InputAction::SelectModel(
        models[next].clone(),
    ));
}

pub fn open_provider_manager(
    state: &mut crate::app::AppState,
    entries: Vec<crate::config::ProviderManagementEntry>,
    filter: String,
) {
    let current_provider = state
        .current_model
        .as_ref()
        .map(|model| model.provider.as_str());
    let mut entries = entries;
    entries.sort_by(|left, right| {
        let left_current = current_provider == Some(left.id.as_str());
        let right_current = current_provider == Some(right.id.as_str());
        right_current
            .cmp(&left_current)
            .then_with(|| provider_display_rank(&left.id).cmp(&provider_display_rank(&right.id)))
            .then_with(|| left.id.cmp(&right.id))
    });
    let selected_provider_idx = entries
        .iter()
        .filter(|entry| provider_matches_filter(entry, &filter.to_ascii_lowercase()))
        .position(|entry| current_provider == Some(entry.id.as_str()))
        .unwrap_or(0);
    state.provider_manager = Some(crate::app::ProviderManagerState {
        view: crate::app::ProviderManagerView::Providers,
        providers: entries,
        provider_filter: filter,
        selected_provider_idx,
        model_filter: String::new(),
        selected_model_idx: 0,
        template_filter: String::new(),
        selected_template_idx: 0,
        delete_confirmation: None,
        busy: false,
        error: None,
    });
}

pub fn open_provider_setup(
    state: &mut crate::app::AppState,
    entries: Vec<crate::config::ProviderManagementEntry>,
    filter: String,
) {
    open_provider_manager(state, entries, filter);
    if let Some(manager) = state.provider_manager.as_mut() {
        manager.view = crate::app::ProviderManagerView::SetupProviders;
    }
}

pub fn open_provider_discovery(state: &mut crate::app::AppState) {
    state.provider_manager = None;
    state.model_picker_open = false;
    state.provider_discovery = Some(crate::app::ProviderDiscoveryState {
        candidates: Vec::new(),
        selected_idx: 0,
        scanning: true,
        error: None,
    });
    state.provider_discovery_requested = true;
}

fn handle_provider_discovery(
    state: &mut crate::app::AppState,
    code: KeyCode,
    modifiers: KeyModifiers,
) -> bool {
    match code {
        KeyCode::Esc => {
            state.provider_discovery = None;
            state.provider_discovery_requested = false;
            state.provider_discovery_generation =
                state.provider_discovery_generation.wrapping_add(1);
        }
        KeyCode::Char('R') | KeyCode::Char('r') if modifiers.contains(KeyModifiers::SHIFT) => {
            if let Some(discovery) = state.provider_discovery.as_mut() {
                discovery.candidates.clear();
                discovery.selected_idx = 0;
                discovery.scanning = true;
                discovery.error = None;
                state.provider_discovery_requested = true;
            }
        }
        KeyCode::Enter => {
            if let Some(candidate) = state
                .provider_discovery
                .as_ref()
                .filter(|discovery| !discovery.scanning)
                .and_then(|discovery| discovery.candidates.get(discovery.selected_idx))
                .cloned()
            {
                state.pending_input_action =
                    Some(crate::tui::commands::InputAction::OpenProviderEditor(
                        crate::app::ProviderEditorRequest::AddDiscoveredProvider(candidate),
                    ));
            }
        }
        KeyCode::Up => {
            if let Some(discovery) = state.provider_discovery.as_mut() {
                discovery.selected_idx = discovery.selected_idx.saturating_sub(1);
            }
        }
        KeyCode::Down => {
            if let Some(discovery) = state.provider_discovery.as_mut() {
                discovery.selected_idx = discovery
                    .selected_idx
                    .saturating_add(1)
                    .min(discovery.candidates.len().saturating_sub(1));
            }
        }
        KeyCode::Home => {
            if let Some(discovery) = state.provider_discovery.as_mut() {
                discovery.selected_idx = 0;
            }
        }
        KeyCode::End => {
            if let Some(discovery) = state.provider_discovery.as_mut() {
                discovery.selected_idx = discovery.candidates.len().saturating_sub(1);
            }
        }
        KeyCode::PageUp => {
            if let Some(discovery) = state.provider_discovery.as_mut() {
                discovery.selected_idx = discovery.selected_idx.saturating_sub(8);
            }
        }
        KeyCode::PageDown => {
            if let Some(discovery) = state.provider_discovery.as_mut() {
                discovery.selected_idx = discovery
                    .selected_idx
                    .saturating_add(8)
                    .min(discovery.candidates.len().saturating_sub(1));
            }
        }
        _ => {}
    }
    true
}

pub fn refresh_provider_manager_entries(
    state: &mut crate::app::AppState,
    entries: Vec<crate::config::ProviderManagementEntry>,
    selected_provider: Option<&str>,
) {
    let Some(manager) = state.provider_manager.as_mut() else {
        return;
    };
    let current_provider = state
        .current_model
        .as_ref()
        .map(|model| model.provider.as_str());
    let mut entries = entries;
    entries.sort_by(|left, right| {
        let left_current = current_provider == Some(left.id.as_str());
        let right_current = current_provider == Some(right.id.as_str());
        right_current
            .cmp(&left_current)
            .then_with(|| provider_display_rank(&left.id).cmp(&provider_display_rank(&right.id)))
            .then_with(|| left.id.cmp(&right.id))
    });
    manager.providers = entries;
    manager.busy = false;
    manager.delete_confirmation = None;
    manager.error = None;
    let target = selected_provider.or(current_provider);
    let filter = manager.provider_filter.to_ascii_lowercase();
    manager.selected_provider_idx = manager
        .providers
        .iter()
        .filter(|entry| provider_matches_filter(entry, &filter))
        .position(|entry| target == Some(entry.id.as_str()))
        .unwrap_or(0);
}

fn handle_provider_manager(
    state: &mut crate::app::AppState,
    code: KeyCode,
    modifiers: KeyModifiers,
) -> bool {
    if state.provider_check_running.is_some() {
        if code == KeyCode::Esc {
            state.pending_input_action =
                Some(crate::tui::commands::InputAction::CancelProviderCheck);
        }
        return true;
    }
    if state
        .provider_manager
        .as_ref()
        .is_some_and(|manager| manager.busy)
    {
        return true;
    }
    if state
        .provider_manager
        .as_ref()
        .and_then(|manager| manager.delete_confirmation.as_ref())
        .is_some()
    {
        return handle_provider_delete_confirmation(state, code);
    }
    let view = state
        .provider_manager
        .as_ref()
        .map(|manager| manager.view.clone());
    match view {
        Some(crate::app::ProviderManagerView::Providers) => {
            handle_provider_list(state, code, modifiers)
        }
        Some(crate::app::ProviderManagerView::Models { provider }) => {
            handle_provider_models(state, &provider, code, modifiers)
        }
        Some(crate::app::ProviderManagerView::Templates { return_to }) => {
            handle_provider_templates(state, return_to, code, modifiers)
        }
        Some(crate::app::ProviderManagerView::SetupProviders) => {
            handle_provider_setup_list(state, code, modifiers)
        }
        Some(crate::app::ProviderManagerView::SetupProvider { provider }) => {
            handle_provider_setup_provider(state, &provider, code, modifiers)
        }
        Some(crate::app::ProviderManagerView::SetupFinish) => {
            handle_provider_setup_finish(state, code)
        }
        None => false,
    }
}

fn handle_provider_setup_list(
    state: &mut crate::app::AppState,
    code: KeyCode,
    modifiers: KeyModifiers,
) -> bool {
    let selected = selected_provider_entry(state).cloned();
    let has_passing_provider = !checked_provider_models(state).is_empty();
    let Some(manager) = state.provider_manager.as_mut() else {
        return false;
    };
    manager.error = None;
    match code {
        KeyCode::Esc => state.provider_manager = None,
        KeyCode::Enter => {
            if let Some(entry) = selected {
                manager.view =
                    crate::app::ProviderManagerView::SetupProvider { provider: entry.id };
            } else {
                manager.error = Some("No matching providers".into());
            }
        }
        KeyCode::Up => {
            manager.selected_provider_idx = crate::tui::selection::previous_wrap(
                manager.selected_provider_idx,
                visible_provider_count(manager),
            )
        }
        KeyCode::Down => {
            manager.selected_provider_idx = crate::tui::selection::next_wrap(
                manager.selected_provider_idx,
                visible_provider_count(manager),
            );
        }
        KeyCode::Home => manager.selected_provider_idx = 0,
        KeyCode::End => {
            manager.selected_provider_idx = visible_provider_count(manager).saturating_sub(1)
        }
        KeyCode::PageUp => {
            manager.selected_provider_idx =
                crate::tui::selection::page_up(manager.selected_provider_idx, 8)
        }
        KeyCode::PageDown => {
            manager.selected_provider_idx = crate::tui::selection::page_down(
                manager.selected_provider_idx,
                visible_provider_count(manager),
                8,
            );
        }
        KeyCode::Char('T') | KeyCode::Char('t') if modifiers.contains(KeyModifiers::SHIFT) => {
            if let Some(entry) = selected {
                state.pending_input_action =
                    Some(crate::tui::commands::InputAction::CheckProvider(entry.id));
            }
        }
        KeyCode::Char('E') | KeyCode::Char('e') if modifiers.contains(KeyModifiers::SHIFT) => {
            if let Some(entry) = selected {
                state.pending_input_action =
                    Some(crate::tui::commands::InputAction::OpenProviderEditor(
                        crate::app::ProviderEditorRequest::EditProvider(entry.id),
                    ));
            }
        }
        KeyCode::Char('A') | KeyCode::Char('a') if modifiers.contains(KeyModifiers::SHIFT) => {
            state.pending_input_action =
                Some(crate::tui::commands::InputAction::OpenProviderEditor(
                    crate::app::ProviderEditorRequest::AddProvider,
                ));
        }
        KeyCode::Char('O') | KeyCode::Char('o') if modifiers.contains(KeyModifiers::SHIFT) => {
            state.pending_input_action =
                Some(crate::tui::commands::InputAction::OpenProviderEditor(
                    crate::app::ProviderEditorRequest::AddOpenAiProvider,
                ));
        }
        KeyCode::Char('P') | KeyCode::Char('p') if modifiers.contains(KeyModifiers::SHIFT) => {
            manager.view = crate::app::ProviderManagerView::Templates {
                return_to: crate::app::ProviderTemplateReturn::SetupProviders,
            };
            manager.template_filter.clear();
            manager.selected_template_idx = 0;
        }
        KeyCode::Char('D') | KeyCode::Char('d') if modifiers.contains(KeyModifiers::SHIFT) => {
            if let Some(entry) = selected {
                state.pending_input_action = Some(
                    crate::tui::commands::InputAction::RequestDeleteProvider(entry.id),
                );
            }
        }
        KeyCode::Char('F') | KeyCode::Char('f') if modifiers.contains(KeyModifiers::SHIFT) => {
            if !has_passing_provider {
                manager.error = Some("Test at least one working provider before finishing".into());
            } else {
                manager.view = crate::app::ProviderManagerView::SetupFinish;
                manager.selected_model_idx = 0;
            }
        }
        KeyCode::Char(character)
            if !modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
        {
            manager.provider_filter.push(character);
            manager.selected_provider_idx = 0;
        }
        KeyCode::Backspace => {
            manager.provider_filter.pop();
            manager.selected_provider_idx = 0;
        }
        _ => {}
    }
    true
}

fn handle_provider_setup_provider(
    state: &mut crate::app::AppState,
    provider: &str,
    code: KeyCode,
    modifiers: KeyModifiers,
) -> bool {
    let fallback_context = provider_models(state, provider).first().copied().cloned();
    let Some(manager) = state.provider_manager.as_mut() else {
        return false;
    };
    manager.error = None;
    match code {
        KeyCode::Esc => manager.view = crate::app::ProviderManagerView::SetupProviders,
        KeyCode::Char('T') | KeyCode::Char('t') if modifiers.contains(KeyModifiers::SHIFT) => {
            state.pending_input_action = Some(crate::tui::commands::InputAction::CheckProvider(
                provider.to_string(),
            ));
        }
        KeyCode::Char('E') | KeyCode::Char('e') if modifiers.contains(KeyModifiers::SHIFT) => {
            state.pending_input_action =
                Some(crate::tui::commands::InputAction::OpenProviderEditor(
                    crate::app::ProviderEditorRequest::EditProvider(provider.to_string()),
                ));
        }
        KeyCode::Char('A') | KeyCode::Char('a') if modifiers.contains(KeyModifiers::SHIFT) => {
            let context = fallback_context.unwrap_or_else(|| ModelInfo {
                id: String::new(),
                provider: provider.to_string(),
                display_name: String::new(),
            });
            state.pending_input_action =
                Some(crate::tui::commands::InputAction::OpenProviderEditor(
                    crate::app::ProviderEditorRequest::AddModel(context),
                ));
        }
        KeyCode::Char('R') | KeyCode::Char('r')
            if !modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                && (code == KeyCode::Char('R') || modifiers.contains(KeyModifiers::SHIFT))
                && !state.model_catalog_refreshing =>
        {
            state.model_catalog_refresh_provider = Some(provider.to_string());
            state.model_catalog_refresh_requested = true;
        }
        _ => {}
    }
    true
}

fn handle_provider_setup_finish(state: &mut crate::app::AppState, code: KeyCode) -> bool {
    let passing = checked_provider_models(state);
    let Some(manager) = state.provider_manager.as_mut() else {
        return false;
    };
    manager.error = None;
    match code {
        KeyCode::Esc => manager.view = crate::app::ProviderManagerView::SetupProviders,
        KeyCode::Up => manager.selected_model_idx = manager.selected_model_idx.saturating_sub(1),
        KeyCode::Down => {
            if manager.selected_model_idx.saturating_add(1) < passing.len() {
                manager.selected_model_idx += 1;
            }
        }
        KeyCode::Home => manager.selected_model_idx = 0,
        KeyCode::End => manager.selected_model_idx = passing.len().saturating_sub(1),
        KeyCode::Enter => {
            if let Some(model) = passing.get(manager.selected_model_idx).cloned() {
                manager.busy = true;
                state.pending_input_action = Some(
                    crate::tui::commands::InputAction::SelectCheckedProvider(model),
                );
            } else {
                manager.error = Some("No working providers are available".into());
            }
        }
        _ => {}
    }
    true
}

fn checked_provider_models(state: &crate::app::AppState) -> Vec<ModelInfo> {
    let Some(manager) = state.provider_manager.as_ref() else {
        return Vec::new();
    };
    manager
        .providers
        .iter()
        .filter_map(|entry| {
            state
                .provider_checks
                .get(&entry.id)
                .and_then(crate::provider_probe::ProviderCheckStatus::working_model)
                .map(|model| ModelInfo {
                    id: model.to_string(),
                    provider: entry.id.clone(),
                    display_name: model.to_string(),
                })
        })
        .collect()
}

fn handle_provider_list(
    state: &mut crate::app::AppState,
    code: KeyCode,
    modifiers: KeyModifiers,
) -> bool {
    let selected = selected_provider_entry(state).cloned();
    let selected_model_idx = selected.as_ref().map_or(0, |entry| {
        provider_models(state, &entry.id)
            .iter()
            .position(|model| state.current_model.as_ref() == Some(*model))
            .unwrap_or(0)
    });
    let Some(manager) = state.provider_manager.as_mut() else {
        return false;
    };
    manager.error = None;
    match code {
        KeyCode::Esc => state.provider_manager = None,
        KeyCode::Enter => {
            if let Some(entry) = selected {
                if let Some(provider) =
                    crate::provider_connect::FirstClassProvider::for_id(&entry.id)
                {
                    if !entry.connected {
                        begin_provider_auth(state, provider);
                        return true;
                    }
                }
                manager.view = crate::app::ProviderManagerView::Models {
                    provider: entry.id.clone(),
                };
                manager.model_filter.clear();
                manager.selected_model_idx = selected_model_idx;
                if entry.configured && !state.model_catalog_provider_status.contains_key(&entry.id)
                {
                    state.model_catalog_refresh_provider = Some(entry.id);
                    state.model_catalog_refresh_requested = true;
                }
            } else {
                manager.error = Some("No matching providers".into());
            }
        }
        KeyCode::Up => {
            manager.selected_provider_idx = crate::tui::selection::previous_wrap(
                manager.selected_provider_idx,
                visible_provider_count(manager),
            )
        }
        KeyCode::Down => {
            manager.selected_provider_idx = crate::tui::selection::next_wrap(
                manager.selected_provider_idx,
                visible_provider_count(manager),
            );
        }
        KeyCode::Home => manager.selected_provider_idx = 0,
        KeyCode::End => {
            manager.selected_provider_idx = visible_provider_count(manager).saturating_sub(1)
        }
        KeyCode::PageUp => {
            manager.selected_provider_idx =
                crate::tui::selection::page_up(manager.selected_provider_idx, 8)
        }
        KeyCode::PageDown => {
            manager.selected_provider_idx = crate::tui::selection::page_down(
                manager.selected_provider_idx,
                visible_provider_count(manager),
                8,
            );
        }
        KeyCode::Char('A') | KeyCode::Char('a') if modifiers.contains(KeyModifiers::SHIFT) => {
            state.pending_input_action =
                Some(crate::tui::commands::InputAction::OpenProviderEditor(
                    crate::app::ProviderEditorRequest::AddProvider,
                ));
        }
        KeyCode::Char('O') | KeyCode::Char('o') if modifiers.contains(KeyModifiers::SHIFT) => {
            state.pending_input_action =
                Some(crate::tui::commands::InputAction::OpenProviderEditor(
                    crate::app::ProviderEditorRequest::AddOpenAiProvider,
                ));
        }
        KeyCode::Char('P') | KeyCode::Char('p') if modifiers.contains(KeyModifiers::SHIFT) => {
            manager.view = crate::app::ProviderManagerView::Templates {
                return_to: crate::app::ProviderTemplateReturn::Providers,
            };
            manager.template_filter.clear();
            manager.selected_template_idx = 0;
        }
        KeyCode::Char('E') | KeyCode::Char('e') if modifiers.contains(KeyModifiers::SHIFT) => {
            if let Some(entry) = selected {
                state.pending_input_action =
                    Some(crate::tui::commands::InputAction::OpenProviderEditor(
                        crate::app::ProviderEditorRequest::EditProvider(entry.id),
                    ));
            }
        }
        KeyCode::Char('D') | KeyCode::Char('d') if modifiers.contains(KeyModifiers::SHIFT) => {
            if let Some(entry) = selected {
                state.pending_input_action = Some(
                    crate::tui::commands::InputAction::RequestDeleteProvider(entry.id),
                );
            }
        }
        KeyCode::Char('L') | KeyCode::Char('l') if modifiers.contains(KeyModifiers::SHIFT) => {
            if let Some(provider) = selected
                .as_ref()
                .and_then(|entry| crate::provider_connect::FirstClassProvider::for_id(&entry.id))
            {
                begin_provider_auth(state, provider);
                return true;
            }
        }
        KeyCode::Char('R') | KeyCode::Char('r')
            if !modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                && (code == KeyCode::Char('R') || modifiers.contains(KeyModifiers::SHIFT)) =>
        {
            if !state.model_catalog_refreshing {
                if let Some(entry) = selected.filter(|entry| entry.configured) {
                    state.model_catalog_refresh_provider = Some(entry.id);
                    state.model_catalog_refresh_requested = true;
                } else {
                    manager.error = Some("Connect a provider before refreshing its models".into());
                }
            }
        }
        KeyCode::Char(character)
            if !modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
        {
            manager.provider_filter.push(character);
            manager.selected_provider_idx = 0;
        }
        KeyCode::Backspace => {
            manager.provider_filter.pop();
            manager.selected_provider_idx = 0;
        }
        _ => {}
    }
    true
}

pub(crate) fn begin_provider_auth(
    state: &mut crate::app::AppState,
    provider: crate::provider_connect::FirstClassProvider,
) {
    state.provider_auth_generation = state.provider_auth_generation.wrapping_add(1);
    let saved_mimo_region = (provider == crate::provider_connect::FirstClassProvider::Mimo)
        .then(|| {
            state.provider_manager.as_ref().and_then(|manager| {
                manager
                    .providers
                    .iter()
                    .find(|entry| entry.id == provider.id() && entry.connected)
                    .and_then(|entry| {
                        crate::pricing::MimoRegion::from_token_plan_url(&entry.base_url)
                    })
            })
        })
        .flatten();
    let direct = matches!(
        provider,
        crate::provider_connect::FirstClassProvider::DeepSeek
            | crate::provider_connect::FirstClassProvider::OpenAi
    );
    let prompt = match provider {
        crate::provider_connect::FirstClassProvider::DeepSeek => "Paste your DeepSeek API key",
        crate::provider_connect::FirstClassProvider::OpenAi => "Paste your OpenAI API key",
        crate::provider_connect::FirstClassProvider::Mimo if saved_mimo_region.is_some() => {
            "Reuse the saved Token Plan credential, authorize in a browser, or enter a key"
        }
        crate::provider_connect::FirstClassProvider::Mimo => {
            "Choose browser authorization or a manual Token Plan key"
        }
        crate::provider_connect::FirstClassProvider::OpenAiCodex => {
            "Preparing OpenAI authorization…"
        }
        crate::provider_connect::FirstClassProvider::OpenAiChatGpt => {
            "Preparing ChatGPT plan authorization…"
        }
        crate::provider_connect::FirstClassProvider::XaiOAuth => "Preparing xAI sign-in…",
    };
    let bare = !state.run_capabilities.config_writes;
    state.provider_auth = Some(crate::app::ProviderAuthState {
        provider,
        stage: if provider == crate::provider_connect::FirstClassProvider::Mimo {
            crate::app::ProviderAuthStage::MethodPicker
        } else if direct {
            crate::app::ProviderAuthStage::SecretInput
        } else {
            crate::app::ProviderAuthStage::Starting
        },
        url: None,
        code: None,
        prompt: prompt.into(),
        input: crate::provider_secrets::SecretValue::default(),
        cursor: 0,
        metadata_input: String::new(),
        metadata_cursor: 0,
        selected_index: 0,
        mimo_method: None,
        saved_mimo_region,
        mimo_region: None,
        mimo_tier: None,
        mimo_term: None,
        billing: None,
        error: None,
        bare,
        generation: state.provider_auth_generation,
    });
    if !direct && provider != crate::provider_connect::FirstClassProvider::Mimo && !bare {
        state.pending_input_action = Some(crate::tui::commands::InputAction::StartProviderAuth(
            provider,
        ));
    }
}

fn provider_display_rank(provider: &str) -> usize {
    [
        "mimo",
        "openai-codex",
        "openai-chatgpt",
        "xai-oauth",
        "deepseek",
        "openai",
    ]
    .iter()
    .position(|candidate| *candidate == provider)
    .unwrap_or(usize::MAX)
}

fn handle_provider_auth(
    state: &mut crate::app::AppState,
    code: KeyCode,
    modifiers: KeyModifiers,
) -> bool {
    let Some(auth) = state.provider_auth.as_mut() else {
        return false;
    };
    match code {
        KeyCode::Esc => {
            state.pending_input_action =
                Some(crate::tui::commands::InputAction::CancelProviderAuth);
            state.provider_auth = None;
        }
        KeyCode::Up
            if matches!(
                auth.stage,
                crate::app::ProviderAuthStage::MethodPicker
                    | crate::app::ProviderAuthStage::RegionPicker
                    | crate::app::ProviderAuthStage::PlanPicker
                    | crate::app::ProviderAuthStage::TermPicker
            ) =>
        {
            auth.selected_index = auth.selected_index.saturating_sub(1);
        }
        KeyCode::Down
            if matches!(
                auth.stage,
                crate::app::ProviderAuthStage::MethodPicker
                    | crate::app::ProviderAuthStage::RegionPicker
                    | crate::app::ProviderAuthStage::PlanPicker
                    | crate::app::ProviderAuthStage::TermPicker
            ) =>
        {
            let count = match auth.stage {
                crate::app::ProviderAuthStage::MethodPicker => auth.mimo_method_options().len(),
                crate::app::ProviderAuthStage::RegionPicker => {
                    crate::pricing::MimoRegion::ALL.len()
                }
                crate::app::ProviderAuthStage::PlanPicker => {
                    crate::pricing::MimoPlanTier::ALL.len()
                }
                crate::app::ProviderAuthStage::TermPicker => {
                    crate::pricing::MimoPlanTerm::ALL.len()
                }
                _ => 0,
            };
            auth.selected_index = auth
                .selected_index
                .saturating_add(1)
                .min(count.saturating_sub(1));
        }
        KeyCode::Enter if auth.stage == crate::app::ProviderAuthStage::MethodPicker => {
            if let Some(method) = auth.mimo_method_options().get(auth.selected_index).copied() {
                auth.mimo_method = Some(method);
                match method {
                    crate::app::MimoSetupMethod::SavedTokenPlan => {
                        auth.mimo_region = auth.saved_mimo_region;
                        auth.stage = crate::app::ProviderAuthStage::PlanPicker;
                        auth.selected_index = 0;
                        auth.prompt = "Select the tier for the saved Token Plan credential".into();
                    }
                    crate::app::MimoSetupMethod::Browser => {
                        auth.mimo_region = None;
                        auth.stage = crate::app::ProviderAuthStage::Starting;
                        auth.prompt = if auth.bare {
                            "Browser authorization will remain memory-only; press Enter to continue"
                                .into()
                        } else {
                            "Preparing Xiaomi browser authorization…".into()
                        };
                        if !auth.bare {
                            state.pending_input_action = Some(
                                crate::tui::commands::InputAction::StartProviderAuth(auth.provider),
                            );
                        }
                    }
                    crate::app::MimoSetupMethod::ManualTokenPlan => {
                        auth.mimo_region = None;
                        auth.stage = crate::app::ProviderAuthStage::RegionPicker;
                        auth.selected_index = 0;
                        auth.prompt =
                            "Select the region shown on your Xiaomi Token Plan page".into();
                    }
                }
            }
        }
        KeyCode::Enter if auth.stage == crate::app::ProviderAuthStage::RegionPicker => {
            auth.mimo_region = crate::pricing::MimoRegion::ALL
                .get(auth.selected_index)
                .copied();
            auth.stage = crate::app::ProviderAuthStage::PlanPicker;
            auth.selected_index = 0;
            auth.prompt = "Select your Token Plan tier".into();
        }
        KeyCode::Enter if auth.stage == crate::app::ProviderAuthStage::PlanPicker => {
            auth.mimo_tier = crate::pricing::MimoPlanTier::ALL
                .get(auth.selected_index)
                .copied();
            auth.stage = crate::app::ProviderAuthStage::TermPicker;
            auth.selected_index = 0;
            auth.prompt = "Select your Token Plan billing term".into();
        }
        KeyCode::Enter if auth.stage == crate::app::ProviderAuthStage::TermPicker => {
            auth.mimo_term = crate::pricing::MimoPlanTerm::ALL
                .get(auth.selected_index)
                .copied();
            if auth.mimo_method == Some(crate::app::MimoSetupMethod::ManualTokenPlan) {
                auth.stage = crate::app::ProviderAuthStage::SecretInput;
                auth.prompt = "Paste the Token Plan API key (tp-…)".into();
            } else {
                begin_mimo_usd_input(auth);
            }
        }
        KeyCode::Enter if auth.stage == crate::app::ProviderAuthStage::SecretInput => {
            if auth.input.is_empty() {
                auth.error = Some("A credential or authorization result is required".into());
            } else if auth.mimo_method == Some(crate::app::MimoSetupMethod::ManualTokenPlan)
                && !auth.input.with_secret(crate::pricing::valid_token_plan_key)
            {
                auth.error = Some("Token Plan keys must use the tp-… format".into());
            } else if auth.mimo_method == Some(crate::app::MimoSetupMethod::ManualTokenPlan) {
                begin_mimo_usd_input(auth);
            } else {
                auth.stage = crate::app::ProviderAuthStage::Probing;
                auth.error = None;
                state.pending_input_action =
                    Some(crate::tui::commands::InputAction::SubmitProviderAuth);
            }
        }
        KeyCode::Enter if auth.stage == crate::app::ProviderAuthStage::PlanUsdInput => {
            let parsed = auth.metadata_input.parse::<crate::usage::DecimalUsd>();
            match parsed {
                Ok(actual) if actual != crate::usage::DecimalUsd::ZERO => {
                    let tier = auth.mimo_tier.expect("Token Plan tier was selected");
                    let term = auth.mimo_term.expect("Token Plan term was selected");
                    let official = crate::pricing::mimo_plan_list_price(tier, term);
                    if actual == official {
                        auth.billing = crate::pricing::ProviderBillingConfig::mimo_token_plan(
                            auth.mimo_region.expect("Token Plan region was selected"),
                            tier,
                            term,
                            actual,
                            false,
                        )
                        .ok();
                        auth.stage = crate::app::ProviderAuthStage::Probing;
                        auth.error = None;
                        state.pending_input_action =
                            Some(crate::tui::commands::InputAction::SubmitProviderAuth);
                    } else {
                        auth.stage = crate::app::ProviderAuthStage::PriceConfirmation;
                        auth.selected_index = 0;
                        auth.prompt = format!(
                            "Actual ${actual} differs from official list ${official}. Confirm this subscription allocation?"
                        );
                        auth.error = None;
                    }
                }
                _ => auth.error = Some("Enter a positive USD amount using decimal digits".into()),
            }
        }
        KeyCode::Left | KeyCode::Right
            if auth.stage == crate::app::ProviderAuthStage::PriceConfirmation =>
        {
            auth.selected_index = usize::from(auth.selected_index == 0);
        }
        KeyCode::Enter if auth.stage == crate::app::ProviderAuthStage::PriceConfirmation => {
            if auth.selected_index == 0 {
                auth.stage = crate::app::ProviderAuthStage::PlanUsdInput;
                auth.error = Some("Price difference was not confirmed".into());
            } else if let Ok(actual) = auth.metadata_input.parse::<crate::usage::DecimalUsd>() {
                auth.billing = crate::pricing::ProviderBillingConfig::mimo_token_plan(
                    auth.mimo_region.expect("Token Plan region was selected"),
                    auth.mimo_tier.expect("Token Plan tier was selected"),
                    auth.mimo_term.expect("Token Plan term was selected"),
                    actual,
                    true,
                )
                .ok();
                auth.stage = crate::app::ProviderAuthStage::Probing;
                auth.error = None;
                state.pending_input_action =
                    Some(crate::tui::commands::InputAction::SubmitProviderAuth);
            }
        }
        KeyCode::Enter if auth.stage == crate::app::ProviderAuthStage::Starting && auth.bare => {
            auth.stage = crate::app::ProviderAuthStage::WaitingBrowser;
            auth.prompt = "Preparing memory-only authorization…".into();
            state.pending_input_action = Some(
                crate::tui::commands::InputAction::StartProviderAuth(auth.provider),
            );
        }
        KeyCode::Enter if auth.stage == crate::app::ProviderAuthStage::Failed => {
            let provider = auth.provider;
            begin_provider_auth(state, provider);
        }
        KeyCode::Char('y') if modifiers == KeyModifiers::CONTROL && auth.url.is_some() => {
            state.pending_input_action =
                Some(crate::tui::commands::InputAction::CopyProviderAuthUrl(
                    auth.url.clone().unwrap_or_default(),
                ));
            auth.prompt = "Opening a borderless authorization URL handoff…".into();
            auth.error = None;
        }
        KeyCode::Left if auth.stage == crate::app::ProviderAuthStage::SecretInput => {
            auth.cursor = auth.input.previous_char_boundary(auth.cursor);
        }
        KeyCode::Right if auth.stage == crate::app::ProviderAuthStage::SecretInput => {
            auth.cursor = auth.input.next_char_boundary(auth.cursor);
        }
        KeyCode::Home if auth.stage == crate::app::ProviderAuthStage::SecretInput => {
            auth.cursor = 0;
        }
        KeyCode::End if auth.stage == crate::app::ProviderAuthStage::SecretInput => {
            auth.cursor = auth.input.len();
        }
        KeyCode::Backspace if auth.stage == crate::app::ProviderAuthStage::SecretInput => {
            let previous = auth.input.previous_char_boundary(auth.cursor);
            auth.input.remove(previous..auth.cursor);
            auth.cursor = previous;
            auth.error = None;
        }
        KeyCode::Delete if auth.stage == crate::app::ProviderAuthStage::SecretInput => {
            let next = auth.input.next_char_boundary(auth.cursor);
            auth.input.remove(auth.cursor..next);
            auth.error = None;
        }
        KeyCode::Char(character)
            if auth.stage == crate::app::ProviderAuthStage::SecretInput
                && !modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                && auth.input.len() < 96 * 1024 =>
        {
            auth.cursor = auth.input.insert_char(auth.cursor, character);
            auth.error = None;
        }
        KeyCode::Left if auth.stage == crate::app::ProviderAuthStage::PlanUsdInput => {
            auth.metadata_cursor =
                previous_char_boundary(&auth.metadata_input, auth.metadata_cursor);
        }
        KeyCode::Right if auth.stage == crate::app::ProviderAuthStage::PlanUsdInput => {
            auth.metadata_cursor = next_char_boundary(&auth.metadata_input, auth.metadata_cursor);
        }
        KeyCode::Backspace if auth.stage == crate::app::ProviderAuthStage::PlanUsdInput => {
            let previous = previous_char_boundary(&auth.metadata_input, auth.metadata_cursor);
            auth.metadata_input
                .replace_range(previous..auth.metadata_cursor, "");
            auth.metadata_cursor = previous;
            auth.error = None;
        }
        KeyCode::Char(character)
            if auth.stage == crate::app::ProviderAuthStage::PlanUsdInput
                && !modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                && (character.is_ascii_digit() || character == '.')
                && auth.metadata_input.len() < 32 =>
        {
            auth.metadata_input.insert(auth.metadata_cursor, character);
            auth.metadata_cursor += character.len_utf8();
            auth.error = None;
        }
        _ => {}
    }
    true
}

pub struct ProviderAuthSubmission {
    pub provider: crate::provider_connect::FirstClassProvider,
    pub secret: crate::provider_secrets::SecretValue,
    pub generation: u64,
    pub mimo_method: Option<crate::app::MimoSetupMethod>,
    pub billing: Option<crate::pricing::ProviderBillingConfig>,
    pub mimo_region: Option<crate::pricing::MimoRegion>,
}

pub fn take_provider_auth_secret(
    state: &mut crate::app::AppState,
) -> Option<ProviderAuthSubmission> {
    let auth = state.provider_auth.as_mut()?;
    Some(ProviderAuthSubmission {
        provider: auth.provider,
        secret: std::mem::take(&mut auth.input),
        generation: auth.generation,
        mimo_method: auth.mimo_method,
        billing: auth.billing.clone(),
        mimo_region: auth.mimo_region,
    })
}

fn begin_mimo_usd_input(auth: &mut crate::app::ProviderAuthState) {
    auth.stage = crate::app::ProviderAuthStage::PlanUsdInput;
    auth.metadata_input.clear();
    auth.metadata_cursor = 0;
    auth.error = None;
    let tier = auth.mimo_tier.expect("Token Plan tier was selected");
    let term = auth.mimo_term.expect("Token Plan term was selected");
    let official = crate::pricing::mimo_plan_list_price(tier, term);
    auth.prompt = format!(
        "Enter actual USD paid (official {} {} list: ${official})",
        tier.label(),
        term.label()
    );
}

pub fn filtered_provider_templates(
    manager: &crate::app::ProviderManagerState,
) -> Vec<&'static crate::provider_templates::ProviderTemplate> {
    crate::provider_templates::ALL
        .iter()
        .filter(|template| template.matches(&manager.template_filter))
        .collect()
}

fn handle_provider_templates(
    state: &mut crate::app::AppState,
    return_to: crate::app::ProviderTemplateReturn,
    code: KeyCode,
    modifiers: KeyModifiers,
) -> bool {
    let selected = state.provider_manager.as_ref().and_then(|manager| {
        let visible = filtered_provider_templates(manager);
        visible
            .get(
                manager
                    .selected_template_idx
                    .min(visible.len().saturating_sub(1)),
            )
            .copied()
    });
    let Some(manager) = state.provider_manager.as_mut() else {
        return false;
    };
    manager.error = None;
    match code {
        KeyCode::Esc => {
            manager.view = match return_to {
                crate::app::ProviderTemplateReturn::Providers => {
                    crate::app::ProviderManagerView::Providers
                }
                crate::app::ProviderTemplateReturn::SetupProviders => {
                    crate::app::ProviderManagerView::SetupProviders
                }
            };
            manager.template_filter.clear();
            manager.selected_template_idx = 0;
        }
        KeyCode::Enter => match selected {
            Some(template)
                if manager
                    .providers
                    .iter()
                    .any(|entry| entry.id == template.provider_id) =>
            {
                manager.error = Some(format!(
                    "{} exists; template made no changes",
                    template.provider_id
                ));
            }
            Some(template) if !template.is_installable() => {
                manager.error = Some(template.availability.reason().to_string());
            }
            Some(template) if template.id == "xai-oauth" => {
                begin_provider_auth(state, crate::provider_connect::FirstClassProvider::XaiOAuth);
            }
            Some(template) => {
                state.pending_input_action =
                    Some(crate::tui::commands::InputAction::OpenProviderEditor(
                        crate::app::ProviderEditorRequest::AddProviderTemplate(
                            template.id.to_string(),
                        ),
                    ));
            }
            None => manager.error = Some("No matching provider templates".into()),
        },
        KeyCode::Up => {
            manager.selected_template_idx = manager.selected_template_idx.saturating_sub(1)
        }
        KeyCode::Down => {
            let count = filtered_provider_templates(manager).len();
            if manager.selected_template_idx.saturating_add(1) < count {
                manager.selected_template_idx += 1;
            }
        }
        KeyCode::Home => manager.selected_template_idx = 0,
        KeyCode::End => {
            manager.selected_template_idx =
                filtered_provider_templates(manager).len().saturating_sub(1)
        }
        KeyCode::PageUp => {
            manager.selected_template_idx = manager.selected_template_idx.saturating_sub(8)
        }
        KeyCode::PageDown => {
            let last = filtered_provider_templates(manager).len().saturating_sub(1);
            manager.selected_template_idx =
                manager.selected_template_idx.saturating_add(8).min(last);
        }
        KeyCode::Char(character)
            if !modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
        {
            manager.template_filter.push(character);
            manager.selected_template_idx = 0;
        }
        KeyCode::Backspace => {
            manager.template_filter.pop();
            manager.selected_template_idx = 0;
        }
        _ => {}
    }
    true
}

fn handle_provider_models(
    state: &mut crate::app::AppState,
    provider: &str,
    code: KeyCode,
    modifiers: KeyModifiers,
) -> bool {
    let visible_model_count = visible_provider_model_count(state, provider);
    if let Some(manager) = state.provider_manager.as_mut() {
        manager.selected_model_idx = manager
            .selected_model_idx
            .min(visible_model_count.saturating_sub(1));
    }
    let selected = selected_provider_model(state, provider).cloned();
    let fallback_context = provider_models(state, provider).first().copied().cloned();
    let Some(manager) = state.provider_manager.as_mut() else {
        return false;
    };
    manager.error = None;
    match code {
        KeyCode::Esc => {
            manager.view = crate::app::ProviderManagerView::Providers;
            manager.model_filter.clear();
        }
        KeyCode::Enter => {
            if let Some(model) = selected {
                state.provider_manager = None;
                state.pending_input_action =
                    Some(crate::tui::commands::InputAction::SelectModel(model));
            } else {
                manager.error = Some("No matching models".into());
            }
        }
        KeyCode::Up => manager.selected_model_idx = manager.selected_model_idx.saturating_sub(1),
        KeyCode::Down => {
            if manager.selected_model_idx.saturating_add(1) < visible_model_count {
                manager.selected_model_idx += 1;
            }
        }
        KeyCode::Home => manager.selected_model_idx = 0,
        KeyCode::End => manager.selected_model_idx = visible_model_count.saturating_sub(1),
        KeyCode::PageUp => {
            manager.selected_model_idx = manager.selected_model_idx.saturating_sub(8)
        }
        KeyCode::PageDown => {
            let last = visible_model_count.saturating_sub(1);
            manager.selected_model_idx = manager.selected_model_idx.saturating_add(8).min(last);
        }
        KeyCode::Char('A') | KeyCode::Char('a') if modifiers.contains(KeyModifiers::SHIFT) => {
            let context = selected.or(fallback_context).unwrap_or_else(|| ModelInfo {
                id: String::new(),
                provider: provider.to_string(),
                display_name: String::new(),
            });
            state.pending_input_action =
                Some(crate::tui::commands::InputAction::OpenProviderEditor(
                    crate::app::ProviderEditorRequest::AddModel(context),
                ));
        }
        KeyCode::Char('E') | KeyCode::Char('e') if modifiers.contains(KeyModifiers::SHIFT) => {
            if let Some(model) = selected {
                state.pending_input_action =
                    Some(crate::tui::commands::InputAction::OpenProviderEditor(
                        crate::app::ProviderEditorRequest::EditModel(model),
                    ));
            }
        }
        KeyCode::Char('S') | KeyCode::Char('s') if modifiers.contains(KeyModifiers::SHIFT) => {
            state.pending_input_action =
                Some(crate::tui::commands::InputAction::OpenProviderEditor(
                    crate::app::ProviderEditorRequest::EditProvider(provider.to_string()),
                ));
        }
        KeyCode::Char('C') | KeyCode::Char('c') if modifiers.contains(KeyModifiers::SHIFT) => {
            if let Some(model) = selected {
                state.pending_input_action = Some(crate::tui::commands::InputAction::Command(
                    crate::tui::commands::CommandAction {
                        id: crate::tui::commands::CommandId::PromptCache,
                        args: format!("{}/{}", model.provider, model.id),
                    },
                ));
            } else {
                manager.error = Some("No matching models".into());
            }
        }
        KeyCode::Char('R') | KeyCode::Char('r')
            if !modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                && (code == KeyCode::Char('R') || modifiers.contains(KeyModifiers::SHIFT)) =>
        {
            if !state.model_catalog_refreshing {
                state.model_catalog_refresh_provider = Some(provider.to_string());
                state.model_catalog_refresh_requested = true;
            }
        }
        KeyCode::Char('D') | KeyCode::Char('d') if modifiers.contains(KeyModifiers::SHIFT) => {
            state.pending_input_action = Some(
                crate::tui::commands::InputAction::RequestDeleteProvider(provider.to_string()),
            );
        }
        KeyCode::Char(character)
            if !modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
        {
            manager.model_filter.push(character);
            manager.selected_model_idx = 0;
        }
        KeyCode::Backspace => {
            manager.model_filter.pop();
            manager.selected_model_idx = 0;
        }
        _ => {}
    }
    true
}

fn handle_provider_delete_confirmation(state: &mut crate::app::AppState, code: KeyCode) -> bool {
    let Some(manager) = state.provider_manager.as_mut() else {
        return false;
    };
    let Some(confirmation) = manager.delete_confirmation.as_mut() else {
        return false;
    };
    match code {
        KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('N') => {
            manager.delete_confirmation = None;
        }
        KeyCode::Left | KeyCode::Right | KeyCode::Tab | KeyCode::BackTab => {
            confirmation.confirm_selected = !confirmation.confirm_selected;
        }
        KeyCode::Char('y') | KeyCode::Char('Y') => confirmation.confirm_selected = true,
        KeyCode::Enter => {
            if confirmation.confirm_selected {
                let provider = confirmation.provider.clone();
                let replacement = confirmation.replacement.clone();
                manager.busy = true;
                state.pending_input_action =
                    Some(crate::tui::commands::InputAction::DeleteProvider {
                        provider,
                        replacement,
                    });
            } else {
                manager.delete_confirmation = None;
            }
        }
        _ => {}
    }
    true
}

pub(crate) fn provider_matches_filter(
    entry: &crate::config::ProviderManagementEntry,
    filter_lower: &str,
) -> bool {
    filter_lower.is_empty()
        || entry.id.to_ascii_lowercase().contains(filter_lower)
        || crate::provider_connect::FirstClassProvider::for_id(&entry.id).is_some_and(|provider| {
            provider
                .display_name()
                .to_ascii_lowercase()
                .contains(filter_lower)
        })
}

fn visible_provider_count(manager: &crate::app::ProviderManagerState) -> usize {
    let filter = manager.provider_filter.to_ascii_lowercase();
    manager
        .providers
        .iter()
        .filter(|entry| provider_matches_filter(entry, &filter))
        .count()
}

fn selected_provider_entry(
    state: &crate::app::AppState,
) -> Option<&crate::config::ProviderManagementEntry> {
    let manager = state.provider_manager.as_ref()?;
    let filter = manager.provider_filter.to_ascii_lowercase();
    manager
        .providers
        .iter()
        .filter(|entry| provider_matches_filter(entry, &filter))
        .nth(manager.selected_provider_idx)
}

fn provider_models<'a>(state: &'a crate::app::AppState, provider: &str) -> Vec<&'a ModelInfo> {
    state
        .model_list
        .iter()
        .filter(|model| model.provider == provider)
        .collect()
}

fn visible_provider_model_count(state: &crate::app::AppState, provider: &str) -> usize {
    let Some(manager) = state.provider_manager.as_ref() else {
        return 0;
    };
    let filter = manager.model_filter.to_ascii_lowercase();
    provider_models(state, provider)
        .into_iter()
        .filter(|model| model_matches_filter(model, &filter))
        .count()
}

fn selected_provider_model<'a>(
    state: &'a crate::app::AppState,
    provider: &str,
) -> Option<&'a ModelInfo> {
    let manager = state.provider_manager.as_ref()?;
    let filter = manager.model_filter.to_ascii_lowercase();
    provider_models(state, provider)
        .into_iter()
        .filter(|model| model_matches_filter(model, &filter))
        .nth(manager.selected_model_idx)
}

fn handle_provider_editor(
    state: &mut crate::app::AppState,
    code: KeyCode,
    modifiers: KeyModifiers,
) -> bool {
    use crate::app::ProviderEditorField;

    let Some(editor) = state.provider_editor.as_mut() else {
        return false;
    };
    if editor.saving {
        return true;
    }
    editor.error = None;
    match code {
        KeyCode::Esc => {
            let origin = editor.origin;
            state.provider_editor = None;
            if origin == crate::app::ProviderEditorOrigin::ModelPicker {
                state.model_picker_open = true;
            }
        }
        KeyCode::Enter => {
            state.pending_input_action = Some(
                if editor.mode == crate::app::ProviderEditorMode::EditProvider {
                    crate::tui::commands::InputAction::SaveProvider(editor.draft.clone())
                } else {
                    crate::tui::commands::InputAction::SaveProviderModel(editor.draft.clone())
                },
            );
        }
        KeyCode::Tab | KeyCode::BackTab => {
            let backwards = code == KeyCode::BackTab || modifiers.contains(KeyModifiers::SHIFT);
            let editing_existing = editor.mode != crate::app::ProviderEditorMode::AddProvider;
            let editing_provider = editor.mode == crate::app::ProviderEditorMode::EditProvider;
            let vertex = editor
                .draft
                .google
                .as_ref()
                .is_some_and(|settings| settings.mode == crate::google_auth::Mode::Vertex);
            editor.field = if vertex {
                let fields: &[ProviderEditorField] = if editing_provider {
                    &[
                        ProviderEditorField::BaseUrl,
                        ProviderEditorField::GoogleProject,
                        ProviderEditorField::GoogleLocation,
                        ProviderEditorField::GoogleQuotaProject,
                    ]
                } else {
                    &[
                        ProviderEditorField::BaseUrl,
                        ProviderEditorField::GoogleProject,
                        ProviderEditorField::GoogleLocation,
                        ProviderEditorField::GoogleQuotaProject,
                        ProviderEditorField::Model,
                    ]
                };
                let index = fields
                    .iter()
                    .position(|field| *field == editor.field)
                    .unwrap_or(0);
                fields[(index + if backwards { fields.len() - 1 } else { 1 }) % fields.len()]
            } else {
                match (editing_existing, backwards, editor.field) {
                    (
                        _,
                        _,
                        ProviderEditorField::GoogleProject
                        | ProviderEditorField::GoogleLocation
                        | ProviderEditorField::GoogleQuotaProject,
                    ) => ProviderEditorField::BaseUrl,
                    (_, false, ProviderEditorField::BaseUrl) if editing_provider => {
                        ProviderEditorField::ApiKey
                    }
                    (_, false, ProviderEditorField::ApiKey) if editing_provider => {
                        ProviderEditorField::ApiKeyEnv
                    }
                    (_, false, ProviderEditorField::ApiKeyEnv) if editing_provider => {
                        ProviderEditorField::BaseUrl
                    }
                    (_, false, ProviderEditorField::PromptCache) if editing_provider => {
                        ProviderEditorField::BaseUrl
                    }
                    (_, true, ProviderEditorField::BaseUrl) if editing_provider => {
                        ProviderEditorField::ApiKeyEnv
                    }
                    (_, true, ProviderEditorField::PromptCache) if editing_provider => {
                        ProviderEditorField::ApiKeyEnv
                    }
                    (_, true, ProviderEditorField::ApiKey) if editing_provider => {
                        ProviderEditorField::BaseUrl
                    }
                    (_, true, ProviderEditorField::ApiKeyEnv) if editing_provider => {
                        ProviderEditorField::ApiKey
                    }
                    (true, false, ProviderEditorField::BaseUrl) => ProviderEditorField::ApiKey,
                    (true, false, ProviderEditorField::ApiKey) => ProviderEditorField::ApiKeyEnv,
                    (true, false, ProviderEditorField::ApiKeyEnv) => ProviderEditorField::Model,
                    (true, false, ProviderEditorField::Model) => ProviderEditorField::BaseUrl,
                    (true, true, ProviderEditorField::BaseUrl) => ProviderEditorField::Model,
                    (true, true, ProviderEditorField::ApiKey) => ProviderEditorField::BaseUrl,
                    (true, true, ProviderEditorField::ApiKeyEnv) => ProviderEditorField::ApiKey,
                    (true, true, ProviderEditorField::Model) => ProviderEditorField::ApiKeyEnv,
                    (true, _, ProviderEditorField::PromptCache) => ProviderEditorField::BaseUrl,
                    (false, false, ProviderEditorField::Provider) => ProviderEditorField::BaseUrl,
                    (false, false, ProviderEditorField::BaseUrl) => ProviderEditorField::ApiKey,
                    (false, false, ProviderEditorField::ApiKey) => ProviderEditorField::ApiKeyEnv,
                    (false, false, ProviderEditorField::ApiKeyEnv) => ProviderEditorField::Model,
                    (false, false, ProviderEditorField::Model) => ProviderEditorField::Provider,
                    (false, true, ProviderEditorField::Provider) => ProviderEditorField::Model,
                    (false, true, ProviderEditorField::BaseUrl) => ProviderEditorField::Provider,
                    (false, true, ProviderEditorField::ApiKey) => ProviderEditorField::BaseUrl,
                    (false, true, ProviderEditorField::ApiKeyEnv) => ProviderEditorField::ApiKey,
                    (false, true, ProviderEditorField::Model) => ProviderEditorField::ApiKeyEnv,
                    (false, _, ProviderEditorField::PromptCache) => ProviderEditorField::Provider,
                    (true, _, ProviderEditorField::Provider) => ProviderEditorField::BaseUrl,
                }
            };
            editor.cursor = provider_editor_value_len(editor);
        }
        KeyCode::Backspace => {
            let cursor = editor.cursor;
            let previous = provider_editor_previous_char_boundary(editor, cursor);
            if previous < cursor {
                remove_provider_editor_range(editor, previous..cursor);
            }
            editor.cursor = previous;
        }
        KeyCode::Delete => {
            let cursor = editor.cursor;
            let cursor = provider_editor_floor_char_boundary(editor, cursor);
            let next = provider_editor_next_char_boundary(editor, cursor);
            if cursor < next {
                remove_provider_editor_range(editor, cursor..next);
            }
            editor.cursor = cursor;
        }
        KeyCode::Left => {
            editor.cursor = provider_editor_previous_char_boundary(editor, editor.cursor);
        }
        KeyCode::Right => {
            editor.cursor = provider_editor_next_char_boundary(editor, editor.cursor);
        }
        KeyCode::Home => {
            editor.cursor = 0;
        }
        KeyCode::End => {
            editor.cursor = provider_editor_value_len(editor);
        }
        KeyCode::Char('u') if modifiers == KeyModifiers::CONTROL => {
            clear_provider_editor_value(editor);
            editor.cursor = 0;
        }
        KeyCode::Char(character)
            if !modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
        {
            insert_provider_editor_char(editor, character);
        }
        _ => {}
    }
    true
}

fn provider_editor_string_value(
    editor: &mut crate::app::ProviderEditorState,
) -> Option<&mut String> {
    match editor.field {
        crate::app::ProviderEditorField::Provider => Some(&mut editor.draft.provider),
        crate::app::ProviderEditorField::BaseUrl => Some(&mut editor.draft.base_url),
        crate::app::ProviderEditorField::ApiKey => None,
        crate::app::ProviderEditorField::ApiKeyEnv => Some(&mut editor.draft.api_key_env),
        crate::app::ProviderEditorField::GoogleProject => Some(
            editor
                .draft
                .google
                .as_mut()?
                .project_id
                .get_or_insert_with(String::new),
        ),
        crate::app::ProviderEditorField::GoogleLocation => Some(
            editor
                .draft
                .google
                .as_mut()?
                .location
                .get_or_insert_with(String::new),
        ),
        crate::app::ProviderEditorField::GoogleQuotaProject => Some(
            editor
                .draft
                .google
                .as_mut()?
                .quota_project_id
                .get_or_insert_with(String::new),
        ),
        crate::app::ProviderEditorField::PromptCache => None,
        crate::app::ProviderEditorField::Model => Some(&mut editor.draft.model),
    }
}

fn insert_provider_editor_char(editor: &mut crate::app::ProviderEditorState, character: char) {
    let cursor = editor.cursor;
    if editor.field == crate::app::ProviderEditorField::PromptCache {
        return;
    }
    if editor.field == crate::app::ProviderEditorField::ApiKey {
        editor.draft.api_key_env.clear();
        editor.cursor = editor.api_key.insert_char(cursor, character);
    } else {
        if editor.field == crate::app::ProviderEditorField::ApiKeyEnv {
            editor.api_key.clear();
        }
        editor.cursor = {
            let value = provider_editor_string_value(editor)
                .expect("non-secret provider editor fields have string values");
            let cursor = floor_char_boundary(value, cursor);
            value.insert(cursor, character);
            cursor + character.len_utf8()
        };
    }
}

fn provider_editor_value_len(editor: &mut crate::app::ProviderEditorState) -> usize {
    if editor.field == crate::app::ProviderEditorField::PromptCache {
        return 0;
    }
    if editor.field == crate::app::ProviderEditorField::ApiKey {
        editor.api_key.len()
    } else {
        provider_editor_string_value(editor)
            .expect("non-secret provider editor fields have string values")
            .len()
    }
}

fn provider_editor_floor_char_boundary(
    editor: &mut crate::app::ProviderEditorState,
    cursor: usize,
) -> usize {
    if editor.field == crate::app::ProviderEditorField::PromptCache {
        return 0;
    }
    if editor.field == crate::app::ProviderEditorField::ApiKey {
        editor.api_key.floor_char_boundary(cursor)
    } else {
        let value = provider_editor_string_value(editor)
            .expect("non-secret provider editor fields have string values");
        floor_char_boundary(value, cursor)
    }
}

fn provider_editor_previous_char_boundary(
    editor: &mut crate::app::ProviderEditorState,
    cursor: usize,
) -> usize {
    if editor.field == crate::app::ProviderEditorField::PromptCache {
        return 0;
    }
    if editor.field == crate::app::ProviderEditorField::ApiKey {
        editor.api_key.previous_char_boundary(cursor)
    } else {
        let value = provider_editor_string_value(editor)
            .expect("non-secret provider editor fields have string values");
        previous_char_boundary(value, cursor)
    }
}

fn provider_editor_next_char_boundary(
    editor: &mut crate::app::ProviderEditorState,
    cursor: usize,
) -> usize {
    if editor.field == crate::app::ProviderEditorField::PromptCache {
        return 0;
    }
    if editor.field == crate::app::ProviderEditorField::ApiKey {
        editor.api_key.next_char_boundary(cursor)
    } else {
        let value = provider_editor_string_value(editor)
            .expect("non-secret provider editor fields have string values");
        next_char_boundary(value, cursor)
    }
}

fn remove_provider_editor_range(
    editor: &mut crate::app::ProviderEditorState,
    range: std::ops::Range<usize>,
) {
    if editor.field == crate::app::ProviderEditorField::PromptCache {
        return;
    }
    if editor.field == crate::app::ProviderEditorField::ApiKey {
        editor.api_key.remove(range);
    } else {
        provider_editor_string_value(editor)
            .expect("non-secret provider editor fields have string values")
            .replace_range(range, "");
    }
}

fn clear_provider_editor_value(editor: &mut crate::app::ProviderEditorState) {
    if editor.field == crate::app::ProviderEditorField::PromptCache {
        return;
    }
    if editor.field == crate::app::ProviderEditorField::ApiKey {
        editor.api_key.clear();
    } else {
        provider_editor_string_value(editor)
            .expect("non-secret provider editor fields have string values")
            .clear();
    }
}

fn handle_slash_palette(
    state: &mut crate::app::AppState,
    code: KeyCode,
    modifiers: KeyModifiers,
) -> bool {
    if handle_inline_overlay_horizontal_motion(state, code, modifiers) {
        return true;
    }
    let busy = state.turn_lifecycle.is_active() || state.review_in_flight;
    match code {
        KeyCode::Esc => {
            state.composer_ui.dismissed_completion_token =
                active_composer_token(&state.input, state.input_cursor)
                    .map(|(_, token)| token.to_string());
            state.slash_palette_open = false;
        }
        KeyCode::Enter => {
            if let Some(action) = crate::tui::commands::parse_command_line_with_model_alias(
                &state.input,
                state
                    .model_list
                    .iter()
                    .map(|model| model.id.as_str())
                    .collect::<Vec<_>>(),
            ) {
                let executable = !action.args.trim().is_empty()
                    || action.id.selection_behavior()
                        == crate::tui::commands::CommandSelectionBehavior::Execute;
                if executable {
                    state.take_composer_text();
                    state.slash_palette_open = false;
                    queue_command(state, action, busy);
                    return true;
                }
            }
            let builtins = crate::tui::commands::matching_commands(&state.slash_filter, busy);
            let custom = state.prompt_commands.matching(&state.slash_filter, busy);
            let selected = builtins.get(state.selected_slash_idx).copied();
            if let Some(spec) = selected {
                match spec.id.selection_behavior() {
                    crate::tui::commands::CommandSelectionBehavior::CompleteArguments => {
                        let _ = replace_active_composer_token(state, &format!("/{} ", spec.name));
                        state.slash_palette_open = false;
                        state.status_message = Some(format!("/{} needs an argument", spec.name));
                    }
                    crate::tui::commands::CommandSelectionBehavior::Execute => {
                        state.take_composer_text();
                        state.slash_palette_open = false;
                        queue_command(
                            state,
                            crate::tui::commands::CommandAction {
                                id: spec.id,
                                args: String::new(),
                            },
                            busy,
                        );
                    }
                }
            } else if let Some(command) = custom.get(state.selected_slash_idx - builtins.len()) {
                let command_name = command.name.clone();
                let invocation = state.input.clone();
                match state.prompt_commands.expand_line(&invocation) {
                    Ok(Some(expanded)) => {
                        state.input = expanded;
                        state.input_cursor = state.input.len();
                        state.slash_palette_open = false;
                        state.status_message =
                            Some(format!("Expanded /{command_name}; press Enter to run"));
                    }
                    Ok(None) => {
                        let _ = replace_active_composer_token(state, &format!("/{command_name} "));
                        state.slash_palette_open = false;
                    }
                    Err(error) => {
                        state.slash_palette_open = false;
                        state.status_message = Some(error);
                    }
                }
            } else {
                state.slash_palette_open = false;
                state.status_message = Some(format!("Unknown command: /{}", state.slash_filter));
            }
        }
        KeyCode::Char(c) => {
            insert_char(state, c);
            sync_slash_filter(state);
            state.selected_slash_idx = 0;
            if c.is_whitespace() {
                state.slash_palette_open = false;
                refresh_inline_completion(state);
            }
        }
        KeyCode::Backspace => {
            delete_previous_char(state);
            sync_slash_filter(state);
            if !active_slash_command_token(&state.input, state.input_cursor).is_some() {
                state.slash_palette_open = false;
            }
            state.selected_slash_idx = 0;
        }
        KeyCode::Up => {
            let count = crate::tui::commands::matching_commands(&state.slash_filter, busy).len()
                + state
                    .prompt_commands
                    .matching(&state.slash_filter, busy)
                    .len();
            if count > 0 {
                state.selected_slash_idx = if state.selected_slash_idx == 0 {
                    count - 1
                } else {
                    state.selected_slash_idx - 1
                };
            }
        }
        KeyCode::Down => {
            let count = crate::tui::commands::matching_commands(&state.slash_filter, busy).len()
                + state
                    .prompt_commands
                    .matching(&state.slash_filter, busy)
                    .len();
            if count > 0 {
                state.selected_slash_idx = (state.selected_slash_idx + 1) % count;
            }
        }
        KeyCode::Home => state.selected_slash_idx = 0,
        KeyCode::End => {
            state.selected_slash_idx =
                (crate::tui::commands::matching_commands(&state.slash_filter, busy).len()
                    + state
                        .prompt_commands
                        .matching(&state.slash_filter, busy)
                        .len())
                .saturating_sub(1);
        }
        KeyCode::Tab => {
            let builtins = crate::tui::commands::matching_commands(&state.slash_filter, busy);
            let custom = state.prompt_commands.matching(&state.slash_filter, busy);
            if let Some(spec) = builtins.get(state.selected_slash_idx) {
                let suffix = if spec.id.selection_behavior()
                    == crate::tui::commands::CommandSelectionBehavior::CompleteArguments
                {
                    " "
                } else {
                    ""
                };
                let _ = replace_active_composer_token(state, &format!("/{}{suffix}", spec.name));
                state.slash_palette_open = false;
                state.status_message = Some(format!("Completed /{}", spec.name));
            } else if let Some(command) = custom.get(state.selected_slash_idx - builtins.len()) {
                let command_name = command.name.clone();
                let _ = replace_active_composer_token(state, &format!("/{command_name} "));
                state.slash_palette_open = false;
                state.status_message = Some(format!("Completed /{command_name}"));
            }
        }
        _ => {}
    }
    true
}

fn active_composer_token(input: &str, cursor: usize) -> Option<(std::ops::Range<usize>, &str)> {
    let cursor = crate::tui::composer::normalize_boundary(input, cursor);
    let start = input[..cursor]
        .rfind(char::is_whitespace)
        .map_or(0, |index| index + 1);
    let end = input[cursor..]
        .find(char::is_whitespace)
        .map_or(input.len(), |offset| cursor + offset);
    (start < end).then(|| (start..end, &input[start..end]))
}

fn replace_active_composer_token(
    state: &mut crate::app::AppState,
    replacement: &str,
) -> Option<std::ops::Range<usize>> {
    let (range, _) = active_composer_token(&state.input, state.input_cursor)?;
    state
        .composer_ui
        .apply_edit(range.clone(), replacement.len());
    state.input.replace_range(range.clone(), replacement);
    state.input_cursor = range.start + replacement.len();
    state.composer_ui.dismissed_completion_token = None;
    Some(range.start..state.input_cursor)
}

fn sync_slash_filter(state: &mut crate::app::AppState) {
    state.slash_filter = active_slash_command_token(&state.input, state.input_cursor)
        .and_then(|token| token.strip_prefix('/'))
        .unwrap_or_default()
        .to_string();
}

fn active_slash_command_token(input: &str, cursor: usize) -> Option<&str> {
    active_composer_token(input, cursor)
        .filter(|(range, token)| range.start == 0 && token.starts_with('/'))
        .map(|(_, token)| token)
}

fn refresh_inline_completion(state: &mut crate::app::AppState) {
    let Some((range, token)) = active_composer_token(&state.input, state.input_cursor) else {
        state.slash_palette_open = false;
        close_path_completion(state);
        return;
    };
    let token = token.to_string();
    if range.start == 0 && token.starts_with('/') {
        let query = token.trim_start_matches('/');
        let busy = state.turn_lifecycle.is_active() || state.review_in_flight;
        if !crate::tui::commands::matching_commands(query, busy).is_empty()
            || !state.prompt_commands.matching(query, busy).is_empty()
        {
            if state.composer_ui.dismissed_completion_token.as_deref() != Some(token.as_str()) {
                sync_slash_filter(state);
                state.selected_slash_idx = 0;
                state.slash_palette_open = true;
                state.composer_ui.path_completion.open = false;
            }
        } else if crate::tui::composer::path_shaped(&token)
            && state.composer_ui.dismissed_completion_token.as_deref() != Some(token.as_str())
        {
            state.slash_palette_open = false;
            open_path_completion(state, token);
        }
    } else if token.starts_with('@')
        && state.composer_ui.dismissed_completion_token.as_deref() != Some(token.as_str())
    {
        open_inline_file_picker(state, false);
    } else if crate::tui::composer::path_shaped(&token)
        && state.composer_ui.dismissed_completion_token.as_deref() != Some(token.as_str())
    {
        open_path_completion(state, token);
    } else {
        state.composer_ui.path_completion.open = false;
    }
}

fn close_path_completion(state: &mut crate::app::AppState) {
    if !state.composer_ui.path_completion.open {
        return;
    }
    state.composer_ui.path_completion.open = false;
    state.composer_ui.path_completion.generation =
        state.composer_ui.path_completion.generation.wrapping_add(1);
}

fn open_path_completion(state: &mut crate::app::AppState, token: String) {
    let completion = &mut state.composer_ui.path_completion;
    if completion.open && completion.token == token {
        return;
    }
    completion.open = true;
    completion.generation = completion.generation.wrapping_add(1);
    completion.token = token;
    completion.loading = true;
    completion.selected = 0;
    completion.entries.clear();
    completion.error = None;
    state.pending_input_action = Some(crate::tui::commands::InputAction::RefreshPathCompletion);
}

fn handle_path_completion(
    state: &mut crate::app::AppState,
    code: KeyCode,
    modifiers: KeyModifiers,
) -> bool {
    match (modifiers, code) {
        (_, KeyCode::Esc) => {
            state.composer_ui.dismissed_completion_token =
                Some(state.composer_ui.path_completion.token.clone());
            state.composer_ui.path_completion.open = false;
            state.composer_ui.path_completion.generation =
                state.composer_ui.path_completion.generation.wrapping_add(1);
        }
        (KeyModifiers::NONE, KeyCode::Up) => {
            let completion = &mut state.composer_ui.path_completion;
            completion.selected =
                crate::tui::selection::previous_wrap(completion.selected, completion.entries.len());
        }
        (KeyModifiers::NONE, KeyCode::Down) => {
            let completion = &mut state.composer_ui.path_completion;
            completion.selected =
                crate::tui::selection::next_wrap(completion.selected, completion.entries.len());
        }
        (KeyModifiers::ALT, KeyCode::Left) => {
            move_to_previous_word(state);
            refresh_inline_completion(state);
        }
        (KeyModifiers::ALT, KeyCode::Right) => {
            move_to_next_word_end(state);
            refresh_inline_completion(state);
        }
        (command, KeyCode::Left) if is_command_modifier(command) => {
            move_to_hard_line_start(state);
            refresh_inline_completion(state);
        }
        (command, KeyCode::Right) if is_command_modifier(command) => {
            move_to_hard_line_end(state);
            refresh_inline_completion(state);
        }
        (KeyModifiers::NONE, KeyCode::Left) => {
            if state.input_cursor > 0 {
                state.input_cursor = state
                    .composer_ui
                    .previous_boundary(&state.input, state.input_cursor);
            }
            state.composer_ui.preferred_column = None;
            refresh_inline_completion(state);
        }
        (KeyModifiers::NONE, KeyCode::Right) => {
            if state.input_cursor < state.input.len() {
                state.input_cursor = state
                    .composer_ui
                    .next_boundary(&state.input, state.input_cursor);
            }
            state.composer_ui.preferred_column = None;
            refresh_inline_completion(state);
        }
        (KeyModifiers::NONE, KeyCode::Home) => state.composer_ui.path_completion.selected = 0,
        (KeyModifiers::NONE, KeyCode::End) => {
            state.composer_ui.path_completion.selected = state
                .composer_ui
                .path_completion
                .entries
                .len()
                .saturating_sub(1)
        }
        (KeyModifiers::NONE, KeyCode::PageUp) => {
            let selected = state.composer_ui.path_completion.selected;
            state.composer_ui.path_completion.selected =
                crate::tui::selection::page_up(selected, 8);
        }
        (KeyModifiers::NONE, KeyCode::PageDown) => {
            let completion = &mut state.composer_ui.path_completion;
            completion.selected =
                crate::tui::selection::page_down(completion.selected, completion.entries.len(), 8);
        }
        (KeyModifiers::NONE, KeyCode::Enter | KeyCode::Tab) => {
            let Some(entry) = state
                .composer_ui
                .path_completion
                .entries
                .get(state.composer_ui.path_completion.selected)
                .cloned()
            else {
                if code == KeyCode::Enter {
                    state.composer_ui.path_completion.open = false;
                    return false;
                }
                return true;
            };
            let replacement = if entry.is_dir {
                entry.replacement.clone()
            } else {
                format!("{} ", entry.replacement)
            };
            let inserted = replace_active_composer_token(state, &replacement);
            if entry.is_dir {
                open_path_completion(state, entry.replacement);
            } else {
                state.composer_ui.path_completion.open = false;
                if let Some(range) = inserted {
                    state
                        .composer_ui
                        .register_atomic(crate::tui::composer::AtomicElement {
                            range: range.start..range.end.saturating_sub(1),
                            kind: crate::tui::composer::AtomicKind::File,
                        });
                }
            }
        }
        (KeyModifiers::NONE | KeyModifiers::SHIFT, KeyCode::Char(character)) => {
            insert_char(state, character);
            refresh_inline_completion(state);
        }
        (KeyModifiers::ALT, KeyCode::Backspace) => {
            delete_previous_word(state);
            refresh_inline_completion(state);
        }
        (command, KeyCode::Backspace) if is_command_modifier(command) => {
            delete_to_hard_line_start(state);
            refresh_inline_completion(state);
        }
        (KeyModifiers::NONE, KeyCode::Backspace) => {
            delete_previous_char(state);
            refresh_inline_completion(state);
        }
        _ => {}
    }
    true
}

fn close_file_picker(state: &mut crate::app::AppState) {
    state.file_picker_open = false;
    state.file_picker_generation = state.file_picker_generation.wrapping_add(1);
    state.file_picker_phase = crate::attachments::PickerPhase::Idle;
}

fn open_inline_file_picker(state: &mut crate::app::AppState, rebuild_index: bool) {
    state.file_picker_open = true;
    sync_file_picker_filter(state);
    state.selected_file_idx = 0;
    state.file_picker_generation = state.file_picker_generation.wrapping_add(1);
    state.file_picker_discovered = 0;
    state.file_picker_truncated = false;
    state.file_picker_error = None;
    if rebuild_index || !state.file_picker_index_ready {
        state.file_picker_phase = crate::attachments::PickerPhase::Indexing;
        state.file_picker_index = std::sync::Arc::new(Vec::new());
        state.file_picker_index_ready = false;
        state.file_picker_resources.clear();
        state.file_picker_entries.clear();
        state.file_picker_matches = 0;
    } else {
        state.file_picker_phase = crate::attachments::PickerPhase::Matching;
    }
    state.pending_input_action = Some(crate::tui::commands::InputAction::RefreshFilePicker);
}

fn handle_queue_view(
    state: &mut crate::app::AppState,
    code: KeyCode,
    modifiers: KeyModifiers,
) -> bool {
    match (modifiers, code) {
        (_, KeyCode::Esc) => state.queue_view_open = false,
        (KeyModifiers::SHIFT, KeyCode::Up) => {
            if state.input_queue.move_selected_up() {
                state.pending_input_action =
                    Some(crate::tui::commands::InputAction::PersistSessionQueue);
            }
        }
        (KeyModifiers::SHIFT, KeyCode::Down) => {
            if state.input_queue.move_selected_down() {
                state.pending_input_action =
                    Some(crate::tui::commands::InputAction::PersistSessionQueue);
            }
        }
        (_, KeyCode::Up) | (_, KeyCode::Char('k')) => state.input_queue.select_previous(),
        (_, KeyCode::Down) | (_, KeyCode::Char('j')) => state.input_queue.select_next(),
        (_, KeyCode::Delete) | (_, KeyCode::Char('d')) => {
            if let Some(id) = state.input_queue.selected().map(|item| item.id) {
                cancel_queued_id(state, id);
            }
        }
        (KeyModifiers::CONTROL, KeyCode::Char('s')) | (KeyModifiers::NONE, KeyCode::Char('s')) => {
            if let Some(id) = state.input_queue.selected().map(|item| item.id) {
                steer_queued_id(state, id);
                if matches!(
                    state.pending_input_action,
                    Some(crate::tui::commands::InputAction::Steer { .. })
                ) {
                    state.queue_view_open = false;
                }
            }
        }
        (_, KeyCode::Enter) | (_, KeyCode::Char('e')) => {
            if let Some(id) = state.input_queue.selected().map(|item| item.id) {
                load_queued_edit(state, id);
            }
        }
        _ => {}
    }
    true
}

fn review_motion_key(modifiers: KeyModifiers) -> bool {
    !modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
}

fn review_filter_key(
    code: KeyCode,
    modifiers: KeyModifiers,
) -> Option<crate::changes::ReviewFilter> {
    if !review_motion_key(modifiers) {
        return None;
    }
    match code {
        KeyCode::Char('l') => Some(crate::changes::ReviewFilter::Lockfiles),
        KeyCode::Char('t') => Some(crate::changes::ReviewFilter::Tests),
        KeyCode::Char('f') => Some(crate::changes::ReviewFilter::Whitespace),
        KeyCode::Char('h') => Some(crate::changes::ReviewFilter::Comments),
        _ => None,
    }
}

fn toggle_review_filter(state: &mut crate::app::AppState, filter: crate::changes::ReviewFilter) {
    let before = state.change_review.selected_index;
    state.change_review.toggle_filter(filter);
    if state.change_review.mode != crate::changes::ChangeViewMode::Diff
        || state.change_review.selected_index == before
    {
        return;
    }
    let selected = state
        .change_review
        .files
        .get(state.change_review.selected_index)
        .cloned();
    if let Some(file) = selected {
        if file.is_tracked() && !state.change_review.is_file_hidden(&file) {
            state.change_review.hunk_index = 0;
            state.change_review.scroll = 0;
            state.pending_input_action =
                Some(crate::tui::commands::InputAction::OpenChangeDiff(file));
            return;
        }
    }
    state.change_review.mode = crate::changes::ChangeViewMode::List;
    state.change_review.scroll = 0;
}

fn mark_change_reviewed(state: &mut crate::app::AppState) {
    if let Some((path, marked)) = state.change_review.toggle_review_mark() {
        state.status_message = Some(if marked {
            format!("Reviewed {path}")
        } else {
            format!("Review mark cleared for {path}")
        });
    }
}

fn mark_hunk_reviewed(state: &mut crate::app::AppState) {
    let split = inspect_review_split(state);
    if let Some((path, hunk, marked)) = state.change_review.toggle_hunk_review_mark(split) {
        state.status_message = Some(if marked {
            format!("Reviewed hunk {} in {path}", hunk + 1)
        } else {
            format!("Review mark cleared for hunk {} in {path}", hunk + 1)
        });
    }
}

fn open_adjacent_review_file(state: &mut crate::app::AppState, later: bool) {
    let Some(index) = state
        .change_review
        .adjacent_tracked_index(if later { 1 } else { -1 })
    else {
        state.status_message = Some(
            if later {
                "No later changed file"
            } else {
                "No earlier changed file"
            }
            .into(),
        );
        return;
    };
    state.change_review.selected_index = index;
    state.change_review.hunk_index = 0;
    state.change_review.scroll = 0;
    state.change_review.reset_diff_cursor();
    let file = state.change_review.files[index].clone();
    state.pending_input_action = Some(crate::tui::commands::InputAction::OpenChangeDiff(file));
}

fn inspect_review_split(state: &crate::app::AppState) -> bool {
    let columns = state.change_review.columns_for_layout(state.viewport_width);
    state.diff_view.split(columns)
}

fn jump_review_hunk(state: &mut crate::app::AppState, later: bool) {
    let split = inspect_review_split(state);
    let offsets = crate::changes::hunk_scroll_offsets(&state.change_review.diff_content, split);
    if offsets.is_empty() {
        return;
    }
    let current = state.change_review.hunk_index.min(offsets.len() - 1);
    let next = if later {
        (current + 1).min(offsets.len() - 1)
    } else {
        current.saturating_sub(1)
    };
    state.change_review.hunk_index = next;
    state.change_review.scroll = offsets[next];
    if !state.change_review.is_commit() {
        state.change_review.cursor = usize::from(offsets[next]);
        state.change_review.select_anchor = None;
    }
}

fn handle_review_comment_editor(
    state: &mut crate::app::AppState,
    code: KeyCode,
    modifiers: KeyModifiers,
) -> bool {
    match code {
        KeyCode::Esc => {
            state.change_review.comment_editor = None;
        }
        KeyCode::Enter => {
            if !state.change_review.save_comment_editor() {
                state.status_message = Some("Comment is empty".into());
            }
        }
        KeyCode::Left => {
            if let Some(editor) = state.change_review.comment_editor.as_mut() {
                editor.cursor = previous_char_boundary(&editor.text, editor.cursor);
            }
        }
        KeyCode::Right => {
            if let Some(editor) = state.change_review.comment_editor.as_mut() {
                editor.cursor = next_char_boundary(&editor.text, editor.cursor);
            }
        }
        KeyCode::Home => {
            if let Some(editor) = state.change_review.comment_editor.as_mut() {
                editor.cursor = 0;
            }
        }
        KeyCode::End => {
            if let Some(editor) = state.change_review.comment_editor.as_mut() {
                editor.cursor = editor.text.len();
            }
        }
        KeyCode::Backspace => {
            if let Some(editor) = state.change_review.comment_editor.as_mut() {
                if editor.cursor > 0 {
                    let previous = previous_char_boundary(&editor.text, editor.cursor);
                    editor.text.replace_range(previous..editor.cursor, "");
                    editor.cursor = previous;
                }
            }
        }
        KeyCode::Char(character)
            if !modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                && !character.is_control() =>
        {
            state.change_review.insert_comment_char(character);
        }
        _ => {}
    }
    true
}

fn send_review_comments(state: &mut crate::app::AppState) {
    let Some(message) =
        crate::changes::format_review_comments_message(&state.change_review.comments)
    else {
        state.status_message = Some("No review comments to send".into());
        return;
    };
    if !state.input.is_empty() {
        state.status_message = Some("Clear the composer before sending review comments".into());
        return;
    }
    state.change_review.open = false;
    state.change_review.comment_editor = None;
    state.input = message;
    state.input_cursor = state.input.len();
    if state.turn_lifecycle.is_active() {
        if crate::queue_composer_draft(state) {
            state.pending_input_action =
                Some(crate::tui::commands::InputAction::PersistSessionQueue);
        }
        return;
    }
    state.pending_composer_submit = true;
}

fn handle_inspect_diff_comment_keys(
    state: &mut crate::app::AppState,
    code: KeyCode,
    modifiers: KeyModifiers,
) -> bool {
    if state.change_review.is_commit() || !review_motion_key(modifiers) {
        return false;
    }
    let split = inspect_review_split(state);
    match code {
        KeyCode::Up | KeyCode::Char('k') => {
            state.change_review.move_cursor(-1, split);
            true
        }
        KeyCode::Down | KeyCode::Char('j') => {
            state.change_review.move_cursor(1, split);
            true
        }
        KeyCode::Char('v') => {
            state.change_review.clamp_cursor(split);
            state.change_review.toggle_line_selection();
            true
        }
        KeyCode::Char('c') => {
            if !state.change_review.open_comment_editor(split) {
                state.status_message = Some("No diff row to comment on".into());
            }
            true
        }
        KeyCode::Char('x') => {
            if !state.change_review.delete_comment_at_cursor(split) {
                state.status_message = Some("No review comment on this row".into());
            }
            true
        }
        KeyCode::Char('i') => {
            state.change_review.open_comment_list();
            true
        }
        KeyCode::Char('D') => {
            discard_review_comments(state);
            true
        }
        KeyCode::Char('S') => {
            send_review_comments(state);
            true
        }
        _ => false,
    }
}

fn discard_review_comments(state: &mut crate::app::AppState) {
    if state.change_review.discard_comments() {
        state.status_message = Some("Discarded pending review comments".into());
    } else {
        state.status_message = Some("No review comments to discard".into());
    }
}

fn handle_inspect_review_queue_keys(
    state: &mut crate::app::AppState,
    code: KeyCode,
    modifiers: KeyModifiers,
) -> bool {
    if state.change_review.is_commit() || !review_motion_key(modifiers) {
        return false;
    }
    if !matches!(
        state.change_review.mode,
        crate::changes::ChangeViewMode::List
            | crate::changes::ChangeViewMode::Diff
            | crate::changes::ChangeViewMode::Comments
    ) {
        return false;
    }
    match code {
        KeyCode::Char('i')
            if state.change_review.mode != crate::changes::ChangeViewMode::Comments =>
        {
            state.change_review.open_comment_list();
            true
        }
        KeyCode::Char('D') => {
            discard_review_comments(state);
            true
        }
        KeyCode::Char('S') if state.change_review.mode != crate::changes::ChangeViewMode::Diff => {
            send_review_comments(state);
            true
        }
        _ => false,
    }
}

fn handle_review_comment_list(
    state: &mut crate::app::AppState,
    code: KeyCode,
    modifiers: KeyModifiers,
) -> bool {
    if state.change_review.mode != crate::changes::ChangeViewMode::Comments {
        return false;
    }
    if handle_inspect_review_queue_keys(state, code, modifiers) {
        return true;
    }
    match code {
        KeyCode::Esc | KeyCode::Char('q') => {
            state.change_review.close_comment_list();
            true
        }
        KeyCode::Up | KeyCode::Char('k') => {
            state.change_review.move_comment_list(-1);
            true
        }
        KeyCode::Down | KeyCode::Char('j') => {
            state.change_review.move_comment_list(1);
            true
        }
        KeyCode::Char('x') => {
            if !state.change_review.delete_comment_at_list_index() {
                state.status_message = Some("No review comment selected".into());
            }
            true
        }
        _ => true,
    }
}

fn handle_change_review(
    state: &mut crate::app::AppState,
    code: KeyCode,
    modifiers: KeyModifiers,
) -> bool {
    use crate::changes::{ChangeViewMode, GitReviewOperation};

    if state.change_review.operation.is_some() {
        if modifiers.contains(KeyModifiers::CONTROL) && code == KeyCode::Char('c') {
            state.pending_input_action =
                Some(crate::tui::commands::InputAction::CancelChangeOperation);
        }
        return true;
    }

    if state.change_review.comment_editor.is_some() {
        return handle_review_comment_editor(state, code, modifiers);
    }

    if handle_review_comment_list(state, code, modifiers) {
        return true;
    }

    if matches!(
        state.change_review.mode,
        ChangeViewMode::List | ChangeViewMode::Diff
    ) {
        if let Some(filter) = review_filter_key(code, modifiers) {
            toggle_review_filter(state, filter);
            return true;
        }
    }

    let selected_visible_file = |state: &crate::app::AppState| {
        let file = state
            .change_review
            .files
            .get(state.change_review.selected_index)
            .cloned()?;
        if state.change_review.is_file_hidden(&file) {
            None
        } else {
            Some(file)
        }
    };

    if state.change_review.mode == ChangeViewMode::Diff
        && handle_inspect_diff_comment_keys(state, code, modifiers)
    {
        return true;
    }

    if state.change_review.mode == ChangeViewMode::List
        && handle_inspect_review_queue_keys(state, code, modifiers)
    {
        return true;
    }

    match state.change_review.mode {
        ChangeViewMode::List => match code {
            KeyCode::Esc | KeyCode::Char('q') => state.change_review.open = false,
            KeyCode::Up | KeyCode::Char('k') => state.change_review.move_visible(-1),
            KeyCode::Down | KeyCode::Char('j') => state.change_review.move_visible(1),
            KeyCode::Char('n')
                if !state.change_review.is_commit() && review_motion_key(modifiers) =>
            {
                state.change_review.move_visible(1);
            }
            KeyCode::Char('p')
                if !state.change_review.is_commit() && review_motion_key(modifiers) =>
            {
                state.change_review.move_visible(-1);
            }
            KeyCode::Char('m')
                if !state.change_review.is_commit() && review_motion_key(modifiers) =>
            {
                mark_change_reviewed(state);
            }
            KeyCode::Enter => {
                if let Some(file) = selected_visible_file(state) {
                    if file.is_tracked() {
                        state.change_review.hunk_index = 0;
                        state.change_review.scroll = 0;
                        state.pending_input_action =
                            Some(crate::tui::commands::InputAction::OpenChangeDiff(file));
                    } else {
                        state.status_message =
                            Some("Untracked file contents are not opened automatically".into());
                    }
                }
            }
            KeyCode::Char('r') if state.change_review.is_commit() => {
                state.pending_input_action =
                    Some(crate::tui::commands::InputAction::RefreshChangeReview);
            }
            KeyCode::Char('s') if state.change_review.is_commit() => {
                if let Some(file) = selected_visible_file(state) {
                    state.pending_input_action =
                        Some(crate::tui::commands::InputAction::StageChange(file));
                }
            }
            KeyCode::Char('u') if state.change_review.is_commit() => {
                if let Some(file) = selected_visible_file(state) {
                    state.pending_input_action =
                        Some(crate::tui::commands::InputAction::UnstageChange(file));
                }
            }
            KeyCode::Char('c') if state.change_review.is_commit() => {
                if state.change_review.files.iter().any(|file| file.staged) {
                    state.change_review.mode = ChangeViewMode::Subject;
                    state.change_review.subject_cursor = state.change_review.subject.len();
                    state.change_review.error = None;
                    state.change_review.notice = None;
                } else {
                    state.change_review.error = Some("No staged changes to commit".into());
                }
            }
            _ => {}
        },
        ChangeViewMode::Diff => match code {
            KeyCode::Esc if !state.change_review.is_commit() => {
                state.change_review.open = false;
            }
            KeyCode::Esc | KeyCode::Char('q') => {
                state.change_review.mode = ChangeViewMode::List;
                state.change_review.scroll = 0;
            }
            KeyCode::Char('[')
                if !state.change_review.is_commit() && review_motion_key(modifiers) =>
            {
                jump_review_hunk(state, false);
            }
            KeyCode::Char(']')
                if !state.change_review.is_commit() && review_motion_key(modifiers) =>
            {
                jump_review_hunk(state, true);
            }
            KeyCode::Char('n')
                if !state.change_review.is_commit() && review_motion_key(modifiers) =>
            {
                open_adjacent_review_file(state, true);
            }
            KeyCode::Char('p')
                if !state.change_review.is_commit() && review_motion_key(modifiers) =>
            {
                open_adjacent_review_file(state, false);
            }
            KeyCode::Char('m')
                if !state.change_review.is_commit() && review_motion_key(modifiers) =>
            {
                mark_change_reviewed(state);
            }
            KeyCode::Char('R')
                if !state.change_review.is_commit() && review_motion_key(modifiers) =>
            {
                mark_hunk_reviewed(state);
            }
            KeyCode::Up | KeyCode::Char('k') => {
                state.change_review.scroll = state.change_review.scroll.saturating_sub(1);
            }
            KeyCode::Down | KeyCode::Char('j') => {
                state.change_review.scroll = state.change_review.scroll.saturating_add(1);
            }
            KeyCode::PageUp | KeyCode::Char('b') => {
                state.change_review.scroll = state.change_review.scroll.saturating_sub(15);
            }
            KeyCode::PageDown | KeyCode::Char(' ') => {
                state.change_review.scroll = state.change_review.scroll.saturating_add(15);
            }
            KeyCode::Home | KeyCode::Char('g') => state.change_review.scroll = 0,
            KeyCode::Char('r') if state.change_review.is_commit() => {
                state.change_review.mode = ChangeViewMode::List;
                state.pending_input_action =
                    Some(crate::tui::commands::InputAction::RefreshChangeReview);
            }
            KeyCode::Char('s') if state.change_review.is_commit() => {
                if let Some(file) = selected_visible_file(state) {
                    state.change_review.mode = ChangeViewMode::List;
                    state.pending_input_action =
                        Some(crate::tui::commands::InputAction::StageChange(file));
                }
            }
            KeyCode::Char('u') if state.change_review.is_commit() => {
                if let Some(file) = selected_visible_file(state) {
                    state.change_review.mode = ChangeViewMode::List;
                    state.pending_input_action =
                        Some(crate::tui::commands::InputAction::UnstageChange(file));
                }
            }
            KeyCode::Char('c') if state.change_review.is_commit() => {
                if state.change_review.files.iter().any(|file| file.staged) {
                    state.change_review.mode = ChangeViewMode::Subject;
                    state.change_review.subject_cursor = state.change_review.subject.len();
                    state.change_review.error = None;
                } else {
                    state.change_review.error = Some("No staged changes to commit".into());
                }
            }
            _ => {}
        },
        ChangeViewMode::Comments => {}
        ChangeViewMode::Subject => match code {
            KeyCode::Esc => {
                state.change_review.mode = ChangeViewMode::List;
                state.change_review.error = None;
            }
            KeyCode::Enter => {
                match crate::changes::validate_commit_subject(&state.change_review.subject) {
                    Ok(subject) => {
                        state.pending_input_action =
                            Some(crate::tui::commands::InputAction::PrepareCommit(subject));
                        state.change_review.operation = Some(GitReviewOperation::Preparing);
                        state.change_review.loading = true;
                        state.change_review.error = None;
                    }
                    Err(error) => state.change_review.error = Some(error),
                }
            }
            KeyCode::Left => {
                state.change_review.subject_cursor = previous_char_boundary(
                    &state.change_review.subject,
                    state.change_review.subject_cursor,
                );
            }
            KeyCode::Right => {
                state.change_review.subject_cursor = next_char_boundary(
                    &state.change_review.subject,
                    state.change_review.subject_cursor,
                );
            }
            KeyCode::Home => state.change_review.subject_cursor = 0,
            KeyCode::End => {
                state.change_review.subject_cursor = state.change_review.subject.len();
            }
            KeyCode::Backspace if state.change_review.subject_cursor > 0 => {
                let previous = previous_char_boundary(
                    &state.change_review.subject,
                    state.change_review.subject_cursor,
                );
                state
                    .change_review
                    .subject
                    .replace_range(previous..state.change_review.subject_cursor, "");
                state.change_review.subject_cursor = previous;
                state.change_review.error = None;
            }
            KeyCode::Delete
                if state.change_review.subject_cursor < state.change_review.subject.len() =>
            {
                let next = next_char_boundary(
                    &state.change_review.subject,
                    state.change_review.subject_cursor,
                );
                state
                    .change_review
                    .subject
                    .replace_range(state.change_review.subject_cursor..next, "");
                state.change_review.error = None;
            }
            KeyCode::Char(character)
                if !modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                    && !character.is_control() =>
            {
                if state.change_review.subject.chars().count()
                    < crate::changes::MAX_COMMIT_SUBJECT_CHARS
                {
                    state
                        .change_review
                        .subject
                        .insert(state.change_review.subject_cursor, character);
                    state.change_review.subject_cursor += character.len_utf8();
                    state.change_review.error = None;
                } else {
                    state.change_review.error = Some(format!(
                        "Commit subject must be at most {} characters",
                        crate::changes::MAX_COMMIT_SUBJECT_CHARS
                    ));
                }
            }
            _ => {}
        },
        ChangeViewMode::Confirm => match code {
            KeyCode::Esc => {
                state.change_review.mode = ChangeViewMode::Subject;
                state.change_review.commit_snapshot = None;
                state.change_review.commit_selected = false;
            }
            KeyCode::Left | KeyCode::Right | KeyCode::Tab => {
                state.change_review.commit_selected = !state.change_review.commit_selected;
            }
            KeyCode::Up | KeyCode::Char('k') => {
                state.change_review.confirm_scroll =
                    state.change_review.confirm_scroll.saturating_sub(1);
            }
            KeyCode::Down | KeyCode::Char('j') => {
                state.change_review.confirm_scroll =
                    state.change_review.confirm_scroll.saturating_add(1);
            }
            KeyCode::PageUp | KeyCode::Char('b') => {
                state.change_review.confirm_scroll =
                    state.change_review.confirm_scroll.saturating_sub(15);
            }
            KeyCode::PageDown | KeyCode::Char(' ') => {
                state.change_review.confirm_scroll =
                    state.change_review.confirm_scroll.saturating_add(15);
            }
            KeyCode::Home | KeyCode::Char('g') => state.change_review.confirm_scroll = 0,
            KeyCode::Enter if state.change_review.commit_selected => {
                if let Some(snapshot) = state.change_review.commit_snapshot.clone() {
                    state.pending_input_action =
                        Some(crate::tui::commands::InputAction::CommitChanges {
                            snapshot,
                            subject: state.change_review.subject.clone(),
                        });
                    state.change_review.operation = Some(GitReviewOperation::Committing);
                    state.change_review.loading = true;
                    state.change_review.error = None;
                } else {
                    state.change_review.mode = ChangeViewMode::Subject;
                    state.change_review.error = Some("Commit snapshot is unavailable".into());
                }
            }
            KeyCode::Enter => {
                state.change_review.mode = ChangeViewMode::Subject;
                state.change_review.commit_snapshot = None;
                state.change_review.commit_selected = false;
            }
            _ => {}
        },
    }
    true
}

fn handle_change_walkthrough(
    state: &mut crate::app::AppState,
    code: KeyCode,
    modifiers: KeyModifiers,
) -> bool {
    let Some(status) = state
        .change_walkthrough
        .as_ref()
        .map(|walkthrough| walkthrough.status.clone())
    else {
        return false;
    };
    let busy = matches!(
        status,
        crate::change_walkthrough::ChangeWalkthroughStatus::Capturing
            | crate::change_walkthrough::ChangeWalkthroughStatus::Generating
    );
    match (modifiers, code) {
        (_, KeyCode::Esc) => {
            state.change_walkthrough = None;
            state.change_walkthrough_requested = false;
            state.change_walkthrough_generation =
                state.change_walkthrough_generation.wrapping_add(1);
            state.pending_input_action =
                Some(crate::tui::commands::InputAction::CancelChangeWalkthrough);
        }
        (KeyModifiers::SHIFT, KeyCode::Char('R')) if !busy => {
            state.change_walkthrough_generation =
                state.change_walkthrough_generation.wrapping_add(1);
            let generation = state.change_walkthrough_generation;
            let walkthrough = state
                .change_walkthrough
                .as_mut()
                .expect("walkthrough exists");
            walkthrough.status = crate::change_walkthrough::ChangeWalkthroughStatus::Capturing;
            walkthrough.source_hash = None;
            walkthrough.included_files.clear();
            walkthrough.refusal = None;
            walkthrough.result = None;
            walkthrough.error = None;
            walkthrough.freshness_error = None;
            walkthrough.scroll = 0;
            walkthrough.generation = generation;
            state.change_walkthrough_requested = true;
            state.pending_input_action =
                Some(crate::tui::commands::InputAction::CancelChangeWalkthrough);
        }
        (_, KeyCode::Up) | (_, KeyCode::Char('k')) if !busy => {
            let walkthrough = state
                .change_walkthrough
                .as_mut()
                .expect("walkthrough exists");
            walkthrough.scroll = walkthrough.scroll.saturating_sub(1);
        }
        (_, KeyCode::Down) | (_, KeyCode::Char('j')) if !busy => {
            let walkthrough = state
                .change_walkthrough
                .as_mut()
                .expect("walkthrough exists");
            walkthrough.scroll = walkthrough.scroll.saturating_add(1);
        }
        (_, KeyCode::PageUp) if !busy => {
            let walkthrough = state
                .change_walkthrough
                .as_mut()
                .expect("walkthrough exists");
            walkthrough.scroll = walkthrough.scroll.saturating_sub(15);
        }
        (_, KeyCode::PageDown) | (_, KeyCode::Char(' ')) if !busy => {
            let walkthrough = state
                .change_walkthrough
                .as_mut()
                .expect("walkthrough exists");
            walkthrough.scroll = walkthrough.scroll.saturating_add(15);
        }
        (_, KeyCode::Home) | (_, KeyCode::Char('g')) if !busy => {
            state
                .change_walkthrough
                .as_mut()
                .expect("walkthrough exists")
                .scroll = 0;
        }
        _ => {}
    }
    true
}

fn handle_jobs_view(state: &mut crate::app::AppState, code: KeyCode) -> bool {
    let activity_count =
        state.job_list.len() + state.watch_list.len() + state.delegation_list.len();
    let delegation_offset = state.job_list.len() + state.watch_list.len();
    let selected_delegation = state
        .selected_job_idx
        .checked_sub(delegation_offset)
        .and_then(|index| state.delegation_list.get(index));
    match code {
        KeyCode::Esc | KeyCode::Char('q') => {
            if state.delegation_correction_confirmation.take().is_some() {
                state.status_message = Some("Delegation correction cancelled".into());
            } else if state.job_detail_open {
                state.job_detail_open = false;
            } else {
                state.jobs_view_open = false;
            }
        }
        KeyCode::Up | KeyCode::Char('k') => {
            if state.job_detail_open {
                state.job_scroll = state.job_scroll.saturating_sub(1);
            } else {
                state.selected_job_idx = state.selected_job_idx.saturating_sub(1);
            }
        }
        KeyCode::Down | KeyCode::Char('j') => {
            if state.job_detail_open {
                state.job_scroll = state.job_scroll.saturating_add(1);
            } else if state.selected_job_idx + 1 < activity_count {
                state.selected_job_idx += 1;
            }
        }
        KeyCode::PageUp if state.job_detail_open => {
            state.job_scroll = state.job_scroll.saturating_sub(15);
        }
        KeyCode::PageDown if state.job_detail_open => {
            state.job_scroll = state.job_scroll.saturating_add(15);
        }
        KeyCode::Enter => {
            if activity_count > 0 {
                state.job_detail_open = !state.job_detail_open;
                state.job_scroll = 0;
            }
        }
        KeyCode::Char('x') => {
            if let Some(job) = state.job_list.get(state.selected_job_idx) {
                if !job.status.is_terminal() {
                    state.pending_input_action =
                        Some(crate::tui::commands::InputAction::KillJob(job.id));
                }
            } else if let Some(watcher) = state
                .watch_list
                .get(state.selected_job_idx.saturating_sub(state.job_list.len()))
            {
                if !watcher.event.state.is_terminal() {
                    state.pending_input_action = Some(
                        crate::tui::commands::InputAction::StopWatcher(watcher.watch_id),
                    );
                }
            } else if let Some(delegation) = selected_delegation {
                if !delegation.status.is_terminal() {
                    state.pending_input_action =
                        Some(crate::tui::commands::InputAction::CancelDelegation(
                            delegation.job_id.clone(),
                        ));
                }
            }
        }
        KeyCode::Char('i') => {
            if let Some(job) = state.job_list.get(state.selected_job_idx) {
                if job.status == crate::jobs::JobStatus::Running {
                    state.job_stdin_target = Some(job.id);
                    state.jobs_view_open = false;
                    state.input.clear();
                    state.input_cursor = 0;
                    state.composer_ui.clear_for_new_draft();
                    state.composer_attachments.clear();
                    state.pasted_images.clear();
                    state.status_message =
                        Some(format!("Type stdin for job {} and press Enter", job.id));
                }
            } else if selected_delegation.is_some() {
                state.status_message = Some("Codex-team delegations do not accept stdin".into());
            } else if state.selected_job_idx >= state.job_list.len() && !state.watch_list.is_empty()
            {
                state.status_message =
                    Some("PID watchers do not accept stdin; the target process is external".into());
            }
        }
        KeyCode::Char('r') => {
            state.jobs_refresh_requested = true;
            if let Some(delegation) = selected_delegation {
                state.mechanistic_request = Some(crate::app::MechanisticUiRequest::Recover(
                    delegation.job_id.clone(),
                ));
            }
        }
        KeyCode::Char('a') if selected_delegation.is_some_and(|job| job.status.is_terminal()) => {
            let job = selected_delegation.expect("checked");
            state.pending_input_action =
                Some(crate::tui::commands::InputAction::FeedbackDelegation {
                    job_id: job.job_id.clone(),
                    category: crate::mechanistic_delegation::DelegationFeedbackCategory::Accepted,
                    correction_confirmed: false,
                });
        }
        KeyCode::Char(key @ ('1' | '2' | '3' | '4' | '5'))
            if selected_delegation.is_some_and(|job| job.status.is_terminal()) =>
        {
            let category = match key {
                '1' => crate::mechanistic_delegation::DelegationFeedbackCategory::IncorrectResult,
                '2' => crate::mechanistic_delegation::DelegationFeedbackCategory::Incomplete,
                '3' => crate::mechanistic_delegation::DelegationFeedbackCategory::WrongMatch,
                '4' => crate::mechanistic_delegation::DelegationFeedbackCategory::Unsafe,
                _ => crate::mechanistic_delegation::DelegationFeedbackCategory::Stale,
            };
            let job = selected_delegation.expect("checked");
            state.pending_input_action =
                Some(crate::tui::commands::InputAction::FeedbackDelegation {
                    job_id: job.job_id.clone(),
                    category,
                    correction_confirmed: false,
                });
        }
        KeyCode::Char('C') if selected_delegation.is_some_and(|job| job.status.is_terminal()) => {
            let job = selected_delegation.expect("checked");
            state.delegation_correction_confirmation = Some(job.job_id.clone());
            state.status_message =
                Some("Press y to confirm human correction feedback, or Esc to cancel".into());
        }
        KeyCode::Char('y') => {
            if let Some(job_id) = state.delegation_correction_confirmation.take() {
                state.pending_input_action = Some(
                    crate::tui::commands::InputAction::FeedbackDelegation {
                        job_id,
                        category: crate::mechanistic_delegation::DelegationFeedbackCategory::IncorrectResult,
                        correction_confirmed: true,
                    },
                );
            }
        }
        _ => {}
    }
    true
}

fn handle_terminal_manager(
    state: &mut crate::app::AppState,
    code: KeyCode,
    modifiers: KeyModifiers,
) -> bool {
    let Some(manager) = state.terminal_manager.as_mut() else {
        return false;
    };
    if manager.busy {
        return true;
    }
    if let Some(confirmation) = manager.kill_confirmation.as_mut() {
        match code {
            KeyCode::Esc => manager.kill_confirmation = None,
            KeyCode::Left | KeyCode::Right | KeyCode::Tab => {
                confirmation.kill_selected = !confirmation.kill_selected;
            }
            KeyCode::Enter if confirmation.kill_selected => {
                let name = confirmation.name.clone();
                manager.busy = true;
                manager.error = None;
                state.pending_input_action =
                    Some(crate::tui::commands::InputAction::KillTerminal(name));
            }
            KeyCode::Enter => manager.kill_confirmation = None,
            _ => {}
        }
        return true;
    }
    if let crate::app::TerminalManagerMode::Create { name, cursor } = &mut manager.mode {
        match code {
            KeyCode::Esc => manager.mode = crate::app::TerminalManagerMode::List,
            KeyCode::Enter => {
                if crate::terminal_sessions::valid_session_name(name) {
                    let name = name.clone();
                    manager.busy = true;
                    manager.error = None;
                    state.pending_input_action =
                        Some(crate::tui::commands::InputAction::CreateTerminal(name));
                } else {
                    manager.error = Some("Name must start with a letter or digit and use at most 64 letters, digits, '.', '_' or '-'".into());
                }
            }
            KeyCode::Char(character)
                if !modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                name.insert(*cursor, character);
                *cursor += character.len_utf8();
            }
            KeyCode::Backspace if *cursor > 0 => {
                let previous = previous_char_boundary(name, *cursor);
                name.replace_range(previous..*cursor, "");
                *cursor = previous;
            }
            KeyCode::Delete if *cursor < name.len() => {
                let next = next_char_boundary(name, *cursor);
                name.replace_range(*cursor..next, "");
            }
            KeyCode::Left => *cursor = previous_char_boundary(name, *cursor),
            KeyCode::Right => *cursor = next_char_boundary(name, *cursor),
            KeyCode::Home => *cursor = 0,
            KeyCode::End => *cursor = name.len(),
            _ => {}
        }
        return true;
    }

    let filtered_len = manager.filtered_indices().len();
    match (modifiers, code) {
        (_, KeyCode::Esc) => state.terminal_manager = None,
        (mods, KeyCode::Char('a' | 'A')) if mods.contains(KeyModifiers::SHIFT) => {
            manager.mode = crate::app::TerminalManagerMode::Create {
                name: String::new(),
                cursor: 0,
            };
            manager.error = None;
        }
        (mods, KeyCode::Char('d' | 'D')) if mods.contains(KeyModifiers::SHIFT) => {
            if let Some(session) = manager.selected_session() {
                let name = session.name.clone();
                manager.busy = true;
                manager.error = None;
                state.pending_input_action =
                    Some(crate::tui::commands::InputAction::DetachTerminal(name));
            }
        }
        (mods, KeyCode::Char('k' | 'K')) if mods.contains(KeyModifiers::SHIFT) => {
            if let Some(session) = manager.selected_session() {
                manager.kill_confirmation = Some(crate::app::TerminalKillConfirmation {
                    name: session.name.clone(),
                    kill_selected: false,
                });
            }
        }
        (_, KeyCode::Enter) => {
            if let Some(session) = manager.selected_session() {
                let name = session.name.clone();
                manager.busy = true;
                manager.error = None;
                state.pending_input_action =
                    Some(crate::tui::commands::InputAction::AttachTerminal(name));
            }
        }
        (_, KeyCode::Up) | (_, KeyCode::Char('k')) => {
            manager.selected_idx = manager.selected_idx.saturating_sub(1);
        }
        (_, KeyCode::Down) | (_, KeyCode::Char('j')) => {
            manager.selected_idx = (manager.selected_idx + 1).min(filtered_len.saturating_sub(1));
        }
        (_, KeyCode::Home) => manager.selected_idx = 0,
        (_, KeyCode::End) => manager.selected_idx = filtered_len.saturating_sub(1),
        (_, KeyCode::PageUp) => {
            manager.selected_idx = manager.selected_idx.saturating_sub(10);
        }
        (_, KeyCode::PageDown) => {
            manager.selected_idx = (manager.selected_idx + 10).min(filtered_len.saturating_sub(1));
        }
        (_, KeyCode::Backspace) => {
            manager.filter.pop();
            manager.selected_idx = 0;
        }
        (_, KeyCode::Char('r')) => {
            manager.busy = true;
            manager.error = None;
            state.terminal_refresh_requested = true;
        }
        (mods, KeyCode::Char(character))
            if !mods.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
        {
            manager.filter.push(character);
            manager.selected_idx = 0;
        }
        _ => {}
    }
    true
}

fn handle_theme_manager(
    state: &mut crate::app::AppState,
    code: KeyCode,
    modifiers: KeyModifiers,
) -> bool {
    if state.theme_manager.is_none() {
        return false;
    }
    if state
        .theme_manager
        .as_ref()
        .is_some_and(|manager| manager.busy)
    {
        return true;
    }
    let filtered_len = state
        .theme_manager
        .as_ref()
        .map(|manager| manager.filtered_rows(&state.user_themes.themes).len())
        .unwrap_or(0);
    let choice = state
        .theme_manager
        .as_ref()
        .and_then(|manager| manager.selected_theme(&state.user_themes.themes));
    let file_error = match &choice {
        Some(crate::ui_settings::ThemeChoice::User { id, .. }) => state
            .user_themes
            .themes
            .iter()
            .find(|theme| &theme.id == id)
            .and_then(|theme| theme.error.clone()),
        _ => None,
    };
    let Some(manager) = state.theme_manager.as_mut() else {
        return false;
    };
    match (modifiers, code) {
        (_, KeyCode::Esc) => state.theme_manager = None,
        (_, KeyCode::Enter) => {
            if let Some(error) = file_error {
                manager.error = Some(error);
            } else if let Some(theme) = choice {
                if state.run_capabilities.config_writes {
                    manager.busy = true;
                    manager.error = None;
                    state.pending_input_action =
                        Some(crate::tui::commands::InputAction::SaveTheme(theme));
                } else {
                    manager.error = Some("Theme preview is available in bare mode, but persistent changes require rerunning without --profile bare".into());
                }
            }
        }
        (_, KeyCode::Up) | (_, KeyCode::Char('k')) => {
            manager.selected_idx = manager.selected_idx.saturating_sub(1);
        }
        (_, KeyCode::Down) | (_, KeyCode::Char('j')) => {
            manager.selected_idx = (manager.selected_idx + 1).min(filtered_len.saturating_sub(1));
        }
        (_, KeyCode::Home) => manager.selected_idx = 0,
        (_, KeyCode::End) => manager.selected_idx = filtered_len.saturating_sub(1),
        (_, KeyCode::Backspace) => {
            manager.filter.pop();
            manager.selected_idx = 0;
        }
        (mods, KeyCode::Char(character))
            if !mods.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
        {
            manager.filter.push(character);
            manager.selected_idx = 0;
        }
        _ => {}
    }
    true
}

fn handle_statusline_manager(
    state: &mut crate::app::AppState,
    code: KeyCode,
    modifiers: KeyModifiers,
) -> bool {
    let Some(manager) = state.statusline_manager.as_mut() else {
        return false;
    };
    if manager.busy {
        return true;
    }
    let selected = crate::ui_settings::StatusField::ALL[manager
        .selected_idx
        .min(crate::ui_settings::StatusField::ALL.len() - 1)];
    match (modifiers, code) {
        (_, KeyCode::Esc) => {
            if manager.testing {
                state.pending_input_action =
                    Some(crate::tui::commands::InputAction::CancelStatusCommand);
            }
            state.statusline_manager = None;
        }
        (_, KeyCode::Enter) => {
            if state.run_capabilities.config_writes {
                manager.busy = true;
                manager.error = None;
                state.pending_input_action =
                    Some(crate::tui::commands::InputAction::SaveStatusline(
                        crate::ui_settings::StatuslineUpdate {
                            fields: manager.fields.clone(),
                            custom_enabled: manager.custom_enabled,
                        },
                    ));
            } else {
                manager.error = Some("Statusline preview is available in bare mode, but persistent changes require rerunning without --profile bare".into());
            }
        }
        (mods, KeyCode::Up) if mods.contains(KeyModifiers::SHIFT) => {
            if let Some(index) = manager.fields.iter().position(|field| *field == selected) {
                if index > 0 {
                    manager.fields.swap(index, index - 1);
                }
            }
        }
        (mods, KeyCode::Down) if mods.contains(KeyModifiers::SHIFT) => {
            if let Some(index) = manager.fields.iter().position(|field| *field == selected) {
                if index + 1 < manager.fields.len() {
                    manager.fields.swap(index, index + 1);
                }
            }
        }
        (_, KeyCode::Up) | (_, KeyCode::Char('k')) => {
            manager.selected_idx = manager.selected_idx.saturating_sub(1);
        }
        (_, KeyCode::Down) | (_, KeyCode::Char('j')) => {
            manager.selected_idx =
                (manager.selected_idx + 1).min(crate::ui_settings::StatusField::ALL.len() - 1);
        }
        (_, KeyCode::Home) => manager.selected_idx = 0,
        (_, KeyCode::End) => {
            manager.selected_idx = crate::ui_settings::StatusField::ALL.len() - 1;
        }
        (_, KeyCode::Char(' ')) => {
            if let Some(index) = manager.fields.iter().position(|field| *field == selected) {
                manager.fields.remove(index);
            } else {
                manager.fields.push(selected);
            }
            manager.error = None;
        }
        (_, KeyCode::Char('e')) => {
            if manager.custom_configured {
                manager.custom_enabled = !manager.custom_enabled;
                manager.error = None;
            } else {
                manager.error = Some("Configure ui.statusline.custom_command in the active profile before enabling it".into());
            }
        }
        (mods, KeyCode::Char('t' | 'T')) if mods.contains(KeyModifiers::SHIFT) => {
            if manager.custom_configured {
                manager.testing = true;
                manager.error = None;
                state.pending_input_action =
                    Some(crate::tui::commands::InputAction::TestStatusCommand);
            } else {
                manager.error = Some("No custom status command is configured".into());
            }
        }
        _ => {}
    }
    true
}

fn handle_notification_picker(state: &mut crate::app::AppState, code: KeyCode) -> bool {
    let Some(picker) = state.notification_picker.as_mut() else {
        return false;
    };
    if picker.busy {
        return true;
    }
    match code {
        KeyCode::Esc => state.notification_picker = None,
        KeyCode::Up | KeyCode::Char('k') => {
            picker.selected_idx = picker.selected_idx.saturating_sub(1);
            picker.error = None;
        }
        KeyCode::Down | KeyCode::Char('j') => {
            picker.selected_idx =
                (picker.selected_idx + 1).min(crate::ui_settings::NotificationStyle::ALL.len() - 1);
            picker.error = None;
        }
        KeyCode::Home => picker.selected_idx = 0,
        KeyCode::End => {
            picker.selected_idx = crate::ui_settings::NotificationStyle::ALL.len() - 1;
        }
        KeyCode::Enter => {
            if state.run_capabilities.config_writes {
                let selected = picker.selected();
                picker.busy = true;
                picker.error = None;
                state.pending_input_action = Some(
                    crate::tui::commands::InputAction::SaveNotification(selected),
                );
            } else {
                picker.error = Some(
                    "Notification settings cannot be saved in bare mode; rerun without --profile bare"
                        .into(),
                );
            }
        }
        _ => {}
    }
    true
}

fn handle_copy_picker(
    state: &mut crate::app::AppState,
    code: KeyCode,
    modifiers: KeyModifiers,
) -> bool {
    use crate::app::CopyPickerLevel;

    let Some(picker) = state.copy_picker.as_mut() else {
        return false;
    };
    match code {
        KeyCode::Esc => match picker.level {
            CopyPickerLevel::Messages => state.copy_picker = None,
            CopyPickerLevel::Parts { .. } => {
                picker.level = CopyPickerLevel::Messages;
                picker.filter.clear();
                picker.selected_idx = 0;
            }
        },
        KeyCode::Up => picker.selected_idx = picker.selected_idx.saturating_sub(1),
        KeyCode::Down => {
            picker.selected_idx =
                (picker.selected_idx + 1).min(picker.visible_len().saturating_sub(1));
        }
        KeyCode::Home => picker.selected_idx = 0,
        KeyCode::End => picker.selected_idx = picker.visible_len().saturating_sub(1),
        KeyCode::Backspace => {
            if picker.filter.pop().is_none()
                && matches!(picker.level, CopyPickerLevel::Parts { .. })
            {
                picker.level = CopyPickerLevel::Messages;
            }
            picker.selected_idx = 0;
        }
        KeyCode::Char(character)
            if !modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
        {
            picker.filter.push(character);
            picker.selected_idx = 0;
        }
        KeyCode::Enter => match picker.level {
            CopyPickerLevel::Messages => {
                if let Some(message_index) = picker
                    .filtered_message_indices()
                    .get(picker.selected_idx)
                    .copied()
                {
                    picker.level = CopyPickerLevel::Parts { message_index };
                    picker.filter.clear();
                    picker.selected_idx = 0;
                }
            }
            CopyPickerLevel::Parts { message_index } => {
                let selected = picker
                    .filtered_part_indices(message_index)
                    .get(picker.selected_idx)
                    .and_then(|part_index| picker.messages[message_index].parts.get(*part_index))
                    .cloned();
                if let Some(part) = selected {
                    state.copy_picker = None;
                    if copy_text_to_clipboard_or_osc52(&part.value).is_ok() {
                        state.status_message = None;
                        state.show_toast(
                            format!("Copied {}", part.label.to_ascii_lowercase()),
                            crate::app::ToastKind::Success,
                        );
                    } else {
                        state.status_message =
                            Some("Clipboard unavailable; nothing was copied".into());
                        state.show_toast("Clipboard unavailable", crate::app::ToastKind::Error);
                    }
                }
            }
        },
        _ => {}
    }
    true
}

fn handle_command_output_picker(state: &mut crate::app::AppState, code: KeyCode) -> bool {
    let Some(picker) = state.command_output_picker.as_mut() else {
        return false;
    };
    if picker.busy {
        return true;
    }
    match code {
        KeyCode::Esc => state.command_output_picker = None,
        KeyCode::Up | KeyCode::Char('k') => {
            picker.selected_idx = picker.selected_idx.saturating_sub(1);
            picker.error = None;
        }
        KeyCode::Down | KeyCode::Char('j') => {
            picker.selected_idx =
                (picker.selected_idx + 1).min(crate::config::CommandOutputPolicy::ALL.len() - 1);
            picker.error = None;
        }
        KeyCode::Home => picker.selected_idx = 0,
        KeyCode::End => picker.selected_idx = crate::config::CommandOutputPolicy::ALL.len() - 1,
        KeyCode::Enter => {
            if state.run_capabilities.config_writes {
                let selected = picker.selected();
                picker.busy = true;
                picker.error = None;
                state.pending_input_action = Some(
                    crate::tui::commands::InputAction::SaveCommandOutput(selected),
                );
            } else {
                picker.error = Some(
                    "Command output settings cannot be saved in bare mode; rerun without --profile bare"
                        .into(),
                );
            }
        }
        _ => {}
    }
    true
}

fn handle_output_full_confirmation(state: &mut crate::app::AppState, code: KeyCode) -> bool {
    let Some(confirmation) = state.output_full_confirmation.as_mut() else {
        return false;
    };
    if confirmation.busy {
        return true;
    }
    match code {
        KeyCode::Esc => state.output_full_confirmation = None,
        KeyCode::Left | KeyCode::Char('h') => confirmation.run_selected = false,
        KeyCode::Right | KeyCode::Char('l') => confirmation.run_selected = true,
        KeyCode::Enter if confirmation.run_selected => {
            confirmation.busy = true;
            confirmation.error = None;
            state.pending_input_action = Some(crate::tui::commands::InputAction::RerunFullCommand(
                confirmation.rerun.clone(),
            ));
        }
        KeyCode::Enter => state.output_full_confirmation = None,
        _ => {}
    }
    true
}

fn handle_scratch_delete_confirmation(state: &mut crate::app::AppState, code: KeyCode) -> bool {
    let Some(confirmation) = state.scratch_delete_confirmation.as_mut() else {
        return false;
    };
    match code {
        KeyCode::Esc => state.scratch_delete_confirmation = None,
        KeyCode::Left | KeyCode::Char('h') => confirmation.delete_selected = false,
        KeyCode::Right | KeyCode::Char('l') => confirmation.delete_selected = true,
        KeyCode::Enter if confirmation.delete_selected => {
            state.pending_input_action = Some(crate::tui::commands::InputAction::DeleteScratch(
                confirmation.id,
            ));
        }
        KeyCode::Enter => state.scratch_delete_confirmation = None,
        _ => {}
    }
    true
}

fn handle_route_preset_picker(state: &mut crate::app::AppState, code: KeyCode) -> bool {
    let Some(picker) = state.route_preset_picker.as_mut() else {
        return false;
    };
    match code {
        KeyCode::Esc => state.route_preset_picker = None,
        KeyCode::Up | KeyCode::Char('k') => {
            picker.selected_idx = picker.selected_idx.saturating_sub(1);
            picker.error = None;
        }
        KeyCode::Down | KeyCode::Char('j') => {
            picker.selected_idx =
                (picker.selected_idx + 1).min(picker.rows.len().saturating_sub(1));
            picker.error = None;
        }
        KeyCode::Home => picker.selected_idx = 0,
        KeyCode::End => picker.selected_idx = picker.rows.len().saturating_sub(1),
        KeyCode::Enter => {
            if let Some(name) = picker.selected().map(|row| row.name.clone()) {
                state.pending_input_action =
                    Some(crate::tui::commands::InputAction::ApplyRoutePreset(name));
            } else {
                picker.error =
                    Some("No route presets are configured; use /preset-save <name>".into());
            }
        }
        _ => {}
    }
    true
}

fn handle_reasoning_picker(state: &mut crate::app::AppState, code: KeyCode) -> bool {
    let Some(picker) = state.reasoning_picker.as_mut() else {
        return false;
    };
    match code {
        KeyCode::Esc => state.reasoning_picker = None,
        KeyCode::Up | KeyCode::Char('k') => {
            picker.selected_idx = picker.selected_idx.saturating_sub(1);
        }
        KeyCode::Down | KeyCode::Char('j') => {
            picker.selected_idx =
                (picker.selected_idx + 1).min(picker.efforts.len().saturating_sub(1));
        }
        KeyCode::Home => picker.selected_idx = 0,
        KeyCode::End => picker.selected_idx = picker.efforts.len().saturating_sub(1),
        KeyCode::Enter => {
            if let Some(effort) = picker.selected() {
                state.reasoning_picker = None;
                state.pending_input_action =
                    Some(crate::tui::commands::InputAction::SelectReasoning(effort));
            }
        }
        _ => {}
    }
    true
}

fn handle_route_preset_overwrite(state: &mut crate::app::AppState, code: KeyCode) -> bool {
    let Some(confirmation) = state.route_preset_overwrite.as_mut() else {
        return false;
    };
    if confirmation.busy {
        return true;
    }
    match code {
        KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('N') => {
            state.route_preset_overwrite = None;
        }
        KeyCode::Left | KeyCode::Right | KeyCode::Tab | KeyCode::Char('h') | KeyCode::Char('l') => {
            confirmation.save_selected = !confirmation.save_selected;
            confirmation.error = None;
        }
        KeyCode::Char('y') | KeyCode::Char('Y') => {
            confirmation.save_selected = true;
            confirmation.error = None;
        }
        KeyCode::Enter if confirmation.save_selected => {
            confirmation.busy = true;
            confirmation.error = None;
            state.pending_input_action = Some(crate::tui::commands::InputAction::SaveRoutePreset {
                name: confirmation.name.clone(),
                preset: confirmation.preset.clone(),
            });
        }
        KeyCode::Enter => state.route_preset_overwrite = None,
        _ => {}
    }
    true
}

fn queue_previous_sessions(state: &mut crate::app::AppState) {
    let busy = state.turn_lifecycle.is_active() || state.review_in_flight;
    queue_command(
        state,
        crate::tui::commands::CommandAction {
            id: crate::tui::commands::CommandId::Resume,
            args: String::new(),
        },
        busy,
    );
}

fn queue_command(
    state: &mut crate::app::AppState,
    action: crate::tui::commands::CommandAction,
    busy: bool,
) {
    let Some(spec) = crate::tui::commands::COMMANDS
        .iter()
        .find(|spec| spec.id == action.id)
    else {
        return;
    };
    // Listing previous sessions does not switch the open conversation.
    let browse_sessions =
        action.id == crate::tui::commands::CommandId::Resume && action.args.is_empty();
    if busy
        && !browse_sessions
        && matches!(
            spec.availability,
            crate::tui::commands::CommandAvailability::IdleOnly
        )
    {
        state.status_message = Some(format!(
            "/{} is unavailable while a turn is running",
            spec.name
        ));
    } else {
        state.pending_input_action = Some(crate::tui::commands::InputAction::Command(action));
    }
}

pub fn build_model_list(
    providers: &std::collections::HashMap<String, crate::config::ProviderConfig>,
) -> Vec<ModelInfo> {
    build_model_list_with_catalog(providers, &std::collections::HashMap::new(), None)
}

pub fn build_model_list_with_catalog(
    providers: &std::collections::HashMap<String, crate::config::ProviderConfig>,
    discovered: &std::collections::HashMap<String, Vec<String>>,
    preferred_provider: Option<&str>,
) -> Vec<ModelInfo> {
    let mut provider_names: Vec<&String> = providers.keys().collect();
    provider_names.sort_by(|left, right| {
        let left_preferred = preferred_provider.is_some_and(|preferred| preferred == left.as_str());
        let right_preferred =
            preferred_provider.is_some_and(|preferred| preferred == right.as_str());
        right_preferred
            .cmp(&left_preferred)
            .then_with(|| left.cmp(right))
    });
    let mut models = Vec::new();
    for name in provider_names {
        let provider = &providers[name];
        let mut model_ids = std::collections::BTreeSet::new();
        model_ids.extend(provider.models.iter().cloned());
        if let Some(live) = discovered.get(name) {
            model_ids.extend(live.iter().cloned());
        }
        // A first-party route has a closed contract. Catalog and saved ids
        // outside that contract are not selectable.
        if crate::provider_contract::route_family(name, provider).is_some()
            && !crate::model_catalog::native_codex_catalog(name, provider)
        {
            model_ids
                .retain(|model| crate::provider_contract::resolve(name, provider, model).is_some());
            if model_ids.is_empty() {
                model_ids.extend(crate::model_catalog::documented_chat_models(name, provider));
            }
        }
        for mid in model_ids {
            models.push(ModelInfo {
                id: mid.clone(),
                provider: name.clone(),
                display_name: mid,
            });
        }
    }
    if models.is_empty() {
        models.push(ModelInfo {
            id: "auto".into(),
            provider: "default".into(),
            display_name: "auto".into(),
        });
    }
    models
}

fn personality_file(state: &crate::app::AppState) -> Option<std::path::PathBuf> {
    let config = std::path::PathBuf::from(state.config_path.as_deref()?);
    let name = config.file_name().and_then(|name| name.to_str())?;
    if name == "config.toml" {
        return Some(config.with_file_name("personality.md"));
    }
    let stem = config.file_stem().and_then(|name| name.to_str())?;
    Some(config.with_file_name(stem).join("personality.md"))
}

fn open_personality_settings(state: &mut crate::app::AppState) {
    let Some(target) = personality_file(state) else {
        state.status_message = Some("Personality file is not available for this profile".into());
        return;
    };
    if state.run_capabilities.config_writes {
        if let Err(error) = crate::harness_personality::ensure_seeded_at(&target) {
            state.status_message = Some(format!("Personality could not be prepared: {error}"));
            return;
        }
    }
    let stored = crate::harness_personality::read_at(&target).ok().flatten();
    let sections = crate::harness_personality::display_sections(stored.as_deref());
    if let Some(hub) = state.config_hub.as_mut() {
        hub.page = crate::app::ConfigHubPage::Personality(crate::app::PersonalitySettingsPage {
            personality: sections.personality,
            pre_prompt: sections.pre_prompt,
            selected: 0,
            editing: false,
            cursor: 0,
            error: None,
            notice: None,
        });
    }
}

fn handle_personality_settings(state: &mut crate::app::AppState, code: KeyCode) -> bool {
    let editing = state.config_hub.as_ref().is_some_and(|hub| {
        matches!(
            &hub.page,
            crate::app::ConfigHubPage::Personality(page) if page.editing
        )
    });
    if editing {
        return edit_personality_text(state, code);
    }
    match code {
        KeyCode::F(2) => state.config_hub = None,
        KeyCode::Esc => {
            if let Some(hub) = state.config_hub.as_mut() {
                hub.page = crate::app::ConfigHubPage::List;
            }
        }
        KeyCode::Up | KeyCode::Char('k') => move_personality_selection(state, -1),
        KeyCode::Down | KeyCode::Char('j') => move_personality_selection(state, 1),
        KeyCode::Enter => activate_personality_row(state),
        _ => {}
    }
    true
}

fn move_personality_selection(state: &mut crate::app::AppState, delta: isize) {
    if let Some(hub) = state.config_hub.as_mut() {
        if let crate::app::ConfigHubPage::Personality(page) = &mut hub.page {
            let next = page.selected as isize + delta;
            page.selected = next.clamp(0, 3) as usize;
        }
    }
}

fn activate_personality_row(state: &mut crate::app::AppState) {
    let selected = state.config_hub.as_ref().and_then(|hub| match &hub.page {
        crate::app::ConfigHubPage::Personality(page) => Some(page.selected),
        _ => None,
    });
    match selected {
        Some(0 | 1) => {
            if let Some(hub) = state.config_hub.as_mut() {
                if let crate::app::ConfigHubPage::Personality(page) = &mut hub.page {
                    page.editing = true;
                    page.cursor = if page.selected == 0 {
                        page.personality.len()
                    } else {
                        page.pre_prompt.len()
                    };
                    page.error = None;
                }
            }
        }
        Some(2) => {
            state.config_hub = None;
            state.pending_input_action = Some(crate::tui::commands::InputAction::Command(
                crate::tui::commands::CommandAction {
                    id: crate::tui::commands::CommandId::Personality,
                    args: String::new(),
                },
            ));
        }
        Some(3) => save_personality_settings(state),
        _ => {}
    }
}

fn save_personality_settings(state: &mut crate::app::AppState) {
    if !state.run_capabilities.config_writes {
        if let Some(hub) = state.config_hub.as_mut() {
            if let crate::app::ConfigHubPage::Personality(page) = &mut hub.page {
                page.error = Some("Bare mode cannot save personality".into());
            }
        }
        return;
    }
    let Some(target) = personality_file(state) else {
        return;
    };
    let (personality, pre_prompt) = state
        .config_hub
        .as_ref()
        .and_then(|hub| match &hub.page {
            crate::app::ConfigHubPage::Personality(page) => {
                Some((page.personality.clone(), page.pre_prompt.clone()))
            }
            _ => None,
        })
        .unwrap_or_default();
    match crate::harness_personality::save_sections_at(&target, &personality, &pre_prompt) {
        Ok(()) => {
            if let Some(hub) = state.config_hub.as_mut() {
                if let crate::app::ConfigHubPage::Personality(page) = &mut hub.page {
                    page.notice = Some("Personality saved".into());
                    page.error = None;
                }
            }
        }
        Err(error) => {
            if let Some(hub) = state.config_hub.as_mut() {
                if let crate::app::ConfigHubPage::Personality(page) = &mut hub.page {
                    page.error = Some(error.to_string());
                }
            }
        }
    }
}

fn edit_personality_text(state: &mut crate::app::AppState, code: KeyCode) -> bool {
    let Some(hub) = state.config_hub.as_mut() else {
        return true;
    };
    let crate::app::ConfigHubPage::Personality(page) = &mut hub.page else {
        return true;
    };
    let selected = page.selected;
    let crate::app::PersonalitySettingsPage {
        personality,
        pre_prompt,
        editing,
        cursor,
        ..
    } = page;
    let text = if selected == 0 {
        personality
    } else {
        pre_prompt
    };
    match code {
        KeyCode::Esc => *editing = false,
        KeyCode::Enter => insert_personality_char(text, cursor, '\n'),
        KeyCode::Backspace => {
            if *cursor > 0 {
                let mut end = *cursor - 1;
                while end > 0 && !text.is_char_boundary(end) {
                    end -= 1;
                }
                text.replace_range(end..*cursor, "");
                *cursor = end;
            }
        }
        KeyCode::Left => {
            if *cursor > 0 {
                *cursor -= 1;
                while *cursor > 0 && !text.is_char_boundary(*cursor) {
                    *cursor -= 1;
                }
            }
        }
        KeyCode::Right => {
            if *cursor < text.len() {
                *cursor += 1;
                while *cursor < text.len() && !text.is_char_boundary(*cursor) {
                    *cursor += 1;
                }
            }
        }
        KeyCode::Char(ch) => insert_personality_char(text, cursor, ch),
        _ => {}
    }
    true
}

fn insert_personality_char(text: &mut String, cursor: &mut usize, ch: char) {
    text.insert(*cursor, ch);
    *cursor += ch.len_utf8();
}

fn settings_cursor(state: &crate::app::AppState) -> Option<(usize, usize)> {
    let hub = state.config_hub.as_ref()?;
    match &hub.page {
        crate::app::ConfigHubPage::List => {
            let count = hub.visible_items().len();
            Some((hub.selected_idx.min(count.saturating_sub(1)), count))
        }
        crate::app::ConfigHubPage::Choices(page) => {
            let count = page.choices.len();
            Some((page.selected_idx.min(count.saturating_sub(1)), count))
        }
        crate::app::ConfigHubPage::Personality(page) => Some((page.selected.min(3), 4)),
    }
}

fn set_settings_cursor(state: &mut crate::app::AppState, index: usize) {
    let Some(hub) = state.config_hub.as_mut() else {
        return;
    };
    match &mut hub.page {
        crate::app::ConfigHubPage::List => hub.selected_idx = index,
        crate::app::ConfigHubPage::Choices(page) => {
            let last = page.choices.len().saturating_sub(1);
            page.selected_idx = index.min(last);
        }
        crate::app::ConfigHubPage::Personality(page) => page.selected = index.min(3),
    }
}

fn shift_index(index: usize, delta: isize, count: usize) -> usize {
    if count == 0 {
        return 0;
    }
    if delta < 0 {
        index.saturating_sub(delta.unsigned_abs())
    } else {
        index.saturating_add(delta as usize).min(count - 1)
    }
}

fn move_settings_cursor(state: &mut crate::app::AppState, delta: isize) {
    let Some((index, count)) = settings_cursor(state) else {
        return;
    };
    set_settings_cursor(state, shift_index(index, delta, count));
}

fn page_settings(state: &mut crate::app::AppState, forward: bool) {
    let (height, lines) = {
        let Some(hub) = state.config_hub.as_ref() else {
            return;
        };
        (
            usize::from(hub.viewport_rows.get()),
            hub.row_lines.borrow().clone(),
        )
    };
    let Some((index, count)) = settings_cursor(state) else {
        return;
    };
    let next = if height > 1 && lines.len() == count && count > 0 {
        let current = lines.get(index).copied().unwrap_or(0);
        let span = height.saturating_sub(1).max(1);
        let goal = if forward {
            current.saturating_add(span)
        } else {
            current.saturating_sub(span)
        };
        let mut landed = if forward {
            lines
                .iter()
                .rposition(|line| *line <= goal)
                .unwrap_or(index)
        } else {
            lines.iter().position(|line| *line >= goal).unwrap_or(0)
        };
        if forward && landed <= index {
            landed = (index + 1).min(count - 1);
        }
        if !forward && landed >= index {
            landed = index.saturating_sub(1);
        }
        landed
    } else {
        let step = if forward { 6 } else { -6 };
        shift_index(index, step, count)
    };
    set_settings_cursor(state, next);
}

fn scroll_settings_sheet(
    state: &mut crate::app::AppState,
    direction: crate::tui::event::ScrollDirection,
    rows: u16,
) -> bool {
    let editing = state.config_hub.as_ref().is_some_and(|hub| {
        matches!(
            &hub.page,
            crate::app::ConfigHubPage::Personality(page) if page.editing
        )
    });
    if !editing {
        let step = isize::try_from(rows.max(1)).unwrap_or(isize::MAX);
        let delta = match direction {
            crate::tui::event::ScrollDirection::Up => -step,
            crate::tui::event::ScrollDirection::Down => step,
        };
        move_settings_cursor(state, delta);
    }
    true
}

fn handle_config_hub(state: &mut crate::app::AppState, code: KeyCode) -> bool {
    if matches!(
        state.config_hub.as_ref().map(|hub| &hub.page),
        Some(crate::app::ConfigHubPage::Personality(_))
    ) {
        return handle_personality_settings(state, code);
    }
    if matches!(
        state.config_hub.as_ref().map(|hub| &hub.page),
        Some(crate::app::ConfigHubPage::Choices(_))
    ) {
        return handle_config_choice_page(state, code);
    }
    let visible_count = state
        .config_hub
        .as_ref()
        .map_or(0, |hub| hub.visible_items().len());
    let search_focused = state
        .config_hub
        .as_ref()
        .is_some_and(|hub| hub.search_focused);
    match code {
        KeyCode::F(2) => state.config_hub = None,
        KeyCode::Esc => {
            let clear = state
                .config_hub
                .as_ref()
                .is_some_and(|hub| hub.search_focused || !hub.filter.is_empty());
            if clear {
                if let Some(hub) = state.config_hub.as_mut() {
                    hub.filter.clear();
                    hub.search_focused = false;
                    hub.selected_idx = 0;
                    hub.click_row = None;
                }
            } else {
                state.config_hub = None;
            }
        }
        KeyCode::Up => {
            if let Some(hub) = state.config_hub.as_mut() {
                hub.selected_idx = hub.selected_idx.saturating_sub(1);
            }
        }
        KeyCode::Down => {
            if let Some(hub) = state.config_hub.as_mut() {
                if hub.selected_idx + 1 < visible_count {
                    hub.selected_idx += 1;
                }
            }
        }
        KeyCode::Home => {
            if let Some(hub) = state.config_hub.as_mut() {
                hub.selected_idx = 0;
            }
        }
        KeyCode::End => {
            if let Some(hub) = state.config_hub.as_mut() {
                hub.selected_idx = visible_count.saturating_sub(1);
            }
        }
        KeyCode::PageUp => page_settings(state, false),
        KeyCode::PageDown => page_settings(state, true),
        KeyCode::Backspace => {
            if search_focused {
                if let Some(hub) = state.config_hub.as_mut() {
                    hub.filter.pop();
                    hub.selected_idx = 0;
                }
            }
        }
        KeyCode::Char('/') if !search_focused => {
            if let Some(hub) = state.config_hub.as_mut() {
                hub.search_focused = true;
            }
        }
        KeyCode::Char('g') if !search_focused => {
            if let Some(hub) = state.config_hub.as_mut() {
                hub.selected_idx = 0;
            }
        }
        KeyCode::Char('G') if !search_focused => {
            if let Some(hub) = state.config_hub.as_mut() {
                hub.selected_idx = visible_count.saturating_sub(1);
            }
        }
        KeyCode::Char('k') if !search_focused => {
            if let Some(hub) = state.config_hub.as_mut() {
                hub.selected_idx = hub.selected_idx.saturating_sub(1);
            }
        }
        KeyCode::Char('j') if !search_focused => {
            if let Some(hub) = state.config_hub.as_mut() {
                if hub.selected_idx + 1 < visible_count {
                    hub.selected_idx += 1;
                }
            }
        }
        KeyCode::Char('d') if !search_focused => reset_selected_config_row(state),
        KeyCode::Char(' ') if !search_focused => cycle_selected_config_row(state),
        KeyCode::Enter | KeyCode::Right => {
            if selected_config_item(state).is_some_and(|item| {
                matches!(item.action, crate::app::ConfigHubAction::PersonalityMenu)
            }) {
                open_personality_settings(state);
                return true;
            }
            if selected_config_item(state).is_some_and(|item| item.choices.is_some()) {
                open_selected_choice_page(state);
            } else {
                let action = selected_config_item(state).map(|item| item.action);
                state.config_hub = None;
                match action {
                    Some(crate::app::ConfigHubAction::Profile(profile)) => {
                        state.status_message = Some(format!("Active profile: {profile}"))
                    }
                    Some(crate::app::ConfigHubAction::CurrentModel) => open_model_picker(state),
                    Some(crate::app::ConfigHubAction::Delegation {
                        selected,
                        configured,
                    }) => open_delegation_model_picker(state, selected.as_ref(), &configured),
                    Some(crate::app::ConfigHubAction::DelegationMode(mode)) => {
                        state.pending_input_action =
                            Some(crate::tui::commands::InputAction::SaveDelegationMode(mode));
                    }
                    Some(crate::app::ConfigHubAction::ReviewModel) => {
                        open_review_model_picker(state, None)
                    }
                    Some(crate::app::ConfigHubAction::ProviderSetup) => {
                        state.pending_input_action =
                            Some(crate::tui::commands::InputAction::Command(
                                crate::tui::commands::CommandAction {
                                    id: crate::tui::commands::CommandId::Provider,
                                    args: "setup".into(),
                                },
                            ));
                    }
                    Some(crate::app::ConfigHubAction::Reasoning) => {
                        state.pending_input_action =
                            Some(crate::tui::commands::InputAction::OpenReasoningPicker);
                    }
                    Some(crate::app::ConfigHubAction::Mcp) => {
                        state.pending_input_action =
                            Some(crate::tui::commands::InputAction::Command(
                                crate::tui::commands::CommandAction {
                                    id: crate::tui::commands::CommandId::Mcp,
                                    args: String::new(),
                                },
                            ));
                    }
                    Some(crate::app::ConfigHubAction::SelfImprovement) => {
                        state.pending_input_action =
                            Some(crate::tui::commands::InputAction::Command(
                                crate::tui::commands::CommandAction {
                                    id: crate::tui::commands::CommandId::SelfImprove,
                                    args: String::new(),
                                },
                            ));
                    }
                    Some(crate::app::ConfigHubAction::Skills) => {
                        state.pending_input_action =
                            Some(crate::tui::commands::InputAction::Command(
                                crate::tui::commands::CommandAction {
                                    id: crate::tui::commands::CommandId::Skills,
                                    args: String::new(),
                                },
                            ));
                    }
                    Some(crate::app::ConfigHubAction::Hooks) => {
                        state.pending_input_action =
                            Some(crate::tui::commands::InputAction::Command(
                                crate::tui::commands::CommandAction {
                                    id: crate::tui::commands::CommandId::Hooks,
                                    args: String::new(),
                                },
                            ));
                    }
                    Some(crate::app::ConfigHubAction::Sandbox) => {
                        state.pending_input_action =
                            Some(crate::tui::commands::InputAction::Command(
                                crate::tui::commands::CommandAction {
                                    id: crate::tui::commands::CommandId::Sandbox,
                                    args: String::new(),
                                },
                            ));
                    }
                    Some(crate::app::ConfigHubAction::ContextLimits) => {
                        state.pending_input_action =
                            Some(crate::tui::commands::InputAction::Command(
                                crate::tui::commands::CommandAction {
                                    id: crate::tui::commands::CommandId::ContextLimit,
                                    args: String::new(),
                                },
                            ));
                    }
                    Some(crate::app::ConfigHubAction::SessionRetention) => {
                        state.pending_input_action =
                            Some(crate::tui::commands::InputAction::Command(
                                crate::tui::commands::CommandAction {
                                    id: crate::tui::commands::CommandId::Retention,
                                    args: String::new(),
                                },
                            ));
                    }
                    Some(crate::app::ConfigHubAction::Notification) => {
                        let saved = state.notification_style;
                        let selected_idx = crate::ui_settings::NotificationStyle::ALL
                            .iter()
                            .position(|style| *style == saved)
                            .unwrap_or(0);
                        state.notification_picker = Some(crate::app::NotificationPickerState {
                            saved,
                            selected_idx,
                            busy: false,
                            error: None,
                        });
                    }
                    Some(crate::app::ConfigHubAction::Mouse) => {
                        if state.run_capabilities.config_writes {
                            state.pending_input_action =
                                Some(crate::tui::commands::InputAction::SaveMouse(
                                    state.mouse_mode.toggled(),
                                ));
                            state.status_message =
                                Some("Saving trackpad scrolling preference…".into());
                        } else {
                            state.status_message =
                                Some("Bare mode cannot save trackpad scrolling preferences".into());
                        }
                    }
                    Some(crate::app::ConfigHubAction::CommandOutput) => {
                        let saved = state.command_output_policy;
                        let selected_idx = crate::config::CommandOutputPolicy::ALL
                            .iter()
                            .position(|policy| *policy == saved)
                            .unwrap_or(0);
                        state.command_output_picker = Some(crate::app::CommandOutputPickerState {
                            saved,
                            selected_idx,
                            busy: false,
                            error: None,
                        });
                    }
                    Some(crate::app::ConfigHubAction::ConfigFile(path)) => {
                        state.status_message = Some(path)
                    }
                    Some(crate::app::ConfigHubAction::Statusline) => {
                        queue_settings_command(state, crate::tui::commands::CommandId::Statusline)
                    }
                    Some(crate::app::ConfigHubAction::Keymap) => {
                        queue_settings_command(state, crate::tui::commands::CommandId::Keymap)
                    }
                    Some(crate::app::ConfigHubAction::Permissions) => {
                        queue_settings_command(state, crate::tui::commands::CommandId::Permissions)
                    }
                    Some(action) => apply_config_save(state, action, None),
                    None => state.status_message = Some("No matching settings".into()),
                }
            }
        }
        KeyCode::Char(character) if search_focused && !character.is_control() => {
            if let Some(hub) = state.config_hub.as_mut() {
                hub.filter.push(character);
                hub.selected_idx = 0;
            }
        }
        _ => {}
    }
    true
}

fn selected_config_item(state: &crate::app::AppState) -> Option<crate::app::ConfigHubItem> {
    state.config_hub.as_ref().and_then(|hub| {
        hub.visible_items()
            .into_iter()
            .nth(hub.selected_idx)
            .cloned()
    })
}

fn queue_settings_command(state: &mut crate::app::AppState, id: crate::tui::commands::CommandId) {
    state.pending_input_action = Some(crate::tui::commands::InputAction::Command(
        crate::tui::commands::CommandAction {
            id,
            args: String::new(),
        },
    ));
}

fn open_selected_choice_page(state: &mut crate::app::AppState) {
    let Some(item) = selected_config_item(state) else {
        return;
    };
    let Some(choices) = item.choices.clone() else {
        return;
    };
    let selected_idx = choices
        .iter()
        .position(|choice| choice.label == item.value)
        .unwrap_or(0);
    if let Some(hub) = state.config_hub.as_mut() {
        hub.click_row = None;
        hub.choice_scroll.set(0);
        hub.viewport_rows.set(0);
        hub.row_lines.borrow_mut().clear();
        hub.page = crate::app::ConfigHubPage::Choices(crate::app::ConfigHubChoicePage {
            title: item.label,
            detail: item.description,
            selected_idx,
            choices,
            sandbox_saved: item.sandbox_saved,
        });
    }
}

fn config_save_allowed(
    state: &mut crate::app::AppState,
    action: &crate::app::ConfigHubAction,
) -> bool {
    let saving = matches!(
        action,
        crate::app::ConfigHubAction::NotificationSave(_)
            | crate::app::ConfigHubAction::MouseSave(_)
            | crate::app::ConfigHubAction::CommandOutputSave(_)
            | crate::app::ConfigHubAction::SandboxSave(_)
            | crate::app::ConfigHubAction::DelegationMode(_)
            | crate::app::ConfigHubAction::ThemeSave(_)
            | crate::app::ConfigHubAction::CompactSave(_)
            | crate::app::ConfigHubAction::StatusIndicatorsSave(_)
            | crate::app::ConfigHubAction::FilterPreviewSave(_)
            | crate::app::ConfigHubAction::ToggleSave { .. }
            | crate::app::ConfigHubAction::ToolDiscoverySave(_)
            | crate::app::ConfigHubAction::BulletSave(_)
            | crate::app::ConfigHubAction::AutoThemeSave { .. }
    );
    if saving && !state.run_capabilities.config_writes {
        state.status_message = Some("Bare mode cannot save this setting".into());
        return false;
    }
    true
}

fn cycle_selected_config_row(state: &mut crate::app::AppState) {
    let Some(item) = selected_config_item(state) else {
        return;
    };
    let Some(choices) = item.choices.clone() else {
        return;
    };
    if choices.is_empty() {
        return;
    }
    let current = choices
        .iter()
        .position(|choice| choice.label == item.value)
        .unwrap_or(0);
    let choice = choices[(current + 1) % choices.len()].clone();
    if !config_save_allowed(state, &choice.action) {
        return;
    }
    if let Some(hub) = state.config_hub.as_mut() {
        if let Some(row) = hub
            .items
            .iter_mut()
            .find(|row| row.label == item.label && row.section == item.section)
        {
            row.value = choice.label.clone();
        }
    }
    apply_config_save(state, choice.action, item.sandbox_saved);
}

fn reset_selected_config_row(state: &mut crate::app::AppState) {
    let Some(item) = selected_config_item(state) else {
        return;
    };
    let Some(reset) = item.reset.clone() else {
        return;
    };
    if !config_save_allowed(state, &reset) {
        return;
    }
    if let Some(choice) = item
        .choices
        .as_ref()
        .and_then(|choices| choices.iter().find(|choice| choice.action == reset))
    {
        let label = choice.label.clone();
        if let Some(hub) = state.config_hub.as_mut() {
            if let Some(row) = hub.items.iter_mut().find(|row| row.label == item.label) {
                row.value = label;
            }
        }
    }
    apply_config_save(state, reset, item.sandbox_saved);
}

fn apply_config_save(
    state: &mut crate::app::AppState,
    action: crate::app::ConfigHubAction,
    sandbox_saved: Option<crate::sandbox::SandboxMode>,
) {
    match action {
        crate::app::ConfigHubAction::NotificationSave(style) => {
            state.pending_input_action =
                Some(crate::tui::commands::InputAction::SaveNotification(style));
        }
        crate::app::ConfigHubAction::MouseSave(mode) => {
            state.pending_input_action = Some(crate::tui::commands::InputAction::SaveMouse(mode));
        }
        crate::app::ConfigHubAction::CommandOutputSave(policy) => {
            state.pending_input_action =
                Some(crate::tui::commands::InputAction::SaveCommandOutput(policy));
        }
        crate::app::ConfigHubAction::DelegationMode(mode) => {
            state.pending_input_action =
                Some(crate::tui::commands::InputAction::SaveDelegationMode(mode));
        }
        crate::app::ConfigHubAction::SandboxSave(mode) => {
            if sandbox_saved.is_some_and(|saved| mode.is_weaker_than(saved)) {
                open_sandbox_downgrade(state, sandbox_saved.expect("saved mode"), mode);
                state.config_hub = None;
                return;
            }
            state.pending_input_action =
                Some(crate::tui::commands::InputAction::SaveSandboxMode(mode));
        }
        crate::app::ConfigHubAction::ThemeSave(theme) => {
            state.pending_input_action = Some(crate::tui::commands::InputAction::SaveTheme(
                crate::ui_settings::ThemeChoice::Builtin(theme),
            ));
        }
        crate::app::ConfigHubAction::CompactSave(enabled) => {
            state.pending_input_action =
                Some(crate::tui::commands::InputAction::SaveCompactMode(enabled));
        }
        crate::app::ConfigHubAction::StatusIndicatorsSave(enabled) => {
            state.pending_input_action = Some(
                crate::tui::commands::InputAction::SaveStatusIndicators(enabled),
            );
        }
        crate::app::ConfigHubAction::FilterPreviewSave(enabled) => {
            state.pending_input_action = Some(
                crate::tui::commands::InputAction::SaveFilterPreview(enabled),
            );
        }
        crate::app::ConfigHubAction::ToggleSave { toggle, enabled } => {
            if toggle == crate::app::SettingsToggle::SettingDescriptions {
                state.show_setting_descriptions = enabled;
            }
            state.pending_input_action = Some(crate::tui::commands::InputAction::SaveSetting(
                crate::app::SettingWrite::Toggle { toggle, enabled },
            ));
        }
        crate::app::ConfigHubAction::ToolDiscoverySave(mode) => {
            state.pending_input_action = Some(crate::tui::commands::InputAction::SaveSetting(
                crate::app::SettingWrite::ToolDiscovery(mode),
            ));
        }
        crate::app::ConfigHubAction::BulletSave(style) => {
            state.pending_input_action = Some(crate::tui::commands::InputAction::SaveSetting(
                crate::app::SettingWrite::Bullet(style),
            ));
        }
        crate::app::ConfigHubAction::AutoThemeSave { light, theme } => {
            state.pending_input_action = Some(crate::tui::commands::InputAction::SaveSetting(
                crate::app::SettingWrite::AutoTheme { light, theme },
            ));
        }
        crate::app::ConfigHubAction::ApprovalSave(auto_review) => {
            if state.run_capabilities.config_writes {
                state.pending_input_action = Some(crate::tui::commands::InputAction::SaveSetting(
                    crate::app::SettingWrite::Approval(auto_review),
                ));
            } else {
                state.approval = if auto_review {
                    crate::app::ApprovalMode::AutoReview
                } else {
                    crate::app::ApprovalMode::Allowlist
                };
                state.status_message = Some(if auto_review {
                    "Auto-review on for this bare run".into()
                } else {
                    "Ask for this bare run".into()
                });
            }
        }
        crate::app::ConfigHubAction::ToolSchemaSave(coding) => {
            state.schema_posture_override = Some(coding);
            state.status_message = Some(if coding {
                "Tool schema: coding for this session".into()
            } else {
                "Tool schema: full for this session".into()
            });
        }
        crate::app::ConfigHubAction::ReasoningSave(effort) => {
            state.reasoning_effort = Some(effort);
            state.status_message = Some(format!("Reasoning: {effort}"));
        }
        crate::app::ConfigHubAction::OpenCommand { id, args } => {
            state.pending_input_action = Some(crate::tui::commands::InputAction::Command(
                crate::tui::commands::CommandAction {
                    id,
                    args: (*args).to_string(),
                },
            ));
        }
        crate::app::ConfigHubAction::Statusline => {
            queue_settings_command(state, crate::tui::commands::CommandId::Statusline)
        }
        crate::app::ConfigHubAction::Keymap => {
            queue_settings_command(state, crate::tui::commands::CommandId::Keymap)
        }
        crate::app::ConfigHubAction::Permissions => {
            queue_settings_command(state, crate::tui::commands::CommandId::Permissions)
        }
        _ => state.status_message = Some("That setting does not change from this row".into()),
    }
}

fn open_sandbox_downgrade(
    state: &mut crate::app::AppState,
    saved: crate::sandbox::SandboxMode,
    target: crate::sandbox::SandboxMode,
) {
    let selected_idx = crate::app::SandboxHubState::MODES
        .iter()
        .position(|mode| *mode == target)
        .unwrap_or(0);
    state.sandbox_hub = Some(crate::app::SandboxHubState {
        saved_mode: saved,
        effective_mode: state.effective_sandbox_mode,
        backend_available: crate::sandbox::SandboxBackend::new(state.effective_sandbox_mode)
            .is_available(),
        writable_roots: state
            .workspace
            .roots()
            .iter()
            .filter(|root| !root.read_only)
            .map(|root| root.path.display().to_string())
            .collect(),
        selected_idx,
        confirmation: Some(crate::app::SandboxConfirmationState {
            target,
            confirm_selected: false,
        }),
        busy: false,
        writes_enabled: state.run_capabilities.config_writes,
        notice: None,
        error: None,
    });
}

fn handle_config_choice_page(state: &mut crate::app::AppState, code: KeyCode) -> bool {
    let len = state
        .config_hub
        .as_ref()
        .and_then(|hub| match &hub.page {
            crate::app::ConfigHubPage::Choices(page) => Some(page.choices.len()),
            crate::app::ConfigHubPage::List | crate::app::ConfigHubPage::Personality(_) => None,
        })
        .unwrap_or(0);
    match code {
        KeyCode::F(2) => state.config_hub = None,
        KeyCode::Esc => {
            if let Some(hub) = state.config_hub.as_mut() {
                hub.page = crate::app::ConfigHubPage::List;
                hub.click_row = None;
                hub.viewport_rows.set(0);
                hub.row_lines.borrow_mut().clear();
            }
        }
        KeyCode::PageUp => page_settings(state, false),
        KeyCode::PageDown => page_settings(state, true),
        KeyCode::Up | KeyCode::Char('k') => {
            if let Some(hub) = state.config_hub.as_mut() {
                if let crate::app::ConfigHubPage::Choices(page) = &mut hub.page {
                    page.selected_idx = page.selected_idx.saturating_sub(1);
                }
            }
        }
        KeyCode::Down | KeyCode::Char('j') => {
            if let Some(hub) = state.config_hub.as_mut() {
                if let crate::app::ConfigHubPage::Choices(page) = &mut hub.page {
                    if page.selected_idx + 1 < len {
                        page.selected_idx += 1;
                    }
                }
            }
        }
        KeyCode::Home | KeyCode::Char('g') => {
            if let Some(hub) = state.config_hub.as_mut() {
                if let crate::app::ConfigHubPage::Choices(page) = &mut hub.page {
                    page.selected_idx = 0;
                }
            }
        }
        KeyCode::End | KeyCode::Char('G') => {
            if let Some(hub) = state.config_hub.as_mut() {
                if let crate::app::ConfigHubPage::Choices(page) = &mut hub.page {
                    page.selected_idx = len.saturating_sub(1);
                }
            }
        }
        KeyCode::Enter => confirm_selected_choice(state),
        _ => {}
    }
    true
}

fn confirm_selected_choice(state: &mut crate::app::AppState) {
    let choice = state.config_hub.as_ref().and_then(|hub| match &hub.page {
        crate::app::ConfigHubPage::Choices(page) => Some((
            page.choices.get(page.selected_idx)?.action.clone(),
            page.sandbox_saved,
        )),
        crate::app::ConfigHubPage::List | crate::app::ConfigHubPage::Personality(_) => None,
    });
    let Some((action, sandbox_saved)) = choice else {
        return;
    };
    if !config_save_allowed(state, &action) {
        return;
    }
    state.config_hub = None;
    apply_config_save(state, action, sandbox_saved);
}

pub(crate) fn handle_config_hub_click(
    state: &mut crate::app::AppState,
    column: u16,
    row: u16,
) -> bool {
    let Some(hub) = state.config_hub.as_ref() else {
        return false;
    };
    let hit = hub
        .hits
        .borrow()
        .iter()
        .find(|(y, _)| *y == row)
        .map(|(_, hit)| *hit);
    let Some(hit) = hit else {
        let _ = column;
        return true;
    };
    let repeat = hub.click_row == Some(row);
    match hit {
        crate::app::ConfigHubHit::Close => state.config_hub = None,
        crate::app::ConfigHubHit::Item(index) => {
            if let Some(hub) = state.config_hub.as_mut() {
                hub.selected_idx = index;
                hub.click_row = Some(row);
            }
            if repeat {
                if selected_config_item(state).is_some_and(|item| item.choices.is_some()) {
                    open_selected_choice_page(state);
                } else if selected_config_item(state).is_some_and(|item| {
                    matches!(item.action, crate::app::ConfigHubAction::PersonalityMenu)
                }) {
                    open_personality_settings(state);
                } else if let Some(action) = selected_config_item(state).map(|item| item.action) {
                    state.config_hub = None;
                    apply_opened_config_action(state, action);
                }
            }
        }
        crate::app::ConfigHubHit::Choice(index) => {
            if let Some(hub) = state.config_hub.as_mut() {
                if let crate::app::ConfigHubPage::Choices(page) = &mut hub.page {
                    page.selected_idx = index;
                }
                hub.click_row = Some(row);
            }
            if repeat {
                confirm_selected_choice(state);
            }
        }
    }
    true
}

fn apply_opened_config_action(
    state: &mut crate::app::AppState,
    action: crate::app::ConfigHubAction,
) {
    match action {
        crate::app::ConfigHubAction::Profile(profile) => {
            state.status_message = Some(format!("Active profile: {profile}"));
        }
        crate::app::ConfigHubAction::CurrentModel => open_model_picker(state),
        crate::app::ConfigHubAction::Delegation {
            selected,
            configured,
        } => open_delegation_model_picker(state, selected.as_ref(), &configured),
        crate::app::ConfigHubAction::ReviewModel => open_review_model_picker(state, None),
        crate::app::ConfigHubAction::ProviderSetup => {
            state.pending_input_action = Some(crate::tui::commands::InputAction::Command(
                crate::tui::commands::CommandAction {
                    id: crate::tui::commands::CommandId::Provider,
                    args: "setup".into(),
                },
            ));
        }
        crate::app::ConfigHubAction::Reasoning => {
            state.pending_input_action =
                Some(crate::tui::commands::InputAction::OpenReasoningPicker);
        }
        crate::app::ConfigHubAction::Mcp => {
            state.pending_input_action = Some(crate::tui::commands::InputAction::Command(
                crate::tui::commands::CommandAction {
                    id: crate::tui::commands::CommandId::Mcp,
                    args: String::new(),
                },
            ));
        }
        crate::app::ConfigHubAction::SelfImprovement => {
            state.pending_input_action = Some(crate::tui::commands::InputAction::Command(
                crate::tui::commands::CommandAction {
                    id: crate::tui::commands::CommandId::SelfImprove,
                    args: String::new(),
                },
            ));
        }
        crate::app::ConfigHubAction::Skills => {
            state.pending_input_action = Some(crate::tui::commands::InputAction::Command(
                crate::tui::commands::CommandAction {
                    id: crate::tui::commands::CommandId::Skills,
                    args: String::new(),
                },
            ));
        }
        crate::app::ConfigHubAction::Hooks => {
            state.pending_input_action = Some(crate::tui::commands::InputAction::Command(
                crate::tui::commands::CommandAction {
                    id: crate::tui::commands::CommandId::Hooks,
                    args: String::new(),
                },
            ));
        }
        crate::app::ConfigHubAction::Sandbox => {
            state.pending_input_action = Some(crate::tui::commands::InputAction::Command(
                crate::tui::commands::CommandAction {
                    id: crate::tui::commands::CommandId::Sandbox,
                    args: String::new(),
                },
            ));
        }
        crate::app::ConfigHubAction::ContextLimits => {
            state.pending_input_action = Some(crate::tui::commands::InputAction::Command(
                crate::tui::commands::CommandAction {
                    id: crate::tui::commands::CommandId::ContextLimit,
                    args: String::new(),
                },
            ));
        }
        crate::app::ConfigHubAction::SessionRetention => {
            state.pending_input_action = Some(crate::tui::commands::InputAction::Command(
                crate::tui::commands::CommandAction {
                    id: crate::tui::commands::CommandId::Retention,
                    args: String::new(),
                },
            ));
        }
        crate::app::ConfigHubAction::ConfigFile(path) => state.status_message = Some(path),
        crate::app::ConfigHubAction::Statusline => {
            queue_settings_command(state, crate::tui::commands::CommandId::Statusline)
        }
        crate::app::ConfigHubAction::Keymap => {
            queue_settings_command(state, crate::tui::commands::CommandId::Keymap)
        }
        crate::app::ConfigHubAction::Permissions => {
            queue_settings_command(state, crate::tui::commands::CommandId::Permissions)
        }
        other => apply_config_save(state, other, None),
    }
}

fn visible_hook_indices(manager: &crate::app::HookManagerState) -> Vec<usize> {
    let filter = manager.filter.trim().to_ascii_lowercase();
    manager
        .entries
        .iter()
        .enumerate()
        .filter_map(|(position, entry)| {
            let searchable = format!(
                "{} {} {}",
                entry.event.as_str(),
                if entry.enabled { "enabled" } else { "disabled" },
                if entry.fail_closed {
                    "fail-closed"
                } else {
                    "fail-open"
                }
            );
            (filter.is_empty() || searchable.contains(&filter)).then_some(position)
        })
        .collect()
}

fn handle_hook_manager(
    state: &mut crate::app::AppState,
    code: KeyCode,
    modifiers: KeyModifiers,
) -> bool {
    if code == KeyCode::Esc {
        if let Some(manager) = state.hook_manager.as_mut() {
            if manager.busy {
                if manager.testing {
                    state.hook_manager_generation = state.hook_manager_generation.wrapping_add(1);
                    manager.busy = false;
                    manager.testing = false;
                    manager.notice = None;
                    manager.error = Some("Hook test cancelled".into());
                }
                return true;
            }
            if state.hook_blocked {
                manager.error = Some(
                    "Session start remains blocked; disable or repair the failing hook, then reload"
                        .into(),
                );
                return true;
            }
        }
        state.hook_manager_generation = state.hook_manager_generation.wrapping_add(1);
        state.hook_manager_request = None;
        state.hook_manager = None;
        return true;
    }
    let Some(manager) = state.hook_manager.as_mut() else {
        return true;
    };
    if manager.busy {
        return true;
    }
    let visible = visible_hook_indices(manager);
    let visible_count = visible.len();
    match (modifiers, code) {
        (KeyModifiers::NONE, KeyCode::Up) => {
            manager.selected_idx = manager.selected_idx.saturating_sub(1);
        }
        (KeyModifiers::NONE, KeyCode::Down) => {
            manager.selected_idx = manager
                .selected_idx
                .saturating_add(1)
                .min(visible_count.saturating_sub(1));
        }
        (KeyModifiers::NONE, KeyCode::Home) => {
            manager.selected_idx = 0;
        }
        (KeyModifiers::NONE, KeyCode::End) => {
            manager.selected_idx = visible_count.saturating_sub(1);
        }
        (KeyModifiers::NONE, KeyCode::PageUp) => {
            manager.selected_idx = manager.selected_idx.saturating_sub(6);
        }
        (KeyModifiers::NONE, KeyCode::PageDown) => {
            manager.selected_idx = manager
                .selected_idx
                .saturating_add(6)
                .min(visible_count.saturating_sub(1));
        }
        (KeyModifiers::NONE, KeyCode::Backspace) => {
            manager.filter.pop();
            manager.selected_idx = 0;
            manager.error = None;
        }
        (KeyModifiers::SHIFT, KeyCode::Char('r' | 'R')) => {
            request_hook_manager_operation(state, crate::app::HookManagerOperation::Reload);
        }
        (KeyModifiers::SHIFT, KeyCode::Char('t' | 'T')) => {
            if !manager.execution_enabled {
                manager.error = Some(
                    "Hook execution is disabled in the bare profile; rerun without --profile bare"
                        .into(),
                );
            } else if let Some(entry) = visible
                .get(manager.selected_idx)
                .and_then(|position| manager.entries.get(*position))
                .cloned()
            {
                request_hook_manager_operation(
                    state,
                    crate::app::HookManagerOperation::Test {
                        index: entry.index,
                        event: entry.event,
                    },
                );
            }
        }
        (KeyModifiers::NONE, KeyCode::Enter)
        | (KeyModifiers::NONE, KeyCode::Char(' '))
        | (KeyModifiers::SHIFT, KeyCode::Char('e' | 'E')) => {
            if !manager.writes_enabled {
                manager.error = Some(
                    "Hook changes are disabled in the bare profile; edit the normal config file and restart"
                        .into(),
                );
            } else if let Some(entry) = visible
                .get(manager.selected_idx)
                .and_then(|position| manager.entries.get(*position))
                .cloned()
            {
                request_hook_manager_operation(
                    state,
                    crate::app::HookManagerOperation::Toggle {
                        index: entry.index,
                        event: entry.event,
                        enabled: !entry.enabled,
                    },
                );
            }
        }
        (KeyModifiers::NONE, KeyCode::Char(character)) if !character.is_control() => {
            manager.filter.push(character);
            manager.selected_idx = 0;
            manager.error = None;
        }
        _ => {}
    }
    true
}

fn visible_permission_indices(manager: &crate::app::PermissionManagerState) -> Vec<usize> {
    let filter = manager.filter.trim().to_ascii_lowercase();
    manager
        .entries
        .iter()
        .enumerate()
        .filter_map(|(index, entry)| {
            let searchable = format!("{:?} {}", entry.decision, entry.matcher).to_ascii_lowercase();
            (filter.is_empty() || searchable.contains(&filter)).then_some(index)
        })
        .collect()
}

fn handle_permission_manager(
    state: &mut crate::app::AppState,
    code: KeyCode,
    modifiers: KeyModifiers,
) -> bool {
    let Some(manager) = state.permission_manager.as_mut() else {
        return true;
    };
    if let Some(confirmation) = manager.confirmation.as_mut() {
        if manager.busy {
            return true;
        }
        match (modifiers, code) {
            (_, KeyCode::Esc) => manager.confirmation = None,
            (KeyModifiers::NONE, KeyCode::Left | KeyCode::Right | KeyCode::Tab)
            | (KeyModifiers::SHIFT, KeyCode::BackTab) => {
                confirmation.delete_selected = !confirmation.delete_selected;
            }
            (KeyModifiers::NONE, KeyCode::Char('c' | 'C')) => manager.confirmation = None,
            (KeyModifiers::NONE, KeyCode::Enter) if !confirmation.delete_selected => {
                manager.confirmation = None;
            }
            (KeyModifiers::NONE, KeyCode::Enter) => {
                let source = confirmation.source;
                if !manager.writes_enabled
                    && !matches!(source, crate::app::PermissionEntrySource::Session(_))
                {
                    manager.error = Some(
                        "Persistent permission changes are disabled in bare mode; rerun without --profile bare"
                            .into(),
                    );
                    manager.confirmation = None;
                } else {
                    manager.busy = true;
                    manager.error = None;
                    state.pending_input_action =
                        Some(crate::tui::commands::InputAction::DeletePermission(source));
                }
            }
            _ => {}
        }
        return true;
    }
    if manager.busy {
        return true;
    }
    if code == KeyCode::Esc {
        state.permission_manager_generation = state.permission_manager_generation.wrapping_add(1);
        state.permission_manager = None;
        return true;
    }
    let visible = visible_permission_indices(manager);
    let visible_count = visible.len();
    match (modifiers, code) {
        (KeyModifiers::NONE, KeyCode::Up) => {
            manager.selected_idx =
                crate::tui::selection::previous_wrap(manager.selected_idx, visible_count);
        }
        (KeyModifiers::NONE, KeyCode::Down) => {
            manager.selected_idx =
                crate::tui::selection::next_wrap(manager.selected_idx, visible_count);
        }
        (KeyModifiers::NONE, KeyCode::Home) => manager.selected_idx = 0,
        (KeyModifiers::NONE, KeyCode::End) => {
            manager.selected_idx = visible_count.saturating_sub(1);
        }
        (KeyModifiers::NONE, KeyCode::PageUp) => {
            manager.selected_idx = crate::tui::selection::page_up(manager.selected_idx, 6);
        }
        (KeyModifiers::NONE, KeyCode::PageDown) => {
            manager.selected_idx =
                crate::tui::selection::page_down(manager.selected_idx, visible_count, 6);
        }
        (KeyModifiers::NONE, KeyCode::Backspace) => {
            manager.filter.pop();
            manager.selected_idx = 0;
            manager.error = None;
        }
        (KeyModifiers::SHIFT, KeyCode::Char('d' | 'D')) => {
            if let Some(entry) = visible
                .get(manager.selected_idx)
                .and_then(|index| manager.entries.get(*index))
                .cloned()
            {
                manager.confirmation = Some(crate::app::PermissionDeleteConfirmation {
                    source: entry.source,
                    label: format!("{:?} · {}", entry.decision, entry.matcher),
                    delete_selected: false,
                });
                manager.error = None;
            }
        }
        (KeyModifiers::NONE, KeyCode::Char(character)) if !character.is_control() => {
            manager.filter.push(character);
            manager.selected_idx = 0;
            manager.error = None;
        }
        _ => {}
    }
    true
}

fn visible_memory_record_indices(state: &crate::app::AppState) -> Vec<usize> {
    let Some(manager) = state.memory_manager.as_ref() else {
        return Vec::new();
    };
    let filter = manager.filter.trim().to_ascii_lowercase();
    let records = match manager.view {
        crate::app::MemoryManagerView::User => &state.user_memory_records,
        crate::app::MemoryManagerView::Workspace => &state.workspace_memory_records,
        crate::app::MemoryManagerView::Proposals => return Vec::new(),
    };
    records
        .iter()
        .enumerate()
        .filter_map(|(index, record)| {
            let searchable = format!("{:?} {}", record.kind, record.text).to_ascii_lowercase();
            (filter.is_empty() || searchable.contains(&filter)).then_some(index)
        })
        .collect()
}

fn visible_memory_proposal_indices(state: &crate::app::AppState) -> Vec<usize> {
    let Some(manager) = state.memory_manager.as_ref() else {
        return Vec::new();
    };
    if manager.view != crate::app::MemoryManagerView::Proposals {
        return Vec::new();
    }
    let filter = manager.filter.trim().to_ascii_lowercase();
    state
        .memory_proposals
        .iter()
        .enumerate()
        .filter_map(|(index, proposal)| {
            let searchable = format!("{:?} {}", proposal.kind, proposal.text).to_ascii_lowercase();
            (filter.is_empty() || searchable.contains(&filter)).then_some(index)
        })
        .collect()
}

fn next_memory_kind(
    scope: crate::memory::MemoryScope,
    kind: crate::memory::MemoryKind,
) -> crate::memory::MemoryKind {
    use crate::memory::{MemoryKind, MemoryScope};
    match (scope, kind) {
        (MemoryScope::User, MemoryKind::UserPreference) => MemoryKind::UserWorkflow,
        (MemoryScope::User, MemoryKind::UserWorkflow) => MemoryKind::ExternalFact,
        (MemoryScope::User, _) => MemoryKind::UserPreference,
        (MemoryScope::Workspace, MemoryKind::WorkspaceConvention) => MemoryKind::WorkspaceDecision,
        (MemoryScope::Workspace, MemoryKind::WorkspaceDecision) => MemoryKind::ExternalFact,
        (MemoryScope::Workspace, _) => MemoryKind::WorkspaceConvention,
    }
}

fn handle_memory_manager(
    state: &mut crate::app::AppState,
    code: KeyCode,
    modifiers: KeyModifiers,
) -> bool {
    let Some(manager) = state.memory_manager.as_mut() else {
        return true;
    };
    if manager.busy {
        return true;
    }
    if let Some(editor) = manager.editor.as_mut() {
        match (modifiers, code) {
            (_, KeyCode::Esc) => manager.editor = None,
            (KeyModifiers::NONE, KeyCode::Tab) => {
                editor.kind = next_memory_kind(editor.scope, editor.kind)
            }
            (KeyModifiers::NONE, KeyCode::Backspace) => {
                if editor.cursor > 0 {
                    let previous = previous_char_boundary(&editor.text, editor.cursor);
                    editor.text.drain(previous..editor.cursor);
                    editor.cursor = previous;
                }
            }
            (KeyModifiers::NONE, KeyCode::Left) => {
                editor.cursor = previous_char_boundary(&editor.text, editor.cursor)
            }
            (KeyModifiers::NONE, KeyCode::Right) => {
                editor.cursor = next_char_boundary(&editor.text, editor.cursor)
            }
            (KeyModifiers::NONE, KeyCode::Enter) => {
                manager.busy = true;
                manager.error = None;
                state.pending_input_action =
                    Some(crate::tui::commands::InputAction::SaveMemoryRecord {
                        id: editor.id,
                        scope: editor.scope,
                        kind: editor.kind,
                        text: editor.text.clone(),
                    });
            }
            (KeyModifiers::NONE, KeyCode::Char(character)) if !character.is_control() => {
                editor.text.insert(editor.cursor, character);
                editor.cursor += character.len_utf8();
            }
            _ => {}
        }
        return true;
    }
    if let Some(confirmation) = manager.confirmation.as_mut() {
        match (modifiers, code) {
            (_, KeyCode::Esc) | (KeyModifiers::NONE, KeyCode::Char('c' | 'C')) => {
                manager.confirmation = None
            }
            (KeyModifiers::NONE, KeyCode::Left | KeyCode::Right | KeyCode::Tab)
            | (KeyModifiers::SHIFT, KeyCode::BackTab) => {
                confirmation.confirm_selected = !confirmation.confirm_selected
            }
            (KeyModifiers::NONE, KeyCode::Enter) if !confirmation.confirm_selected => {
                manager.confirmation = None
            }
            (KeyModifiers::NONE, KeyCode::Enter) => {
                if !manager.writes_enabled {
                    manager.error = Some(
                        "Memory changes are disabled in bare mode; rerun without --profile bare"
                            .into(),
                    );
                    manager.confirmation = None;
                } else {
                    manager.busy = true;
                    state.pending_input_action = Some(match confirmation.action {
                        crate::app::MemoryConfirmationAction::Delete { scope, id } => {
                            crate::tui::commands::InputAction::DeleteMemoryRecord { scope, id }
                        }
                        crate::app::MemoryConfirmationAction::AcceptProposal { id } => {
                            crate::tui::commands::InputAction::ApproveMemoryProposal(id)
                        }
                    });
                }
            }
            _ => {}
        }
        return true;
    }
    if code == KeyCode::Esc {
        state.memory_manager_generation = state.memory_manager_generation.wrapping_add(1);
        state.memory_manager = None;
        return true;
    }
    let _ = manager;
    let record_indices = visible_memory_record_indices(state);
    let proposal_indices = visible_memory_proposal_indices(state);
    let manager = state
        .memory_manager
        .as_mut()
        .expect("memory manager is open");
    let count = if manager.view == crate::app::MemoryManagerView::Proposals {
        proposal_indices.len()
    } else {
        record_indices.len()
    };
    match (modifiers, code) {
        (KeyModifiers::NONE, KeyCode::Tab) | (KeyModifiers::SHIFT, KeyCode::BackTab) => {
            manager.view = manager.view.next();
            manager.selected_idx = 0;
            manager.filter.clear();
            manager.error = None;
        }
        (KeyModifiers::NONE, KeyCode::Up) => {
            manager.selected_idx = manager.selected_idx.saturating_sub(1)
        }
        (KeyModifiers::NONE, KeyCode::Down) => {
            manager.selected_idx = manager
                .selected_idx
                .saturating_add(1)
                .min(count.saturating_sub(1))
        }
        (KeyModifiers::NONE, KeyCode::Home) => manager.selected_idx = 0,
        (KeyModifiers::NONE, KeyCode::End) => manager.selected_idx = count.saturating_sub(1),
        (KeyModifiers::NONE, KeyCode::Backspace) => {
            manager.filter.pop();
            manager.selected_idx = 0;
            manager.error = None;
        }
        (mods, KeyCode::Char('a' | 'A')) if mods.contains(KeyModifiers::SHIFT) => {
            if !manager.writes_enabled {
                manager.error = Some(
                    "Memory changes are disabled in bare mode; rerun without --profile bare".into(),
                );
            } else if manager.view != crate::app::MemoryManagerView::Proposals {
                let (scope, kind) = match manager.view {
                    crate::app::MemoryManagerView::User => (
                        crate::memory::MemoryScope::User,
                        crate::memory::MemoryKind::UserPreference,
                    ),
                    crate::app::MemoryManagerView::Workspace => (
                        crate::memory::MemoryScope::Workspace,
                        crate::memory::MemoryKind::WorkspaceConvention,
                    ),
                    crate::app::MemoryManagerView::Proposals => unreachable!(),
                };
                manager.editor = Some(crate::app::MemoryEditorState {
                    id: None,
                    scope,
                    kind,
                    text: String::new(),
                    cursor: 0,
                });
            }
        }
        (mods, KeyCode::Char('e' | 'E')) if mods.contains(KeyModifiers::SHIFT) => {
            if let Some(index) = record_indices.get(manager.selected_idx).copied() {
                let record = match manager.view {
                    crate::app::MemoryManagerView::User => &state.user_memory_records[index],
                    crate::app::MemoryManagerView::Workspace => {
                        &state.workspace_memory_records[index]
                    }
                    crate::app::MemoryManagerView::Proposals => return true,
                };
                manager.editor = Some(crate::app::MemoryEditorState {
                    id: Some(record.id),
                    scope: record.scope,
                    kind: record.kind,
                    text: record.text.clone(),
                    cursor: record.text.len(),
                });
            }
        }
        (mods, KeyCode::Char('d' | 'D')) if mods.contains(KeyModifiers::SHIFT) => {
            if manager.view == crate::app::MemoryManagerView::Proposals {
                if let Some(index) = proposal_indices.get(manager.selected_idx).copied() {
                    state.memory_proposals.remove(index);
                    manager.selected_idx = manager
                        .selected_idx
                        .min(state.memory_proposals.len().saturating_sub(1));
                    manager.notice = Some("Proposal rejected; nothing was written".into());
                }
            } else if let Some(index) = record_indices.get(manager.selected_idx).copied() {
                let record = match manager.view {
                    crate::app::MemoryManagerView::User => &state.user_memory_records[index],
                    crate::app::MemoryManagerView::Workspace => {
                        &state.workspace_memory_records[index]
                    }
                    crate::app::MemoryManagerView::Proposals => return true,
                };
                manager.confirmation = Some(crate::app::MemoryConfirmation {
                    action: crate::app::MemoryConfirmationAction::Delete {
                        scope: record.scope,
                        id: record.id,
                    },
                    confirm_selected: false,
                });
            }
        }
        (KeyModifiers::NONE, KeyCode::Enter)
            if manager.view == crate::app::MemoryManagerView::Proposals =>
        {
            if let Some(index) = proposal_indices.get(manager.selected_idx).copied() {
                manager.confirmation = Some(crate::app::MemoryConfirmation {
                    action: crate::app::MemoryConfirmationAction::AcceptProposal {
                        id: state.memory_proposals[index].id,
                    },
                    confirm_selected: false,
                });
            }
        }
        (mods, KeyCode::Char('r' | 'R')) if mods.contains(KeyModifiers::SHIFT) => {
            let (scope, recall, generation) = match manager.view {
                crate::app::MemoryManagerView::User => (
                    crate::memory::MemoryScope::User,
                    !manager.user_recall,
                    manager.user_generation,
                ),
                crate::app::MemoryManagerView::Workspace => (
                    crate::memory::MemoryScope::Workspace,
                    !manager.workspace_recall,
                    manager.workspace_generation,
                ),
                crate::app::MemoryManagerView::Proposals => return true,
            };
            manager.busy = true;
            state.pending_input_action =
                Some(crate::tui::commands::InputAction::SaveMemorySettings {
                    scope,
                    recall,
                    generation,
                });
        }
        (mods, KeyCode::Char('g' | 'G')) if mods.contains(KeyModifiers::SHIFT) => {
            let (scope, recall, generation) = match manager.view {
                crate::app::MemoryManagerView::User => (
                    crate::memory::MemoryScope::User,
                    manager.user_recall,
                    !manager.user_generation,
                ),
                crate::app::MemoryManagerView::Workspace => (
                    crate::memory::MemoryScope::Workspace,
                    manager.workspace_recall,
                    !manager.workspace_generation,
                ),
                crate::app::MemoryManagerView::Proposals => return true,
            };
            manager.busy = true;
            state.pending_input_action =
                Some(crate::tui::commands::InputAction::SaveMemorySettings {
                    scope,
                    recall,
                    generation,
                });
        }
        (mods, KeyCode::Char('x' | 'X')) if mods.contains(KeyModifiers::SHIFT) => {
            manager.busy = true;
            state.pending_input_action = Some(crate::tui::commands::InputAction::ExportMemory(
                std::path::Path::new(&state.cwd).join("ca-memory-export.md"),
            ));
        }
        (KeyModifiers::NONE, KeyCode::Char(character)) if !character.is_control() => {
            manager.filter.push(character);
            manager.selected_idx = 0;
            manager.error = None;
        }
        _ => {}
    }
    true
}

fn request_hook_manager_operation(
    state: &mut crate::app::AppState,
    operation: crate::app::HookManagerOperation,
) {
    state.hook_manager_generation = state.hook_manager_generation.wrapping_add(1);
    let generation = state.hook_manager_generation;
    if let Some(manager) = state.hook_manager.as_mut() {
        manager.busy = true;
        manager.testing = matches!(&operation, crate::app::HookManagerOperation::Test { .. });
        manager.error = None;
        manager.notice = None;
    }
    state.hook_manager_request = Some(crate::app::HookManagerRequest {
        generation,
        operation,
    });
}

fn handle_context_limit_editor(state: &mut crate::app::AppState, code: KeyCode) -> bool {
    if state
        .context_limit_editor
        .as_ref()
        .is_some_and(|editor| editor.saving)
    {
        return true;
    }
    if code == KeyCode::Esc {
        state.context_limit_editor = None;
        return true;
    }
    let Some(editor) = state.context_limit_editor.as_mut() else {
        return true;
    };
    match code {
        KeyCode::Up | KeyCode::Down | KeyCode::Tab | KeyCode::BackTab => {
            editor.field = match editor.field {
                crate::app::ContextLimitField::Window => crate::app::ContextLimitField::Threshold,
                crate::app::ContextLimitField::Threshold => crate::app::ContextLimitField::Window,
            };
            editor.cursor = editor.active_input().len();
            editor.error = None;
        }
        KeyCode::Home => editor.cursor = 0,
        KeyCode::End => editor.cursor = editor.active_input().len(),
        KeyCode::Left => {
            editor.cursor = previous_char_boundary(editor.active_input(), editor.cursor);
        }
        KeyCode::Right => {
            editor.cursor = next_char_boundary(editor.active_input(), editor.cursor);
        }
        KeyCode::Backspace => {
            let previous = previous_char_boundary(editor.active_input(), editor.cursor);
            if previous < editor.cursor {
                let cursor = editor.cursor;
                editor
                    .active_input_mut()
                    .replace_range(previous..cursor, "");
                editor.cursor = previous;
            }
            editor.error = None;
        }
        KeyCode::Delete => {
            let cursor = editor.cursor;
            let next = next_char_boundary(editor.active_input(), cursor);
            if next > cursor {
                editor.active_input_mut().replace_range(cursor..next, "");
            }
            editor.error = None;
        }
        KeyCode::Char(character) if character.is_ascii_digit() => {
            insert_context_limit_char(editor, character);
            editor.error = None;
        }
        KeyCode::Char(character) if !character.is_control() => {
            editor.error = Some("Use decimal digits only; empty inherits".into());
        }
        KeyCode::Enter => {
            if !editor.writes_enabled {
                editor.error = Some("View-only; rerun without --profile bare".into());
                return true;
            }
            match context_limit_update_from_editor(editor) {
                Ok(update) => {
                    editor.saving = true;
                    editor.error = None;
                    state.pending_input_action =
                        Some(crate::tui::commands::InputAction::SaveContextLimits(update));
                }
                Err(error) => editor.error = Some(error),
            }
        }
        _ => {}
    }
    true
}

fn handle_model_prompt_cache_editor(state: &mut crate::app::AppState, code: KeyCode) -> bool {
    if state
        .model_prompt_cache_editor
        .as_ref()
        .is_some_and(|editor| editor.saving)
    {
        return true;
    }
    if code == KeyCode::Esc {
        state.model_prompt_cache_editor = None;
        return true;
    }
    let Some(editor) = state.model_prompt_cache_editor.as_mut() else {
        return true;
    };
    use crate::app::ModelPromptCacheField;
    match code {
        KeyCode::Tab | KeyCode::Down => {
            editor.field = if editor.formats_locked {
                ModelPromptCacheField::Policy
            } else {
                match editor.field {
                    ModelPromptCacheField::RequestFormat => ModelPromptCacheField::UsageFormat,
                    ModelPromptCacheField::UsageFormat => ModelPromptCacheField::Policy,
                    ModelPromptCacheField::Policy => ModelPromptCacheField::RequestFormat,
                }
            };
            editor.error = None;
        }
        KeyCode::BackTab | KeyCode::Up => {
            editor.field = if editor.formats_locked {
                ModelPromptCacheField::Policy
            } else {
                match editor.field {
                    ModelPromptCacheField::RequestFormat => ModelPromptCacheField::Policy,
                    ModelPromptCacheField::UsageFormat => ModelPromptCacheField::RequestFormat,
                    ModelPromptCacheField::Policy => ModelPromptCacheField::UsageFormat,
                }
            };
            editor.error = None;
        }
        KeyCode::Left => {
            cycle_model_prompt_cache_value(editor, true);
            editor.error = None;
        }
        KeyCode::Right | KeyCode::Char(' ') => {
            cycle_model_prompt_cache_value(editor, false);
            editor.error = None;
        }
        KeyCode::Backspace | KeyCode::Delete => {
            if !editor.formats_locked {
                match editor.field {
                    ModelPromptCacheField::RequestFormat => {
                        editor.request_format = None;
                        editor.policy_override = None;
                    }
                    ModelPromptCacheField::UsageFormat => editor.usage_format = None,
                    ModelPromptCacheField::Policy => editor.policy_override = None,
                }
            } else if editor.field == ModelPromptCacheField::Policy {
                editor.policy_override = None;
            }
            editor.error = None;
        }
        KeyCode::Enter => {
            if !editor.writes_enabled {
                editor.error = Some("View-only; rerun without --profile bare".into());
                return true;
            }
            if !editor.formats_locked
                && editor.policy_override.is_some()
                && editor.request_format.is_none()
            {
                editor.error = Some("Choose a request format before a policy".into());
                return true;
            }
            if editor.policy_override.is_some_and(|policy| {
                editor
                    .request_format
                    .is_none_or(|format| !format.supports_policy(policy))
            }) {
                editor.error = Some("That policy is unavailable for this request format".into());
                return true;
            }
            editor.saving = true;
            editor.error = None;
            state.pending_input_action = Some(
                crate::tui::commands::InputAction::SaveModelPromptCache(editor.update()),
            );
        }
        _ => {}
    }
    true
}

fn cycle_model_prompt_cache_value(
    editor: &mut crate::app::ModelPromptCacheEditorState,
    backwards: bool,
) {
    use crate::app::ModelPromptCacheField;
    match editor.field {
        ModelPromptCacheField::RequestFormat if !editor.formats_locked => {
            let mut values = vec![
                None,
                Some(crate::config::PromptCacheRequestFormat::ProviderManaged),
            ];
            if editor.protocol == crate::agent::ProviderProtocol::OpenAiResponses {
                values.push(Some(
                    crate::config::PromptCacheRequestFormat::OpenAiResponsesExplicit,
                ));
            }
            editor.request_format = cycle_optional_value(&values, editor.request_format, backwards);
            if editor.policy_override.is_some_and(|policy| {
                editor
                    .request_format
                    .is_none_or(|format| !format.supports_policy(policy))
            }) {
                editor.policy_override = None;
            }
        }
        ModelPromptCacheField::UsageFormat if !editor.formats_locked => {
            use crate::config::PromptCacheUsageFormat;
            let values = match editor.protocol {
                crate::agent::ProviderProtocol::ChatCompletions => {
                    vec![
                        None,
                        Some(PromptCacheUsageFormat::Auto),
                        Some(PromptCacheUsageFormat::OpenAiDetails),
                        Some(PromptCacheUsageFormat::HitMiss),
                    ]
                }
                crate::agent::ProviderProtocol::OpenAiResponses => {
                    vec![
                        None,
                        Some(PromptCacheUsageFormat::Auto),
                        Some(PromptCacheUsageFormat::OpenAiDetails),
                    ]
                }
                crate::agent::ProviderProtocol::GoogleGenerateContent => {
                    vec![None, Some(PromptCacheUsageFormat::Auto)]
                }
                crate::agent::ProviderProtocol::AnthropicMessages => {
                    vec![
                        None,
                        Some(PromptCacheUsageFormat::Auto),
                        Some(PromptCacheUsageFormat::ReadWrite),
                    ]
                }
            };
            editor.usage_format = cycle_optional_value(&values, editor.usage_format, backwards);
        }
        ModelPromptCacheField::Policy => {
            let values = std::iter::once(None)
                .chain(editor.supported_policies().iter().copied().map(Some))
                .collect::<Vec<_>>();
            editor.policy_override =
                cycle_optional_value(&values, editor.policy_override, backwards);
        }
        ModelPromptCacheField::RequestFormat | ModelPromptCacheField::UsageFormat => {}
    }
}

fn cycle_optional_value<T: Copy + PartialEq>(
    values: &[Option<T>],
    current: Option<T>,
    backwards: bool,
) -> Option<T> {
    let current = values
        .iter()
        .position(|value| *value == current)
        .unwrap_or(0);
    let next = if backwards {
        current
            .checked_sub(1)
            .unwrap_or(values.len().saturating_sub(1))
    } else {
        (current + 1) % values.len().max(1)
    };
    values.get(next).copied().flatten()
}

fn insert_context_limit_char(editor: &mut crate::app::ContextLimitEditorState, character: char) {
    let cursor = editor.cursor.min(editor.active_input().len());
    editor.active_input_mut().insert(cursor, character);
    editor.cursor = cursor + character.len_utf8();
}

fn context_limit_update_from_editor(
    editor: &crate::app::ContextLimitEditorState,
) -> Result<crate::config::ContextLimitUpdate, String> {
    fn parse(label: &str, value: &str) -> Result<Option<u64>, String> {
        if value.is_empty() {
            return Ok(None);
        }
        let parsed = value
            .parse::<u64>()
            .map_err(|_| format!("{label} must be a positive whole number"))?;
        if parsed == 0 {
            return Err(format!("{label} must be greater than zero"));
        }
        Ok(Some(parsed))
    }

    let context_window_tokens = parse("Context window", &editor.window_input)?;
    let compact_at_tokens = parse("Checkpoint threshold", &editor.threshold_input)?;
    let effective_window = context_window_tokens.or(editor.fallback_window);
    let effective_threshold = compact_at_tokens.or(editor.fallback_threshold);
    if let Some(threshold) = effective_threshold {
        let Some(window) = effective_window else {
            return Err("Checkpoint threshold needs a known context window".into());
        };
        if threshold >= window {
            return Err("Checkpoint threshold must be below the context window".into());
        }
    }
    Ok(crate::config::ContextLimitUpdate {
        provider: editor.provider.clone(),
        model: editor.model.clone(),
        context_window_tokens,
        compact_at_tokens,
    })
}

fn handle_sandbox_hub(state: &mut crate::app::AppState, code: KeyCode) -> bool {
    let Some(hub) = state.sandbox_hub.as_mut() else {
        return true;
    };
    if hub.busy {
        return true;
    }
    if let Some(confirmation) = hub.confirmation.as_mut() {
        match code {
            KeyCode::Esc => hub.confirmation = None,
            KeyCode::Left | KeyCode::Right | KeyCode::Tab | KeyCode::BackTab => {
                confirmation.confirm_selected = !confirmation.confirm_selected;
            }
            KeyCode::Char('c' | 'C') => hub.confirmation = None,
            KeyCode::Char('s' | 'S') => {
                confirmation.confirm_selected = true;
                let target = confirmation.target;
                hub.confirmation = None;
                hub.busy = true;
                hub.error = None;
                hub.notice = Some(format!("Saving {target} for the next launch…"));
                state.pending_input_action =
                    Some(crate::tui::commands::InputAction::SaveSandboxMode(target));
            }
            KeyCode::Enter if confirmation.confirm_selected => {
                let target = confirmation.target;
                hub.confirmation = None;
                hub.busy = true;
                hub.error = None;
                hub.notice = Some(format!("Saving {target} for the next launch…"));
                state.pending_input_action =
                    Some(crate::tui::commands::InputAction::SaveSandboxMode(target));
            }
            KeyCode::Enter => hub.confirmation = None,
            _ => {}
        }
        return true;
    }

    match code {
        KeyCode::Esc => state.sandbox_hub = None,
        KeyCode::Up => hub.selected_idx = hub.selected_idx.saturating_sub(1),
        KeyCode::Down => {
            hub.selected_idx =
                (hub.selected_idx + 1).min(crate::app::SandboxHubState::MODES.len() - 1)
        }
        KeyCode::Home | KeyCode::PageUp => hub.selected_idx = 0,
        KeyCode::End | KeyCode::PageDown => {
            hub.selected_idx = crate::app::SandboxHubState::MODES.len() - 1
        }
        KeyCode::Enter => {
            let target = hub.selected_mode();
            hub.error = None;
            if !hub.writes_enabled {
                hub.error = Some("View-only; rerun without --profile bare".into());
            } else if target == hub.saved_mode {
                hub.notice = Some(format!("{target} is already saved"));
            } else if target.is_weaker_than(crate::sandbox::SandboxMode::Required) {
                hub.confirmation = Some(crate::app::SandboxConfirmationState {
                    target,
                    confirm_selected: false,
                });
            } else {
                hub.busy = true;
                hub.notice = Some(format!("Saving {target} for the next launch…"));
                state.pending_input_action =
                    Some(crate::tui::commands::InputAction::SaveSandboxMode(target));
            }
        }
        _ => {}
    }
    true
}

fn handle_session_picker(
    state: &mut crate::app::AppState,
    code: KeyCode,
    modifiers: KeyModifiers,
) -> bool {
    if state.session_rename.is_some() {
        return handle_session_rename(state, code);
    }
    if state.session_archive_confirmation.is_some() {
        return handle_session_archive_confirmation(state, code);
    }
    if state.session_delete_confirmation.is_some() {
        return handle_session_delete_confirmation(state, code);
    }
    if state.session_picker_busy {
        return true;
    }
    match code {
        KeyCode::Esc => {
            state.session_picker_open = false;
            state.session_picker_error = None;
        }
        KeyCode::Tab | KeyCode::BackTab => {
            state.session_picker_view = match state.session_picker_view {
                crate::app::SessionPickerView::Active => crate::app::SessionPickerView::Archive,
                crate::app::SessionPickerView::Archive => crate::app::SessionPickerView::Active,
            };
            let count = visible_session_count(state);
            state.selected_session_idx = state.selected_session_idx.min(count.saturating_sub(1));
            state.session_picker_error = None;
        }
        KeyCode::Enter => {
            if state.session_picker_view == crate::app::SessionPickerView::Archive {
                state.session_picker_error = Some("Restore this session before resuming".into());
            } else {
                if let Some(summary) = selected_session_summary(state) {
                    state.pending_input_action = Some(
                        crate::tui::commands::InputAction::LoadSession(summary.storage_key),
                    );
                }
                state.session_picker_open = false;
            }
        }
        KeyCode::Char('P') | KeyCode::Char('p')
            if modifiers.contains(KeyModifiers::SHIFT)
                && state.session_picker_view == crate::app::SessionPickerView::Active =>
        {
            if let Some(summary) = selected_session_summary(state) {
                state.session_management_generation =
                    state.session_management_generation.wrapping_add(1);
                state.session_picker_busy = true;
                state.session_picker_error = None;
                state.pending_input_action =
                    Some(crate::tui::commands::InputAction::SetSessionPinned {
                        storage_key: summary.storage_key,
                        expected_id: summary.id,
                        pinned: !summary.pinned,
                        generation: state.session_management_generation,
                    });
            }
        }
        KeyCode::Char('A') | KeyCode::Char('a')
            if modifiers.contains(KeyModifiers::SHIFT)
                && state.session_picker_view == crate::app::SessionPickerView::Active =>
        {
            if let Some(summary) = selected_session_summary(state) {
                if state.current_session.as_ref().map(|session| session.id) == Some(summary.id) {
                    state.session_picker_error =
                        Some("The current session cannot be archived".into());
                } else {
                    state.session_picker_error = None;
                    state.session_archive_confirmation =
                        Some(crate::app::SessionArchiveConfirmation {
                            storage_key: summary.storage_key,
                            session_id: summary.id,
                            title: summary.title,
                            archive_selected: false,
                            busy: false,
                            error: None,
                        });
                }
            }
        }
        KeyCode::Char('U') | KeyCode::Char('u')
            if modifiers.contains(KeyModifiers::SHIFT)
                && state.session_picker_view == crate::app::SessionPickerView::Archive =>
        {
            if let Some(summary) = selected_session_summary(state) {
                state.session_management_generation =
                    state.session_management_generation.wrapping_add(1);
                state.session_picker_busy = true;
                state.session_picker_error = None;
                state.pending_input_action =
                    Some(crate::tui::commands::InputAction::TransferSession {
                        storage_key: summary.storage_key,
                        expected_id: summary.id,
                        direction: crate::app::SessionTransferDirection::Restore,
                        generation: state.session_management_generation,
                    });
            }
        }
        KeyCode::Char('D') | KeyCode::Char('d') if modifiers.contains(KeyModifiers::SHIFT) => {
            if let Some(summary) = selected_session_summary(state) {
                if state.current_session.as_ref().map(|session| session.id) == Some(summary.id) {
                    state.session_picker_error =
                        Some("The current session cannot be deleted".into());
                } else {
                    state.session_picker_error = None;
                    state.session_delete_confirmation =
                        Some(crate::app::SessionDeleteConfirmation {
                            storage_key: summary.storage_key.clone(),
                            session_id: summary.id,
                            title: summary.title.clone(),
                            archived: state.session_picker_view
                                == crate::app::SessionPickerView::Archive,
                            delete_selected: false,
                            busy: false,
                            error: None,
                        });
                }
            }
        }
        KeyCode::Char('r') | KeyCode::Char('R') if modifiers.contains(KeyModifiers::CONTROL) => {
            state.session_picker_open = false;
            state.session_picker_error = None;
        }
        KeyCode::Char('R') | KeyCode::Char('r') if modifiers.contains(KeyModifiers::SHIFT) => {
            if let Some(summary) = selected_session_summary(state) {
                let title = if summary.title.trim().is_empty() {
                    "Untitled session".to_string()
                } else {
                    crate::terminal_text::sanitize_terminal_text(&summary.title)
                };
                state.session_rename = Some(crate::app::SessionRenameState {
                    storage_key: summary.storage_key,
                    session_id: summary.id,
                    cursor: title.len(),
                    title,
                    archived: state.session_picker_view == crate::app::SessionPickerView::Archive,
                    busy: false,
                    error: None,
                });
                state.session_picker_error = None;
            }
        }
        KeyCode::Char('G') | KeyCode::Char('g') if modifiers.contains(KeyModifiers::CONTROL) => {
            if state.session_title_running {
                state.session_picker_error =
                    Some("Another session name is still being generated".into());
            } else if let Some(summary) = selected_session_summary(state) {
                state.session_title_generation = state.session_title_generation.wrapping_add(1);
                state.session_picker_busy = true;
                state.session_picker_error = None;
                state.pending_input_action =
                    Some(crate::tui::commands::InputAction::GenerateSessionTitle {
                        storage_key: summary.storage_key,
                        expected_id: summary.id,
                        archived: state.session_picker_view
                            == crate::app::SessionPickerView::Archive,
                        generation: state.session_title_generation,
                    });
            }
        }
        KeyCode::Up => {
            state.selected_session_idx = crate::tui::selection::previous_wrap(
                state.selected_session_idx,
                visible_session_count(state),
            );
        }
        KeyCode::Down => {
            state.selected_session_idx = crate::tui::selection::next_wrap(
                state.selected_session_idx,
                visible_session_count(state),
            );
        }
        KeyCode::Home => state.selected_session_idx = 0,
        KeyCode::End => state.selected_session_idx = visible_session_count(state).saturating_sub(1),
        KeyCode::PageUp => {
            state.selected_session_idx =
                crate::tui::selection::page_up(state.selected_session_idx, 8)
        }
        KeyCode::PageDown => {
            state.selected_session_idx = crate::tui::selection::page_down(
                state.selected_session_idx,
                visible_session_count(state),
                8,
            )
        }
        KeyCode::Char(c) => {
            state.session_filter.push(c);
            state.selected_session_idx = 0;
            state.session_picker_error = None;
        }
        KeyCode::Backspace => {
            state.session_filter.pop();
            state.selected_session_idx = 0;
            state.session_picker_error = None;
        }
        _ => {}
    }
    true
}

fn handle_session_rename(state: &mut crate::app::AppState, code: KeyCode) -> bool {
    let Some(rename) = state.session_rename.as_mut() else {
        return true;
    };
    if rename.busy {
        return true;
    }
    match code {
        KeyCode::Esc => state.session_rename = None,
        KeyCode::Enter => {
            let title = rename
                .title
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            if title.is_empty() {
                rename.error = Some("Session name cannot be empty".into());
            } else {
                state.session_management_generation =
                    state.session_management_generation.wrapping_add(1);
                rename.busy = true;
                rename.error = None;
                state.session_picker_busy = true;
                state.pending_input_action =
                    Some(crate::tui::commands::InputAction::RenameSession {
                        storage_key: rename.storage_key.clone(),
                        expected_id: rename.session_id,
                        title,
                        archived: rename.archived,
                        generation: state.session_management_generation,
                    });
            }
        }
        KeyCode::Home => rename.cursor = 0,
        KeyCode::End => rename.cursor = rename.title.len(),
        KeyCode::Left => rename.cursor = previous_char_boundary(&rename.title, rename.cursor),
        KeyCode::Right => rename.cursor = next_char_boundary(&rename.title, rename.cursor),
        KeyCode::Backspace => {
            let previous = previous_char_boundary(&rename.title, rename.cursor);
            if previous < rename.cursor {
                rename.title.replace_range(previous..rename.cursor, "");
                rename.cursor = previous;
            }
            rename.error = None;
        }
        KeyCode::Delete => {
            let next = next_char_boundary(&rename.title, rename.cursor);
            if next > rename.cursor {
                rename.title.replace_range(rename.cursor..next, "");
            }
            rename.error = None;
        }
        KeyCode::Char(character) if !character.is_control() => {
            insert_session_rename_text(rename, &character.to_string());
        }
        _ => {}
    }
    true
}

fn insert_session_rename_text(rename: &mut crate::app::SessionRenameState, text: &str) {
    for character in text.chars().filter(|character| !character.is_control()) {
        let mut candidate = rename.title.clone();
        candidate.insert(rename.cursor, character);
        if unicode_width::UnicodeWidthStr::width(candidate.as_str()) > 100 {
            break;
        }
        rename.title = candidate;
        rename.cursor += character.len_utf8();
    }
    rename.error = None;
}

fn visible_session_count(state: &crate::app::AppState) -> usize {
    state.session_picker_visible_summaries().len()
}

fn selected_session_summary(
    state: &crate::app::AppState,
) -> Option<crate::session::SessionSummary> {
    state
        .session_picker_visible_summaries()
        .get(state.selected_session_idx)
        .map(|summary| (*summary).clone())
}

fn handle_session_archive_confirmation(state: &mut crate::app::AppState, code: KeyCode) -> bool {
    let Some(confirmation) = state.session_archive_confirmation.as_mut() else {
        return true;
    };
    if confirmation.busy {
        return true;
    }
    match code {
        KeyCode::Esc => state.session_archive_confirmation = None,
        KeyCode::Left | KeyCode::Right | KeyCode::Tab | KeyCode::BackTab => {
            confirmation.archive_selected = !confirmation.archive_selected;
            confirmation.error = None;
        }
        KeyCode::Char('c') | KeyCode::Char('C') => {
            state.session_archive_confirmation = None;
        }
        KeyCode::Enter if confirmation.archive_selected => {
            state.session_management_generation =
                state.session_management_generation.wrapping_add(1);
            confirmation.busy = true;
            confirmation.error = None;
            state.session_picker_busy = true;
            state.pending_input_action = Some(crate::tui::commands::InputAction::TransferSession {
                storage_key: confirmation.storage_key.clone(),
                expected_id: confirmation.session_id,
                direction: crate::app::SessionTransferDirection::Archive,
                generation: state.session_management_generation,
            });
        }
        KeyCode::Enter => state.session_archive_confirmation = None,
        _ => {}
    }
    true
}

fn handle_session_delete_confirmation(state: &mut crate::app::AppState, code: KeyCode) -> bool {
    let Some(confirmation) = state.session_delete_confirmation.as_mut() else {
        return true;
    };
    if confirmation.busy {
        return true;
    }
    match code {
        KeyCode::Esc => state.session_delete_confirmation = None,
        KeyCode::Left | KeyCode::Right | KeyCode::Tab | KeyCode::BackTab => {
            confirmation.delete_selected = !confirmation.delete_selected;
            confirmation.error = None;
        }
        KeyCode::Char('c') | KeyCode::Char('C') => {
            state.session_delete_confirmation = None;
        }
        KeyCode::Enter if confirmation.delete_selected => {
            confirmation.busy = true;
            confirmation.error = None;
            state.pending_input_action = Some(crate::tui::commands::InputAction::DeleteSession {
                storage_key: confirmation.storage_key.clone(),
                expected_id: confirmation.session_id,
                archived: confirmation.archived,
            });
        }
        KeyCode::Enter => state.session_delete_confirmation = None,
        _ => {}
    }
    true
}

fn handle_timeline(state: &mut crate::app::AppState, code: KeyCode) -> bool {
    match code {
        KeyCode::Esc => state.timeline_open = false,
        KeyCode::Up => {
            state.selected_timeline_idx = state.selected_timeline_idx.saturating_sub(1);
        }
        KeyCode::Down => {
            if state.selected_timeline_idx + 1 < state.timeline_entries.len() {
                state.selected_timeline_idx += 1;
            }
        }
        KeyCode::Enter => {
            if let Some(entry) = state.timeline_entries.get(state.selected_timeline_idx) {
                state.pending_input_action = Some(crate::tui::commands::InputAction::BranchAt {
                    through_message_count: entry.through_message_count,
                    branch_turn: entry.turn_index,
                });
            }
            state.timeline_open = false;
        }
        _ => {}
    }
    true
}

fn handle_pager(state: &mut crate::app::AppState, code: KeyCode) -> bool {
    if state.plan_reader.is_some() {
        let maximum = state.plan_reader_max_scroll.get();
        state.pager_scroll = state.pager_scroll.min(maximum);
        match code {
            KeyCode::Enter => {
                state.pending_input_action = Some(crate::tui::commands::InputAction::Command(
                    crate::tui::commands::CommandAction {
                        id: crate::tui::commands::CommandId::Plan,
                        args: "execute".into(),
                    },
                ));
            }
            KeyCode::Char('r' | 'R') => crate::plan::revise(state),
            KeyCode::Char('s' | 'S') => {
                if let Err(error) = crate::plan::manage_command(state, "send") {
                    state.status_message = Some(error);
                }
            }
            KeyCode::Char('n' | 'N') => {
                if let Err(error) = crate::plan::comment_selection(state) {
                    state.status_message = Some(error);
                }
            }
            KeyCode::Char('c' | 'C') => copy_pager_content(state, copy_text_to_clipboard_or_osc52),
            KeyCode::Char('j') | KeyCode::Down => {
                state.pager_scroll = state.pager_scroll.saturating_add(1).min(maximum)
            }
            KeyCode::Char('k') | KeyCode::Up => {
                state.pager_scroll = state.pager_scroll.saturating_sub(1)
            }
            KeyCode::Char('g') | KeyCode::Home => state.pager_scroll = 0,
            KeyCode::Char('G') | KeyCode::End => state.pager_scroll = maximum,
            KeyCode::Char(' ' | 'f') | KeyCode::PageDown => {
                state.pager_scroll = state.pager_scroll.saturating_add(15).min(maximum)
            }
            KeyCode::Char('b') | KeyCode::PageUp => {
                state.pager_scroll = state.pager_scroll.saturating_sub(15)
            }
            KeyCode::Char('q') | KeyCode::Esc => {
                crate::plan::dismiss(state);
            }
            _ => return false,
        }
        return true;
    }
    if state.plan_workflow_graph.is_some() && code == KeyCode::Enter {
        // Historical stage documents are inspection-only; do not let Enter
        // fall through to the composer or execute an earlier plan revision.
        return true;
    }
    match code {
        KeyCode::Char('y' | 'Y') if learning_proposal_pager(state) => {
            state.pending_input_action =
                Some(crate::tui::commands::InputAction::ConfirmLearningProposal);
            true
        }
        KeyCode::Char('n' | 'N') if learning_proposal_pager(state) => {
            state.pending_input_action =
                Some(crate::tui::commands::InputAction::DeclineLearningProposal);
            true
        }
        KeyCode::Enter if state.learning_review_pager_open => {
            state.pending_input_action =
                Some(crate::tui::commands::InputAction::OpenLearningReviewActions);
            true
        }
        KeyCode::Char('r') | KeyCode::Char('R') if state.learning_review_pager_open => {
            state.pending_input_action =
                Some(crate::tui::commands::InputAction::RefreshLearningReview);
            true
        }
        KeyCode::Char('c') | KeyCode::Char('C') => {
            copy_pager_content(state, copy_text_to_clipboard_or_osc52);
            true
        }
        KeyCode::Char('j') | KeyCode::Down => {
            state.pager_scroll += 1;
            true
        }
        KeyCode::Char('k') | KeyCode::Up => {
            state.pager_scroll = state.pager_scroll.saturating_sub(1);
            true
        }
        KeyCode::Char('g') => {
            state.pager_scroll = 0;
            true
        }
        KeyCode::Char('G') => {
            let total = state.pager_content.lines().count().saturating_sub(1);
            state.pager_scroll = total as u16;
            true
        }
        KeyCode::Char(' ') | KeyCode::Char('f') => {
            state.pager_scroll += 15;
            true
        }
        KeyCode::Char('b') => {
            state.pager_scroll = state.pager_scroll.saturating_sub(15);
            true
        }
        KeyCode::Char('q') | KeyCode::Esc => {
            state.pager_open = false;
            state.learning_review_pager_open = false;
            true
        }
        _ => false,
    }
}

fn learning_proposal_pager(state: &crate::app::AppState) -> bool {
    state.learning_review_pager_open
        && !state.learning_review_busy
        && state.learning_review_view.as_ref().is_some_and(|view| {
            view.kind == crate::codex_learning::TuiLearningViewKind::Proposal
                && view.proposal.is_some()
        })
}

fn copy_pager_content<F>(state: &mut crate::app::AppState, copy: F)
where
    F: FnOnce(&str) -> Result<(), ()>,
{
    let characters = state.pager_content.chars().count();
    if copy(&state.pager_content).is_ok() {
        state.pager_selection.clear_selection();
        state.status_message = None;
        state.show_toast(
            format!("Copied page · {characters} chars"),
            crate::app::ToastKind::Success,
        );
    } else {
        state.status_message = Some("Clipboard unavailable; page was not copied".into());
        state.show_toast("Clipboard unavailable", crate::app::ToastKind::Error);
    }
}

#[cfg(test)]
mod plan_reader_copy_tests {
    #[test]
    fn real_plan_comment_key_keeps_the_committed_selection_until_annotation() {
        use ratatui::{buffer::Buffer, layout::Rect, style::Style};
        let mut state = crate::app::AppState::new(crate::context::ShellHistory::in_memory());
        state
            .work_state
            .lock()
            .unwrap()
            .apply_model_mutation(crate::work::WorkMutation::Propose {
                expected_revision: 0,
                title: "Fixture plan".into(),
                body: Some("Unique annotation phrase".into()),
                tasks: vec!["Verify fixture".into()],
            })
            .unwrap();
        crate::plan::open_reader(&mut state).unwrap();
        let mut buffer = Buffer::empty(Rect::new(0, 0, 40, 1));
        buffer.set_string(0, 0, "Unique annotation phrase", Style::default());
        state
            .pager_selection
            .capture_selectable_frame(&buffer, Rect::new(0, 0, 40, 1));
        state.pager_selection.begin_selection(0, 0);
        assert!(state.pager_selection.finish_selection(23, 0).is_some());
        assert!(super::handle_event(
            &mut state,
            &crate::tui::event::Event::Key(
                crossterm::event::KeyCode::Char('n'),
                crossterm::event::KeyModifiers::NONE,
            ),
            "/fixture"
        ));
        assert!(state.selected_plan_feedback.is_some());
        assert_eq!(state.input, "/plan comment selected ");
        assert!(!state.pager_open);
    }
    #[test]
    fn plan_reader_copy_keeps_the_entire_markdown_document() {
        let mut state = crate::app::AppState::new(crate::context::ShellHistory::in_memory());
        state
            .work_state
            .lock()
            .unwrap()
            .apply_model_mutation(crate::work::WorkMutation::Propose {
                expected_revision: 0,
                title: "Unicode plan".into(),
                body: Some("## Details\n\ncafé 界面 👩🏽‍💻\n\n- test\n\nFollowing paragraph".into()),
                tasks: vec!["Last task".into()],
            })
            .unwrap();
        crate::plan::open_reader(&mut state).unwrap();
        state.pager_scroll = 20;
        let expected = state.pager_content.clone();
        let mut copied = String::new();
        super::copy_pager_content(&mut state, |content| {
            copied = content.to_string();
            Ok(())
        });
        assert_eq!(copied, expected);
        assert!(copied.contains("café 界面 👩🏽‍💻"));
        assert!(copied.contains("Last task"));
        assert!(!copied.contains("Grants:"));
    }
}

fn handle_project_init(
    state: &mut crate::app::AppState,
    code: KeyCode,
    modifiers: KeyModifiers,
) -> bool {
    let Some(init) = state.project_init.as_mut() else {
        return true;
    };
    match init.phase {
        crate::app::ProjectInitPhase::Preparing => match (modifiers, code) {
            (KeyModifiers::NONE, KeyCode::Esc) | (KeyModifiers::CONTROL, KeyCode::Char('c')) => {
                state.pending_input_action =
                    Some(crate::tui::commands::InputAction::CancelProjectInit);
            }
            _ => {}
        },
        crate::app::ProjectInitPhase::Writing => {}
        crate::app::ProjectInitPhase::Preview => match (modifiers, code) {
            (KeyModifiers::NONE, KeyCode::Esc | KeyCode::Char('c' | 'C')) => {
                state.pending_input_action =
                    Some(crate::tui::commands::InputAction::CancelProjectInit);
            }
            (KeyModifiers::NONE, KeyCode::Left | KeyCode::Right | KeyCode::Tab)
            | (KeyModifiers::SHIFT, KeyCode::BackTab) => {
                init.create_selected = !init.create_selected;
                init.error = None;
            }
            (KeyModifiers::NONE, KeyCode::Up | KeyCode::Char('k')) => {
                init.scroll = init.scroll.saturating_sub(1);
            }
            (KeyModifiers::NONE, KeyCode::Down | KeyCode::Char('j')) => {
                init.scroll = init.scroll.saturating_add(1);
            }
            (KeyModifiers::NONE, KeyCode::PageUp) => {
                init.scroll = init.scroll.saturating_sub(15);
            }
            (KeyModifiers::NONE, KeyCode::PageDown | KeyCode::Char(' ')) => {
                init.scroll = init.scroll.saturating_add(15);
            }
            (KeyModifiers::NONE, KeyCode::Home | KeyCode::Char('g')) => init.scroll = 0,
            (KeyModifiers::NONE, KeyCode::Enter) if init.create_selected => {
                if let Some(draft) = init.draft.clone() {
                    state.pending_input_action =
                        Some(crate::tui::commands::InputAction::CreateProjectInstructions(draft));
                }
            }
            (KeyModifiers::NONE, KeyCode::Enter) => {
                state.pending_input_action =
                    Some(crate::tui::commands::InputAction::CancelProjectInit);
            }
            _ => {}
        },
    }
    true
}

fn handle_trace_delete_confirmation(state: &mut crate::app::AppState, code: KeyCode) -> bool {
    let Some(confirmation) = state.trace_delete_confirmation.as_mut() else {
        return true;
    };
    match code {
        KeyCode::Esc | KeyCode::Char('c' | 'C') => state.trace_delete_confirmation = None,
        KeyCode::Left | KeyCode::Right | KeyCode::Tab | KeyCode::BackTab => {
            confirmation.delete_selected = !confirmation.delete_selected;
            confirmation.error = None;
        }
        KeyCode::Enter if confirmation.delete_selected => {
            state.pending_input_action = Some(crate::tui::commands::InputAction::DeleteTrace(
                confirmation.trace_id,
            ));
        }
        KeyCode::Enter => state.trace_delete_confirmation = None,
        _ => {}
    }
    true
}

fn handle_vim(state: &mut crate::app::AppState, code: KeyCode, modifiers: KeyModifiers) -> bool {
    let mode = state.vim_state;
    let cursor = state.input_cursor;
    let outcome = crate::tui::vim::handle(
        &mut state.vim_editor,
        mode,
        &state.input,
        cursor,
        code,
        modifiers,
    );
    if let Some(replacement) = outcome.replacement.as_ref() {
        apply_vim_replacement(state, replacement);
    } else if let Some(vertical) = outcome.vertical {
        for _ in 0..vertical.count {
            if !composer_move_rows(state, vertical.direction, vertical.history) {
                break;
            }
        }
    } else if let Some(next) = outcome.cursor {
        state.input_cursor = next.min(state.input.len());
    }
    state.input_cursor = crate::tui::composer::normalize_boundary(&state.input, state.input_cursor);
    if outcome.clear_column {
        state.composer_ui.preferred_column = None;
    }
    if let Some(yank) = outcome.yank {
        state.yank_buffer = yank;
    }
    state.vim_state = outcome.mode;
    if let Some(status) = outcome.status {
        state.status_message = Some(status);
    }
    for _ in 0..outcome.undo {
        state.undo_composer();
    }
    for _ in 0..outcome.redo {
        state.redo_composer();
    }
    true
}

fn apply_vim_replacement(
    state: &mut crate::app::AppState,
    replacement: &crate::tui::vim::VimReplacement,
) {
    let start = crate::tui::composer::normalize_boundary(&state.input, replacement.start);
    let mut end =
        crate::tui::composer::normalize_boundary(&state.input, replacement.end.max(start));
    if end < start {
        end = start;
    }
    let range = expand_deletion_to_atomic_elements(state, start..end);
    let expanded = range.start != start || range.end != end;
    if range.start < range.end {
        remove_images_in_range(state, &range);
        let deleted = state.input[range.clone()].to_string();
        state
            .composer_ui
            .apply_edit(range.clone(), replacement.text.len());
        state.input.replace_range(range.clone(), &replacement.text);
        if !deleted.is_empty() {
            state.kill_ring.insert(0, deleted);
            state.kill_ring.truncate(10);
            state.kill_ring_idx = None;
        }
    } else if !replacement.text.is_empty() {
        state
            .composer_ui
            .apply_edit(range.start..range.start, replacement.text.len());
        state.input.insert_str(range.start, &replacement.text);
    }
    state
        .composer_attachments
        .retain(|attachment| attachment.is_referenced_by(&state.input));
    renumber_image_chips(state);
    let cursor = if expanded {
        range.start + replacement.text.len()
    } else {
        replacement.cursor
    };
    state.input_cursor = cursor.min(state.input.len());
}

fn update_ghost(state: &mut crate::app::AppState) {
    if state.input.len() < 2 {
        state.ghost_text = None;
        return;
    }
    for entry in state.input_history.iter().rev() {
        if entry.starts_with(&state.input) && entry != &state.input {
            state.ghost_text = Some(entry[state.input.len()..].to_string());
            return;
        }
    }
    state.ghost_text = None;
}

fn complete_path(input: &str, cursor: usize, cwd: &str) -> Option<(String, Vec<String>)> {
    // Extract the token before cursor
    let before = &input[..cursor];
    let token_start = before
        .rfind(char::is_whitespace)
        .map(|i| i + 1)
        .unwrap_or(0);
    let token = &before[token_start..];

    // Only complete if this looks like a path
    if !token.contains('/') && !token.starts_with('.') && !token.starts_with('~') {
        return None;
    }

    let resolved_prefix = crate::agent::tools::resolve_path(token, cwd);

    let glob_pattern = format!("{}*", resolved_prefix);

    let mut matches: Vec<String> = glob::glob(&glob_pattern)
        .ok()?
        .filter_map(|e| e.ok())
        .filter(|p| {
            !p.file_name()
                .map(|n| n.to_string_lossy().starts_with('.'))
                .unwrap_or(false)
        })
        .map(|p| {
            let p_str = p.to_string_lossy().to_string();
            // Add trailing slash for directories
            if p.is_dir() {
                format!("{}/", p_str)
            } else {
                p_str
            }
        })
        .filter(|p| p.starts_with(&resolved_prefix))
        .collect();

    if matches.is_empty() {
        return None;
    }

    matches.sort();

    // Find common prefix
    let common = if matches.len() == 1 {
        matches[0].clone()
    } else {
        matches.iter().skip(1).fold(matches[0].clone(), |acc, m| {
            acc.chars()
                .zip(m.chars())
                .take_while(|(a, b)| a == b)
                .map(|(a, _)| a)
                .collect()
        })
    };

    // Calculate the suffix relative to original token (keep input as-is, just add missing part)
    let display_matches: Vec<String> = matches
        .iter()
        .map(|m| {
            let p = std::path::Path::new(m);
            p.file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| m.clone())
        })
        .collect();

    // Get suffix relative to what user already typed (resolved path)
    let suffix = if common.starts_with(&resolved_prefix) {
        common[resolved_prefix.len()..].to_string()
    } else {
        String::new()
    };

    Some((suffix, display_matches))
}

fn handle_file_picker(
    state: &mut crate::app::AppState,
    code: KeyCode,
    modifiers: KeyModifiers,
    _cwd: &str,
) -> bool {
    if handle_inline_overlay_horizontal_motion(state, code, modifiers) {
        return true;
    }
    match code {
        KeyCode::Esc => {
            state.composer_ui.dismissed_completion_token =
                active_composer_token(&state.input, state.input_cursor)
                    .map(|(_, token)| token.to_string());
            state.file_picker_open = false;
            state.file_picker_generation = state.file_picker_generation.wrapping_add(1);
            state.file_picker_phase = crate::attachments::PickerPhase::Idle;
        }
        KeyCode::Enter | KeyCode::Tab => {
            let Some(entry) = state
                .file_picker_entries
                .get(state.selected_file_idx)
                .cloned()
            else {
                return true;
            };
            let suffix = match crate::attachments::range_suffix(&state.file_picker_filter) {
                Ok(suffix) => suffix,
                Err(error) => {
                    state.file_picker_error = Some(error);
                    return true;
                }
            };
            if matches!(entry, crate::attachments::PickerEntry::Mcp(_)) && !suffix.is_empty() {
                state.file_picker_error = Some("line ranges apply only to workspace files".into());
                return true;
            }
            state
                .composer_attachments
                .retain(|attachment| attachment.is_referenced_by(&state.input));
            let attachment = crate::attachments::ComposerAttachment::from_picker(&entry);
            if state.composer_attachments.len() >= crate::attachments::MAX_COMPOSER_ATTACHMENTS {
                state.file_picker_error = Some("composer attachment limit reached".into());
                return true;
            }
            let insert_str = format!("@{}{} ", attachment.reference, suffix);
            let Some(inserted) = replace_active_composer_token(state, &insert_str) else {
                state.file_picker_error = Some("attachment token is no longer active".into());
                return true;
            };
            let chip_range = inserted.start..inserted.end.saturating_sub(1);
            state
                .composer_ui
                .register_atomic(crate::tui::composer::AtomicElement {
                    range: chip_range,
                    kind: if matches!(entry, crate::attachments::PickerEntry::File(_)) {
                        crate::tui::composer::AtomicKind::File
                    } else {
                        crate::tui::composer::AtomicKind::Reference
                    },
                });
            if let crate::attachments::PickerEntry::File(file) = &entry {
                state.pending_input_action =
                    Some(crate::tui::commands::InputAction::RecordAttachmentFrecency(
                        file.frecency_key(),
                    ));
            }
            state.composer_attachments.push(attachment);
            state.file_picker_open = false;
            state.file_picker_generation = state.file_picker_generation.wrapping_add(1);
            state.file_picker_phase = crate::attachments::PickerPhase::Idle;
        }
        KeyCode::Up => {
            state.selected_file_idx = crate::tui::selection::previous_wrap(
                state.selected_file_idx,
                state.file_picker_entries.len(),
            );
        }
        KeyCode::Down => {
            state.selected_file_idx = crate::tui::selection::next_wrap(
                state.selected_file_idx,
                state.file_picker_entries.len(),
            );
        }
        KeyCode::Char(c) => {
            if state.file_picker_filter.len() + c.len_utf8()
                > crate::attachments::MAX_PICKER_QUERY_BYTES
            {
                state.file_picker_error = Some("attachment query limit reached".into());
                return true;
            }
            insert_char(state, c);
            if !active_composer_token(&state.input, state.input_cursor)
                .is_some_and(|(_, token)| token.starts_with('@'))
            {
                close_file_picker(state);
                return true;
            }
            sync_file_picker_filter(state);
            state.selected_file_idx = 0;
            state.file_picker_generation = state.file_picker_generation.wrapping_add(1);
            state.file_picker_phase = crate::attachments::PickerPhase::Matching;
            state.pending_input_action = Some(crate::tui::commands::InputAction::RefreshFilePicker);
        }
        KeyCode::Backspace => {
            delete_previous_char(state);
            sync_file_picker_filter(state);
            if !active_composer_token(&state.input, state.input_cursor)
                .is_some_and(|(_, token)| token.starts_with('@'))
            {
                state.file_picker_open = false;
            }
            state.selected_file_idx = 0;
            state.file_picker_generation = state.file_picker_generation.wrapping_add(1);
            state.file_picker_phase = crate::attachments::PickerPhase::Matching;
            state.pending_input_action = Some(crate::tui::commands::InputAction::RefreshFilePicker);
        }
        KeyCode::Home => state.selected_file_idx = 0,
        KeyCode::End => state.selected_file_idx = state.file_picker_entries.len().saturating_sub(1),
        KeyCode::PageUp => {
            state.selected_file_idx = crate::tui::selection::page_up(state.selected_file_idx, 8)
        }
        KeyCode::PageDown => {
            state.selected_file_idx = crate::tui::selection::page_down(
                state.selected_file_idx,
                state.file_picker_entries.len(),
                8,
            )
        }
        _ => {}
    }
    true
}

fn handle_inline_overlay_horizontal_motion(
    state: &mut crate::app::AppState,
    code: KeyCode,
    modifiers: KeyModifiers,
) -> bool {
    match (modifiers, code) {
        (KeyModifiers::ALT, KeyCode::Left) => move_to_previous_word(state),
        (KeyModifiers::ALT, KeyCode::Right) => move_to_next_word_end(state),
        (command, KeyCode::Left) if is_command_modifier(command) => move_to_hard_line_start(state),
        (command, KeyCode::Right) if is_command_modifier(command) => move_to_hard_line_end(state),
        (KeyModifiers::NONE, KeyCode::Left) => {
            if state.input_cursor > 0 {
                state.input_cursor = state
                    .composer_ui
                    .previous_boundary(&state.input, state.input_cursor);
            }
            state.composer_ui.preferred_column = None;
        }
        (KeyModifiers::NONE, KeyCode::Right) => {
            if state.input_cursor < state.input.len() {
                state.input_cursor = state
                    .composer_ui
                    .next_boundary(&state.input, state.input_cursor);
            }
            state.composer_ui.preferred_column = None;
        }
        _ => return false,
    }
    true
}

fn sync_file_picker_filter(state: &mut crate::app::AppState) {
    state.file_picker_filter = active_composer_token(&state.input, state.input_cursor)
        .and_then(|(_, token)| token.strip_prefix('@'))
        .unwrap_or_default()
        .to_string();
}

#[cfg(test)]
mod session_picker_tests {
    use super::*;
    use crate::context::ShellHistory;
    use crate::session::{SessionSummary, SessionV2};
    use chrono::{TimeZone, Utc};
    use uuid::Uuid;

    fn summary(key: &str, id: Uuid, title: &str) -> SessionSummary {
        SessionSummary {
            storage_key: key.into(),
            id,
            title: title.into(),
            pinned: false,
            workspace: "/workspace/ca".into(),
            updated_at: Utc.timestamp_opt(1, 0).unwrap(),
        }
    }

    fn picker_state() -> crate::app::AppState {
        let mut state = crate::app::AppState::new(ShellHistory::in_memory());
        state.session_picker_open = true;
        state
    }

    #[test]
    fn current_session_is_protected_from_delete_confirmation() {
        let mut state = picker_state();
        let id = Uuid::new_v4();
        state.session_list = vec![summary("current", id, "Current")];
        let mut current = SessionV2::new("Current", "/workspace/ca", "p", "m", Vec::new());
        current.id = id;
        state.current_session = Some(current);

        handle_event(
            &mut state,
            &Event::Key(KeyCode::Char('D'), KeyModifiers::SHIFT),
            "/workspace/ca",
        );

        assert!(state.session_delete_confirmation.is_none());
        assert!(state.session_picker_error.is_none());
    }

    #[test]
    fn delete_confirmation_defaults_to_cancel_and_locks_while_busy() {
        let mut state = picker_state();
        let id = Uuid::new_v4();
        state.session_list = vec![summary("saved", id, "Saved")];

        handle_event(
            &mut state,
            &Event::Key(KeyCode::Char('D'), KeyModifiers::SHIFT),
            "/workspace/ca",
        );
        assert!(
            !state
                .session_delete_confirmation
                .as_ref()
                .unwrap()
                .delete_selected
        );
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Right, KeyModifiers::NONE),
            "/workspace/ca",
        );
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/workspace/ca",
        );
        assert!(state.session_delete_confirmation.as_ref().unwrap().busy);
        assert_eq!(
            state.pending_input_action,
            Some(crate::tui::commands::InputAction::DeleteSession {
                storage_key: "saved".into(),
                expected_id: id,
                archived: false,
            })
        );
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Esc, KeyModifiers::NONE),
            "/workspace/ca",
        );
        assert!(state.session_delete_confirmation.is_some());
    }

    #[test]
    fn filtering_maps_delete_to_visible_row_and_paste_stays_in_picker() {
        let mut state = picker_state();
        state.input = "composer".into();
        let hidden = Uuid::new_v4();
        let visible = Uuid::new_v4();
        state.session_list = vec![
            summary("hidden", hidden, "Alpha"),
            summary("visible", visible, "Keep me"),
        ];

        handle_event(&mut state, &Event::Paste("Keep".into()), "/workspace/ca");
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Char('D'), KeyModifiers::SHIFT),
            "/workspace/ca",
        );

        assert_eq!(state.input, "composer");
        assert_eq!(state.session_filter, "Keep");
        assert_eq!(
            state
                .session_delete_confirmation
                .as_ref()
                .unwrap()
                .session_id,
            visible
        );
    }

    #[test]
    fn tab_switches_active_and_archive_views_and_archive_enter_never_resumes() {
        let mut state = picker_state();
        let archived = Uuid::new_v4();
        state.session_archive_list = vec![summary("archived", archived, "Archived")];

        handle_event(
            &mut state,
            &Event::Key(KeyCode::Tab, KeyModifiers::NONE),
            "/workspace/ca",
        );
        assert_eq!(
            state.session_picker_view,
            crate::app::SessionPickerView::Archive
        );

        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/workspace/ca",
        );
        assert!(state.pending_input_action.is_none());
        assert!(state.session_picker_open);
        assert_eq!(
            state.session_picker_error.as_deref(),
            Some("Restore this session before resuming")
        );

        handle_event(
            &mut state,
            &Event::Key(KeyCode::Char('D'), KeyModifiers::SHIFT),
            "/workspace/ca",
        );
        let confirmation = state.session_delete_confirmation.as_ref().unwrap();
        assert!(confirmation.archived);
        assert_eq!(confirmation.session_id, archived);
        assert!(!confirmation.delete_selected);
    }

    #[test]
    fn current_session_is_excluded_from_pinning() {
        let mut state = picker_state();
        let id = Uuid::new_v4();
        state.session_list = vec![summary("current", id, "Current")];
        let mut current = SessionV2::new("Current", "/workspace/ca", "p", "m", Vec::new());
        current.id = id;
        state.current_session = Some(current);

        handle_event(
            &mut state,
            &Event::Key(KeyCode::Char('P'), KeyModifiers::SHIFT),
            "/workspace/ca",
        );

        assert!(!state.session_picker_busy);
        assert!(state.pending_input_action.is_none());
    }

    #[test]
    fn current_session_is_protected_from_archive_confirmation() {
        let mut state = picker_state();
        let id = Uuid::new_v4();
        state.session_list = vec![summary("current", id, "Current")];
        let mut current = SessionV2::new("Current", "/workspace/ca", "p", "m", Vec::new());
        current.id = id;
        state.current_session = Some(current);

        handle_event(
            &mut state,
            &Event::Key(KeyCode::Char('A'), KeyModifiers::SHIFT),
            "/workspace/ca",
        );

        assert!(state.session_archive_confirmation.is_none());
        assert!(state.session_picker_error.is_none());
    }

    #[test]
    fn current_session_is_excluded_before_filtering_and_selection() {
        let mut state = picker_state();
        let current_id = Uuid::new_v4();
        let former_id = Uuid::new_v4();
        state.session_list = vec![
            summary("current", current_id, "Current matching"),
            summary("former", former_id, "Former matching"),
        ];
        state.session_filter = "matching".into();
        let mut current = SessionV2::new("Current", "/workspace/ca", "p", "m", Vec::new());
        current.id = current_id;
        state.current_session = Some(current);

        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/workspace/ca",
        );

        assert_eq!(
            state.pending_input_action,
            Some(crate::tui::commands::InputAction::LoadSession(
                "former".into()
            ))
        );
    }

    #[test]
    fn active_actions_and_navigation_map_around_the_hidden_current_session() {
        let current_id = Uuid::new_v4();
        let former_one = Uuid::new_v4();
        let former_two = Uuid::new_v4();
        let build_state = || {
            let mut state = picker_state();
            state.session_list = vec![
                summary("current", current_id, "Current"),
                summary("former-one", former_one, "Former one"),
                summary("former-two", former_two, "Former two"),
            ];
            let mut current = SessionV2::new("Current", "/workspace/ca", "p", "m", Vec::new());
            current.id = current_id;
            state.current_session = Some(current);
            state
        };

        let mut pin = build_state();
        handle_event(
            &mut pin,
            &Event::Key(KeyCode::Char('P'), KeyModifiers::SHIFT),
            "/workspace/ca",
        );
        assert!(matches!(
            pin.pending_input_action,
            Some(crate::tui::commands::InputAction::SetSessionPinned {
                expected_id,
                ..
            }) if expected_id == former_one
        ));

        let mut archive = build_state();
        handle_event(
            &mut archive,
            &Event::Key(KeyCode::Char('A'), KeyModifiers::SHIFT),
            "/workspace/ca",
        );
        assert_eq!(
            archive
                .session_archive_confirmation
                .as_ref()
                .map(|confirmation| confirmation.session_id),
            Some(former_one)
        );

        let mut delete = build_state();
        handle_event(
            &mut delete,
            &Event::Key(KeyCode::Char('D'), KeyModifiers::SHIFT),
            "/workspace/ca",
        );
        assert_eq!(
            delete
                .session_delete_confirmation
                .as_ref()
                .map(|confirmation| confirmation.session_id),
            Some(former_one)
        );

        let mut navigate = build_state();
        handle_event(
            &mut navigate,
            &Event::Key(KeyCode::Up, KeyModifiers::NONE),
            "/workspace/ca",
        );
        handle_event(
            &mut navigate,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/workspace/ca",
        );
        assert_eq!(
            navigate.pending_input_action,
            Some(crate::tui::commands::InputAction::LoadSession(
                "former-two".into()
            ))
        );
    }

    #[test]
    fn archive_confirmation_defaults_to_cancel_and_locks_while_busy() {
        let mut state = picker_state();
        let id = Uuid::new_v4();
        state.session_list = vec![summary("saved", id, "Saved")];

        handle_event(
            &mut state,
            &Event::Key(KeyCode::Char('A'), KeyModifiers::SHIFT),
            "/workspace/ca",
        );
        assert!(
            !state
                .session_archive_confirmation
                .as_ref()
                .unwrap()
                .archive_selected
        );
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Right, KeyModifiers::NONE),
            "/workspace/ca",
        );
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/workspace/ca",
        );
        assert!(state.session_archive_confirmation.as_ref().unwrap().busy);
        assert_eq!(
            state.pending_input_action,
            Some(crate::tui::commands::InputAction::TransferSession {
                storage_key: "saved".into(),
                expected_id: id,
                direction: crate::app::SessionTransferDirection::Archive,
                generation: 1,
            })
        );
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Esc, KeyModifiers::NONE),
            "/workspace/ca",
        );
        assert!(state.session_archive_confirmation.is_some());
    }

    #[test]
    fn restore_maps_the_filtered_archived_row_and_locks_the_picker() {
        let mut state = picker_state();
        state.session_picker_view = crate::app::SessionPickerView::Archive;
        state.session_filter = "keep".into();
        let hidden = Uuid::new_v4();
        let visible = Uuid::new_v4();
        state.session_archive_list = vec![
            summary("hidden", hidden, "Other"),
            summary("visible", visible, "Keep archived"),
        ];

        handle_event(
            &mut state,
            &Event::Key(KeyCode::Char('U'), KeyModifiers::SHIFT),
            "/workspace/ca",
        );

        assert!(state.session_picker_busy);
        assert_eq!(
            state.pending_input_action,
            Some(crate::tui::commands::InputAction::TransferSession {
                storage_key: "visible".into(),
                expected_id: visible,
                direction: crate::app::SessionTransferDirection::Restore,
                generation: 1,
            })
        );
    }

    #[test]
    fn rename_edits_and_submits_the_highlighted_projected_session() {
        let mut state = picker_state();
        state.session_filter = "keep".into();
        let hidden = Uuid::new_v4();
        let visible = Uuid::new_v4();
        state.session_list = vec![
            summary("hidden", hidden, "Other"),
            summary("visible", visible, "Keep this"),
        ];

        handle_event(
            &mut state,
            &Event::Key(KeyCode::Char('R'), KeyModifiers::SHIFT),
            "/workspace/ca",
        );
        assert_eq!(
            state
                .session_rename
                .as_ref()
                .map(|rename| rename.title.as_str()),
            Some("Keep this")
        );
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Char('!'), KeyModifiers::NONE),
            "/workspace/ca",
        );
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/workspace/ca",
        );

        assert_eq!(
            state.pending_input_action,
            Some(crate::tui::commands::InputAction::RenameSession {
                storage_key: "visible".into(),
                expected_id: visible,
                title: "Keep this!".into(),
                archived: false,
                generation: 1,
            })
        );
        assert!(state.session_rename.as_ref().unwrap().busy);
    }

    #[test]
    fn generate_name_targets_the_highlighted_projected_session() {
        let mut state = picker_state();
        state.session_picker_view = crate::app::SessionPickerView::Archive;
        state.session_filter = "keep".into();
        let hidden = Uuid::new_v4();
        let visible = Uuid::new_v4();
        state.session_archive_list = vec![
            summary("hidden", hidden, "Other"),
            summary("visible", visible, "/workspace/keep prompt…"),
        ];

        handle_event(
            &mut state,
            &Event::Key(KeyCode::Char('g'), KeyModifiers::CONTROL),
            "/workspace/ca",
        );

        assert!(state.session_picker_busy);
        assert_eq!(state.session_title_generation, 1);
        assert_eq!(
            state.pending_input_action,
            Some(crate::tui::commands::InputAction::GenerateSessionTitle {
                storage_key: "visible".into(),
                expected_id: visible,
                archived: true,
                generation: 1,
            })
        );
    }

    #[test]
    fn rename_rejects_an_empty_name_and_escape_cancels() {
        let mut state = picker_state();
        let id = Uuid::new_v4();
        state.session_list = vec![summary("saved", id, "A")];

        handle_event(
            &mut state,
            &Event::Key(KeyCode::Char('R'), KeyModifiers::SHIFT),
            "/workspace/ca",
        );
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Backspace, KeyModifiers::NONE),
            "/workspace/ca",
        );
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/workspace/ca",
        );

        assert_eq!(
            state
                .session_rename
                .as_ref()
                .and_then(|rename| rename.error.as_deref()),
            Some("Session name cannot be empty")
        );
        assert!(state.pending_input_action.is_none());
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Esc, KeyModifiers::NONE),
            "/workspace/ca",
        );
        assert!(state.session_rename.is_none());
    }

    #[test]
    fn ctrl_r_closes_the_open_session_list() {
        let mut state = picker_state();
        let id = Uuid::new_v4();
        state.session_list = vec![summary("saved", id, "Saved")];

        handle_event(
            &mut state,
            &Event::Key(KeyCode::Char('r'), KeyModifiers::CONTROL),
            "/workspace/ca",
        );

        assert!(!state.session_picker_open);
        assert!(state.session_rename.is_none());
        assert!(state.pending_input_action.is_none());
    }
}

#[cfg(test)]
mod session_portability_input_tests {
    use super::*;
    use crate::context::ShellHistory;
    use std::path::PathBuf;

    fn overwrite_state() -> crate::app::AppState {
        let mut state = crate::app::AppState::new(ShellHistory::in_memory());
        state.input = "composer stays".into();
        state.session_portability_generation = 7;
        state.session_portability = Some(crate::app::SessionPortabilityState {
            operation: crate::app::SessionPortabilityOperation::Export {
                format: crate::session_portability::ExportFormat::Json,
                overwrite: false,
            },
            path: PathBuf::from("/tmp/existing.json"),
            generation: 7,
            busy: false,
            awaiting_overwrite: true,
            overwrite_selected: false,
            import_selected: false,
            import_learning_eligible: false,
            import_preview: None,
            error: None,
        });
        state
    }

    #[test]
    fn overwrite_confirmation_is_cancel_first_and_paste_is_isolated() {
        let mut state = overwrite_state();
        handle_event(&mut state, &Event::Paste("hidden".into()), "/tmp");
        assert_eq!(state.input, "composer stays");
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/tmp",
        );
        assert!(state.session_portability.is_none());
        assert!(state.session_portability_request.is_none());

        let mut state = overwrite_state();
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Right, KeyModifiers::NONE),
            "/tmp",
        );
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/tmp",
        );
        let overlay = state.session_portability.as_ref().unwrap();
        assert!(overlay.busy);
        assert!(!overlay.awaiting_overwrite);
        assert_eq!(
            state.session_portability_request,
            Some(crate::app::SessionPortabilityRequest {
                operation: crate::app::SessionPortabilityOperation::Export {
                    format: crate::session_portability::ExportFormat::Json,
                    overwrite: true,
                },
                path: PathBuf::from("/tmp/existing.json"),
                generation: 7,
            })
        );
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Esc, KeyModifiers::NONE),
            "/tmp",
        );
        assert!(state.session_portability.is_some());
    }

    #[test]
    fn portability_failure_closes_without_changing_the_composer() {
        let mut state = overwrite_state();
        let overlay = state.session_portability.as_mut().unwrap();
        overlay.awaiting_overwrite = false;
        overlay.error = Some("invalid portable session".into());
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/tmp",
        );
        assert!(state.session_portability.is_none());
        assert_eq!(state.input, "composer stays");
    }

    fn foreign_preview_state() -> crate::app::AppState {
        let mut state = crate::app::AppState::new(ShellHistory::in_memory());
        state.input = "composer stays".into();
        state.session_portability_generation = 9;
        state.session_portability = Some(crate::app::SessionPortabilityState {
            operation: crate::app::SessionPortabilityOperation::ForeignImport {
                source: crate::session::ForeignTranscriptSource::Claude,
                commit: false,
                learning_eligible: false,
            },
            path: PathBuf::from("/selected/claude"),
            generation: 9,
            busy: false,
            awaiting_overwrite: false,
            overwrite_selected: false,
            import_selected: false,
            import_learning_eligible: false,
            import_preview: Some(crate::foreign_import::ForeignImportPreview {
                source: crate::session::ForeignTranscriptSource::Claude,
                source_label: "claude".into(),
                source_files: 2,
                source_bytes: 2048,
                sessions: 2,
                messages: 7,
                skipped_items: 3,
                errors: vec!["one malformed record".into()],
                learning_eligible: false,
            }),
            error: None,
        });
        state
    }

    #[test]
    fn foreign_import_confirmation_is_cancel_first_and_learning_is_explicit() {
        let mut cancelled = foreign_preview_state();
        handle_event(
            &mut cancelled,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/tmp",
        );
        assert!(cancelled.session_portability.is_none());
        assert!(cancelled.session_portability_request.is_none());
        assert_eq!(cancelled.input, "composer stays");

        let mut confirmed = foreign_preview_state();
        handle_event(
            &mut confirmed,
            &Event::Key(KeyCode::Char('l'), KeyModifiers::NONE),
            "/tmp",
        );
        handle_event(
            &mut confirmed,
            &Event::Key(KeyCode::Right, KeyModifiers::NONE),
            "/tmp",
        );
        handle_event(
            &mut confirmed,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/tmp",
        );
        assert!(confirmed.session_portability.as_ref().unwrap().busy);
        assert_eq!(
            confirmed.session_portability_request,
            Some(crate::app::SessionPortabilityRequest {
                operation: crate::app::SessionPortabilityOperation::ForeignImport {
                    source: crate::session::ForeignTranscriptSource::Claude,
                    commit: true,
                    learning_eligible: true,
                },
                path: PathBuf::from("/selected/claude"),
                generation: 9,
            })
        );
        assert_eq!(confirmed.input, "composer stays");
    }
}

#[cfg(test)]
mod session_retention_input_tests {
    use super::*;
    use crate::context::ShellHistory;
    use chrono::{Duration, TimeZone, Utc};
    use uuid::Uuid;

    fn summary(title: &str, age_days: i64, pinned: bool) -> crate::session::SessionSummary {
        crate::session::SessionSummary {
            storage_key: title.to_ascii_lowercase(),
            id: Uuid::new_v4(),
            title: title.into(),
            pinned,
            workspace: "/workspace".into(),
            updated_at: Utc.timestamp_opt(2_000_000, 0).unwrap() - Duration::days(age_days),
        }
    }

    fn retention_state(
        settings: crate::session_retention::RetentionSettings,
    ) -> crate::app::AppState {
        let mut state = crate::app::AppState::new(ShellHistory::in_memory());
        state.session_retention_generation = 1;
        state.session_retention = Some(crate::app::SessionRetentionState {
            settings,
            mode: crate::app::SessionRetentionMode::Overview,
            field: crate::app::SessionRetentionField::Days,
            days_input: settings
                .days
                .map_or_else(String::new, |value| value.to_string()),
            count_input: settings
                .count
                .map_or_else(String::new, |value| value.to_string()),
            cursor: 0,
            preview: None,
            preview_selected_idx: 0,
            delete_selected: false,
            busy: None,
            writes_enabled: true,
            sessions_enabled: true,
            active_count: 0,
            archived_count: 0,
            generation: 1,
            notice: None,
            error: None,
        });
        state
    }

    #[test]
    fn preview_is_complete_protects_rows_and_defaults_to_cancel() {
        let settings = crate::session_retention::RetentionSettings {
            days: Some(30),
            count: None,
        };
        let mut state = retention_state(settings);
        let expired = summary("Expired", 60, false);
        let pinned = summary("Pinned", 60, true);
        let current_summary = summary("Current", 60, false);
        let mut current =
            crate::session::SessionV2::new("Current", "/workspace", "local", "coder", Vec::new());
        current.id = current_summary.id;
        state.current_session = Some(current);
        state.session_list = vec![expired.clone(), pinned, current_summary];

        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/workspace",
        );
        let retention = state.session_retention.as_ref().unwrap();
        assert_eq!(retention.mode, crate::app::SessionRetentionMode::Preview);
        assert!(!retention.delete_selected);
        let preview = retention.preview.as_ref().unwrap();
        assert_eq!(preview.candidates.len(), 1);
        assert_eq!(preview.candidates[0].id, expired.id);
        assert_eq!(preview.protected_current, 1);
        assert_eq!(preview.protected_pinned, 1);

        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/workspace",
        );
        assert_eq!(
            state.session_retention.as_ref().unwrap().mode,
            crate::app::SessionRetentionMode::Overview
        );
        assert!(state.session_retention_request.is_none());
    }

    #[test]
    fn confirmed_preview_queues_exact_generation_and_busy_locks_controls() {
        let mut state = retention_state(crate::session_retention::RetentionSettings {
            days: Some(30),
            count: None,
        });
        state.session_list = vec![summary("Expired", 60, false)];
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/workspace",
        );
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Right, KeyModifiers::NONE),
            "/workspace",
        );
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/workspace",
        );

        let retention = state.session_retention.as_ref().unwrap();
        assert_eq!(
            retention.busy,
            Some(crate::app::SessionRetentionBusy::Deleting)
        );
        assert!(matches!(
            state.session_retention_request,
            Some(crate::app::SessionRetentionRequest {
                operation: crate::app::SessionRetentionOperation::Delete { .. },
                ..
            })
        ));
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Esc, KeyModifiers::NONE),
            "/workspace",
        );
        assert!(state.session_retention.is_some());
    }

    #[test]
    fn editor_is_digit_only_paste_isolated_and_save_is_not_delete() {
        let mut state = retention_state(crate::session_retention::RetentionSettings::default());
        state.input = "composer".into();
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Char('E'), KeyModifiers::SHIFT),
            "/workspace",
        );
        handle_event(&mut state, &Event::Paste("30x".into()), "/workspace");
        assert_eq!(state.input, "composer");
        assert_eq!(state.session_retention.as_ref().unwrap().days_input, "30");
        assert_eq!(
            state.session_retention.as_ref().unwrap().error.as_deref(),
            Some("Use decimal digits only")
        );
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Tab, KeyModifiers::NONE),
            "/workspace",
        );
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Char('2'), KeyModifiers::NONE),
            "/workspace",
        );
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/workspace",
        );

        assert!(matches!(
            state.session_retention_request,
            Some(crate::app::SessionRetentionRequest {
                operation: crate::app::SessionRetentionOperation::Save(
                    crate::session_retention::RetentionSettings {
                        days: Some(30),
                        count: Some(2),
                    }
                ),
                ..
            })
        ));
        assert!(state.session_retention.as_ref().unwrap().preview.is_none());
    }
}

#[cfg(test)]
mod context_limit_editor_tests {
    use super::*;
    use crate::context::ShellHistory;

    fn editor_state() -> crate::app::AppState {
        let mut state = crate::app::AppState::new(ShellHistory::in_memory());
        state.input = "composer stays".into();
        state.context_limit_editor = Some(crate::app::ContextLimitEditorState {
            provider: "mimo".into(),
            model: "mimo-v2.5-pro".into(),
            window_input: String::new(),
            threshold_input: String::new(),
            fallback_window: Some(32_000),
            fallback_threshold: None,
            editing_profile: false,
            field: crate::app::ContextLimitField::Window,
            cursor: 0,
            saving: false,
            writes_enabled: true,
            error: None,
        });
        state
    }

    #[test]
    fn paste_is_digits_only_and_never_reaches_composer() {
        let mut state = editor_state();

        handle_event(&mut state, &Event::Paste("12x34\n".into()), "/workspace/ca");

        let editor = state.context_limit_editor.unwrap();
        assert_eq!(editor.window_input, "1234");
        assert_eq!(editor.error.as_deref(), Some("Use decimal digits only"));
        assert_eq!(state.input, "composer stays");
    }

    #[test]
    fn fields_validate_and_emit_an_exact_update() {
        let mut state = editor_state();
        let editor = state.context_limit_editor.as_mut().unwrap();
        editor.window_input = "1000".into();
        editor.cursor = 4;
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Tab, KeyModifiers::NONE),
            "/workspace/ca",
        );
        for character in ['9', '0', '0'] {
            handle_event(
                &mut state,
                &Event::Key(KeyCode::Char(character), KeyModifiers::NONE),
                "/workspace/ca",
            );
        }
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/workspace/ca",
        );

        assert_eq!(
            state.pending_input_action,
            Some(crate::tui::commands::InputAction::SaveContextLimits(
                crate::config::ContextLimitUpdate {
                    provider: "mimo".into(),
                    model: "mimo-v2.5-pro".into(),
                    context_window_tokens: Some(1000),
                    compact_at_tokens: Some(900),
                }
            ))
        );
        assert!(state.context_limit_editor.unwrap().saving);
    }

    #[test]
    fn invalid_threshold_stays_editable_without_a_write() {
        let mut state = editor_state();
        let editor = state.context_limit_editor.as_mut().unwrap();
        editor.window_input = "1000".into();
        editor.threshold_input = "1000".into();
        editor.field = crate::app::ContextLimitField::Threshold;
        editor.cursor = 4;

        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/workspace/ca",
        );

        assert!(state.pending_input_action.is_none());
        let editor = state.context_limit_editor.unwrap();
        assert!(!editor.saving);
        assert!(editor.error.unwrap().contains("below"));
    }

    #[test]
    fn bare_and_busy_states_lock_persistence_and_cancellation() {
        let mut bare = editor_state();
        bare.context_limit_editor.as_mut().unwrap().writes_enabled = false;
        handle_event(
            &mut bare,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/workspace/ca",
        );
        assert!(bare.pending_input_action.is_none());
        assert!(bare
            .context_limit_editor
            .as_ref()
            .unwrap()
            .error
            .as_deref()
            .unwrap()
            .contains("View-only"));

        let mut busy = editor_state();
        busy.context_limit_editor.as_mut().unwrap().saving = true;
        handle_event(
            &mut busy,
            &Event::Key(KeyCode::Esc, KeyModifiers::NONE),
            "/workspace/ca",
        );
        assert!(busy.context_limit_editor.is_some());
    }
}

#[cfg(test)]
mod model_prompt_cache_editor_tests {
    use super::*;

    fn editor_state() -> crate::app::AppState {
        let mut state = crate::app::AppState::new(crate::context::ShellHistory::in_memory());
        state.input = "composer stays".into();
        state.model_prompt_cache_editor = Some(crate::app::ModelPromptCacheEditorState {
            provider: "custom".into(),
            model: "model-a".into(),
            protocol: crate::agent::ProviderProtocol::OpenAiResponses,
            request_format: Some(crate::config::PromptCacheRequestFormat::OpenAiResponsesExplicit),
            usage_format: None,
            policy_override: None,
            inherited_policy: Some(crate::config::PromptCachePolicy::Automatic),
            contract_id: "custom_v1:openai_responses_explicit:unspecified".into(),
            contract_source: crate::provider_contract::PromptCacheContractSource::ModelConfig,
            policy_source: crate::provider_contract::PromptCachePolicySource::ContractDefault,
            formats_locked: false,
            field: crate::app::ModelPromptCacheField::UsageFormat,
            saving: false,
            writes_enabled: true,
            error: None,
        });
        state
    }

    #[test]
    fn explicit_auto_usage_cycles_and_save_emits_exact_model_update() {
        let mut state = editor_state();
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Right, KeyModifiers::NONE),
            "/workspace/ca",
        );
        assert_eq!(
            state
                .model_prompt_cache_editor
                .as_ref()
                .unwrap()
                .usage_format,
            Some(crate::config::PromptCacheUsageFormat::Auto)
        );
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Tab, KeyModifiers::NONE),
            "/workspace/ca",
        );
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Right, KeyModifiers::NONE),
            "/workspace/ca",
        );
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/workspace/ca",
        );

        assert_eq!(
            state.pending_input_action,
            Some(crate::tui::commands::InputAction::SaveModelPromptCache(
                crate::config::ModelPromptCacheUpdate {
                    provider: "custom".into(),
                    model: "model-a".into(),
                    request_format: Some(
                        crate::config::PromptCacheRequestFormat::OpenAiResponsesExplicit,
                    ),
                    usage_format: Some(crate::config::PromptCacheUsageFormat::Auto),
                    policy: Some(crate::config::PromptCachePolicy::Automatic),
                }
            ))
        );
        assert_eq!(state.input, "composer stays");
    }

    #[test]
    fn provider_managed_contract_exposes_automatic_policy_only() {
        let mut state = editor_state();
        let editor = state.model_prompt_cache_editor.as_mut().unwrap();
        editor.request_format = Some(crate::config::PromptCacheRequestFormat::ProviderManaged);
        editor.usage_format = Some(crate::config::PromptCacheUsageFormat::OpenAiDetails);
        editor.formats_locked = true;
        editor.field = crate::app::ModelPromptCacheField::Policy;

        handle_event(
            &mut state,
            &Event::Key(KeyCode::Right, KeyModifiers::NONE),
            "/workspace/ca",
        );
        assert_eq!(
            state
                .model_prompt_cache_editor
                .as_ref()
                .unwrap()
                .policy_override,
            Some(crate::config::PromptCachePolicy::Automatic)
        );
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Right, KeyModifiers::NONE),
            "/workspace/ca",
        );
        assert_eq!(
            state
                .model_prompt_cache_editor
                .as_ref()
                .unwrap()
                .policy_override,
            None
        );
    }
}

#[cfg(test)]
mod change_walkthrough_input_tests {
    use super::*;

    fn walkthrough_state(
        status: crate::change_walkthrough::ChangeWalkthroughStatus,
    ) -> crate::app::AppState {
        let mut state = crate::app::AppState::new(crate::context::ShellHistory::in_memory());
        state.change_walkthrough = Some(crate::change_walkthrough::ChangeWalkthroughState {
            target: crate::changes::ReviewTarget::Working,
            provider: "local".into(),
            model: "model".into(),
            status,
            source_hash: Some("a".repeat(64)),
            included_files: vec!["src/lib.rs".into()],
            refusal: None,
            result: None,
            error: None,
            freshness_error: None,
            scroll: 0,
            generation: 1,
        });
        state.change_walkthrough_generation = 1;
        state
    }

    #[test]
    fn escape_closes_and_invalidates_busy_walkthrough() {
        let mut state =
            walkthrough_state(crate::change_walkthrough::ChangeWalkthroughStatus::Generating);
        assert!(handle_change_walkthrough(
            &mut state,
            KeyCode::Esc,
            KeyModifiers::NONE
        ));
        assert!(state.change_walkthrough.is_none());
        assert!(state.change_walkthrough_generation > 1);
        assert_eq!(
            state.pending_input_action,
            Some(crate::tui::commands::InputAction::CancelChangeWalkthrough)
        );
    }

    #[test]
    fn shift_r_recaptures_only_terminal_state_and_clears_old_result() {
        let mut state =
            walkthrough_state(crate::change_walkthrough::ChangeWalkthroughStatus::Stale);
        state.change_walkthrough.as_mut().unwrap().error = Some("old".into());
        assert!(handle_change_walkthrough(
            &mut state,
            KeyCode::Char('R'),
            KeyModifiers::SHIFT
        ));
        let walkthrough = state.change_walkthrough.as_ref().unwrap();
        assert_eq!(
            walkthrough.status,
            crate::change_walkthrough::ChangeWalkthroughStatus::Capturing
        );
        assert!(walkthrough.source_hash.is_none());
        assert!(walkthrough.error.is_none());
        assert!(state.change_walkthrough_requested);
        assert_eq!(
            state.pending_input_action,
            Some(crate::tui::commands::InputAction::CancelChangeWalkthrough)
        );

        let mut busy =
            walkthrough_state(crate::change_walkthrough::ChangeWalkthroughStatus::Generating);
        let generation = busy.change_walkthrough_generation;
        handle_change_walkthrough(&mut busy, KeyCode::Char('R'), KeyModifiers::SHIFT);
        assert_eq!(busy.change_walkthrough_generation, generation);
        assert!(!busy.change_walkthrough_requested);
    }

    #[test]
    fn completed_walkthrough_scrolls_without_touching_composer() {
        let mut state =
            walkthrough_state(crate::change_walkthrough::ChangeWalkthroughStatus::Complete);
        state.input = "draft stays".into();
        handle_change_walkthrough(&mut state, KeyCode::PageDown, KeyModifiers::NONE);
        assert_eq!(state.change_walkthrough.as_ref().unwrap().scroll, 15);
        handle_change_walkthrough(&mut state, KeyCode::Home, KeyModifiers::NONE);
        assert_eq!(state.change_walkthrough.as_ref().unwrap().scroll, 0);
        assert_eq!(state.input, "draft stays");
    }
}

#[cfg(test)]
mod btw_tests {
    use super::*;
    use crate::context::ShellHistory;

    fn state() -> crate::app::AppState {
        let mut state = crate::app::AppState::new(ShellHistory::in_memory());
        state.input = "composer stays".into();
        open_btw(&mut state, String::new(), "mimo".into(), "mimo-v2.5".into());
        state
    }

    #[test]
    fn editor_is_unicode_safe_and_paste_never_reaches_composer() {
        let mut state = state();
        handle_event(&mut state, &Event::Paste("why 🙂\n".into()), "/tmp");
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Left, KeyModifiers::NONE),
            "/tmp",
        );
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Backspace, KeyModifiers::NONE),
            "/tmp",
        );

        let btw = state.btw.as_ref().unwrap();
        assert_eq!(btw.question, "why🙂");
        assert_eq!(state.input, "composer stays");

        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/tmp",
        );
        assert!(state.btw_start_requested);
        assert_eq!(state.btw.unwrap().status, crate::app::BtwStatus::Running);
    }

    #[test]
    fn running_escape_cancels_only_btw_and_stale_events_get_a_new_generation() {
        let mut state = state();
        state.btw.as_mut().unwrap().question = "question".into();
        state.btw.as_mut().unwrap().status = crate::app::BtwStatus::Running;
        let old_generation = state.btw_generation;

        handle_event(
            &mut state,
            &Event::Key(KeyCode::Esc, KeyModifiers::NONE),
            "/tmp",
        );

        assert_eq!(
            state.pending_input_action,
            Some(crate::tui::commands::InputAction::CancelBtw)
        );
        assert_eq!(state.btw.unwrap().status, crate::app::BtwStatus::Cancelled);
        assert!(state.btw_generation > old_generation);
        assert!(state.messages.is_empty());
    }

    #[test]
    fn empty_editor_stays_open_and_completed_overlay_closes_without_composer_changes() {
        let mut state = state();
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/tmp",
        );
        assert_eq!(
            state.btw.as_ref().unwrap().status,
            crate::app::BtwStatus::Editing
        );
        assert!(state.status_message.as_deref().unwrap().contains("Enter"));

        state.btw.as_mut().unwrap().status = crate::app::BtwStatus::Complete;
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Esc, KeyModifiers::NONE),
            "/tmp",
        );
        assert!(state.btw.is_none());
        assert_eq!(state.input, "composer stays");
    }
}

#[cfg(test)]
mod hook_manager_tests {
    use super::*;

    fn state(writes_enabled: bool, execution_enabled: bool) -> crate::app::AppState {
        let mut state = crate::app::AppState::default();
        state.input = "composer stays".into();
        state.input_cursor = state.input.len();
        state.hook_manager = Some(crate::app::HookManagerState {
            filter: String::new(),
            selected_idx: 0,
            entries: vec![
                crate::hooks::HookManagementEntry {
                    index: 0,
                    event: crate::hooks::HookEvent::PreToolUse,
                    enabled: true,
                    timeout_secs: 5,
                    fail_closed: true,
                    last_result: None,
                },
                crate::hooks::HookManagementEntry {
                    index: 1,
                    event: crate::hooks::HookEvent::AfterAgentResponse,
                    enabled: false,
                    timeout_secs: 7,
                    fail_closed: false,
                    last_result: None,
                },
            ],
            network_enforcement: "network denied by policy only".into(),
            config_path: "/tmp/config.toml".into(),
            busy: false,
            testing: false,
            writes_enabled,
            execution_enabled,
            error: None,
            notice: None,
        });
        state
    }

    #[test]
    fn hook_manager_filters_without_touching_composer_and_requests_exact_test() {
        let mut state = state(true, true);
        handle_event(&mut state, &Event::Paste("response".into()), "/tmp");
        assert_eq!(state.hook_manager.as_ref().unwrap().filter, "response");
        assert_eq!(state.input, "composer stays");

        handle_event(
            &mut state,
            &Event::Key(KeyCode::Char('T'), KeyModifiers::SHIFT),
            "/tmp",
        );
        assert!(state.hook_manager.as_ref().unwrap().busy);
        assert!(matches!(
            state.hook_manager_request,
            Some(crate::app::HookManagerRequest {
                operation: crate::app::HookManagerOperation::Test {
                    index: 1,
                    event: crate::hooks::HookEvent::AfterAgentResponse,
                },
                ..
            })
        ));
        let generation = state.hook_manager_generation;
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Esc, KeyModifiers::NONE),
            "/tmp",
        );
        assert!(state.hook_manager.is_some());
        assert!(!state.hook_manager.as_ref().unwrap().busy);
        assert_eq!(
            state.hook_manager.as_ref().unwrap().error.as_deref(),
            Some("Hook test cancelled")
        );
        assert!(state.hook_manager_generation > generation);
    }

    #[test]
    fn hook_manager_toggle_is_exact_and_busy_state_locks_actions() {
        let mut state = state(true, true);
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Down, KeyModifiers::NONE),
            "/tmp",
        );
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/tmp",
        );
        assert!(matches!(
            state.hook_manager_request,
            Some(crate::app::HookManagerRequest {
                operation: crate::app::HookManagerOperation::Toggle {
                    index: 1,
                    event: crate::hooks::HookEvent::AfterAgentResponse,
                    enabled: true,
                },
                ..
            })
        ));
        let generation = state.hook_manager_generation;
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Char('r'), KeyModifiers::SHIFT),
            "/tmp",
        );
        assert_eq!(state.hook_manager_generation, generation);
    }

    #[test]
    fn bare_hook_manager_is_view_only_and_escape_invalidates_pending_results() {
        let mut bare = state(false, false);
        handle_event(
            &mut bare,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/tmp",
        );
        assert!(bare.hook_manager_request.is_none());
        assert!(bare
            .hook_manager
            .as_ref()
            .unwrap()
            .error
            .as_deref()
            .unwrap()
            .contains("bare"));
        handle_event(
            &mut bare,
            &Event::Key(KeyCode::Char('t'), KeyModifiers::SHIFT),
            "/tmp",
        );
        assert!(bare.hook_manager_request.is_none());
        let generation = bare.hook_manager_generation;
        handle_event(
            &mut bare,
            &Event::Key(KeyCode::Esc, KeyModifiers::NONE),
            "/tmp",
        );
        assert!(bare.hook_manager.is_none());
        assert!(bare.hook_manager_generation > generation);
        assert_eq!(bare.input, "composer stays");

        let mut blocked = state(true, true);
        blocked.hook_blocked = true;
        blocked.hook_blocked_event = Some(crate::hooks::HookEvent::SessionStart);
        handle_event(
            &mut blocked,
            &Event::Key(KeyCode::Esc, KeyModifiers::NONE),
            "/tmp",
        );
        assert!(blocked.hook_manager.is_some());
        assert!(blocked
            .hook_manager
            .as_ref()
            .unwrap()
            .error
            .as_deref()
            .unwrap()
            .contains("remains blocked"));
    }
}

#[cfg(test)]
mod memory_manager_tests {
    use super::*;

    fn state(writes_enabled: bool) -> crate::app::AppState {
        let mut state = crate::app::AppState {
            input: "composer stays".into(),
            cwd: "/workspace/ca".into(),
            ..crate::app::AppState::default()
        };
        state.user_memory_records.push(
            crate::memory::MemoryRecord::new(
                crate::memory::MemoryScope::User,
                crate::memory::MemoryKind::UserPreference,
                "Prefer concise status notes.",
                crate::memory::MemoryProvenance::Manual,
            )
            .unwrap(),
        );
        state.memory_manager = Some(crate::app::MemoryManagerState {
            filter: String::new(),
            selected_idx: 0,
            view: crate::app::MemoryManagerView::User,
            editor: None,
            confirmation: None,
            busy: false,
            writes_enabled,
            user_recall: false,
            user_generation: false,
            workspace_recall: false,
            workspace_generation: false,
            generation: 1,
            error: None,
            notice: None,
        });
        state
    }

    #[test]
    fn filter_and_scope_navigation_do_not_touch_composer() {
        let mut state = state(true);
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Char('c'), KeyModifiers::NONE),
            "/workspace/ca",
        );
        assert_eq!(state.memory_manager.as_ref().unwrap().filter, "c");
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Tab, KeyModifiers::NONE),
            "/workspace/ca",
        );
        let manager = state.memory_manager.as_ref().unwrap();
        assert_eq!(manager.view, crate::app::MemoryManagerView::Workspace);
        assert!(manager.filter.is_empty());
        assert_eq!(state.input, "composer stays");
    }

    #[test]
    fn add_editor_is_unicode_safe_and_emits_validated_fields() {
        let mut state = state(true);
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Char('A'), KeyModifiers::SHIFT),
            "/workspace/ca",
        );
        for character in "Keep 🙂 concise".chars() {
            handle_event(
                &mut state,
                &Event::Key(KeyCode::Char(character), KeyModifiers::NONE),
                "/workspace/ca",
            );
        }
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/workspace/ca",
        );
        assert_eq!(
            state.pending_input_action,
            Some(crate::tui::commands::InputAction::SaveMemoryRecord {
                id: None,
                scope: crate::memory::MemoryScope::User,
                kind: crate::memory::MemoryKind::UserPreference,
                text: "Keep 🙂 concise".into(),
            })
        );
        assert!(state.memory_manager.as_ref().unwrap().busy);
    }

    #[test]
    fn delete_confirmation_defaults_to_cancel_and_busy_locks_escape() {
        let mut state = state(true);
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Char('D'), KeyModifiers::SHIFT),
            "/workspace/ca",
        );
        assert!(
            !state
                .memory_manager
                .as_ref()
                .unwrap()
                .confirmation
                .as_ref()
                .unwrap()
                .confirm_selected
        );
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/workspace/ca",
        );
        assert!(state
            .memory_manager
            .as_ref()
            .unwrap()
            .confirmation
            .is_none());

        state.memory_manager.as_mut().unwrap().busy = true;
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Esc, KeyModifiers::NONE),
            "/workspace/ca",
        );
        assert!(state.memory_manager.is_some());
    }

    #[test]
    fn bare_mode_rejects_mutation_with_guidance() {
        let mut state = state(false);
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Char('A'), KeyModifiers::SHIFT),
            "/workspace/ca",
        );
        assert!(state.pending_input_action.is_none());
        assert!(state
            .memory_manager
            .as_ref()
            .unwrap()
            .error
            .as_deref()
            .unwrap()
            .contains("bare"));
    }
}

#[cfg(test)]
mod permission_manager_tests {
    use super::*;

    fn state(writes_enabled: bool) -> crate::app::AppState {
        let mut state = crate::app::AppState::default();
        state.input = "composer stays".into();
        state.input_cursor = state.input.len();
        state.permission_manager = Some(crate::app::PermissionManagerState {
            filter: String::new(),
            selected_idx: 0,
            entries: vec![
                crate::app::PermissionManagerEntry {
                    source: crate::app::PermissionEntrySource::Rich(0),
                    decision: crate::permission::PermissionDecision::Ask,
                    matcher: "run_command · cargo test".into(),
                },
                crate::app::PermissionManagerEntry {
                    source: crate::app::PermissionEntrySource::Session(0),
                    decision: crate::permission::PermissionDecision::Allow,
                    matcher: "read_file · /tmp/**".into(),
                },
            ],
            confirmation: None,
            busy: false,
            writes_enabled,
            generation: 1,
            error: None,
            notice: None,
        });
        state
    }

    #[test]
    fn permissions_filter_isolated_and_delete_confirmation_defaults_to_cancel() {
        let mut state = state(true);
        handle_event(&mut state, &Event::Paste("cargo".into()), "/tmp");
        assert_eq!(state.input, "composer stays");
        assert_eq!(state.permission_manager.as_ref().unwrap().filter, "cargo");
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Char('D'), KeyModifiers::SHIFT),
            "/tmp",
        );
        let confirmation = state
            .permission_manager
            .as_ref()
            .unwrap()
            .confirmation
            .as_ref()
            .unwrap();
        assert!(!confirmation.delete_selected);
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/tmp",
        );
        assert!(state
            .permission_manager
            .as_ref()
            .unwrap()
            .confirmation
            .is_none());
        assert!(state.pending_input_action.is_none());
    }

    #[test]
    fn permissions_confirm_exact_source_and_lock_while_busy() {
        let mut state = state(true);
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Down, KeyModifiers::NONE),
            "/tmp",
        );
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Char('D'), KeyModifiers::SHIFT),
            "/tmp",
        );
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Right, KeyModifiers::NONE),
            "/tmp",
        );
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/tmp",
        );
        assert!(state.permission_manager.as_ref().unwrap().busy);
        assert_eq!(
            state.pending_input_action,
            Some(crate::tui::commands::InputAction::DeletePermission(
                crate::app::PermissionEntrySource::Session(0)
            ))
        );
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Esc, KeyModifiers::NONE),
            "/tmp",
        );
        assert!(state.permission_manager.is_some());
    }

    #[test]
    fn bare_blocks_persistent_removal_but_allows_session_removal() {
        let mut state = state(false);
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Char('D'), KeyModifiers::SHIFT),
            "/tmp",
        );
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Right, KeyModifiers::NONE),
            "/tmp",
        );
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/tmp",
        );
        assert!(state.pending_input_action.is_none());
        assert!(state
            .permission_manager
            .as_ref()
            .unwrap()
            .error
            .as_deref()
            .unwrap()
            .contains("bare"));

        state.permission_manager.as_mut().unwrap().selected_idx = 1;
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Char('D'), KeyModifiers::SHIFT),
            "/tmp",
        );
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Right, KeyModifiers::NONE),
            "/tmp",
        );
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/tmp",
        );
        assert_eq!(
            state.pending_input_action,
            Some(crate::tui::commands::InputAction::DeletePermission(
                crate::app::PermissionEntrySource::Session(0)
            ))
        );
    }

    #[test]
    fn escape_cancels_an_active_mcp_authorization_before_other_modal_handling() {
        let mut state = state(false);
        state.mcp_task_active = true;
        state.pager_open = true;
        state.pager_content = "MCP authorization waiting".into();
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Esc, KeyModifiers::NONE),
            "/tmp",
        );
        assert!(state.mcp_cancel_requested);
        assert!(!state.pager_open);
        assert_eq!(
            state.status_message.as_deref(),
            Some("Cancelling MCP authorization…")
        );
    }
}

#[cfg(test)]
mod ui_manager_input_tests {
    use super::*;

    fn theme_state(writes: bool) -> crate::app::AppState {
        let mut state = crate::app::AppState::default();
        state.run_capabilities.config_writes = writes;
        state.theme_manager = Some(crate::app::ThemeManagerState {
            saved_theme: crate::ui_settings::ThemeChoice::Builtin(
                crate::ui_settings::UiTheme::Default,
            ),
            selected_idx: 0,
            filter: String::new(),
            busy: false,
            notice: None,
            error: None,
        });
        state
    }

    fn statusline_state(writes: bool) -> crate::app::AppState {
        let mut state = crate::app::AppState::default();
        state.run_capabilities.config_writes = writes;
        state.statusline_manager = Some(crate::app::StatuslineManagerState {
            selected_idx: 0,
            fields: vec![
                crate::ui_settings::StatusField::Messages,
                crate::ui_settings::StatusField::Tokens,
                crate::ui_settings::StatusField::SendHint,
            ],
            custom_configured: true,
            custom_enabled: false,
            refresh_secs: 5,
            busy: false,
            testing: false,
            notice: None,
            error: None,
        });
        state
    }

    fn notification_state(writes: bool) -> crate::app::AppState {
        let mut state = crate::app::AppState::default();
        state.run_capabilities.config_writes = writes;
        state.notification_picker = Some(crate::app::NotificationPickerState {
            saved: crate::ui_settings::NotificationStyle::Off,
            selected_idx: 0,
            busy: false,
            error: None,
        });
        state
    }

    #[test]
    fn theme_filter_isolated_preview_is_reversible_and_enter_saves() {
        let mut state = theme_state(true);
        state.input = "composer stays".into();
        state.input_cursor = state.input.len();
        handle_event(&mut state, &Event::Paste("amb".into()), "/tmp");
        assert_eq!(state.input, "composer stays");
        assert_eq!(
            state
                .theme_manager
                .as_ref()
                .unwrap()
                .selected_theme(&state.user_themes.themes),
            Some(crate::ui_settings::ThemeChoice::Builtin(
                crate::ui_settings::UiTheme::Amber
            ))
        );
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Esc, KeyModifiers::NONE),
            "/tmp",
        );
        assert!(state.theme_manager.is_none());
        assert_eq!(state.ui_theme, crate::ui_settings::UiTheme::Default);

        state = theme_state(true);
        state.theme_manager.as_mut().unwrap().selected_idx = 2;
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/tmp",
        );
        assert_eq!(
            state.pending_input_action,
            Some(crate::tui::commands::InputAction::SaveTheme(
                crate::ui_settings::ThemeChoice::Builtin(crate::ui_settings::UiTheme::Amber)
            ))
        );
        assert!(state.theme_manager.as_ref().unwrap().busy);
    }

    #[test]
    fn theme_bare_mode_previews_but_refuses_save() {
        let mut state = theme_state(false);
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/tmp",
        );
        assert!(state.pending_input_action.is_none());
        assert!(state
            .theme_manager
            .as_ref()
            .unwrap()
            .error
            .as_deref()
            .unwrap()
            .contains("bare"));
    }

    #[test]
    fn user_theme_enter_saves_the_file_and_a_rejected_file_does_not() {
        let mut state = theme_state(true);
        state
            .user_themes
            .themes
            .push(crate::ui_settings::UserThemeFile {
                id: "dusk".into(),
                origin: crate::ui_settings::UserThemeOrigin::Config,
                path: std::path::PathBuf::from("dusk.json"),
                base: crate::ui_settings::UiTheme::Ocean,
                overrides: vec![(
                    crate::ui_settings::ThemeColorSlot::Accent,
                    crate::ui_settings::ThemeColor::Rgb(1, 2, 3),
                )],
                syntax_theme: None,
                error: None,
            });
        state.theme_manager.as_mut().unwrap().filter = "dusk".into();
        state.theme_manager.as_mut().unwrap().selected_idx = 0;
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/tmp",
        );
        assert_eq!(
            state.pending_input_action,
            Some(crate::tui::commands::InputAction::SaveTheme(
                crate::ui_settings::ThemeChoice::User {
                    id: "dusk".into(),
                    base: crate::ui_settings::UiTheme::Ocean,
                }
            ))
        );

        let mut rejected = theme_state(true);
        rejected
            .user_themes
            .themes
            .push(crate::ui_settings::UserThemeFile {
                id: "dusk".into(),
                origin: crate::ui_settings::UserThemeOrigin::Project,
                path: std::path::PathBuf::from("dusk.json"),
                base: crate::ui_settings::UiTheme::Amber,
                overrides: Vec::new(),
                syntax_theme: None,
                error: Some("unknown theme key `background`".into()),
            });
        rejected.theme_manager.as_mut().unwrap().filter = "dusk".into();
        rejected.theme_manager.as_mut().unwrap().selected_idx = 0;
        handle_event(
            &mut rejected,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/tmp",
        );
        assert!(rejected.pending_input_action.is_none());
        assert!(rejected
            .theme_manager
            .as_ref()
            .unwrap()
            .error
            .as_deref()
            .unwrap()
            .contains("unknown theme key `background`"));
    }

    #[test]
    fn notification_picker_saves_exact_choice_and_bare_mode_refuses() {
        let mut state = notification_state(true);
        handle_event(
            &mut state,
            &Event::Key(KeyCode::End, KeyModifiers::NONE),
            "/tmp",
        );
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/tmp",
        );
        assert_eq!(
            state.pending_input_action,
            Some(crate::tui::commands::InputAction::SaveNotification(
                crate::ui_settings::NotificationStyle::Osc9
            ))
        );
        assert!(state.notification_picker.as_ref().unwrap().busy);

        let mut bare = notification_state(false);
        handle_event(
            &mut bare,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/tmp",
        );
        assert!(bare.pending_input_action.is_none());
        assert!(bare
            .notification_picker
            .as_ref()
            .unwrap()
            .error
            .as_deref()
            .unwrap()
            .contains("bare"));
    }

    #[test]
    fn reasoning_picker_navigates_selects_and_preserves_composer() {
        let mut state = crate::app::AppState {
            input: "keep this draft".into(),
            reasoning_effort: Some(crate::config::ReasoningEffort::Low),
            reasoning_picker: Some(crate::app::ReasoningPickerState {
                efforts: vec![
                    crate::config::ReasoningEffort::Low,
                    crate::config::ReasoningEffort::Medium,
                    crate::config::ReasoningEffort::High,
                ],
                selected_idx: 0,
            }),
            ..crate::app::AppState::default()
        };
        state.input_cursor = state.input.len();

        handle_event(
            &mut state,
            &Event::Key(KeyCode::Down, KeyModifiers::NONE),
            "/tmp",
        );
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Char('j'), KeyModifiers::NONE),
            "/tmp",
        );
        assert_eq!(state.reasoning_picker.as_ref().unwrap().selected_idx, 2);
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Home, KeyModifiers::NONE),
            "/tmp",
        );
        handle_event(
            &mut state,
            &Event::Key(KeyCode::End, KeyModifiers::NONE),
            "/tmp",
        );
        handle_event(&mut state, &Event::Paste("ignored".into()), "/tmp");
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/tmp",
        );

        assert!(state.reasoning_picker.is_none());
        assert_eq!(
            state.pending_input_action,
            Some(crate::tui::commands::InputAction::SelectReasoning(
                crate::config::ReasoningEffort::High
            ))
        );
        assert_eq!(state.input, "keep this draft");
        assert_eq!(
            state.reasoning_effort,
            Some(crate::config::ReasoningEffort::Low)
        );
    }

    #[test]
    fn reasoning_picker_escape_cancels_without_changing_selection() {
        let mut state = crate::app::AppState {
            input: "keep this draft".into(),
            reasoning_effort: Some(crate::config::ReasoningEffort::Medium),
            reasoning_picker: Some(crate::app::ReasoningPickerState {
                efforts: vec![
                    crate::config::ReasoningEffort::Low,
                    crate::config::ReasoningEffort::Medium,
                ],
                selected_idx: 1,
            }),
            ..crate::app::AppState::default()
        };
        state.input_cursor = state.input.len();

        handle_event(
            &mut state,
            &Event::Key(KeyCode::Esc, KeyModifiers::NONE),
            "/tmp",
        );

        assert!(state.reasoning_picker.is_none());
        assert!(state.pending_input_action.is_none());
        assert_eq!(state.input, "keep this draft");
        assert_eq!(
            state.reasoning_effort,
            Some(crate::config::ReasoningEffort::Medium)
        );
    }

    #[test]
    fn route_preset_picker_applies_and_overwrite_defaults_to_cancel() {
        let preset = crate::config::RoutePreset {
            provider: "local".into(),
            model: "coder".into(),
            reasoning_effort: Some(crate::config::ReasoningEffort::High),
        };
        let mut state = crate::app::AppState {
            route_preset_picker: Some(crate::app::RoutePresetPickerState {
                rows: vec![crate::app::RoutePresetRow {
                    name: "daily".into(),
                    preset: preset.clone(),
                }],
                selected_idx: 0,
                error: None,
            }),
            ..crate::app::AppState::default()
        };
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/tmp",
        );
        assert_eq!(
            state.pending_input_action,
            Some(crate::tui::commands::InputAction::ApplyRoutePreset(
                "daily".into()
            ))
        );

        state.pending_input_action = None;
        state.route_preset_picker = None;
        state.route_preset_overwrite = Some(crate::app::RoutePresetOverwriteConfirmation {
            name: "daily".into(),
            preset: preset.clone(),
            save_selected: false,
            busy: false,
            error: None,
        });
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/tmp",
        );
        assert!(state.route_preset_overwrite.is_none());
        assert!(state.pending_input_action.is_none());

        state.route_preset_overwrite = Some(crate::app::RoutePresetOverwriteConfirmation {
            name: "daily".into(),
            preset: preset.clone(),
            save_selected: false,
            busy: false,
            error: None,
        });
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Right, KeyModifiers::NONE),
            "/tmp",
        );
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/tmp",
        );
        assert_eq!(
            state.pending_input_action,
            Some(crate::tui::commands::InputAction::SaveRoutePreset {
                name: "daily".into(),
                preset,
            })
        );
        assert!(state.route_preset_overwrite.as_ref().unwrap().busy);
    }

    #[test]
    fn statusline_toggles_reorders_tests_and_saves_one_draft() {
        let mut state = statusline_state(true);
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Char(' '), KeyModifiers::NONE),
            "/tmp",
        );
        assert!(!state
            .statusline_manager
            .as_ref()
            .unwrap()
            .fields
            .contains(&crate::ui_settings::StatusField::Messages));
        state.statusline_manager.as_mut().unwrap().selected_idx =
            crate::ui_settings::StatusField::ALL
                .iter()
                .position(|field| *field == crate::ui_settings::StatusField::SendHint)
                .unwrap();
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Up, KeyModifiers::SHIFT),
            "/tmp",
        );
        assert_eq!(
            state.statusline_manager.as_ref().unwrap().fields,
            vec![
                crate::ui_settings::StatusField::SendHint,
                crate::ui_settings::StatusField::Tokens,
            ]
        );
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Char('T'), KeyModifiers::SHIFT),
            "/tmp",
        );
        assert_eq!(
            state.pending_input_action,
            Some(crate::tui::commands::InputAction::TestStatusCommand)
        );
        state.pending_input_action = None;
        state.statusline_manager.as_mut().unwrap().testing = false;
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/tmp",
        );
        assert_eq!(
            state.pending_input_action,
            Some(crate::tui::commands::InputAction::SaveStatusline(
                crate::ui_settings::StatuslineUpdate {
                    fields: vec![
                        crate::ui_settings::StatusField::SendHint,
                        crate::ui_settings::StatusField::Tokens,
                    ],
                    custom_enabled: false,
                }
            ))
        );
    }

    #[test]
    fn closing_statusline_while_testing_requests_cancellation() {
        let mut state = statusline_state(true);
        state.statusline_manager.as_mut().unwrap().testing = true;
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Esc, KeyModifiers::NONE),
            "/tmp",
        );
        assert!(state.statusline_manager.is_none());
        assert_eq!(
            state.pending_input_action,
            Some(crate::tui::commands::InputAction::CancelStatusCommand)
        );
    }

    #[test]
    fn statusline_paste_and_busy_inputs_never_reach_composer() {
        let mut state = statusline_state(true);
        state.input = "composer".into();
        handle_event(&mut state, &Event::Paste("ignored".into()), "/tmp");
        assert_eq!(state.input, "composer");
        state.statusline_manager.as_mut().unwrap().busy = true;
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Esc, KeyModifiers::NONE),
            "/tmp",
        );
        assert!(state.statusline_manager.is_some());
    }
}

#[cfg(test)]
mod terminal_manager_input_tests {
    use super::*;

    fn state() -> crate::app::AppState {
        crate::app::AppState {
            terminal_manager: Some(crate::app::TerminalManagerState {
                sessions: vec![
                    crate::terminal_sessions::TerminalSession {
                        name: "alpha".into(),
                        windows: 1,
                        attached_clients: 0,
                        created_unix: 1,
                    },
                    crate::terminal_sessions::TerminalSession {
                        name: "beta".into(),
                        windows: 2,
                        attached_clients: 1,
                        created_unix: 2,
                    },
                ],
                selected_idx: 0,
                filter: String::new(),
                version: Some("tmux 3.5".into()),
                unavailable: false,
                busy: false,
                mode: crate::app::TerminalManagerMode::List,
                kill_confirmation: None,
                notice: None,
                error: None,
            }),
            ..crate::app::AppState::default()
        }
    }

    #[test]
    fn filters_navigates_and_attaches_selected_session() {
        let mut state = state();
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Char('b'), KeyModifiers::NONE),
            "/workspace/ca",
        );
        assert_eq!(state.terminal_manager.as_ref().unwrap().filter, "b");
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/workspace/ca",
        );
        assert!(matches!(
            state.pending_input_action,
            Some(crate::tui::commands::InputAction::AttachTerminal(ref name)) if name == "beta"
        ));
        assert!(state.terminal_manager.as_ref().unwrap().busy);
    }

    #[test]
    fn paste_updates_only_the_visible_terminal_field() {
        let mut state = state();
        state.input = "composer stays".into();
        state.input_cursor = state.input.len();
        handle_event(
            &mut state,
            &Event::Paste("dev\nignored".into()),
            "/workspace/ca",
        );
        assert_eq!(state.input, "composer stays");
        assert_eq!(
            state.terminal_manager.as_ref().unwrap().filter,
            "devignored"
        );
    }

    #[test]
    fn create_validates_name_and_emits_one_action() {
        let mut state = state();
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Char('A'), KeyModifiers::SHIFT),
            "/workspace/ca",
        );
        for character in "dev-1".chars() {
            handle_event(
                &mut state,
                &Event::Key(KeyCode::Char(character), KeyModifiers::NONE),
                "/workspace/ca",
            );
        }
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/workspace/ca",
        );
        assert!(matches!(
            state.pending_input_action,
            Some(crate::tui::commands::InputAction::CreateTerminal(ref name)) if name == "dev-1"
        ));
    }

    #[test]
    fn kill_confirmation_defaults_to_cancel_and_busy_locks_it() {
        let mut state = state();
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Char('K'), KeyModifiers::SHIFT),
            "/workspace/ca",
        );
        assert!(
            !state
                .terminal_manager
                .as_ref()
                .unwrap()
                .kill_confirmation
                .as_ref()
                .unwrap()
                .kill_selected
        );
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/workspace/ca",
        );
        assert!(state
            .terminal_manager
            .as_ref()
            .unwrap()
            .kill_confirmation
            .is_none());

        state.terminal_manager.as_mut().unwrap().busy = true;
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Esc, KeyModifiers::NONE),
            "/workspace/ca",
        );
        assert!(state.terminal_manager.is_some());
    }

    #[test]
    fn confirmed_kill_targets_only_the_selected_session() {
        let mut state = state();
        state.terminal_manager.as_mut().unwrap().selected_idx = 1;
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Char('K'), KeyModifiers::SHIFT),
            "/workspace/ca",
        );
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Right, KeyModifiers::NONE),
            "/workspace/ca",
        );
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/workspace/ca",
        );
        assert!(matches!(
            state.pending_input_action,
            Some(crate::tui::commands::InputAction::KillTerminal(ref name)) if name == "beta"
        ));
    }
}

#[cfg(test)]
mod task_graph_input_tests {
    use super::*;

    fn state() -> crate::app::AppState {
        let mut state = crate::app::AppState {
            input: "composer stays".into(),
            task_graph_manager: Some(crate::app::TaskGraphManagerState {
                detail_open: false,
                filter: String::new(),
                selected_idx: 0,
                confirmation: None,
                error: None,
                notice: None,
            }),
            ..crate::app::AppState::default()
        };
        state.input_cursor = state.input.len();
        let mut work = crate::work::WorkState::default();
        work.apply_model_mutation(crate::work::WorkMutation::Propose {
            body: None,
            expected_revision: 0,
            title: "Graph".into(),
            tasks: vec!["First task".into(), "Second task".into()],
        })
        .unwrap();
        *state.work_state.lock().unwrap() = work;
        state
    }

    #[test]
    fn graph_filter_and_paste_are_isolated_from_the_composer() {
        let mut state = state();
        handle_event(
            &mut state,
            &Event::Paste("Second\nignored".into()),
            "/workspace/ca",
        );
        assert_eq!(state.input, "composer stays");
        assert_eq!(
            state.task_graph_manager.as_ref().unwrap().filter,
            "Secondignored"
        );
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Home, KeyModifiers::NONE),
            "/workspace/ca",
        );
        assert_eq!(state.task_graph_manager.as_ref().unwrap().selected_idx, 0);
    }

    #[test]
    fn graph_start_confirmation_is_cancel_first_and_busy_locked() {
        let mut state = state();
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Char('S'), KeyModifiers::SHIFT),
            "/workspace/ca",
        );
        assert!(
            !state
                .task_graph_manager
                .as_ref()
                .unwrap()
                .confirmation
                .as_ref()
                .unwrap()
                .confirm_selected
        );
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/workspace/ca",
        );
        assert!(state
            .task_graph_manager
            .as_ref()
            .unwrap()
            .confirmation
            .is_none());
        assert!(state.pending_input_action.is_none());

        handle_event(
            &mut state,
            &Event::Key(KeyCode::Char('S'), KeyModifiers::SHIFT),
            "/workspace/ca",
        );
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Right, KeyModifiers::NONE),
            "/workspace/ca",
        );
        state.agent_graph_busy = true;
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/workspace/ca",
        );
        assert!(state.pending_input_action.is_none());
        assert!(state
            .task_graph_manager
            .as_ref()
            .unwrap()
            .error
            .as_deref()
            .unwrap()
            .contains("in progress"));
        state.agent_graph_busy = false;
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/workspace/ca",
        );
        assert!(matches!(
            state.pending_input_action,
            Some(crate::tui::commands::InputAction::StartAgentGraph)
        ));
    }
}

#[cfg(test)]
mod workflow_input_tests {
    use super::*;

    fn loaded() -> crate::workflow::LoadedWorkflow {
        crate::workflow::LoadedWorkflow {
            pause_before_run: false,
            agent_budget: 1024,
            definition: crate::workflow::WorkflowDefinition {
                version: 1,
                id: "daily-check".into(),
                title: "Daily check".into(),
                steps: vec![crate::workflow::WorkflowStep {
                    id: "verify".into(),
                    depends_on: Vec::new(),
                    prompt: "Verify the workspace".into(),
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
            .unwrap(),
            relative_path: ".ca/workflows/daily.toml".into(),
            digest: "0123456789abcdef".into(),
        }
    }

    fn preview_state() -> crate::app::AppState {
        let mut state = crate::app::AppState::default();
        state.input = "composer stays".into();
        state.input_cursor = state.input.len();
        state.workflow_preview = Some(crate::workflow::WorkflowPreview {
            loaded: loaded(),
            resume_existing: false,
            run_selected: false,
            error: None,
        });
        state
    }

    #[test]
    fn workflow_preview_is_cancel_first_and_paste_isolated() {
        let mut state = preview_state();
        handle_event(
            &mut state,
            &Event::Paste("do not inject".into()),
            "/workspace/ca",
        );
        assert_eq!(state.input, "composer stays");
        assert!(state.workflow_preview.is_some());

        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/workspace/ca",
        );
        assert!(state.workflow_preview.is_none());
        assert!(!state.workflow_start_requested);
        assert!(state.workflow_loaded.is_none());
    }

    #[test]
    fn workflow_preview_requires_explicit_run_selection() {
        let mut state = preview_state();
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Right, KeyModifiers::NONE),
            "/workspace/ca",
        );
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/workspace/ca",
        );
        assert!(state.workflow_start_requested);
        assert_eq!(
            state.workflow_loaded.as_ref().unwrap().definition.id,
            "daily-check"
        );
    }

    #[test]
    fn workflow_clear_confirmation_is_cancel_first() {
        let mut state = crate::app::AppState {
            workflow_clear_confirmation: Some(false),
            ..crate::app::AppState::default()
        };
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/workspace/ca",
        );
        assert!(!state.workflow_clear_requested);

        state.workflow_clear_confirmation = Some(false);
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Right, KeyModifiers::NONE),
            "/workspace/ca",
        );
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/workspace/ca",
        );
        assert!(state.workflow_clear_requested);
    }
}

#[cfg(test)]
mod worktree_input_tests {
    use super::*;

    fn confirmation() -> crate::worktree::WorktreeCleanupConfirmation {
        crate::worktree::WorktreeCleanupConfirmation {
            id: uuid::Uuid::nil(),
            label: "review".into(),
            branch: "ca/review-00000000".into(),
            remove_selected: false,
            busy: false,
            error: None,
        }
    }

    fn setup_confirmation() -> crate::worktree_setup::SetupConfirmation {
        let record = crate::worktree::WorktreeRecord {
            id: uuid::Uuid::nil(),
            label: "launch".into(),
            repository_root: "/workspace/ca".into(),
            path: "/profile/worktrees/launch".into(),
            branch: "ca/launch-00000000".into(),
            base_commit: "0123456789abcdef0123456789abcdef01234567".into(),
            git_common_dir: "/workspace/ca/.git".into(),
            created_at: chrono::Utc::now(),
        };
        crate::worktree_setup::SetupConfirmation::new(
            record,
            crate::worktree_setup::SetupPreview {
                source_kind: crate::worktree_setup::SetupSourceKind::Native,
                source_path: "/workspace/ca/.ca/worktrees.toml".into(),
                source_sha256: "a".repeat(64),
                repository_root: "/workspace/ca".into(),
                label: "launch".into(),
                base_ref: "main".into(),
                base_commit: "0123456789abcdef0123456789abcdef01234567".into(),
                steps: vec![crate::worktree_setup::SetupStep {
                    name: "bootstrap".into(),
                    program: "cargo".into(),
                    args: vec!["fetch".into()],
                    cwd: ".".into(),
                    sandbox: crate::sandbox::SandboxMode::Required,
                    network: false,
                }],
                digest: "b".repeat(64),
            },
        )
    }

    #[test]
    fn worktree_cleanup_is_cancel_first_and_paste_isolated() {
        let mut state = crate::app::AppState {
            input: "composer stays".into(),
            worktree_cleanup_confirmation: Some(confirmation()),
            ..crate::app::AppState::default()
        };
        state.input_cursor = state.input.len();
        handle_event(
            &mut state,
            &Event::Paste("must not enter composer".into()),
            "/workspace/ca",
        );
        assert_eq!(state.input, "composer stays");
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/workspace/ca",
        );
        assert!(state.worktree_cleanup_confirmation.is_none());
        assert!(state.worktree_request.is_none());
    }

    #[test]
    fn worktree_cleanup_requires_explicit_selection_and_locks_while_busy() {
        let mut state = crate::app::AppState {
            worktree_cleanup_confirmation: Some(confirmation()),
            ..crate::app::AppState::default()
        };
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Right, KeyModifiers::NONE),
            "/workspace/ca",
        );
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/workspace/ca",
        );
        assert!(state.worktree_busy);
        assert!(state.worktree_cleanup_confirmation.as_ref().unwrap().busy);
        assert!(matches!(
            state
                .worktree_request
                .as_ref()
                .map(|request| &request.action),
            Some(crate::worktree::WorktreeAction::ConfirmCleanup { .. })
        ));

        handle_event(
            &mut state,
            &Event::Key(KeyCode::Esc, KeyModifiers::NONE),
            "/workspace/ca",
        );
        assert!(state.worktree_cleanup_confirmation.is_some());
        assert!(state.worktree_request.is_some());
    }

    #[test]
    fn launch_setup_is_skip_first_paste_isolated_and_run_locks() {
        let mut state = crate::app::AppState {
            input: "composer stays".into(),
            worktree_setup_confirmation: Some(setup_confirmation()),
            ..crate::app::AppState::default()
        };
        state.input_cursor = state.input.len();
        handle_event(
            &mut state,
            &Event::Paste("must not enter composer".into()),
            "/workspace/ca",
        );
        assert_eq!(state.input, "composer stays");
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/workspace/ca",
        );
        assert!(state.worktree_setup_confirmation.is_none());

        state.worktree_setup_confirmation = Some(setup_confirmation());
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Right, KeyModifiers::NONE),
            "/workspace/ca",
        );
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/workspace/ca",
        );
        assert!(state.worktree_setup_confirmation.as_ref().unwrap().busy);
        assert!(matches!(
            state.pending_input_action,
            Some(crate::tui::commands::InputAction::RunLaunchWorktreeSetup)
        ));
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Esc, KeyModifiers::NONE),
            "/workspace/ca",
        );
        assert!(state.worktree_setup_confirmation.is_some());
    }

    #[test]
    fn support_bundle_is_cancel_first_paste_isolated_and_create_locks() {
        let mut state = crate::app::AppState {
            input: "composer stays".into(),
            support_bundle_confirmation: Some(crate::app::SupportBundleConfirmation {
                plan: crate::support_bundle::test_plan(),
                create_selected: false,
                busy: false,
                error: None,
            }),
            ..crate::app::AppState::default()
        };
        state.input_cursor = state.input.len();
        handle_event(
            &mut state,
            &Event::Paste("must not enter composer".into()),
            "/workspace/ca",
        );
        assert_eq!(state.input, "composer stays");
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/workspace/ca",
        );
        assert!(state.support_bundle_confirmation.is_none());

        state.support_bundle_confirmation = Some(crate::app::SupportBundleConfirmation {
            plan: crate::support_bundle::test_plan(),
            create_selected: false,
            busy: false,
            error: None,
        });
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Right, KeyModifiers::NONE),
            "/workspace/ca",
        );
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/workspace/ca",
        );
        assert!(state.support_bundle_confirmation.as_ref().unwrap().busy);
        assert!(matches!(
            state.pending_input_action,
            Some(crate::tui::commands::InputAction::CreateSupportBundle)
        ));
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Esc, KeyModifiers::NONE),
            "/workspace/ca",
        );
        assert!(state.support_bundle_confirmation.is_some());
    }

    #[test]
    fn setup_import_is_cancel_first_paste_isolated_and_apply_locks() {
        let confirmation = || crate::app::SetupImportConfirmation {
            preview: crate::setup_import::test_preview(),
            apply_selected: false,
            busy: false,
            error: None,
            scroll: 0,
        };
        let mut state = crate::app::AppState {
            input: "composer stays".into(),
            setup_import_confirmation: Some(confirmation()),
            ..crate::app::AppState::default()
        };
        state.input_cursor = state.input.len();
        handle_event(
            &mut state,
            &Event::Paste("must not enter composer".into()),
            "/workspace/ca",
        );
        assert_eq!(state.input, "composer stays");
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/workspace/ca",
        );
        assert!(state.setup_import_confirmation.is_none());

        state.setup_import_confirmation = Some(confirmation());
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Down, KeyModifiers::NONE),
            "/workspace/ca",
        );
        assert_eq!(state.setup_import_confirmation.as_ref().unwrap().scroll, 1);
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Right, KeyModifiers::NONE),
            "/workspace/ca",
        );
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/workspace/ca",
        );
        assert!(state.setup_import_confirmation.as_ref().unwrap().busy);
        assert!(matches!(
            state.pending_input_action,
            Some(crate::tui::commands::InputAction::ApplySetupImport)
        ));
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Esc, KeyModifiers::NONE),
            "/workspace/ca",
        );
        assert!(state.setup_import_confirmation.is_some());
    }
}

#[cfg(test)]
mod multi_run_input_tests {
    use super::*;

    fn model(provider: &str, id: &str) -> crate::app::ModelInfo {
        crate::app::ModelInfo {
            provider: provider.into(),
            id: id.into(),
            display_name: id.into(),
        }
    }

    fn editing_state() -> crate::app::AppState {
        let current = model("alpha", "one");
        let mut state = crate::app::AppState::default();
        state.input = "composer stays".into();
        state.input_cursor = state.input.len();
        state.current_model = Some(current.clone());
        state.model_list = vec![current, model("beta", "two")];
        state.multi_run_manager = Some(crate::app::MultiRunManagerState {
            draft_request: String::new(),
            context_snapshot: "frozen context".into(),
            pricing: std::collections::HashMap::new(),
            cursor: 0,
            candidate_count: 2,
            editing: true,
            run: None,
            confirmation: None,
            busy: false,
            error: None,
            notice: None,
        });
        state
    }

    fn preview_state() -> crate::app::AppState {
        let mut state = editing_state();
        let definition = crate::multi_run::MultiRunDefinition::build(
            "same request",
            2,
            state.current_model.as_ref(),
            &state.model_list,
        )
        .unwrap();
        let manager = state.multi_run_manager.as_mut().unwrap();
        manager.editing = false;
        manager.run = Some(crate::multi_run::MultiRunState::preview(
            definition,
            manager.context_snapshot.clone(),
        ));
        state
    }

    #[test]
    fn candidate_picker_queues_initial_full_catalog_while_provider_refreshes() {
        let mut state = preview_state();
        state.model_catalog_refreshing = true;
        state.model_catalog_refresh_provider = Some("alpha".into());
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/workspace/ca",
        );
        assert!(state.model_picker_open);
        assert!(state.model_catalog_refresh_requested);
        assert!(state.model_catalog_refresh_provider.is_none());
        assert!(state.model_catalog_refreshing);
    }

    #[test]
    fn setup_paste_isolated_from_composer_and_builds_bounded_preview() {
        let mut state = editing_state();
        handle_event(
            &mut state,
            &Event::Paste("implement this carefully".into()),
            "/workspace/ca",
        );
        assert_eq!(state.input, "composer stays");
        assert_eq!(
            state.multi_run_manager.as_ref().unwrap().draft_request,
            "implement this carefully"
        );
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/workspace/ca",
        );
        let manager = state.multi_run_manager.as_ref().unwrap();
        assert!(!manager.editing);
        assert_eq!(manager.run.as_ref().unwrap().candidates.len(), 2);
        assert_eq!(
            manager.run.as_ref().unwrap().context_summary,
            "frozen context"
        );
    }

    #[test]
    fn start_is_cancel_first_then_emits_explicit_action_and_locks() {
        let mut state = preview_state();
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Char('S'), KeyModifiers::SHIFT),
            "/workspace/ca",
        );
        assert!(
            !state
                .multi_run_manager
                .as_ref()
                .unwrap()
                .confirmation
                .as_ref()
                .unwrap()
                .confirm_selected
        );
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/workspace/ca",
        );
        assert!(state.pending_input_action.is_none());

        handle_event(
            &mut state,
            &Event::Key(KeyCode::Char('S'), KeyModifiers::SHIFT),
            "/workspace/ca",
        );
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Right, KeyModifiers::NONE),
            "/workspace/ca",
        );
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/workspace/ca",
        );
        assert_eq!(
            state.pending_input_action,
            Some(crate::tui::commands::InputAction::StartMultiRun)
        );
        assert!(state.multi_run_manager.as_ref().unwrap().busy);
    }

    #[test]
    fn candidate_route_picker_does_not_select_the_global_model() {
        let mut state = preview_state();
        let original = state.current_model.clone();
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/workspace/ca",
        );
        assert!(state.model_picker_open);
        state.selected_model_idx = 1;
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/workspace/ca",
        );
        assert_eq!(state.current_model, original);
        assert!(matches!(
            state.pending_input_action,
            Some(crate::tui::commands::InputAction::SelectMultiRunRoute {
                candidate: crate::multi_run::CandidateId(1),
                model: crate::app::ModelInfo { ref provider, ref id, .. },
            }) if provider == "beta" && id == "two"
        ));
    }

    #[test]
    fn candidate_route_picker_blocks_provider_mutation_shortcuts() {
        let mut state = preview_state();
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/workspace/ca",
        );
        assert!(state.model_picker_open);

        for key in ['A', 'P', 'E'] {
            state.pending_input_action = None;
            handle_event(
                &mut state,
                &Event::Key(KeyCode::Char(key), KeyModifiers::SHIFT),
                "/workspace/ca",
            );
            assert!(state.model_picker_open);
            assert!(state.pending_input_action.is_none());
            assert!(state
                .status_message
                .as_deref()
                .is_some_and(|message| message.contains("selection-only")));
        }
    }

    #[test]
    fn hiding_and_reopening_can_preserve_process_only_run_state() {
        let mut state = preview_state();
        state
            .multi_run_manager
            .as_mut()
            .unwrap()
            .run
            .as_mut()
            .unwrap()
            .status = crate::multi_run::MultiRunStatus::Running;
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Esc, KeyModifiers::NONE),
            "/workspace/ca",
        );
        assert!(state.multi_run_manager.is_none());
        assert_eq!(
            state.multi_run_stashed.as_ref().unwrap().status,
            crate::multi_run::MultiRunStatus::Running
        );
    }

    #[test]
    fn human_draft_pick_is_cancel_first_and_does_not_apply_on_judge() {
        let mut state = preview_state();
        {
            let run = state
                .multi_run_manager
                .as_mut()
                .unwrap()
                .run
                .as_mut()
                .unwrap();
            run.status = crate::multi_run::MultiRunStatus::ReadyToJudge;
            for candidate in run.candidates.iter_mut() {
                candidate.status = crate::multi_run::CandidateStatus::Completed;
                candidate.worktree_id = Some(uuid::Uuid::new_v4());
                candidate.evidence = Some(crate::multi_run::CandidateEvidence::from_bounded_diff(
                    "diff", 1, 0,
                ));
            }
        }
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Char('J'), KeyModifiers::SHIFT),
            "/workspace/ca",
        );
        assert_eq!(
            state
                .multi_run_manager
                .as_ref()
                .unwrap()
                .confirmation
                .as_ref()
                .unwrap()
                .action,
            crate::app::MultiRunConfirmationAction::Judge
        );
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Esc, KeyModifiers::NONE),
            "/workspace/ca",
        );
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/workspace/ca",
        );
        assert!(
            !state
                .multi_run_manager
                .as_ref()
                .unwrap()
                .confirmation
                .as_ref()
                .unwrap()
                .confirm_selected
        );
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/workspace/ca",
        );
        assert!(state.pending_input_action.is_none());
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/workspace/ca",
        );
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Right, KeyModifiers::NONE),
            "/workspace/ca",
        );
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/workspace/ca",
        );
        assert_eq!(
            state.pending_input_action,
            Some(crate::tui::commands::InputAction::PickMultiRun {
                candidate: crate::multi_run::CandidateId(1),
            })
        );
    }
}

#[cfg(test)]
mod delegation_picker_input_tests {
    use super::*;

    fn state() -> crate::app::AppState {
        crate::app::AppState {
            model_list: vec![
                crate::app::ModelInfo {
                    provider: "openai".into(),
                    id: "gpt-5.6-sol".into(),
                    display_name: "GPT-5.6 Sol".into(),
                },
                crate::app::ModelInfo {
                    provider: "mimo".into(),
                    id: "mimo-v2.5-pro".into(),
                    display_name: "MiMo V2.5 Pro".into(),
                },
                crate::app::ModelInfo {
                    provider: "mimo".into(),
                    id: "discovered-only".into(),
                    display_name: "Discovered only".into(),
                },
            ],
            ..crate::app::AppState::default()
        }
    }

    #[test]
    fn delegated_agent_picker_saves_inherit_or_an_exact_cross_provider_route() {
        let mut state = state();
        let configured = [
            crate::config::DelegationRoute {
                provider: "openai".into(),
                model: "gpt-5.6-sol".into(),
            },
            crate::config::DelegationRoute {
                provider: "mimo".into(),
                model: "mimo-v2.5-pro".into(),
            },
        ];
        open_delegation_model_picker(&mut state, None, &configured);
        assert_eq!(visible_model_rows(&state).len(), 2);
        assert!(visible_model_rows(&state)
            .iter()
            .all(|row| row.model.id != "discovered-only"));
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/workspace/ca",
        );
        assert_eq!(
            state.pending_input_action,
            Some(crate::tui::commands::InputAction::SaveDelegation(None))
        );

        state.pending_input_action = None;
        let route = crate::config::DelegationRoute {
            provider: "mimo".into(),
            model: "mimo-v2.5-pro".into(),
        };
        open_delegation_model_picker(&mut state, Some(&route), &configured);
        assert_eq!(
            selected_picker_model(&state)
                .as_ref()
                .map(|model| model.id.as_str()),
            Some("mimo-v2.5-pro")
        );
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/workspace/ca",
        );
        assert_eq!(
            state.pending_input_action,
            Some(crate::tui::commands::InputAction::SaveDelegation(Some(
                route
            )))
        );
    }
}

#[cfg(test)]
mod provider_auth_input_tests {
    use super::*;

    fn key(state: &mut crate::app::AppState, code: KeyCode) {
        handle_event(
            state,
            &Event::Key(code, KeyModifiers::NONE),
            "/workspace/ca",
        );
    }

    fn type_text(state: &mut crate::app::AppState, value: &str) {
        for character in value.chars() {
            key(state, KeyCode::Char(character));
        }
    }

    #[test]
    fn mimo_token_plan_flow_masks_key_and_confirms_actual_usd_difference() {
        let mut state = crate::app::AppState::default();
        begin_provider_auth(
            &mut state,
            crate::provider_connect::FirstClassProvider::Mimo,
        );
        state.pending_input_action = None;
        assert_eq!(
            state.provider_auth.as_ref().unwrap().stage,
            crate::app::ProviderAuthStage::MethodPicker
        );

        key(&mut state, KeyCode::Down);
        key(&mut state, KeyCode::Enter);
        key(&mut state, KeyCode::Down);
        key(&mut state, KeyCode::Enter);
        key(&mut state, KeyCode::Enter);
        key(&mut state, KeyCode::Enter);
        assert_eq!(
            state.provider_auth.as_ref().unwrap().stage,
            crate::app::ProviderAuthStage::SecretInput
        );

        type_text(&mut state, "sk-no");
        key(&mut state, KeyCode::Enter);
        assert!(state
            .provider_auth
            .as_ref()
            .unwrap()
            .error
            .as_deref()
            .unwrap()
            .contains("tp-"));
        for _ in 0..5 {
            key(&mut state, KeyCode::Backspace);
        }
        type_text(&mut state, "tp-private-never-render");
        assert!(!format!("{:?}", state.provider_auth).contains("private-never-render"));
        key(&mut state, KeyCode::Enter);
        assert_eq!(
            state.provider_auth.as_ref().unwrap().stage,
            crate::app::ProviderAuthStage::PlanUsdInput
        );
        type_text(&mut state, "5");
        key(&mut state, KeyCode::Enter);
        assert_eq!(
            state.provider_auth.as_ref().unwrap().stage,
            crate::app::ProviderAuthStage::PriceConfirmation
        );
        key(&mut state, KeyCode::Enter);
        assert_eq!(
            state.provider_auth.as_ref().unwrap().stage,
            crate::app::ProviderAuthStage::PlanUsdInput
        );
        key(&mut state, KeyCode::Enter);
        key(&mut state, KeyCode::Right);
        key(&mut state, KeyCode::Enter);

        assert!(matches!(
            state.pending_input_action,
            Some(crate::tui::commands::InputAction::SubmitProviderAuth)
        ));
        let submission = take_provider_auth_secret(&mut state).unwrap();
        assert_eq!(
            submission.mimo_region,
            Some(crate::pricing::MimoRegion::Singapore)
        );
        assert!(submission
            .secret
            .with_secret(crate::pricing::valid_token_plan_key));
        assert!(submission
            .billing
            .as_ref()
            .is_some_and(crate::pricing::ProviderBillingConfig::delegation_ready));
    }

    #[test]
    fn saved_mimo_token_plan_flow_skips_sign_in_and_credential_entry() {
        let mut state = crate::app::AppState::default();
        open_provider_manager(
            &mut state,
            vec![crate::config::ProviderManagementEntry {
                id: "mimo".into(),
                base_url: crate::pricing::MimoRegion::Singapore
                    .token_plan_url()
                    .into(),
                api_key_source: crate::config::ProviderApiKeySource::Keychain,
                configured_models: vec!["mimo-v2.5-pro".into()],
                configured: true,
                connected: true,
            }],
            String::new(),
        );
        begin_provider_auth(
            &mut state,
            crate::provider_connect::FirstClassProvider::Mimo,
        );
        assert_eq!(
            state.provider_auth.as_ref().unwrap().mimo_method_options(),
            [
                crate::app::MimoSetupMethod::SavedTokenPlan,
                crate::app::MimoSetupMethod::Browser,
                crate::app::MimoSetupMethod::ManualTokenPlan,
            ]
        );

        key(&mut state, KeyCode::Enter);
        assert_eq!(
            state.provider_auth.as_ref().unwrap().stage,
            crate::app::ProviderAuthStage::PlanPicker
        );
        assert!(state.pending_input_action.is_none());
        key(&mut state, KeyCode::Down);
        key(&mut state, KeyCode::Down);
        key(&mut state, KeyCode::Enter);
        key(&mut state, KeyCode::Down);
        key(&mut state, KeyCode::Enter);
        assert_eq!(
            state.provider_auth.as_ref().unwrap().stage,
            crate::app::ProviderAuthStage::PlanUsdInput
        );
        assert!(state.provider_auth.as_ref().unwrap().input.is_empty());
        type_text(&mut state, "528");
        key(&mut state, KeyCode::Enter);

        let submission = take_provider_auth_secret(&mut state).unwrap();
        assert_eq!(
            submission.mimo_method,
            Some(crate::app::MimoSetupMethod::SavedTokenPlan)
        );
        assert!(submission.secret.is_empty());
        assert_eq!(
            submission.mimo_region,
            Some(crate::pricing::MimoRegion::Singapore)
        );
        assert!(submission
            .billing
            .as_ref()
            .is_some_and(crate::pricing::ProviderBillingConfig::delegation_ready));
        assert!(matches!(
            state.pending_input_action,
            Some(crate::tui::commands::InputAction::SubmitProviderAuth)
        ));
    }

    #[test]
    fn mimo_setup_cancel_and_failed_retry_return_to_safe_picker_state() {
        let mut state = crate::app::AppState::default();
        begin_provider_auth(
            &mut state,
            crate::provider_connect::FirstClassProvider::Mimo,
        );
        key(&mut state, KeyCode::Esc);
        assert!(state.provider_auth.is_none());
        assert!(matches!(
            state.pending_input_action,
            Some(crate::tui::commands::InputAction::CancelProviderAuth)
        ));

        begin_provider_auth(
            &mut state,
            crate::provider_connect::FirstClassProvider::Mimo,
        );
        state.provider_auth.as_mut().unwrap().stage = crate::app::ProviderAuthStage::Failed;
        key(&mut state, KeyCode::Enter);
        assert_eq!(
            state.provider_auth.as_ref().unwrap().stage,
            crate::app::ProviderAuthStage::MethodPicker
        );
    }

    #[test]
    fn ctrl_y_requests_a_borderless_url_handoff_without_claiming_copy_success() {
        let mut state = crate::app::AppState::default();
        begin_provider_auth(
            &mut state,
            crate::provider_connect::FirstClassProvider::Mimo,
        );
        state.pending_input_action = None;
        let auth = state.provider_auth.as_mut().unwrap();
        auth.stage = crate::app::ProviderAuthStage::SecretInput;
        auth.url = Some("https://platform.xiaomimimo.com/authorize?pk=fixture".into());

        handle_event(
            &mut state,
            &Event::Key(KeyCode::Char('y'), KeyModifiers::CONTROL),
            "/workspace/ca",
        );

        assert!(matches!(
            state.pending_input_action,
            Some(crate::tui::commands::InputAction::CopyProviderAuthUrl(ref url))
                if url == "https://platform.xiaomimimo.com/authorize?pk=fixture"
        ));
        let auth = state.provider_auth.as_ref().unwrap();
        assert_eq!(
            auth.prompt,
            "Opening a borderless authorization URL handoff…"
        );
        assert!(!auth.prompt.contains("copied"));
    }
}

#[cfg(test)]
mod copy_picker_input_tests {
    use super::*;

    fn picker() -> crate::app::CopyPickerState {
        crate::app::CopyPickerState {
            messages: vec![
                crate::app::CopyPickerMessage {
                    role: crate::app::Role::User,
                    summary: "User · first prompt".into(),
                    parts: vec![crate::app::CopyPickerPart {
                        label: "Content".into(),
                        value: "first prompt".into(),
                    }],
                },
                crate::app::CopyPickerMessage {
                    role: crate::app::Role::Assistant,
                    summary: "Assistant · final answer".into(),
                    parts: vec![
                        crate::app::CopyPickerPart {
                            label: "Content".into(),
                            value: "final answer".into(),
                        },
                        crate::app::CopyPickerPart {
                            label: "Visible reasoning".into(),
                            value: "bounded reasoning".into(),
                        },
                    ],
                },
            ],
            level: crate::app::CopyPickerLevel::Messages,
            filter: String::new(),
            selected_idx: 0,
        }
    }

    #[test]
    fn copy_picker_filters_drills_into_parts_and_returns_without_mutating_content() {
        let mut state = crate::app::AppState {
            copy_picker: Some(picker()),
            ..crate::app::AppState::default()
        };
        for character in "assistant".chars() {
            handle_event(
                &mut state,
                &Event::Key(KeyCode::Char(character), KeyModifiers::NONE),
                "/workspace/ca",
            );
        }
        assert_eq!(state.copy_picker.as_ref().unwrap().visible_len(), 1);
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Enter, KeyModifiers::NONE),
            "/workspace/ca",
        );
        let picker = state.copy_picker.as_ref().unwrap();
        assert_eq!(
            picker.level,
            crate::app::CopyPickerLevel::Parts { message_index: 1 }
        );
        assert_eq!(picker.messages[1].parts[1].value, "bounded reasoning");
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Esc, KeyModifiers::NONE),
            "/workspace/ca",
        );
        assert_eq!(
            state.copy_picker.as_ref().unwrap().level,
            crate::app::CopyPickerLevel::Messages
        );
        handle_event(
            &mut state,
            &Event::Key(KeyCode::Esc, KeyModifiers::NONE),
            "/workspace/ca",
        );
        assert!(state.copy_picker.is_none());
    }
}

#[cfg(test)]
mod busy_submit_and_osc52_tests {
    use super::*;
    use crossterm::event::{KeyCode, KeyModifiers};

    fn press(state: &mut crate::app::AppState, code: KeyCode, modifiers: KeyModifiers) {
        handle_event(state, &Event::Key(code, modifiers), "/workspace/ca");
    }

    #[test]
    fn alt_s_cycles_submit_mode_while_a_turn_is_running() {
        let mut state = crate::app::AppState::new(crate::context::ShellHistory::in_memory());
        state.input = "draft".into();
        state.input_cursor = state.input.len();
        press(&mut state, KeyCode::Char('s'), KeyModifiers::ALT);
        assert_eq!(state.busy_submit_mode, crate::app::BusySubmitMode::Steer);
        assert_eq!(state.input, "draft");
        state.turn_lifecycle.begin();
        press(&mut state, KeyCode::Char('s'), KeyModifiers::ALT);
        assert_eq!(
            state.busy_submit_mode,
            crate::app::BusySubmitMode::Interrupt
        );
        press(&mut state, KeyCode::Char('S'), KeyModifiers::ALT);
        assert_eq!(state.busy_submit_mode, crate::app::BusySubmitMode::Queue);
        press(&mut state, KeyCode::Char('s'), KeyModifiers::ALT);
        assert_eq!(state.busy_submit_mode, crate::app::BusySubmitMode::Steer);
        assert_eq!(state.input, "draft");
    }

    #[test]
    fn steer_enter_queues_and_interrupt_enter_stops_the_turn() {
        let mut state = crate::app::AppState::new(crate::context::ShellHistory::in_memory());
        state.turn_lifecycle.begin();
        state.busy_submit_mode = crate::app::BusySubmitMode::Steer;
        state.input = "look at the next file".into();
        state.input_cursor = state.input.len();
        press(&mut state, KeyCode::Enter, KeyModifiers::NONE);
        match state.pending_input_action.clone() {
            Some(crate::tui::commands::InputAction::Steer { text, .. }) => {
                assert_eq!(text, "look at the next file");
            }
            other => panic!("expected a live steer, got {other:?}"),
        }
        assert!(state.input.is_empty());
        state.pending_input_action = None;

        state.busy_submit_mode = crate::app::BusySubmitMode::Interrupt;
        state.input = "stop and do this".into();
        state.input_cursor = state.input.len();
        press(&mut state, KeyCode::Enter, KeyModifiers::NONE);
        match state.pending_input_action {
            Some(crate::tui::commands::InputAction::Steer { text, .. }) => {
                assert_eq!(text, "stop and do this");
            }
            other => panic!("expected interrupt steer, got {other:?}"),
        }
    }

    #[test]
    fn osc52_fallback_encodes_newlines_when_the_local_clipboard_fails() {
        use base64::Engine as _;
        let text = "line one\nline two";
        let ClipboardCopy::Terminal(sequence) =
            clipboard_copy_plan(text, false, |_| Err(())).unwrap()
        else {
            panic!("expected a terminal sequence");
        };
        let encoded = sequence
            .strip_prefix("\u{1b}]52;c;")
            .and_then(|value| value.strip_suffix('\u{7}'))
            .unwrap();
        assert_eq!(
            base64::engine::general_purpose::STANDARD
                .decode(encoded)
                .unwrap(),
            text.as_bytes()
        );
        let ClipboardCopy::Terminal(wrapped) =
            clipboard_copy_plan(text, true, |_| Err(())).unwrap()
        else {
            panic!("expected a tmux sequence");
        };
        assert_eq!(wrapped, format!("\u{1b}Ptmux;\u{1b}{sequence}\u{1b}\\"));
        assert!(osc52_clipboard_sequence(&"x".repeat(256 * 1024 + 1), false).is_err());
        assert!(matches!(
            clipboard_copy_plan(text, false, |_| Ok(())).unwrap(),
            ClipboardCopy::Local
        ));
    }
}
