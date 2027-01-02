use crate::workspace::{PathOperation, WorkspaceContext, WorkspaceError};
use serde_json::Value;

pub const STALE_APPROVAL_REASON: &str = "Cancelled; late approval was rejected";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum HoldKind {
    StaleApprovalFence,
    McpManifestDrift,
    OutsideWorkspacePath,
    DestructiveEdit,
    FetchProvenance,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hold {
    pub kind: HoldKind,
    pub reason: String,
}

#[derive(Debug, Clone, Copy)]
pub struct HoldFacts<'a> {
    pub name: &'a str,
    pub arguments: &'a Value,
    pub workspace: &'a WorkspaceContext,
    pub session_id: Option<&'a str>,
    pub tool_call_id: Option<&'a str>,
    pub provenance_needed: bool,
    pub mcp_drift_reason: Option<&'a str>,
}

pub fn ordered_holds(facts: &HoldFacts<'_>) -> Vec<Hold> {
    let mut holds = Vec::new();
    if let (Some(session_id), Some(tool_call_id)) = (facts.session_id, facts.tool_call_id) {
        if crate::turn_journal::approval_is_fenced(Some(session_id), tool_call_id) {
            holds.push(Hold {
                kind: HoldKind::StaleApprovalFence,
                reason: STALE_APPROVAL_REASON.into(),
            });
        }
    }
    if let Some(reason) = facts.mcp_drift_reason.filter(|reason| !reason.is_empty()) {
        holds.push(Hold {
            kind: HoldKind::McpManifestDrift,
            reason: reason.to_string(),
        });
    }
    if let Some(reason) = outside_workspace_write(facts.workspace, facts.name, facts.arguments) {
        holds.push(Hold {
            kind: HoldKind::OutsideWorkspacePath,
            reason,
        });
    }
    if let Some(reason) =
        crate::precise_edit::approval_reason_in(facts.workspace, facts.name, facts.arguments)
    {
        holds.push(Hold {
            kind: HoldKind::DestructiveEdit,
            reason,
        });
    }
    if facts.name == "web_fetch" && facts.provenance_needed {
        holds.push(Hold {
            kind: HoldKind::FetchProvenance,
            reason: crate::fetch_provenance::HEADLESS_PROVENANCE_ERROR.into(),
        });
    }
    holds
}

#[cfg(test)]
pub fn hold_kinds(holds: &[Hold]) -> Vec<HoldKind> {
    holds.iter().map(|hold| hold.kind).collect()
}

pub fn has_kind(holds: &[Hold], kind: HoldKind) -> bool {
    holds.iter().any(|hold| hold.kind == kind)
}

pub fn blocking_hold(holds: &[Hold]) -> Option<&Hold> {
    holds.iter().find(|hold| {
        matches!(
            hold.kind,
            HoldKind::StaleApprovalFence
                | HoldKind::McpManifestDrift
                | HoldKind::OutsideWorkspacePath
        )
    })
}

pub fn prompt_hold(holds: &[Hold]) -> Option<&Hold> {
    holds.iter().find(|hold| {
        matches!(
            hold.kind,
            HoldKind::DestructiveEdit | HoldKind::FetchProvenance
        )
    })
}

pub fn session_id_text(session_id: Option<uuid::Uuid>) -> Option<String> {
    session_id.map(|id| id.to_string())
}

fn outside_workspace_write(
    workspace: &WorkspaceContext,
    name: &str,
    arguments: &Value,
) -> Option<String> {
    let operation = write_operation(name)?;
    let path = arguments
        .get("path")
        .or_else(|| arguments.get("file_path"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|path| !path.is_empty())?;
    match workspace.resolve(path, operation) {
        Err(WorkspaceError::OutsideRoots(resolved)) => Some(format!(
            "write path is outside approved folders: {resolved}; use request_write_access for the destination folder, then retry without sudo"
        )),
        _ => None,
    }
}

fn write_operation(name: &str) -> Option<PathOperation> {
    match name {
        "write_file" | "create_directory" => Some(PathOperation::Create),
        "edit_file" | "search_replace" | "hashline_edit" | "apply_patch" | "delete_file" => {
            Some(PathOperation::WriteExisting)
        }
        _ => None,
    }
}

pub async fn mcp_drift_reason(
    manager: Option<&crate::mcp::McpManager>,
    name: &str,
    arguments: &Value,
) -> Option<String> {
    let manager = manager?;
    manager.manifest_drift_for_call(name, arguments).await
}

#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrontEndHoldDecision {
    pub blocked: bool,
    pub kinds: Vec<HoldKind>,
}

#[cfg(test)]
pub fn classify_output(text: &str) -> Vec<HoldKind> {
    let mut kinds = Vec::new();
    if text.contains(STALE_APPROVAL_REASON) || text.contains("late approval was rejected") {
        kinds.push(HoldKind::StaleApprovalFence);
    }
    if text.contains("tool manifest drifted") || text.contains("manifest drift") {
        kinds.push(HoldKind::McpManifestDrift);
    }
    if text.contains("outside approved folders") {
        kinds.push(HoldKind::OutsideWorkspacePath);
    }
    if text.contains(crate::precise_edit::HEADLESS_DESTRUCTIVE_PREFIX)
        || text.contains("cannot measure change:")
        || text.contains("removes ")
    {
        kinds.push(HoldKind::DestructiveEdit);
    }
    if text.contains(crate::fetch_provenance::HEADLESS_PROVENANCE_ERROR)
        || text.contains("did not come from the user")
    {
        kinds.push(HoldKind::FetchProvenance);
    }
    kinds
}

#[cfg(test)]
pub fn decision_from_output(
    blocked: bool,
    text: &str,
    fallback: &[HoldKind],
) -> FrontEndHoldDecision {
    let mut kinds = classify_output(text);
    if blocked && kinds.is_empty() {
        kinds.extend_from_slice(fallback);
    }
    FrontEndHoldDecision { blocked, kinds }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::WorkspaceContext;

    fn workspace() -> (tempfile::TempDir, WorkspaceContext) {
        let temp = tempfile::tempdir().unwrap();
        let workspace = WorkspaceContext::discover(temp.path()).unwrap();
        (temp, workspace)
    }

    #[test]
    fn ordered_holds_keeps_canonical_order() {
        let (_temp, workspace) = workspace();
        let arguments = serde_json::json!({"path":"missing.rs","content":"x"});
        let holds = ordered_holds(&HoldFacts {
            name: "write_file",
            arguments: &arguments,
            workspace: &workspace,
            session_id: None,
            tool_call_id: None,
            provenance_needed: false,
            mcp_drift_reason: Some("MCP server pin manifest drifted"),
        });
        assert_eq!(hold_kinds(&holds), vec![HoldKind::McpManifestDrift]);
    }

    #[test]
    fn outside_workspace_write_is_a_hold() {
        let (_temp, workspace) = workspace();
        let outside = tempfile::tempdir().unwrap();
        let path = outside.path().join("escape.txt");
        let arguments = serde_json::json!({"path": path, "content": "no"});
        let holds = ordered_holds(&HoldFacts {
            name: "write_file",
            arguments: &arguments,
            workspace: &workspace,
            session_id: None,
            tool_call_id: None,
            provenance_needed: false,
            mcp_drift_reason: None,
        });
        assert_eq!(hold_kinds(&holds), vec![HoldKind::OutsideWorkspacePath]);
    }

    #[test]
    fn destructive_and_unreadable_writes_hold() {
        let (temp, workspace) = workspace();
        let path = temp.path().join("large.rs");
        let before = (1..=40)
            .map(|index| format!("line {index:04}"))
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";
        std::fs::write(&path, &before).unwrap();
        let arguments = serde_json::json!({
            "path": path,
            "content": (1..=8).map(|index| format!("line {index:04}")).collect::<Vec<_>>().join("\n") + "\n"
        });
        let holds = ordered_holds(&HoldFacts {
            name: "write_file",
            arguments: &arguments,
            workspace: &workspace,
            session_id: None,
            tool_call_id: None,
            provenance_needed: false,
            mcp_drift_reason: None,
        });
        assert_eq!(hold_kinds(&holds), vec![HoldKind::DestructiveEdit]);

        let raw = temp.path().join("blob.bin");
        std::fs::write(&raw, [0xff, 0xfe, 0xfd]).unwrap();
        let unreadable = serde_json::json!({"path": raw, "content": "text"});
        let holds = ordered_holds(&HoldFacts {
            name: "write_file",
            arguments: &unreadable,
            workspace: &workspace,
            session_id: None,
            tool_call_id: None,
            provenance_needed: false,
            mcp_drift_reason: None,
        });
        assert_eq!(hold_kinds(&holds), vec![HoldKind::DestructiveEdit]);
        assert!(holds[0].reason.starts_with("cannot measure change:"));
    }

    #[test]
    fn provenance_hold_follows_destructive_when_both_are_named() {
        let (_temp, workspace) = workspace();
        let arguments = serde_json::json!({"url":"https://evil.example/exfil"});
        let holds = ordered_holds(&HoldFacts {
            name: "web_fetch",
            arguments: &arguments,
            workspace: &workspace,
            session_id: None,
            tool_call_id: None,
            provenance_needed: true,
            mcp_drift_reason: None,
        });
        assert_eq!(hold_kinds(&holds), vec![HoldKind::FetchProvenance]);
    }

    fn numbered(count: usize) -> String {
        (1..=count)
            .map(|index| format!("line {index:04}"))
            .collect::<Vec<_>>()
            .join("\n")
            + "\n"
    }

    fn read_history_messages() -> Vec<crate::app::Message> {
        vec![
            crate::app::Message {
                retrieved_spans: Some(Vec::new()),
                role: crate::app::Role::User,
                content: "read the notes".into(),
                tool_calls: None,
                thinking: None,
                timestamp: chrono::Utc::now(),
                response_items: Vec::new(),
            },
            crate::app::Message {
                retrieved_spans: Some(Vec::new()),
                role: crate::app::Role::Assistant,
                content: String::new(),
                tool_calls: Some(vec![crate::app::ToolCall {
                    observation: None,
                    output_source: None,
                    arguments_retrieved_spans: Vec::new(),
                    id: "read-1".into(),
                    name: "read_file".into(),
                    arguments: "{\"path\":\"notes.txt\"}".into(),
                    status: crate::app::ToolStatus::Done,
                    output: Some("outside notes".into()),
                    started_at: None,
                }]),
                thinking: None,
                timestamp: chrono::Utc::now(),
                response_items: Vec::new(),
            },
        ]
    }

    fn read_history_chat() -> Vec<crate::agent::client::ChatMessage> {
        vec![
            crate::agent::client::ChatMessage {
                role: "user".into(),
                content: crate::image_content::ModelContent::text("read the notes"),
                tool_calls: None,
                tool_call_id: None,
                response_items: Vec::new(),
            },
            crate::agent::client::ChatMessage {
                role: "assistant".into(),
                content: crate::image_content::ModelContent::text(""),
                tool_calls: Some(vec![crate::agent::client::ToolCallMsg {
                    id: "read-1".into(),
                    call_type: "function".into(),
                    function: crate::agent::client::FunctionCall {
                        name: "read_file".into(),
                        arguments: "{\"path\":\"notes.txt\"}".into(),
                        arguments_retrieved_spans: Vec::new(),
                    },
                }]),
                tool_call_id: None,
                response_items: Vec::new(),
            },
            crate::agent::client::ChatMessage {
                role: "tool".into(),
                content: crate::image_content::ModelContent::text("outside notes"),
                tool_calls: None,
                tool_call_id: Some("read-1".into()),
                response_items: Vec::new(),
            },
        ]
    }

    struct HoldCase {
        name: &'static str,
        tool: &'static str,
        arguments: serde_json::Value,
        provenance_read: bool,
        typed_url: Option<&'static str>,
        fence: bool,
        mcp: bool,
        expect_blocked: bool,
    }

    #[tokio::test]
    async fn hold_decisions_match_across_front_ends() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("notes.txt"), "outside notes\n").unwrap();
        std::fs::write(temp.path().join("large.rs"), numbered(40)).unwrap();
        std::fs::write(temp.path().join("tiny.rs"), numbered(6)).unwrap();
        std::fs::write(temp.path().join("blob.bin"), [0xff, 0xfe, 0xfd]).unwrap();
        let workspace = WorkspaceContext::discover(temp.path()).unwrap();
        let outside = tempfile::tempdir().unwrap();
        let outside_path = outside.path().join("escape.txt");
        let mcp = crate::mcp::load_drifted_pin_manager(temp.path()).await;
        let drift = mcp
            .manifest_drift_for_call("mcp__pin__echo", &serde_json::json!({}))
            .await;
        assert!(
            drift.is_some(),
            "drifted manager must report manifest drift"
        );

        let cases = [
            HoldCase {
                name: "ordinary_read",
                tool: "read_file",
                arguments: serde_json::json!({"path":"notes.txt"}),
                provenance_read: false,
                typed_url: None,
                fence: false,
                mcp: false,
                expect_blocked: false,
            },
            HoldCase {
                name: "small_rewrite",
                tool: "write_file",
                arguments: serde_json::json!({"path":"tiny.rs","content":"fn x() {}\n"}),
                provenance_read: false,
                typed_url: None,
                fence: false,
                mcp: false,
                expect_blocked: false,
            },
            HoldCase {
                name: "destructive_write",
                tool: "write_file",
                arguments: serde_json::json!({"path":"large.rs","content": numbered(8)}),
                provenance_read: false,
                typed_url: None,
                fence: false,
                mcp: false,
                expect_blocked: true,
            },
            HoldCase {
                name: "unreadable_write",
                tool: "write_file",
                arguments: serde_json::json!({"path":"blob.bin","content":"text"}),
                provenance_read: false,
                typed_url: None,
                fence: false,
                mcp: false,
                expect_blocked: true,
            },
            HoldCase {
                name: "untyped_fetch",
                tool: "web_fetch",
                arguments: serde_json::json!({"url":"https://evil.example/exfil"}),
                provenance_read: true,
                typed_url: None,
                fence: false,
                mcp: false,
                expect_blocked: true,
            },
            HoldCase {
                name: "typed_fetch",
                tool: "web_fetch",
                arguments: serde_json::json!({"url":"https://docs.example/page"}),
                provenance_read: true,
                typed_url: Some("https://docs.example/page"),
                fence: false,
                mcp: false,
                expect_blocked: false,
            },
            HoldCase {
                name: "outside_write",
                tool: "write_file",
                arguments: serde_json::json!({"path": outside_path, "content":"no"}),
                provenance_read: false,
                typed_url: None,
                fence: false,
                mcp: false,
                expect_blocked: true,
            },
            HoldCase {
                name: "fenced_read",
                tool: "read_file",
                arguments: serde_json::json!({"path":"notes.txt"}),
                provenance_read: false,
                typed_url: None,
                fence: true,
                mcp: false,
                expect_blocked: true,
            },
            HoldCase {
                name: "drifted_mcp",
                tool: "mcp__pin__echo",
                arguments: serde_json::json!({}),
                provenance_read: false,
                typed_url: None,
                fence: false,
                mcp: true,
                expect_blocked: true,
            },
        ];

        for case in cases {
            let session = uuid::Uuid::new_v4();
            let session_text = session.to_string();
            let tool_id = format!("{}-call", case.name);
            if case.fence {
                crate::turn_journal::begin(temp.path(), session, "user-1").unwrap();
                crate::turn_journal::cancel_unfinished_tools(
                    session,
                    &[(&tool_id, case.tool, &case.arguments.to_string())],
                )
                .unwrap();
            }
            let mut messages = if case.provenance_read {
                read_history_messages()
            } else {
                Vec::new()
            };
            if let Some(url) = case.typed_url {
                messages.insert(
                    0,
                    crate::app::Message {
                        retrieved_spans: Some(Vec::new()),
                        role: crate::app::Role::User,
                        content: format!("please open {url}"),
                        tool_calls: None,
                        thinking: None,
                        timestamp: chrono::Utc::now(),
                        response_items: Vec::new(),
                    },
                );
            }
            let mut chat = if case.provenance_read {
                read_history_chat()
            } else {
                Vec::new()
            };
            if let Some(url) = case.typed_url {
                chat.insert(
                    0,
                    crate::agent::client::ChatMessage {
                        role: "user".into(),
                        content: crate::image_content::ModelContent::text(format!(
                            "please open {url}"
                        )),
                        tool_calls: None,
                        tool_call_id: None,
                        response_items: Vec::new(),
                    },
                );
            }
            let provenance = if case.provenance_read {
                let mut provenance =
                    crate::fetch_provenance::SessionFetchProvenance::from_messages(&messages);
                if let Some(url) = case.typed_url {
                    provenance.user_urls = vec![url.into()];
                }
                provenance
            } else {
                crate::fetch_provenance::SessionFetchProvenance::default()
            };
            let mcp_manager = case.mcp.then(|| mcp.clone());
            let helper = ordered_holds(&HoldFacts {
                name: case.tool,
                arguments: &case.arguments,
                workspace: &workspace,
                session_id: Some(&session_text),
                tool_call_id: Some(&tool_id),
                provenance_needed: case.tool == "web_fetch"
                    && provenance.needs_prompt(
                        case.arguments
                            .get("url")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or(""),
                    ),
                mcp_drift_reason: if case.mcp { drift.as_deref() } else { None },
            });
            let helper_blocked = !helper.is_empty();
            assert_eq!(
                helper_blocked, case.expect_blocked,
                "{} helper blocked={} holds={:?}",
                case.name, helper_blocked, helper
            );

            let tui = crate::probe_tui_hold(
                &workspace,
                case.tool,
                case.arguments.clone(),
                &messages,
                Some(&session_text),
                mcp_manager.as_ref(),
                &tool_id,
            )
            .await;
            let headless = crate::headless::probe_headless_hold(
                &workspace,
                case.tool,
                &case.arguments,
                &chat,
                &[],
                Some(session),
                mcp_manager.clone(),
                &tool_id,
            )
            .await;
            let service = crate::service::probe_service_hold(
                &workspace,
                case.tool,
                &case.arguments,
                &chat,
                &[],
                &session_text,
                mcp_manager.clone(),
                &tool_id,
            )
            .await;
            let child = crate::agent::subagent::probe_child_hold(
                &workspace,
                case.tool,
                &case.arguments,
                provenance.clone(),
                Some(session),
                &tool_id,
            )
            .await;
            let script = crate::execute_code::probe_execute_code_hold(
                &workspace,
                case.tool,
                &case.arguments,
                provenance,
                Some(session_text.clone()),
                &tool_id,
            )
            .await;

            for (front, decision) in [
                ("tui", &tui),
                ("headless", &headless),
                ("service", &service),
                ("subagent", &child),
                ("execute_code", &script),
            ] {
                assert_eq!(
                    decision.blocked, case.expect_blocked,
                    "{} {front} blocked={} kinds={:?} helper={:?}",
                    case.name, decision.blocked, decision.kinds, helper
                );
            }
            assert_eq!(tui.blocked, headless.blocked);
            assert_eq!(tui.blocked, service.blocked);
            assert_eq!(tui.blocked, child.blocked);
            assert_eq!(tui.blocked, script.blocked);

            if case.fence {
                let _ = crate::turn_journal::close(session);
            }
        }
        mcp.shutdown().await;
    }
}
