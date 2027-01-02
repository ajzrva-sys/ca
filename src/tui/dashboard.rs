//! Full-screen agent dashboard and tabbed usage modal.
//!
//! Layout follows the Grok Build dashboard the user asked to match: location
//! header, action row, state groups, dispatch prompt, and a three-tab usage
//! overlay. Live rows are immutable observations of every local pane and child.

use crate::app::AppState;
use crate::tui::selection::truncate_cells;
use chrono::{DateTime, Utc};
use crossterm::event::{KeyCode, KeyModifiers};
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};
use unicode_width::UnicodeWidthStr;

#[derive(Clone, Copy)]
struct DashboardColors {
    accent: Color,
    accent_foreground: Color,
    text: Color,
    muted: Color,
    surface: Color,
    border: Color,
    heading: Color,
    working: Color,
    idle: Color,
    needs_input: Color,
    failed: Color,
}

fn colors(state: &AppState) -> DashboardColors {
    let theme = super::render::palette(state);
    DashboardColors {
        accent: theme.accent,
        accent_foreground: theme.accent_foreground,
        text: theme.text,
        muted: theme.muted,
        surface: theme.surface,
        border: theme.border,
        heading: theme.heading,
        working: theme.state_working,
        idle: theme.state_idle,
        needs_input: theme.state_needs_input,
        failed: theme.state_failed,
    }
}

fn centered_rect(width: u16, height: u16, area: Rect) -> Rect {
    let v = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(area.height.saturating_sub(height) / 2),
            Constraint::Length(height),
            Constraint::Length(area.height.saturating_sub(height) / 2),
        ])
        .split(area);
    Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Length(area.width.saturating_sub(width) / 2),
            Constraint::Length(width),
            Constraint::Length(area.width.saturating_sub(width) / 2),
        ])
        .split(v[1])[1]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UsageTab {
    Context,
    #[default]
    Limit,
    Session,
}

impl UsageTab {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Context => "Context usage",
            Self::Limit => "Usage limit",
            Self::Session => "Session info",
        }
    }

    fn next(self) -> Self {
        match self {
            Self::Context => Self::Limit,
            Self::Limit => Self::Session,
            Self::Session => Self::Context,
        }
    }

    fn previous(self) -> Self {
        match self {
            Self::Context => Self::Session,
            Self::Limit => Self::Context,
            Self::Session => Self::Limit,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageModalState {
    pub tab: UsageTab,
    pub scroll: u16,
    pub context_body: String,
    pub limit_body: String,
    pub session_body: String,
    pub context_percent: Option<u16>,
    pub limit_percent: Option<u8>,
    pub limit_title: String,
    pub limit_reset: Option<String>,
}

impl UsageModalState {
    fn body(&self) -> &str {
        match self.tab {
            UsageTab::Context => &self.context_body,
            UsageTab::Limit => &self.limit_body,
            UsageTab::Session => &self.session_body,
        }
    }

    fn percent(&self) -> Option<u16> {
        match self.tab {
            UsageTab::Context => self.context_percent,
            UsageTab::Limit => self.limit_percent.map(u16::from),
            UsageTab::Session => None,
        }
    }
}

pub(crate) fn context_window_percent(used: u64, window: Option<u64>) -> Option<u16> {
    window.and_then(|limit| {
        if limit == 0 {
            None
        } else {
            Some(
                u16::try_from(used.saturating_mul(100).checked_div(limit).unwrap_or(0))
                    .unwrap_or(u16::MAX),
            )
        }
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DashboardGroup {
    NeedsInput,
    Working,
    Idle,
    Inactive,
}

impl DashboardGroup {
    pub const fn label(self) -> &'static str {
        match self {
            Self::NeedsInput => "Needs attention",
            Self::Working => "Working",
            Self::Idle => "Idle",
            Self::Inactive => "Inactive",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttentionKind {
    Approval,
    Question,
    Failed,
}

impl AttentionKind {
    pub const fn rank(self) -> u8 {
        match self {
            Self::Approval => 0,
            Self::Question => 1,
            Self::Failed => 2,
        }
    }

    pub const fn marker(self) -> &'static str {
        match self {
            Self::Approval => "!",
            Self::Question => "?",
            Self::Failed => "×",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Approval => "Waiting for approval",
            Self::Question => "Waiting for an answer",
            Self::Failed => "Last run failed",
        }
    }

    fn screen_reader_word(self) -> &'static str {
        match self {
            Self::Approval => "approval",
            Self::Question => "question",
            Self::Failed => "failed",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DashboardCursor {
    #[default]
    NewAgent,
    Worktree,
    OpenPrevious,
    Section(DashboardGroup),
    Row {
        group: DashboardGroup,
        index: usize,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DashboardRowSource {
    Current,
    Pane {
        pane_id: crate::panes::PaneId,
        session_id: Option<uuid::Uuid>,
    },
    Child {
        pane_id: crate::panes::PaneId,
        session_id: Option<uuid::Uuid>,
        agent_id: crate::agent::subagent::AgentId,
        parent_turn: uuid::Uuid,
    },
    External {
        identity: crate::dashboard_snapshot::DashboardIdentity,
    },
    Saved {
        storage_key: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DashboardRow {
    pub group: DashboardGroup,
    pub title: String,
    pub subtitle: String,
    pub workspace: String,
    pub age: String,
    pub source: DashboardRowSource,
    pub preview: String,
    pub attention: Option<AttentionKind>,
    pub attention_detail: String,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalChildFocus {
    pub pane_id: crate::panes::PaneId,
    pub session_id: Option<uuid::Uuid>,
    pub agent_id: crate::agent::subagent::AgentId,
    pub parent_turn: uuid::Uuid,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DashboardState {
    pub open: bool,
    pub cursor: DashboardCursor,
    pub list_focus: bool,
    pub collapsed_working: bool,
    pub collapsed_needs_input: bool,
    pub collapsed_idle: bool,
    pub collapsed_inactive: bool,
    pub worktree_next: bool,
    pub now_override: Option<DateTime<Utc>>,
    pub pending_dispatch: Option<String>,
    pub selected_source: Option<DashboardRowSource>,
    pub pending_child_focus: Option<LocalChildFocus>,
    pub external_entries: Vec<crate::dashboard_snapshot::DashboardEntry>,
    pub presence_status: Option<String>,
}

impl Default for DashboardState {
    fn default() -> Self {
        Self {
            open: false,
            cursor: DashboardCursor::NewAgent,
            list_focus: true,
            collapsed_working: false,
            collapsed_needs_input: false,
            collapsed_idle: false,
            collapsed_inactive: true,
            worktree_next: false,
            now_override: None,
            pending_dispatch: None,
            selected_source: None,
            pending_child_focus: None,
            external_entries: Vec::new(),
            presence_status: None,
        }
    }
}

pub fn open(state: &mut AppState) {
    state.dashboard.open = true;
    state.dashboard.cursor = DashboardCursor::NewAgent;
    state.dashboard.selected_source = None;
    state.dashboard.list_focus = true;
    state.dashboard.collapsed_inactive = true;
    state.pager_open = false;
    state.session_picker_open = false;
}

pub fn close(state: &mut AppState) {
    state.dashboard.open = false;
    state.usage_modal = None;
}

fn now(state: &AppState) -> DateTime<Utc> {
    state.dashboard.now_override.unwrap_or_else(Utc::now)
}

pub fn format_age(updated: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let secs = (now - updated).num_seconds().max(0);
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m", secs / 60)
    } else if secs < 86_400 {
        format!("{}h", secs / 3600)
    } else {
        format!("{}d", secs / 86_400)
    }
}

fn workspace_label(path: &str) -> String {
    std::path::Path::new(path)
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .unwrap_or(path)
        .to_string()
}

pub fn shorten_path(path: &str) -> String {
    let path = path.trim_end_matches('/');
    if path.is_empty() {
        return "/".into();
    }
    let parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
    if parts.len() <= 2 {
        return if path.starts_with('/') {
            format!("/{path}", path = parts.join("/"))
        } else {
            parts.join("/")
        };
    }
    let mut out = String::new();
    if path.starts_with('/') {
        out.push('/');
    }
    for (index, part) in parts.iter().enumerate() {
        if index > 0 {
            out.push('/');
        }
        if index + 2 < parts.len() {
            match part.chars().next() {
                Some(ch) => out.push(ch),
                None => out.push('?'),
            }
        } else {
            out.push_str(part);
        }
    }
    out
}

fn current_title(state: &AppState) -> String {
    let title = state.session_name.trim();
    if !title.is_empty() {
        return crate::terminal_text::sanitize_terminal_text(title);
    }
    state
        .messages
        .iter()
        .find(|message| message.role == crate::app::Role::User)
        .map(|message| {
            let line = message.content.lines().next().unwrap_or("").trim();
            crate::terminal_text::sanitize_terminal_text(line)
        })
        .filter(|title| !title.is_empty())
        .unwrap_or_else(|| "Untitled session".into())
}

const MAX_ATTENTION_DETAIL_BYTES: usize = 2048;
const MAX_ATTENTION_SUBTITLE_BYTES: usize = 240;
const MAX_ATTENTION_FIELD_BYTES: usize = 240;
const MAX_ATTENTION_CHOICES: usize = 4;

fn display_attention_text(text: &str, max_bytes: usize) -> String {
    let escaped = crate::approval_display::command_preview(text).replace('\n', " ");
    crate::dashboard_snapshot::bounded_text(&escaped, max_bytes)
}

fn owner_pane<'a>(
    state: &'a AppState,
    entry: &crate::dashboard_snapshot::DashboardEntry,
) -> Option<&'a AppState> {
    if entry.external {
        return None;
    }
    if let Some(deck) = &state.pane_deck {
        deck.pane(state, crate::panes::PaneId::from(entry.identity.pane_id))
    } else if state.pane_id.get() == entry.identity.pane_id {
        Some(state)
    } else {
        None
    }
}

fn approval_target(approval: &crate::app::PendingApproval) -> String {
    let arguments = serde_json::from_str::<serde_json::Value>(&approval.tool_args).ok();
    let raw = if approval.tool_name == "run_command" {
        arguments
            .as_ref()
            .and_then(|arguments| arguments.get("command"))
            .and_then(serde_json::Value::as_str)
    } else if let Some(preview) = approval.email_preview.as_ref() {
        Some(preview.subject.as_str())
    } else {
        arguments.as_ref().and_then(|arguments| {
            ["path", "file_path", "target", "url", "command"]
                .into_iter()
                .find_map(|key| arguments.get(key).and_then(serde_json::Value::as_str))
        })
    }
    .unwrap_or(approval.tool_args.as_str());
    display_attention_text(raw, MAX_ATTENTION_FIELD_BYTES)
}

fn unlock_line(actions: &[crate::app::ApprovalAction]) -> String {
    actions
        .iter()
        .map(|action| match action {
            crate::app::ApprovalAction::RunOnce => "y runs this exact call once",
            crate::app::ApprovalAction::GrantExactRun => "g grants this exact call for this run",
            crate::app::ApprovalAction::ToolAlways => "s allows this tool always",
            crate::app::ApprovalAction::PathAlways => "p allows this path always",
            crate::app::ApprovalAction::EditCommand => "e edits the command",
            crate::app::ApprovalAction::Yolo => "a yolo, a again confirms",
            crate::app::ApprovalAction::AlwaysDeny => "x always denies",
            crate::app::ApprovalAction::Deny => "n denies",
        })
        .collect::<Vec<_>>()
        .join(" · ")
}

fn bound_attention_detail(lines: &[String]) -> String {
    crate::dashboard_snapshot::bounded_text(&lines.join("\n"), MAX_ATTENTION_DETAIL_BYTES)
}

fn approval_detail(pane: &AppState, approval: &crate::app::PendingApproval) -> String {
    let mut lines = vec![
        AttentionKind::Approval.label().to_string(),
        format!("Tool: {}", display_attention_text(&approval.tool_name, 64)),
    ];
    let target = approval_target(approval);
    if !target.is_empty() {
        let label = if approval.tool_name == "run_command" {
            "Command"
        } else {
            "Target"
        };
        lines.push(format!("{label}: {target}"));
    }
    if approval.network_requested {
        lines.push("network requested".into());
    }
    if pane.manual_resolutions.current_privilege().is_some() {
        lines.push("y authorizes once · n denies".into());
    } else if approval.email_preview.is_some() {
        lines.push("y sends exactly once · n denies".into());
    } else {
        lines.push(unlock_line(&crate::app::approval_rows(pane)));
    }
    bound_attention_detail(&lines)
}

fn question_detail(interaction: &crate::interaction::InteractionState) -> String {
    let mut lines = vec![
        AttentionKind::Question.label().to_string(),
        display_attention_text(&interaction.request.question, MAX_ATTENTION_FIELD_BYTES),
    ];
    if let Some(description) = interaction.request.description.as_deref() {
        lines.push(display_attention_text(
            description,
            MAX_ATTENTION_FIELD_BYTES,
        ));
    }
    for choice in interaction
        .request
        .choices
        .iter()
        .take(MAX_ATTENTION_CHOICES)
    {
        let mut line = display_attention_text(&choice.label, MAX_ATTENTION_FIELD_BYTES);
        if let Some(description) = choice.description.as_deref() {
            line.push_str(" — ");
            line.push_str(&display_attention_text(
                description,
                MAX_ATTENTION_FIELD_BYTES,
            ));
        }
        lines.push(line);
    }
    lines.push("Enter confirms the selected choice".into());
    bound_attention_detail(&lines)
}

fn child_approval_detail(child: &crate::agent::subagent::AgentActivitySnapshot) -> String {
    let message = child
        .events
        .iter()
        .rev()
        .find(|event| event.message.contains("approval"))
        .map(|event| event.message.as_str())
        .unwrap_or("approval required");
    let mut lines = vec![AttentionKind::Approval.label().to_string()];
    if let Some(action) = child.current_action.as_deref() {
        lines.push(format!("Tool: {}", display_attention_text(action, 64)));
    }
    lines.push(display_attention_text(message, MAX_ATTENTION_FIELD_BYTES));
    lines.push(unlock_line(&crate::app::child_approval_rows()));
    bound_attention_detail(&lines)
}

fn attention_detail_for_entry(
    state: &AppState,
    entry: &crate::dashboard_snapshot::DashboardEntry,
    kind: AttentionKind,
) -> String {
    match kind {
        AttentionKind::Failed => AttentionKind::Failed.label().into(),
        AttentionKind::Approval if entry.identity.child_id.is_some() => owner_pane(state, entry)
            .and_then(|pane| {
                pane.live_agent_activity
                    .iter()
                    .find(|child| Some(child.id.0) == entry.identity.child_id)
            })
            .map(|child| child_approval_detail(child))
            .unwrap_or_else(|| AttentionKind::Approval.label().into()),
        AttentionKind::Approval => owner_pane(state, entry)
            .and_then(|pane| {
                pane.approval_queue
                    .current()
                    .map(|approval| approval_detail(pane, approval))
            })
            .unwrap_or_else(|| AttentionKind::Approval.label().into()),
        AttentionKind::Question => owner_pane(state, entry)
            .and_then(|pane| pane.interaction.as_ref().map(question_detail))
            .unwrap_or_else(|| {
                bound_attention_detail(&[
                    AttentionKind::Question.label().into(),
                    display_attention_text(&entry.activity, MAX_ATTENTION_FIELD_BYTES),
                ])
            }),
    }
}

fn attention_subtitle(kind: AttentionKind, detail: &str) -> String {
    let specific = detail
        .lines()
        .find(|line| {
            let line = line.trim();
            !line.is_empty() && line != kind.label()
        })
        .unwrap_or("");
    let short = if specific.is_empty() {
        kind.label().to_string()
    } else if specific.starts_with("Tool: ") {
        let tool = specific.trim_start_matches("Tool: ");
        let next = detail
            .lines()
            .skip_while(|line| line.trim() != specific.trim())
            .nth(1)
            .map(str::trim)
            .filter(|line| {
                !line.is_empty()
                    && *line != "network requested"
                    && !line.starts_with("y ")
                    && !line.contains(" · ")
            })
            .unwrap_or("");
        if next.is_empty() {
            format!("{} · {tool}", kind.label())
        } else if let Some(command) = next
            .strip_prefix("Command: ")
            .or_else(|| next.strip_prefix("Target: "))
        {
            format!("{} · {tool} · {command}", kind.label())
        } else {
            format!("{} · {tool} · {next}", kind.label())
        }
    } else {
        format!("{} · {specific}", kind.label())
    };
    crate::dashboard_snapshot::bounded_text(&short, MAX_ATTENTION_SUBTITLE_BYTES)
}

fn current_subtitle(state: &AppState) -> String {
    if state.approval_queue.current().is_some() {
        return AttentionKind::Approval.label().into();
    }
    if state.interaction.is_some() {
        return AttentionKind::Question.label().into();
    }
    if state.turn_lifecycle.is_active() || state.streaming.is_some() {
        return match state.turn_lifecycle.phase {
            crate::activity::ActivityPhase::Sending => "Sending…",
            crate::activity::ActivityPhase::Waiting => "Waiting for response…",
            crate::activity::ActivityPhase::Reasoning => "Thinking…",
            crate::activity::ActivityPhase::Responding => "Responding…",
            crate::activity::ActivityPhase::Tool => "Executing tools…",
            crate::activity::ActivityPhase::Interaction => "Waiting for your input",
            crate::activity::ActivityPhase::Paused => "Paused",
            crate::activity::ActivityPhase::Idle => "Working…",
        }
        .into();
    }
    if state.turn_lifecycle.outcome == crate::activity::TurnOutcome::Failed {
        return AttentionKind::Failed.label().into();
    }
    state
        .messages
        .iter()
        .rev()
        .find(|message| {
            matches!(
                message.role,
                crate::app::Role::Assistant | crate::app::Role::User
            ) && !message.content.trim().is_empty()
        })
        .map(|message| {
            crate::terminal_text::sanitize_terminal_text(
                message.content.lines().next().unwrap_or(""),
            )
        })
        .unwrap_or_default()
}

pub fn build_rows(state: &AppState) -> Vec<DashboardRow> {
    let now = now(state);
    let mut rows = Vec::new();
    let mut entries = crate::dashboard_snapshot::capture_local(state);
    entries.extend(state.dashboard.external_entries.iter().take(512).cloned());
    let live_sessions = entries
        .iter()
        .filter_map(|entry| entry.identity.session_id)
        .collect::<std::collections::HashSet<_>>();
    for entry in entries {
        use crate::dashboard_snapshot::LiveStatus;
        let multiple_panes = state
            .pane_deck
            .as_ref()
            .is_some_and(|deck| deck.ids().len() > 1);
        if !entry.external
            && !multiple_panes
            && entry.identity.session_id.is_none()
            && entry.identity.child_id.is_none()
            && entry.status == LiveStatus::Idle
            && entry.counters.messages == 0
            && entry.counters.active_children == 0
        {
            continue;
        }
        let attention = attention_for_entry(state, &entry);
        let attention_detail = attention
            .map(|kind| attention_detail_for_entry(state, &entry, kind))
            .unwrap_or_default();
        let group = if attention.is_some() {
            DashboardGroup::NeedsInput
        } else {
            match entry.status {
                LiveStatus::NeedsInput => DashboardGroup::NeedsInput,
                LiveStatus::Working => DashboardGroup::Working,
                LiveStatus::Stale | LiveStatus::Unavailable => DashboardGroup::Inactive,
                _ => DashboardGroup::Idle,
            }
        };
        let source = if entry.external {
            DashboardRowSource::External {
                identity: entry.identity.clone(),
            }
        } else if let Some(child) = entry.identity.child_id {
            DashboardRowSource::Child {
                pane_id: entry.identity.pane_id.into(),
                session_id: entry.identity.session_id,
                agent_id: crate::agent::subagent::AgentId(child),
                parent_turn: entry
                    .parent_turn
                    .expect("local children have a parent turn"),
            }
        } else if entry.identity.pane_id == state.pane_id.get() {
            DashboardRowSource::Current
        } else {
            DashboardRowSource::Pane {
                pane_id: entry.identity.pane_id.into(),
                session_id: entry.identity.session_id,
            }
        };
        let current = source == DashboardRowSource::Current;
        rows.push(DashboardRow {
            group,
            title: if current {
                current_title(state)
            } else {
                entry.title
            },
            subtitle: if let Some(kind) = attention {
                attention_subtitle(kind, &attention_detail)
            } else if current {
                current_subtitle(state)
            } else {
                format!("Pane {} · {}", entry.identity.pane_id, entry.activity)
            },
            workspace: workspace_label(&entry.workspace),
            age: format_age(entry.updated_at, now),
            source,
            preview: entry.preview,
            attention,
            attention_detail,
            updated_at: entry.updated_at,
        });
    }
    for summary in &state.session_list {
        if live_sessions.contains(&summary.id) {
            continue;
        }
        let title = if summary.title.trim().is_empty() {
            "Untitled session".into()
        } else {
            crate::terminal_text::sanitize_terminal_text(&summary.title)
        };
        rows.push(DashboardRow {
            group: DashboardGroup::Inactive,
            title,
            subtitle: crate::terminal_text::sanitize_terminal_text(&summary.workspace),
            workspace: workspace_label(&summary.workspace),
            age: format_age(summary.updated_at, now),
            source: DashboardRowSource::Saved {
                storage_key: summary.storage_key.clone(),
            },
            preview: "Saved session · open to view the conversation".into(),
            attention: None,
            attention_detail: String::new(),
            updated_at: summary.updated_at,
        });
    }
    order_attention_rows(&mut rows);
    rows
}

fn pane_for_entry<'a>(
    state: &'a AppState,
    entry: &crate::dashboard_snapshot::DashboardEntry,
) -> Option<&'a AppState> {
    if entry.external || entry.identity.child_id.is_some() {
        return None;
    }
    if let Some(deck) = &state.pane_deck {
        deck.pane(state, crate::panes::PaneId::from(entry.identity.pane_id))
    } else if state.pane_id.get() == entry.identity.pane_id {
        Some(state)
    } else {
        None
    }
}

fn attention_for_entry(
    state: &AppState,
    entry: &crate::dashboard_snapshot::DashboardEntry,
) -> Option<AttentionKind> {
    use crate::dashboard_snapshot::LiveStatus;
    if entry.identity.child_id.is_some() || entry.external {
        return match entry.status {
            LiveStatus::NeedsInput if entry.identity.child_id.is_some() && !entry.external => {
                Some(AttentionKind::Approval)
            }
            LiveStatus::NeedsInput => Some(AttentionKind::Question),
            LiveStatus::Failed => Some(AttentionKind::Failed),
            _ => None,
        };
    }
    match entry.status {
        LiveStatus::NeedsInput => Some(
            if pane_for_entry(state, entry)
                .is_some_and(|pane| pane.approval_queue.current().is_some())
            {
                AttentionKind::Approval
            } else {
                AttentionKind::Question
            },
        ),
        LiveStatus::Failed => Some(AttentionKind::Failed),
        _ => None,
    }
}

fn order_attention_rows(rows: &mut [DashboardRow]) {
    let slots: Vec<usize> = rows
        .iter()
        .enumerate()
        .filter(|(_, row)| row.attention.is_some())
        .map(|(index, _)| index)
        .collect();
    if slots.len() < 2 {
        return;
    }
    let mut ranked = slots.clone();
    ranked.sort_by(|&left, &right| {
        let (Some(left_kind), Some(right_kind)) = (rows[left].attention, rows[right].attention)
        else {
            return std::cmp::Ordering::Equal;
        };
        left_kind
            .rank()
            .cmp(&right_kind.rank())
            .then(rows[left].updated_at.cmp(&rows[right].updated_at))
            .then(left.cmp(&right))
    });
    let ordered: Vec<DashboardRow> = ranked
        .into_iter()
        .map(|index| rows[index].clone())
        .collect();
    for (slot, row) in slots.into_iter().zip(ordered) {
        rows[slot] = row;
    }
}

fn group_collapsed(state: &AppState, group: DashboardGroup) -> bool {
    match group {
        DashboardGroup::NeedsInput => state.dashboard.collapsed_needs_input,
        DashboardGroup::Working => state.dashboard.collapsed_working,
        DashboardGroup::Idle => state.dashboard.collapsed_idle,
        DashboardGroup::Inactive => state.dashboard.collapsed_inactive,
    }
}

fn set_group_collapsed(state: &mut AppState, group: DashboardGroup, collapsed: bool) {
    match group {
        DashboardGroup::NeedsInput => state.dashboard.collapsed_needs_input = collapsed,
        DashboardGroup::Working => state.dashboard.collapsed_working = collapsed,
        DashboardGroup::Idle => state.dashboard.collapsed_idle = collapsed,
        DashboardGroup::Inactive => state.dashboard.collapsed_inactive = collapsed,
    }
}

fn toggle_group(state: &mut AppState, group: DashboardGroup) {
    let collapsed = group_collapsed(state, group);
    set_group_collapsed(state, group, !collapsed);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NavItem {
    NewAgent,
    Worktree,
    OpenPrevious,
    Section(DashboardGroup),
    Row { group: DashboardGroup, index: usize },
}

fn nav_items(state: &AppState, rows: &[DashboardRow]) -> Vec<NavItem> {
    let mut items = vec![NavItem::NewAgent, NavItem::Worktree];
    if state.has_previous_sessions() {
        items.push(NavItem::OpenPrevious);
    }
    for group in [
        DashboardGroup::NeedsInput,
        DashboardGroup::Working,
        DashboardGroup::Idle,
        DashboardGroup::Inactive,
    ] {
        let count = rows.iter().filter(|row| row.group == group).count();
        if count == 0 {
            continue;
        }
        items.push(NavItem::Section(group));
        if group_collapsed(state, group) {
            continue;
        }
        for index in 0..count {
            items.push(NavItem::Row { group, index });
        }
    }
    items
}

fn cursor_from_nav(item: NavItem) -> DashboardCursor {
    match item {
        NavItem::NewAgent => DashboardCursor::NewAgent,
        NavItem::Worktree => DashboardCursor::Worktree,
        NavItem::OpenPrevious => DashboardCursor::OpenPrevious,
        NavItem::Section(group) => DashboardCursor::Section(group),
        NavItem::Row { group, index } => DashboardCursor::Row { group, index },
    }
}

fn nav_from_cursor(cursor: DashboardCursor) -> NavItem {
    match cursor {
        DashboardCursor::NewAgent => NavItem::NewAgent,
        DashboardCursor::Worktree => NavItem::Worktree,
        DashboardCursor::OpenPrevious => NavItem::OpenPrevious,
        DashboardCursor::Section(group) => NavItem::Section(group),
        DashboardCursor::Row { group, index } => NavItem::Row { group, index },
    }
}

fn move_cursor(state: &mut AppState, delta: isize) {
    let rows = build_rows(state);
    let items = nav_items(state, &rows);
    if items.is_empty() {
        state.dashboard.cursor = DashboardCursor::NewAgent;
        return;
    }
    let current = selected_cursor(state, &rows)
        .map(nav_from_cursor)
        .unwrap_or_else(|| nav_from_cursor(state.dashboard.cursor));
    let index = items.iter().position(|item| *item == current).unwrap_or(0);
    let next = if delta < 0 {
        index.saturating_sub(delta.unsigned_abs())
    } else {
        (index + delta as usize).min(items.len().saturating_sub(1))
    };
    state.dashboard.cursor = cursor_from_nav(items[next]);
    state.dashboard.selected_source =
        row_for_cursor(&rows, state.dashboard.cursor).map(|row| row.source.clone());
}

fn row_for_cursor(rows: &[DashboardRow], cursor: DashboardCursor) -> Option<&DashboardRow> {
    let DashboardCursor::Row { group, index } = cursor else {
        return None;
    };
    rows.iter().filter(|row| row.group == group).nth(index)
}

fn selected_cursor(state: &AppState, rows: &[DashboardRow]) -> Option<DashboardCursor> {
    let source = state.dashboard.selected_source.as_ref()?;
    let row = rows.iter().find(|row| &row.source == source)?;
    let index = rows
        .iter()
        .filter(|candidate| candidate.group == row.group)
        .position(|candidate| &candidate.source == source)?;
    Some(DashboardCursor::Row {
        group: row.group,
        index,
    })
}

#[cfg(test)]
fn meter(percent: u8, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    let filled = (u16::from(percent) as usize * width / 100).min(width);
    format!("{}{}", "█".repeat(filled), "░".repeat(width - filled))
}

fn location_label(state: &AppState) -> String {
    let path = shorten_path(&state.cwd);
    match state
        .status_git_branch
        .as_deref()
        .filter(|branch| !branch.is_empty())
    {
        Some(branch) => format!("{branch} {path}"),
        None => path,
    }
}

pub(super) fn render_with_version_label(
    frame: &mut ratatui::Frame,
    area: Rect,
    state: &AppState,
    version_label: &str,
) {
    let theme = colors(state);
    frame.render_widget(
        Block::default().style(Style::default().bg(theme.surface).fg(theme.text)),
        area,
    );
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(4),
            Constraint::Length(3),
            Constraint::Length(1),
        ])
        .split(area);

    render_header(frame, chunks[0], state, version_label);
    render_actions(frame, chunks[1], state);
    render_roster(frame, chunks[2], state);
    render_dispatch(frame, chunks[3], state);
    render_footer(frame, chunks[4], state);
    if state.usage_modal.is_some() {
        render_usage_modal(frame, area, state);
    }
}

fn render_header(frame: &mut ratatui::Frame, area: Rect, state: &AppState, version_label: &str) {
    if area.height == 0 {
        return;
    }
    let theme = colors(state);
    let rows = build_rows(state);
    let working = rows
        .iter()
        .filter(|row| row.group == DashboardGroup::Working)
        .count();
    let attention = rows.iter().filter(|row| row.attention.is_some()).count();
    let left = format!(
        "{version_label} │ {}  [Choose Ctrl+l]",
        location_label(state)
    );
    let right = match (attention, working) {
        (0, 0) => String::new(),
        (0, working) => format!(":: {working} working"),
        (attention, 0) => format!("! {attention} attention"),
        (attention, working) => format!("! {attention} attention  :: {working} working"),
    };
    let right_color = if attention == 0 {
        theme.working
    } else {
        theme.needs_input
    };
    let left = truncate_cells(&left, area.width as usize);
    let right = truncate_cells(&right, area.width as usize);
    let gap = area
        .width
        .saturating_sub(UnicodeWidthStr::width(left.as_str()) as u16)
        .saturating_sub(UnicodeWidthStr::width(right.as_str()) as u16);
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(left, Style::default().fg(theme.text)),
            Span::raw(" ".repeat(gap as usize)),
            Span::styled(right, Style::default().fg(right_color)),
        ])),
        area,
    );
}

fn action_style(state: &AppState, cursor: DashboardCursor, theme: DashboardColors) -> Style {
    if state.dashboard.cursor == cursor {
        Style::default()
            .fg(theme.accent_foreground)
            .bg(theme.accent)
    } else {
        Style::default().fg(theme.muted)
    }
}

fn render_actions(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    if area.height == 0 {
        return;
    }
    let theme = colors(state);
    let new_label = if state.dashboard.worktree_next {
        "+ New Agent in Worktree"
    } else {
        "+ New Agent"
    };
    let worktree_label = if state.dashboard.worktree_next {
        "Disable Worktree"
    } else {
        "Worktree Ctrl+w"
    };
    let previous = if state.has_previous_sessions() {
        "Open Previous /resume"
    } else {
        ""
    };
    let left = Line::from(vec![
        Span::styled(
            format!(" {new_label} "),
            action_style(state, DashboardCursor::NewAgent, theme),
        ),
        Span::raw("  "),
        Span::styled(
            previous,
            action_style(state, DashboardCursor::OpenPrevious, theme),
        ),
    ]);
    let right = Span::styled(
        format!(" {worktree_label} "),
        action_style(state, DashboardCursor::Worktree, theme),
    );
    let left_width = left.width() as u16;
    let right_width = UnicodeWidthStr::width(right.content.as_ref()) as u16;
    let gap = area
        .width
        .saturating_sub(left_width)
        .saturating_sub(right_width);
    let mut spans = left.spans;
    spans.push(Span::raw(" ".repeat(gap as usize)));
    spans.push(right);
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn render_roster(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    if area.width < 90 || build_rows(state).is_empty() {
        render_roster_list(frame, area, state);
        return;
    }
    let columns = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(55), Constraint::Percentage(45)])
        .split(area);
    render_roster_list(frame, columns[0], state);
    let rows = build_rows(state);
    let cursor = selected_cursor(state, &rows).unwrap_or(state.dashboard.cursor);
    let row = row_for_cursor(&rows, cursor);
    let preview = row
        .map(|row| {
            if !row.attention_detail.is_empty() {
                row.attention_detail.as_str()
            } else {
                row.preview.as_str()
            }
        })
        .filter(|text| !text.is_empty())
        .unwrap_or("Select a session or agent to preview its latest activity");
    let preview = if state.screen_reader {
        row.and_then(|row| row.attention)
            .map(|kind| format!("{}\n{preview}", kind.screen_reader_word()))
            .unwrap_or_else(|| preview.to_string())
    } else {
        preview.to_string()
    };
    let title = row.map(|row| row.title.as_str()).unwrap_or("Preview");
    frame.render_widget(
        Paragraph::new(preview)
            .wrap(Wrap { trim: false })
            .block(
                Block::default()
                    .title(truncate_cells(
                        title,
                        columns[1].width.saturating_sub(4) as usize,
                    ))
                    .borders(Borders::ALL),
            )
            .style(Style::default().fg(colors(state).text)),
        columns[1],
    );
}

fn render_roster_list(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    let theme = colors(state);
    let rows = build_rows(state);
    let mut lines = Vec::new();
    for group in [
        DashboardGroup::NeedsInput,
        DashboardGroup::Working,
        DashboardGroup::Idle,
        DashboardGroup::Inactive,
    ] {
        let group_rows: Vec<&DashboardRow> = rows.iter().filter(|row| row.group == group).collect();
        if group_rows.is_empty() {
            continue;
        }
        let collapsed = group_collapsed(state, group);
        let marker = if collapsed { "▸" } else { "▾" };
        let selected = state.dashboard.cursor == DashboardCursor::Section(group);
        let header = format!(" {marker} {} {} ", group.label(), group_rows.len());
        let header_width = UnicodeWidthStr::width(header.as_str()) as u16;
        let rule = "─".repeat(area.width.saturating_sub(header_width).saturating_sub(1) as usize);
        let style = if selected {
            Style::default()
                .fg(theme.accent_foreground)
                .bg(theme.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
                .fg(theme.heading)
                .add_modifier(Modifier::BOLD)
        };
        lines.push(Line::from(vec![
            Span::styled(header, style),
            Span::styled(rule, Style::default().fg(theme.border)),
        ]));
        if collapsed {
            continue;
        }
        for (index, row) in group_rows.into_iter().enumerate() {
            let selected = if let Some(source) = &state.dashboard.selected_source {
                &row.source == source
            } else {
                state.dashboard.cursor == DashboardCursor::Row { group, index }
            };
            let (icon, icon_color) = if let Some(kind) = row.attention {
                let marker = if state.screen_reader {
                    kind.screen_reader_word()
                } else {
                    kind.marker()
                };
                let color = match kind {
                    AttentionKind::Failed => theme.failed,
                    AttentionKind::Approval | AttentionKind::Question => theme.needs_input,
                };
                (marker, color)
            } else {
                match group {
                    DashboardGroup::NeedsInput => ("!", theme.accent),
                    DashboardGroup::Working => ("::", theme.working),
                    DashboardGroup::Idle => ("○", theme.idle),
                    DashboardGroup::Inactive => ("◇", theme.muted),
                }
            };
            let prefix = if selected { "▌" } else { " " };
            let title = format!("{icon} {} · {}", row.title, row.workspace);
            let age = row.age.clone();
            let row_width = area.width as usize;
            let age_width = UnicodeWidthStr::width(age.as_str());
            let title = truncate_cells(&title, row_width.saturating_sub(age_width + 3));
            let gap = " ".repeat(
                row_width
                    .saturating_sub(1)
                    .saturating_sub(UnicodeWidthStr::width(title.as_str()))
                    .saturating_sub(age_width),
            );
            let row_style = if selected {
                Style::default()
                    .fg(theme.accent_foreground)
                    .bg(theme.accent)
            } else {
                Style::default().fg(theme.text)
            };
            lines.push(Line::from(vec![
                Span::styled(prefix, Style::default().fg(theme.accent)),
                Span::styled(
                    format!("{title}{gap}{age}"),
                    row_style.fg(if selected {
                        theme.accent_foreground
                    } else {
                        icon_color
                    }),
                ),
            ]));
            if !row.subtitle.is_empty() {
                let subtitle = if state.screen_reader {
                    if let Some(kind) = row.attention {
                        format!("   {} · {}", kind.screen_reader_word(), row.subtitle)
                    } else {
                        format!("   {}", row.subtitle)
                    }
                } else {
                    format!("   {}", row.subtitle)
                };
                let subtitle = truncate_cells(&subtitle, row_width);
                lines.push(Line::from(Span::styled(
                    subtitle,
                    if selected {
                        Style::default()
                            .fg(theme.accent_foreground)
                            .bg(theme.accent)
                    } else {
                        Style::default().fg(theme.muted)
                    },
                )));
            }
        }
    }
    if lines.is_empty() {
        lines.push(Line::from(Span::styled(
            "  No sessions yet · type a prompt to dispatch a new agent",
            Style::default().fg(theme.muted),
        )));
    }
    let visible = area.height as usize;
    let offset = match state.dashboard.cursor {
        DashboardCursor::Section(_) | DashboardCursor::Row { .. } => lines
            .len()
            .saturating_sub(visible)
            .min(lines.len().saturating_sub(1)),
        _ => 0,
    };
    let window: Vec<Line> = lines.into_iter().skip(offset).take(visible).collect();
    frame.render_widget(Paragraph::new(window), area);
}

fn approval_label(state: &AppState) -> &'static str {
    match state.approval {
        crate::app::ApprovalMode::RunEverything => "yolo",
        crate::app::ApprovalMode::AutoReview => "auto-review",
        crate::app::ApprovalMode::Allowlist => "allowlist",
    }
}

fn render_dispatch(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    let theme = colors(state);
    let focused = !state.dashboard.list_focus && state.usage_modal.is_none();
    let border = if focused { theme.accent } else { theme.border };
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(border));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.height == 0 {
        return;
    }
    let model = state
        .current_model
        .as_ref()
        .map(|model| model.display_name.as_str())
        .unwrap_or("ca");
    let badge = format!("{model} · {}", approval_label(state));
    let prompt = if state.input.is_empty() {
        Line::from(vec![
            Span::styled(
                "> ",
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("Dispatch a new agent", Style::default().fg(theme.muted)),
        ])
    } else {
        Line::from(vec![
            Span::styled(
                "> ",
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                truncate_cells(
                    &state.input.replace('\n', " "),
                    inner.width.saturating_sub(2) as usize,
                ),
                Style::default().fg(theme.text),
            ),
        ])
    };
    frame.render_widget(Paragraph::new(prompt), inner);
    if inner.width > 4 {
        let badge_width = UnicodeWidthStr::width(badge.as_str()) as u16;
        let x = inner
            .x
            .saturating_add(inner.width.saturating_sub(badge_width));
        let y = area.y.saturating_add(area.height.saturating_sub(1));
        frame.render_widget(
            Paragraph::new(Span::styled(badge, Style::default().fg(theme.muted))),
            Rect::new(x, y, badge_width.min(inner.width), 1),
        );
    }
}

fn dashboard_footer(cursor: DashboardCursor, width: u16) -> &'static str {
    let narrow = width < 90;
    match (narrow, cursor) {
        (false, DashboardCursor::Section(_)) => {
            "Enter:collapse  |  Ctrl+N next attention  |  Esc:New Agent  |  Ctrl+.:shortcuts"
        }
        (false, DashboardCursor::Row { .. }) => {
            "Enter:open  |  Ctrl+N next attention  |  Esc:New Agent  |  Ctrl+.:shortcuts"
        }
        (false, DashboardCursor::Worktree) => {
            "Enter:toggle worktree  |  Ctrl+N next attention  |  Esc:New Agent  |  Ctrl+.:shortcuts"
        }
        (false, DashboardCursor::OpenPrevious) => {
            "Enter:open previous  |  Ctrl+N next attention  |  Esc:New Agent  |  Ctrl+.:shortcuts"
        }
        (false, DashboardCursor::NewAgent) => {
            "Enter:new session  |  Ctrl+N next attention  |  Esc:close  |  Ctrl+.:shortcuts"
        }
        (true, DashboardCursor::Section(_)) => "Enter collapse · Ctrl+N next · Esc",
        (true, DashboardCursor::Row { .. }) => "Enter open · Ctrl+N next · Esc",
        (true, DashboardCursor::Worktree) => "Enter worktree · Ctrl+N next · Esc",
        (true, DashboardCursor::OpenPrevious) => "Enter previous · Ctrl+N next · Esc",
        (true, DashboardCursor::NewAgent) => "Enter new · Ctrl+N next · Esc close",
    }
}

fn render_footer(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    if area.height == 0 {
        return;
    }
    let theme = colors(state);
    let text = dashboard_footer(state.dashboard.cursor, area.width);
    frame.render_widget(
        Paragraph::new(Span::styled(
            state.dashboard.presence_status.as_deref().unwrap_or(text),
            Style::default().fg(theme.muted),
        )),
        area,
    );
}

pub fn render_usage_modal(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    let Some(modal) = state.usage_modal.as_ref() else {
        return;
    };
    let theme = colors(state);
    let width = 88.min(area.width.saturating_sub(6)).max(40);
    let height = 22.min(area.height.saturating_sub(4)).max(12);
    let modal_area = centered_rect(width, height, area);
    frame.render_widget(Clear, modal_area);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.border))
        .style(Style::default().bg(theme.surface));
    let inner = block.inner(modal_area);
    frame.render_widget(block, modal_area);
    if inner.height < 4 {
        return;
    }
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(3),
            Constraint::Length(1),
        ])
        .split(inner);

    let mut tabs = Vec::new();
    for tab in [UsageTab::Context, UsageTab::Limit, UsageTab::Session] {
        let style = if tab == modal.tab {
            Style::default().fg(theme.text).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(theme.muted)
        };
        if !tabs.is_empty() {
            tabs.push(Span::raw("  "));
        }
        tabs.push(Span::styled(tab.label(), style));
    }
    let close = "[x]";
    let tab_line = Line::from(tabs);
    let tab_width = tab_line.width() as u16;
    let close_width = UnicodeWidthStr::width(close) as u16;
    let gap = chunks[0]
        .width
        .saturating_sub(tab_width)
        .saturating_sub(close_width);
    let mut spans = tab_line.spans;
    spans.push(Span::raw(" ".repeat(gap as usize)));
    spans.push(Span::styled(close, Style::default().fg(theme.muted)));
    frame.render_widget(Paragraph::new(Line::from(spans)), chunks[0]);
    frame.render_widget(
        Paragraph::new(Span::styled(
            "─".repeat(chunks[1].width as usize),
            Style::default().fg(theme.border),
        )),
        chunks[1],
    );

    let mut body_lines = Vec::new();
    let percent = modal.percent();
    let limit_tab = modal.tab == UsageTab::Limit;
    let title = if limit_tab {
        Some(if modal.limit_title.is_empty() {
            "Usage limit".to_string()
        } else {
            modal.limit_title.clone()
        })
    } else if percent.is_some() && modal.tab == UsageTab::Context {
        Some("Context window".to_string())
    } else {
        None
    };
    if let Some(title) = title {
        body_lines.push(Line::from(Span::styled(
            title,
            Style::default().fg(theme.text).add_modifier(Modifier::BOLD),
        )));
    }
    if let Some(percent) = percent {
        let label = format!("{percent}%");
        let label_width = UnicodeWidthStr::width(label.as_str()) as u16;
        let bar_width = chunks[2]
            .width
            .saturating_sub(label_width.saturating_add(2)) as usize;
        let shown = percent.min(100);
        let filled = (usize::from(shown) * bar_width / 100).min(bar_width);
        let mut bar_spans = Vec::new();
        if filled > 0 {
            bar_spans.push(Span::styled(
                "█".repeat(filled),
                Style::default().fg(theme.accent),
            ));
        }
        if bar_width > filled {
            bar_spans.push(Span::styled(
                "─".repeat(bar_width - filled),
                Style::default().fg(theme.muted),
            ));
        }
        bar_spans.push(Span::raw("  "));
        bar_spans.push(Span::styled(label, Style::default().fg(theme.text)));
        body_lines.push(Line::from(bar_spans));
    }
    if limit_tab {
        if let Some(reset) = modal.limit_reset.as_ref() {
            body_lines.push(Line::from(Span::styled(
                reset.clone(),
                Style::default().fg(theme.muted),
            )));
        }
    }
    if limit_tab || percent.is_some() {
        body_lines.push(Line::from(""));
    }
    let scroll = modal.scroll as usize;
    let detail_style = if modal.tab == UsageTab::Limit {
        Style::default().fg(theme.muted)
    } else {
        Style::default().fg(theme.text)
    };
    for line in modal.body().lines().skip(scroll) {
        body_lines.push(Line::from(Span::styled(
            crate::terminal_text::sanitize_terminal_text(line),
            detail_style,
        )));
    }
    frame.render_widget(
        Paragraph::new(body_lines).wrap(Wrap { trim: false }),
        chunks[2],
    );
    frame.render_widget(
        Paragraph::new(Span::styled(
            "Tab switch  |  ↑/↓ scroll  |  Esc close",
            Style::default().fg(theme.muted),
        ))
        .alignment(Alignment::Center),
        chunks[3],
    );
}

pub fn handle_usage_modal(state: &mut AppState, code: KeyCode, modifiers: KeyModifiers) -> bool {
    let Some(modal) = state.usage_modal.as_mut() else {
        return false;
    };
    match (modifiers, code) {
        (KeyModifiers::NONE, KeyCode::Esc) | (KeyModifiers::NONE, KeyCode::Char('x')) => {
            state.usage_modal = None;
        }
        (KeyModifiers::NONE, KeyCode::Tab) => {
            modal.tab = modal.tab.next();
            modal.scroll = 0;
        }
        (KeyModifiers::SHIFT, KeyCode::BackTab) | (KeyModifiers::SHIFT, KeyCode::Tab) => {
            modal.tab = modal.tab.previous();
            modal.scroll = 0;
        }
        (KeyModifiers::NONE, KeyCode::Up) => {
            modal.scroll = modal.scroll.saturating_sub(1);
        }
        (KeyModifiers::NONE, KeyCode::Down) => {
            modal.scroll = modal.scroll.saturating_add(1);
        }
        (KeyModifiers::NONE, KeyCode::PageUp) => {
            modal.scroll = modal.scroll.saturating_sub(8);
        }
        (KeyModifiers::NONE, KeyCode::PageDown) => {
            modal.scroll = modal.scroll.saturating_add(8);
        }
        _ => {}
    }
    true
}

fn insert_dispatch_char(state: &mut AppState, character: char) {
    state.dashboard.list_focus = false;
    if state.input_cursor > state.input.len() {
        state.input_cursor = state.input.len();
    }
    state.input.insert(state.input_cursor, character);
    state.input_cursor += character.len_utf8();
}

fn activate_cursor(state: &mut AppState) {
    let rows = build_rows(state);
    if state.dashboard.selected_source.is_some() && selected_cursor(state, &rows).is_none() {
        state.dashboard.selected_source = None;
        state.dashboard.cursor = DashboardCursor::NewAgent;
        state.status_message = Some("Selected activity is no longer available".into());
        return;
    }
    match selected_cursor(state, &rows).unwrap_or(state.dashboard.cursor) {
        DashboardCursor::NewAgent => {
            if state.input.trim().is_empty() {
                state.pending_input_action = Some(crate::tui::commands::InputAction::NewSession);
                close(state);
            } else {
                dispatch_prompt(state);
            }
        }
        DashboardCursor::Worktree => {
            state.dashboard.worktree_next = !state.dashboard.worktree_next;
            state.status_message = Some(if state.dashboard.worktree_next {
                "Worktree mode on · the next new session uses an isolated Git worktree".into()
            } else {
                "Worktree mode off".into()
            });
        }
        DashboardCursor::OpenPrevious => {
            if state.has_previous_sessions() {
                state.session_picker_view = crate::app::SessionPickerView::Active;
                state.selected_session_idx = 0;
                state.session_filter.clear();
                state.session_picker_error = None;
                state.session_picker_busy = false;
                state.session_picker_open = true;
            } else {
                state.status_message = Some("No previous sessions".into());
            }
        }
        DashboardCursor::Section(group) => toggle_group(state, group),
        DashboardCursor::Row { group, index } => {
            if let Some(row) = rows.iter().filter(|row| row.group == group).nth(index) {
                match &row.source {
                    DashboardRowSource::Current => close(state),
                    DashboardRowSource::Pane {
                        pane_id,
                        session_id,
                    } => {
                        let valid = state
                            .pane_deck
                            .as_ref()
                            .and_then(|deck| deck.pane(state, *pane_id))
                            .is_some_and(|pane| {
                                pane.current_session.as_ref().map(|session| session.id)
                                    == *session_id
                            });
                        if valid {
                            state.pane_request = Some(crate::panes::PaneRequest::Focus(*pane_id));
                            close(state);
                        } else {
                            state.status_message =
                                Some("Selected pane is no longer available".into());
                        }
                    }
                    DashboardRowSource::Child {
                        pane_id,
                        session_id,
                        agent_id,
                        parent_turn,
                    } => {
                        state.dashboard.pending_child_focus = Some(LocalChildFocus {
                            pane_id: *pane_id,
                            session_id: *session_id,
                            agent_id: *agent_id,
                            parent_turn: *parent_turn,
                        });
                        close(state);
                    }
                    DashboardRowSource::External { .. } => state.status_message = Some(
                        "External status only · open the owning terminal to control this session"
                            .into(),
                    ),
                    DashboardRowSource::Saved { storage_key } => {
                        state.pending_input_action = Some(
                            crate::tui::commands::InputAction::LoadSession(storage_key.clone()),
                        );
                        close(state);
                    }
                }
            }
        }
    }
}

fn dispatch_prompt(state: &mut AppState) {
    let prompt = state.input.trim().to_string();
    if prompt.is_empty() {
        return;
    }
    state.input.clear();
    state.input_cursor = 0;
    let has_content = !state.messages.is_empty()
        || state
            .current_session
            .as_ref()
            .is_some_and(|session| !session.messages.is_empty());
    close(state);
    if has_content {
        state.dashboard.pending_dispatch = Some(prompt);
        state.pending_input_action = Some(crate::tui::commands::InputAction::NewSession);
    } else {
        state.input = prompt;
        state.input_cursor = state.input.len();
        state.pending_composer_submit = true;
    }
}

pub fn jump_to_next_attention(state: &mut AppState) {
    let was_open = state.dashboard.open;
    let rows = build_rows(state);
    let attention: Vec<&DashboardRow> = rows.iter().filter(|row| row.attention.is_some()).collect();
    if attention.is_empty() {
        if !was_open {
            open(state);
        }
        state.status_message = Some("No session needs attention".into());
        return;
    }
    let current = if was_open {
        if let Some(source) = &state.dashboard.selected_source {
            attention.iter().position(|row| &row.source == source)
        } else if let DashboardCursor::Row {
            group: DashboardGroup::NeedsInput,
            index,
        } = state.dashboard.cursor
        {
            attention.get(index).map(|_| index)
        } else {
            None
        }
    } else {
        attention
            .iter()
            .position(|row| matches!(row.source, DashboardRowSource::Current))
    };
    let next = current
        .map(|index| (index + 1) % attention.len())
        .unwrap_or(0);
    let source = attention[next].source.clone();
    let notice = format!(
        "{} · {}",
        attention[next].title,
        attention[next]
            .attention
            .map(AttentionKind::label)
            .unwrap_or("Needs attention")
    );
    if !was_open {
        open(state);
    }
    set_group_collapsed(state, DashboardGroup::NeedsInput, false);
    state.dashboard.list_focus = true;
    state.dashboard.cursor = DashboardCursor::Row {
        group: DashboardGroup::NeedsInput,
        index: next,
    };
    state.dashboard.selected_source = Some(source);
    state.status_message = Some(notice);
}

pub fn handle(state: &mut AppState, code: KeyCode, modifiers: KeyModifiers) -> bool {
    if state.usage_modal.is_some() {
        return handle_usage_modal(state, code, modifiers);
    }
    if modifiers.contains(KeyModifiers::CONTROL)
        && !modifiers.contains(KeyModifiers::ALT)
        && matches!(code, KeyCode::Char('n') | KeyCode::Char('N'))
    {
        jump_to_next_attention(state);
        return true;
    }
    if modifiers.contains(KeyModifiers::CONTROL) && matches!(code, KeyCode::Char('\\')) {
        close(state);
        return true;
    }
    if modifiers.contains(KeyModifiers::CONTROL) && matches!(code, KeyCode::Char('w')) {
        state.dashboard.cursor = DashboardCursor::Worktree;
        state.dashboard.selected_source = None;
        activate_cursor(state);
        return true;
    }
    if modifiers.contains(KeyModifiers::CONTROL) && matches!(code, KeyCode::Char('l')) {
        state.status_message = Some("Use /workspace to choose another directory".into());
        return true;
    }
    if modifiers.contains(KeyModifiers::CONTROL) && matches!(code, KeyCode::Char('u')) {
        state.input.clear();
        state.input_cursor = 0;
        return true;
    }

    match (modifiers, code) {
        (KeyModifiers::NONE, KeyCode::Esc) => {
            if !state.input.is_empty() {
                state.input.clear();
                state.input_cursor = 0;
                return true;
            }
            if !matches!(state.dashboard.cursor, DashboardCursor::NewAgent) {
                state.dashboard.cursor = DashboardCursor::NewAgent;
                state.dashboard.selected_source = None;
                state.dashboard.list_focus = true;
                return true;
            }
            close(state);
            true
        }
        (KeyModifiers::NONE, KeyCode::Tab) => {
            state.dashboard.list_focus = !state.dashboard.list_focus;
            true
        }
        (KeyModifiers::NONE, KeyCode::Up) | (KeyModifiers::NONE, KeyCode::Char('k'))
            if state.dashboard.list_focus || state.input.is_empty() =>
        {
            state.dashboard.list_focus = true;
            move_cursor(state, -1);
            true
        }
        (KeyModifiers::NONE, KeyCode::Down) | (KeyModifiers::NONE, KeyCode::Char('j'))
            if state.dashboard.list_focus || state.input.is_empty() =>
        {
            state.dashboard.list_focus = true;
            move_cursor(state, 1);
            true
        }
        (KeyModifiers::NONE, KeyCode::Left) | (KeyModifiers::NONE, KeyCode::Char('h'))
            if state.dashboard.list_focus =>
        {
            match state.dashboard.cursor {
                DashboardCursor::Worktree => state.dashboard.cursor = DashboardCursor::OpenPrevious,
                DashboardCursor::OpenPrevious => state.dashboard.cursor = DashboardCursor::NewAgent,
                DashboardCursor::Section(group) => set_group_collapsed(state, group, true),
                _ => {}
            }
            true
        }
        (KeyModifiers::NONE, KeyCode::Right) | (KeyModifiers::NONE, KeyCode::Char('l'))
            if state.dashboard.list_focus =>
        {
            match state.dashboard.cursor {
                DashboardCursor::NewAgent => {
                    state.dashboard.cursor = if state.has_previous_sessions() {
                        DashboardCursor::OpenPrevious
                    } else {
                        DashboardCursor::Worktree
                    };
                }
                DashboardCursor::OpenPrevious => {
                    state.dashboard.cursor = DashboardCursor::Worktree;
                }
                DashboardCursor::Section(group) => set_group_collapsed(state, group, false),
                _ => {}
            }
            true
        }
        (KeyModifiers::NONE, KeyCode::Enter) => {
            if !state.input.trim().is_empty() && !state.dashboard.list_focus {
                dispatch_prompt(state);
            } else {
                activate_cursor(state);
            }
            true
        }
        (KeyModifiers::NONE, KeyCode::Backspace) if !state.dashboard.list_focus => {
            if state.input_cursor > 0 {
                let cursor = crate::tui::composer::normalize_boundary(
                    &state.input,
                    state.input_cursor.saturating_sub(1),
                );
                state.input.drain(cursor..state.input_cursor);
                state.input_cursor = cursor;
            }
            true
        }
        (KeyModifiers::NONE, KeyCode::Char(character)) if !character.is_control() => {
            insert_dispatch_char(state, character);
            true
        }
        (KeyModifiers::SHIFT, KeyCode::Char(character)) if !character.is_control() => {
            insert_dispatch_char(state, character);
            true
        }
        _ => true,
    }
}

pub fn apply_pending_dispatch(state: &mut AppState) {
    if let Some(prompt) = state.dashboard.pending_dispatch.take() {
        state.input = prompt;
        state.input_cursor = state.input.len();
        state.pending_composer_submit = true;
        if state.dashboard.worktree_next {
            state.status_message = Some(
                "New session started · /worktree create makes an isolated worktree for this agent"
                    .into(),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::test_support::test_state;

    #[test]
    fn dashboard_observes_all_panes_needs_input_and_preview_without_focus_change() {
        let mut state = test_state();
        let mut second = test_state();
        second.session_name = "Second live pane".into();
        second.interaction = Some(crate::interaction::InteractionState::host(
            crate::interaction::InteractionRequest::host_masked("Waiting for answer", None),
        ));
        second.messages.push(crate::app::Message {
            retrieved_spans: Some(Vec::new()),
            role: crate::app::Role::Assistant,
            content: "Second pane preview".into(),
            tool_calls: None,
            thinking: None,
            response_items: Vec::new(),
            timestamp: chrono::Utc::now(),
        });
        let mut deck = crate::panes::PaneDeck::single();
        let id = deck
            .split(
                &state,
                crate::panes::SplitAxis::Vertical,
                second,
                Rect::new(0, 0, 120, 40),
            )
            .unwrap();
        state.pane_deck = Some(Box::new(deck));
        let before_focus = state.pane_deck.as_ref().unwrap().focused();
        let rows = build_rows(&state);
        let waiting = rows
            .iter()
            .find(
                |row| matches!(row.source, DashboardRowSource::Pane {pane_id, ..} if pane_id == id),
            )
            .unwrap();
        assert_eq!(waiting.group, DashboardGroup::NeedsInput);
        assert_eq!(waiting.preview, "Second pane preview");
        assert_eq!(state.pane_deck.as_ref().unwrap().focused(), before_focus);
        state.dashboard.open = true;
        state.dashboard.cursor = DashboardCursor::Row {
            group: DashboardGroup::NeedsInput,
            index: 0,
        };
        state.dashboard.selected_source = Some(waiting.source.clone());
        let rendered = crate::tui::test_support::render_to_text(&state, 120, 40);
        assert!(rendered.contains("Needs attention"));
        assert!(rendered.contains("Waiting for answer"));
        assert_eq!(state.pane_deck.as_ref().unwrap().focused(), before_focus);
        activate_cursor(&mut state);
        assert_eq!(
            state.pane_request,
            Some(crate::panes::PaneRequest::Focus(id))
        );
    }

    #[test]
    fn external_selection_is_read_only_and_stable_when_rows_reorder() {
        let mut state = test_state();
        let external = crate::dashboard_snapshot::DashboardEntry {
            identity: crate::dashboard_snapshot::DashboardIdentity {
                instance_id: uuid::Uuid::new_v4(),
                pane_id: 1,
                session_id: None,
                child_id: None,
            },
            status: crate::dashboard_snapshot::LiveStatus::Working,
            title: "External status".into(),
            workspace: "/tmp".into(),
            activity: "Working".into(),
            preview: "Status only".into(),
            updated_at: chrono::Utc::now(),
            parent_turn: None,
            external: true,
            counters: Default::default(),
        };
        state.dashboard.external_entries.push(external.clone());
        state.dashboard.selected_source = Some(DashboardRowSource::External {
            identity: external.identity.clone(),
        });
        state.dashboard.cursor = DashboardCursor::Row {
            group: DashboardGroup::Working,
            index: 0,
        };
        state.dashboard.external_entries[0].status = crate::dashboard_snapshot::LiveStatus::Stale;
        activate_cursor(&mut state);
        assert!(state
            .status_message
            .as_deref()
            .unwrap()
            .contains("External status only"));
        assert!(state.pane_request.is_none());
        assert!(state.dashboard.pending_child_focus.is_none());
        state.dashboard.external_entries.clear();
        activate_cursor(&mut state);
        assert!(state
            .status_message
            .as_deref()
            .unwrap()
            .contains("no longer available"));
    }

    fn summary(title: &str, id: u128, minutes_ago: i64) -> crate::session::SessionSummary {
        crate::session::SessionSummary {
            storage_key: title.into(),
            id: uuid::Uuid::from_u128(id),
            title: title.into(),
            pinned: false,
            workspace: "/workspace/ca".into(),
            updated_at: DateTime::from_timestamp(1_700_000_000, 0).unwrap()
                - chrono::Duration::minutes(minutes_ago),
        }
    }

    #[test]
    fn age_uses_compact_units() {
        let now = DateTime::from_timestamp(1_700_000_000, 0).unwrap();
        assert_eq!(format_age(now - chrono::Duration::seconds(12), now), "12s");
        assert_eq!(format_age(now - chrono::Duration::minutes(18), now), "18m");
        assert_eq!(format_age(now - chrono::Duration::hours(3), now), "3h");
        assert_eq!(format_age(now - chrono::Duration::days(2), now), "2d");
    }

    #[test]
    fn shorten_path_keeps_the_leaf_and_abbreviates_parents() {
        assert_eq!(
            shorten_path("/Volumes/projects/freebsd-localagent"),
            "/V/projects/freebsd-localagent"
        );
        assert_eq!(shorten_path("/workspace/ca"), "/workspace/ca");
    }

    #[test]
    fn roster_puts_the_live_turn_in_working_and_saved_sessions_in_inactive() {
        let mut state = test_state();
        state.dashboard.now_override = DateTime::from_timestamp(1_700_000_000, 0);
        state.session_name = "bsd2 MiMo Flash official Q2_K setup".into();
        state.turn_lifecycle.begin();
        state
            .turn_lifecycle
            .set_phase(crate::activity::ActivityPhase::Waiting);
        state.session_list = vec![
            summary("bsd2 local Qwen", 2, 180),
            summary("Review FreeBSD fusion", 3, 60 * 24 * 2),
        ];
        let rows = build_rows(&state);
        assert_eq!(rows[0].group, DashboardGroup::Working);
        assert_eq!(rows[0].title, "bsd2 MiMo Flash official Q2_K setup");
        assert_eq!(rows[0].subtitle, "Waiting for response…");
        assert_eq!(
            rows.iter()
                .filter(|row| row.group == DashboardGroup::Inactive)
                .count(),
            2
        );
    }

    #[test]
    fn usage_tabs_cycle_in_screenshot_order() {
        assert_eq!(UsageTab::Context.next(), UsageTab::Limit);
        assert_eq!(UsageTab::Limit.next(), UsageTab::Session);
        assert_eq!(UsageTab::Session.next(), UsageTab::Context);
    }

    #[test]
    fn meter_fills_from_the_left() {
        assert_eq!(meter(0, 4), "░░░░");
        assert_eq!(meter(50, 4), "██░░");
        assert_eq!(meter(100, 4), "████");
        assert_eq!(meter(47, 24).chars().filter(|ch| *ch == '█').count(), 11);
    }

    #[test]
    fn limit_tab_hides_the_bar_when_the_ratio_is_unknown() {
        let modal = UsageModalState {
            tab: UsageTab::Limit,
            scroll: 0,
            context_body: String::new(),
            limit_body: String::new(),
            session_body: String::new(),
            context_percent: None,
            limit_percent: None,
            limit_title: String::new(),
            limit_reset: None,
        };
        assert_eq!(modal.percent(), None);
    }

    #[test]
    fn context_window_percent_matches_the_usage_modal() {
        assert_eq!(context_window_percent(78_000, Some(256_000)), Some(30));
        assert_eq!(context_window_percent(80, Some(100)), Some(80));
        assert_eq!(context_window_percent(95, Some(100)), Some(95));
        assert_eq!(context_window_percent(229, Some(100)), Some(229));
        assert_eq!(context_window_percent(u64::MAX, Some(1)), Some(u16::MAX));
        assert_eq!(context_window_percent(10, Some(0)), None);
        assert_eq!(context_window_percent(10, None), None);
    }

    #[test]
    fn context_bar_keeps_a_percent_above_the_old_byte_ceiling() {
        let modal = UsageModalState {
            tab: UsageTab::Context,
            scroll: 0,
            context_body: String::new(),
            limit_body: String::new(),
            session_body: String::new(),
            context_percent: Some(229),
            limit_percent: None,
            limit_title: String::new(),
            limit_reset: None,
        };
        assert_eq!(modal.percent(), Some(229));
    }

    fn attention_clock() -> DateTime<Utc> {
        DateTime::from_timestamp(1_700_000_000, 0).unwrap()
    }

    fn hours_before(hours: i64) -> DateTime<Utc> {
        attention_clock() - chrono::Duration::hours(hours)
    }

    fn activity(
        id: u128,
        task: &str,
        status: crate::agent::subagent::AgentStatus,
        hours_ago: i64,
    ) -> std::sync::Arc<crate::agent::subagent::AgentActivitySnapshot> {
        let when = hours_before(hours_ago);
        std::sync::Arc::new(crate::agent::subagent::AgentActivitySnapshot {
            id: crate::agent::subagent::AgentId(uuid::Uuid::from_u128(id)),
            parent_turn: uuid::Uuid::from_u128(1),
            parent: None,
            origin: crate::agent::subagent::AgentRunOrigin::Conversation,
            purpose: crate::agent::subagent::AgentRunPurpose::Subagent,
            status,
            task: task.into(),
            role: None,
            model: None,
            provider: None,
            phase: crate::agent::subagent::AgentExecutionPhase::WaitingApproval,
            current_action: None,
            created_at: when,
            updated_at: when,
            result_summary: None,
            recent_output: String::new(),
            events: Vec::new(),
        })
    }

    fn external_row(
        id: u128,
        title: &str,
        status: crate::dashboard_snapshot::LiveStatus,
        hours_ago: i64,
    ) -> crate::dashboard_snapshot::DashboardEntry {
        crate::dashboard_snapshot::DashboardEntry {
            identity: crate::dashboard_snapshot::DashboardIdentity {
                instance_id: uuid::Uuid::from_u128(id),
                pane_id: u8::try_from(id).unwrap_or(9),
                session_id: None,
                child_id: None,
            },
            status,
            title: title.into(),
            workspace: "/workspace/ca".into(),
            activity: status.label().into(),
            preview: title.into(),
            updated_at: hours_before(hours_ago),
            parent_turn: None,
            external: true,
            counters: Default::default(),
        }
    }

    fn titles_in(rows: &[DashboardRow], group: DashboardGroup) -> Vec<&str> {
        rows.iter()
            .filter(|row| row.group == group)
            .map(|row| row.title.as_str())
            .collect()
    }

    fn attention_roster() -> AppState {
        use crate::agent::subagent::AgentStatus;
        use crate::dashboard_snapshot::LiveStatus;
        let mut state = test_state();
        state.dashboard.now_override = Some(attention_clock());
        state.session_name = "question-wait".into();
        let mut session = crate::session::SessionV4::new(
            "question-wait",
            "/workspace/ca",
            "local",
            "coder",
            Vec::new(),
        );
        session.updated_at = hours_before(2);
        state.current_session = Some(session);
        state.interaction = Some(crate::interaction::InteractionState::host(
            crate::interaction::InteractionRequest::host_masked("Which file?", None),
        ));
        state.live_agent_activity = vec![
            activity(11, "approval-old", AgentStatus::WaitingApproval, 4),
            activity(12, "approval-new", AgentStatus::WaitingApproval, 3),
            activity(13, "failed-old", AgentStatus::Failed, 5),
            activity(14, "still-working", AgentStatus::Running, 10),
        ];
        state.dashboard.external_entries = vec![
            external_row(21, "failed-new", LiveStatus::Failed, 1),
            external_row(22, "external-working", LiveStatus::Working, 1),
            external_row(23, "cancelled-run", LiveStatus::Cancelled, 8),
        ];
        state.session_list = vec![
            summary("saved-newer", 31, 10),
            summary("saved-older", 32, 5000),
        ];
        state
    }

    fn selected_title(state: &AppState) -> String {
        let rows = build_rows(state);
        row_for_cursor(&rows, state.dashboard.cursor)
            .map(|row| row.title.clone())
            .unwrap_or_default()
    }

    #[test]
    fn attention_rows_lead_with_approvals_then_questions_then_failures() {
        let state = attention_roster();
        let rows = build_rows(&state);
        let attention: Vec<&DashboardRow> = rows
            .iter()
            .filter(|row| row.group == DashboardGroup::NeedsInput)
            .collect();
        assert_eq!(
            attention
                .iter()
                .map(|row| row.title.as_str())
                .collect::<Vec<_>>(),
            vec![
                "approval-old",
                "approval-new",
                "question-wait",
                "failed-old",
                "failed-new"
            ]
        );
        assert_eq!(
            attention
                .iter()
                .map(|row| row.attention)
                .collect::<Vec<_>>(),
            vec![
                Some(AttentionKind::Approval),
                Some(AttentionKind::Approval),
                Some(AttentionKind::Question),
                Some(AttentionKind::Failed),
                Some(AttentionKind::Failed),
            ]
        );
        assert_eq!(
            titles_in(&rows, DashboardGroup::Working),
            vec!["still-working", "external-working"]
        );
        assert_eq!(
            titles_in(&rows, DashboardGroup::Idle),
            vec!["cancelled-run"]
        );
        assert_eq!(
            titles_in(&rows, DashboardGroup::Inactive),
            vec!["saved-newer", "saved-older"]
        );
        assert!(rows.iter().any(|row| {
            row.title == "question-wait" && row.subtitle.contains("Waiting for an answer")
        }));
        assert!(rows
            .iter()
            .any(|row| row.title == "failed-old" && row.subtitle == "Last run failed"));
    }

    #[test]
    fn approval_outranks_a_question_and_a_cancelled_run_stays_below() {
        let mut waiting = test_state();
        waiting.session_name = "both".into();
        waiting
            .approval_queue
            .begin_batch(vec![crate::app::PendingApproval {
                tool_name: "run_command".into(),
                tool_args: r#"{"command":"true"}"#.into(),
                tool_id: "call-approval".into(),
                network_requested: false,
                email_preview: None,
                email_draft_ref: None,
            }]);
        waiting.interaction = Some(crate::interaction::InteractionState::host(
            crate::interaction::InteractionRequest::host_masked("Which file?", None),
        ));
        waiting.turn_lifecycle.begin();
        waiting.turn_lifecycle.fail();
        let rows = build_rows(&waiting);
        let attention: Vec<_> = rows.iter().filter(|row| row.attention.is_some()).collect();
        assert_eq!(attention.len(), 1);
        assert_eq!(attention[0].attention, Some(AttentionKind::Approval));
        assert!(attention[0].subtitle.contains("Waiting for approval"));
        assert!(attention[0].attention_detail.contains("run_command"));
        assert!(waiting.approval_queue.current().is_some());

        let mut cancelled = test_state();
        cancelled.session_name = "cancelled-local".into();
        cancelled.turn_lifecycle.begin();
        cancelled.turn_lifecycle.cancel();
        let rows = build_rows(&cancelled);
        assert!(rows.iter().all(|row| row.attention.is_none()));
        assert_eq!(rows[0].group, DashboardGroup::Idle);
        assert_eq!(rows[0].title, "cancelled-local");
    }

    #[test]
    fn attention_markers_and_count_follow_the_dashboard_style() {
        let mut state = attention_roster();
        open(&mut state);
        state.dashboard.collapsed_needs_input = false;
        let rendered = crate::tui::test_support::render_to_text(&state, 120, 40);
        assert!(rendered.contains("Needs attention"), "{rendered}");
        assert!(rendered.contains("! 5 attention"), "{rendered}");
        assert!(rendered.contains("! approval-old"), "{rendered}");
        assert!(rendered.contains("? question-wait"), "{rendered}");
        assert!(rendered.contains("× failed-old"), "{rendered}");
        assert!(rendered.contains("Ctrl+N"), "{rendered}");
        state.screen_reader = true;
        let spoken = crate::tui::test_support::render_to_text(&state, 120, 40);
        assert!(spoken.contains("approval approval-old"), "{spoken}");
        assert!(spoken.contains("question question-wait"), "{spoken}");
        assert!(spoken.contains("failed failed-old"), "{spoken}");
    }

    #[test]
    fn ctrl_n_cycles_attention_sessions_without_approving() {
        let mut state = attention_roster();
        let waiting = state
            .live_agent_activity
            .iter()
            .filter(|agent| agent.status == crate::agent::subagent::AgentStatus::WaitingApproval)
            .count();
        crate::tui::input::handle_event(
            &mut state,
            &crate::tui::Event::Key(KeyCode::Char('n'), KeyModifiers::CONTROL),
            "/workspace/ca",
        );
        assert!(state.dashboard.open);
        assert_eq!(selected_title(&state), "failed-old");
        assert!(!state.dashboard.collapsed_needs_input);
        for title in [
            "failed-new",
            "approval-old",
            "approval-new",
            "question-wait",
            "failed-old",
        ] {
            handle(&mut state, KeyCode::Char('n'), KeyModifiers::CONTROL);
            assert_eq!(selected_title(&state), title);
        }
        assert!(state.pane_request.is_none());
        assert!(state.dashboard.pending_child_focus.is_none());
        assert!(state.interaction.is_some());
        assert!(!state.approval_queue.is_active());
        assert_eq!(
            state
                .live_agent_activity
                .iter()
                .filter(|agent| {
                    agent.status == crate::agent::subagent::AgentStatus::WaitingApproval
                })
                .count(),
            waiting
        );

        open(&mut state);
        state.dashboard.collapsed_needs_input = true;
        handle(&mut state, KeyCode::Char('N'), KeyModifiers::CONTROL);
        assert!(!state.dashboard.collapsed_needs_input);
        assert_eq!(selected_title(&state), "approval-old");

        let mut idle = test_state();
        idle.dashboard.open = true;
        idle.dashboard.cursor = DashboardCursor::NewAgent;
        jump_to_next_attention(&mut idle);
        assert_eq!(idle.dashboard.cursor, DashboardCursor::NewAgent);
        assert_eq!(
            idle.status_message.as_deref(),
            Some("No session needs attention")
        );
    }

    #[test]
    fn a_configured_ctrl_n_binding_keeps_priority_outside_the_dashboard() {
        let mut state = attention_roster();
        let mut config = crate::keymap::KeymapConfig::new();
        config.insert(
            "open_editor".into(),
            crate::keymap::KeyBindingConfig::One("ctrl+n".into()),
        );
        state.keymap = crate::keymap::Keymap::from_config(&config).unwrap();
        crate::tui::input::handle_event(
            &mut state,
            &crate::tui::Event::Key(KeyCode::Char('n'), KeyModifiers::CONTROL),
            "/workspace/ca",
        );
        assert!(!state.dashboard.open);
        assert!(matches!(
            state.pending_input_action,
            Some(crate::tui::commands::InputAction::OpenEditor)
        ));
        state.dashboard.open = true;
        handle(&mut state, KeyCode::Char('n'), KeyModifiers::CONTROL);
        assert_eq!(selected_title(&state), "approval-old");
    }

    fn pending_command(command: &str, network_requested: bool) -> crate::app::PendingApproval {
        crate::app::PendingApproval {
            tool_name: "run_command".into(),
            tool_args: serde_json::json!({ "command": command }).to_string(),
            tool_id: "call-attention".into(),
            network_requested,
            email_preview: None,
            email_draft_ref: None,
        }
    }

    fn question_with_choices() -> crate::interaction::InteractionState {
        crate::interaction::InteractionState::host(crate::interaction::InteractionRequest {
            question: "Which file should I edit?".into(),
            description: Some("Pick the file that owns the failing test.".into()),
            mode: crate::interaction::InteractionMode::SingleChoice,
            choices: vec![
                crate::interaction::InteractionChoice {
                    label: "src/main.rs (Recommended)".into(),
                    value: Some("src/main.rs".into()),
                    description: Some("Keep the current entry point".into()),
                },
                crate::interaction::InteractionChoice {
                    label: "src/lib.rs".into(),
                    value: Some("src/lib.rs".into()),
                    description: Some("Move the helper into the library".into()),
                },
                crate::interaction::InteractionChoice {
                    label: "README.md".into(),
                    value: Some("README.md".into()),
                    description: None,
                },
                crate::interaction::InteractionChoice {
                    label: "Cargo.toml".into(),
                    value: Some("Cargo.toml".into()),
                    description: Some("Bump the package metadata".into()),
                },
                crate::interaction::InteractionChoice {
                    label: "hidden-fifth".into(),
                    value: Some("hidden-fifth".into()),
                    description: Some("This fifth choice stays off the dashboard".into()),
                },
            ],
            allow_other: true,
        })
    }

    fn waiting_child(
        message: &str,
    ) -> std::sync::Arc<crate::agent::subagent::AgentActivitySnapshot> {
        let mut snapshot = activity(
            41,
            "Audit session structure",
            crate::agent::subagent::AgentStatus::WaitingApproval,
            1,
        );
        {
            let snapshot = std::sync::Arc::make_mut(&mut snapshot);
            snapshot.current_action = Some("run_command".into());
            snapshot.events = vec![crate::agent::subagent::AgentEvent {
                sequence: 1,
                at: hours_before(1),
                message: message.into(),
            }];
        }
        snapshot
    }

    #[test]
    fn dashboard_attention_approval_detail_names_the_call_and_host_answers() {
        let mut state = test_state();
        state.session_name = "needs-approval".into();
        state
            .approval_queue
            .begin_batch(vec![pending_command("curl https://example.test", true)]);
        let rows = build_rows(&state);
        let row = rows
            .iter()
            .find(|row| row.title == "needs-approval")
            .expect("approval row");
        assert_eq!(row.attention, Some(AttentionKind::Approval));
        assert!(
            row.attention_detail.contains("run_command"),
            "{}",
            row.attention_detail
        );
        assert!(
            row.attention_detail.contains("curl https://example.test"),
            "{}",
            row.attention_detail
        );
        assert!(
            row.attention_detail.contains("network requested"),
            "{}",
            row.attention_detail
        );
        assert!(
            row.attention_detail.contains("y runs this exact call once"),
            "{}",
            row.attention_detail
        );
        assert!(
            row.attention_detail.contains("n denies"),
            "{}",
            row.attention_detail
        );
        assert!(
            row.attention_detail.contains("a yolo, a again confirms")
                || row.attention_detail.contains("[a]"),
            "{}",
            row.attention_detail
        );
        assert!(
            !row.attention_detail
                .contains("a allows this prefix for the session"),
            "{}",
            row.attention_detail
        );
        assert!(row.subtitle.contains("run_command"), "{}", row.subtitle);
        assert!(state.approval_queue.current().is_some());
    }

    #[test]
    fn dashboard_attention_question_detail_keeps_choices_and_recommended_marker() {
        let mut state = test_state();
        state.session_name = "needs-answer".into();
        state.interaction = Some(question_with_choices());
        let rows = build_rows(&state);
        let row = rows
            .iter()
            .find(|row| row.title == "needs-answer")
            .expect("question row");
        assert_eq!(row.attention, Some(AttentionKind::Question));
        assert!(
            row.attention_detail.contains("Which file should I edit?"),
            "{}",
            row.attention_detail
        );
        assert!(
            row.attention_detail.contains("src/main.rs (Recommended)"),
            "{}",
            row.attention_detail
        );
        assert!(
            row.attention_detail
                .contains("Keep the current entry point"),
            "{}",
            row.attention_detail
        );
        assert!(
            row.attention_detail.contains("src/lib.rs"),
            "{}",
            row.attention_detail
        );
        assert!(
            row.attention_detail.contains("README.md"),
            "{}",
            row.attention_detail
        );
        assert!(
            row.attention_detail.contains("Cargo.toml"),
            "{}",
            row.attention_detail
        );
        assert!(
            !row.attention_detail.contains("hidden-fifth"),
            "{}",
            row.attention_detail
        );
        assert!(
            row.subtitle.contains("Which file should I edit?"),
            "{}",
            row.subtitle
        );
        assert!(state.interaction.is_some());
    }

    #[test]
    fn dashboard_attention_child_detail_uses_the_approval_required_message() {
        let mut state = test_state();
        state.dashboard.now_override = Some(attention_clock());
        state.live_agent_activity = vec![waiting_child("approval required for run_command")];
        let rows = build_rows(&state);
        let row = rows
            .iter()
            .find(|row| row.title == "Audit session structure")
            .expect("child row");
        assert_eq!(row.attention, Some(AttentionKind::Approval));
        assert!(
            row.attention_detail
                .contains("approval required for run_command"),
            "{}",
            row.attention_detail
        );
        assert!(
            row.attention_detail.contains("y runs this exact call once"),
            "{}",
            row.attention_detail
        );
        assert!(
            row.attention_detail.contains("n denies"),
            "{}",
            row.attention_detail
        );
        assert!(
            !row.attention_detail.contains("a yolo"),
            "{}",
            row.attention_detail
        );
    }

    #[test]
    fn dashboard_attention_detail_bounds_and_escapes_hidden_characters() {
        let mut state = test_state();
        state.session_name = "hidden-command".into();
        let command = format!("echo hello\u{200b}world\u{202e}!{}", "x".repeat(4000));
        state
            .approval_queue
            .begin_batch(vec![pending_command(&command, false)]);
        let rows = build_rows(&state);
        let row = rows
            .iter()
            .find(|row| row.title == "hidden-command")
            .expect("approval row");
        assert!(
            row.attention_detail.contains("\\u{200b}"),
            "{}",
            row.attention_detail
        );
        assert!(
            row.attention_detail.contains("\\u{202e}"),
            "{}",
            row.attention_detail
        );
        assert!(!row.attention_detail.contains('\u{200b}'));
        assert!(!row.attention_detail.contains('\u{202e}'));
        assert!(
            row.attention_detail.len() <= 2048,
            "{}",
            row.attention_detail.len()
        );
        assert!(row.subtitle.len() <= 240, "{}", row.subtitle.len());

        state.approval_queue.clear();
        state.session_name = "hidden-question".into();
        state.interaction = Some(crate::interaction::InteractionState::host(
            crate::interaction::InteractionRequest {
                question: "Allow\u{200b} this\u{202e}?".into(),
                description: None,
                mode: crate::interaction::InteractionMode::SingleChoice,
                choices: vec![crate::interaction::InteractionChoice {
                    label: "Yes\u{200b} (Recommended)".into(),
                    value: Some("yes".into()),
                    description: Some("Do it\u{202e} now".into()),
                }],
                allow_other: false,
            },
        ));
        let rows = build_rows(&state);
        let row = rows
            .iter()
            .find(|row| row.title == "hidden-question")
            .expect("question row");
        assert!(
            row.attention_detail.contains("\\u{200b}"),
            "{}",
            row.attention_detail
        );
        assert!(
            row.attention_detail.contains("\\u{202e}"),
            "{}",
            row.attention_detail
        );
        assert!(!row.attention_detail.contains('\u{200b}'));
        assert!(!row.attention_detail.contains('\u{202e}'));
    }

    #[test]
    fn dashboard_attention_preview_and_screen_reader_show_the_waiting_detail() {
        let mut state = test_state();
        state.dashboard.now_override = Some(attention_clock());
        state.session_name = "needs-approval".into();
        state
            .approval_queue
            .begin_batch(vec![pending_command("cargo test", false)]);
        open(&mut state);
        state.dashboard.collapsed_needs_input = false;
        jump_to_next_attention(&mut state);
        let rendered = crate::tui::test_support::render_to_text(&state, 120, 40);
        assert!(rendered.contains("run_command"), "{rendered}");
        assert!(rendered.contains("cargo test"), "{rendered}");
        assert!(
            rendered.contains("y runs this exact call once"),
            "{rendered}"
        );
        state.screen_reader = true;
        let spoken = crate::tui::test_support::render_to_text(&state, 120, 40);
        assert!(spoken.contains("approval needs-approval"), "{spoken}");
        assert!(spoken.contains("run_command"), "{spoken}");
        assert!(spoken.contains("cargo test"), "{spoken}");
        assert!(spoken.contains("y runs this exact call once"), "{spoken}");
    }

    #[test]
    fn dashboard_attention_keys_do_not_approve_deny_or_answer() {
        let mut state = test_state();
        state.session_name = "needs-approval".into();
        state
            .approval_queue
            .begin_batch(vec![pending_command("true", false)]);
        state.interaction = Some(question_with_choices());
        open(&mut state);
        jump_to_next_attention(&mut state);
        for key in ['y', 'n', 'a', 'g'] {
            handle(&mut state, KeyCode::Char(key), KeyModifiers::NONE);
        }
        assert!(state.dashboard.open);
        assert!(state.approval_queue.current().is_some());
        assert!(state.interaction.is_some());
        assert_eq!(state.input, "ynag");
        state.input.clear();
        state.input_cursor = 0;
        state.dashboard.list_focus = true;
        handle(&mut state, KeyCode::Enter, KeyModifiers::NONE);
        assert!(!state.dashboard.open);
        assert!(state.approval_queue.current().is_some());
        assert!(state.interaction.is_some());
    }
}
