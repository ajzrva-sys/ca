use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::io::AsyncReadExt;

pub const STATUS_COMMAND_TIMEOUT: Duration = Duration::from_secs(1);
pub const STATUS_COMMAND_OUTPUT_BYTES: usize = 4 * 1024;
const STATUS_COMMAND_CONTENT_BYTES: usize = STATUS_COMMAND_OUTPUT_BYTES - 64;
pub const DEFAULT_STATUS_REFRESH_SECS: u64 = 5;
const MAX_STATUS_REFRESH_SECS: u64 = 3_600;
const MAX_STATUS_COMMAND_BYTES: usize = 1_024;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash, Default)]
#[serde(rename_all = "kebab-case")]
pub enum UiTheme {
    /// Neutral charcoal conversation surfaces with purple agent identities.
    #[default]
    Default,
    Ocean,
    Amber,
    Mimocode,
    Mono,
    RosePine,
    /// No filled background. Body text and borders use the terminal default.
    Terminal,
    /// Dark surfaces drawn with the terminal's own 16 colors.
    DarkAnsi,
    /// Light surfaces drawn with the terminal's own 16 colors.
    LightAnsi,
    /// Dark palette whose diffs and approval states stay distinct for
    /// red-green color blindness.
    DarkDaltonized,
    /// Light palette whose diffs and approval states stay distinct for
    /// red-green color blindness.
    LightDaltonized,
}

impl UiTheme {
    pub const ALL: [Self; 11] = [
        Self::Default,
        Self::Ocean,
        Self::Amber,
        Self::Mimocode,
        Self::Mono,
        Self::RosePine,
        Self::Terminal,
        Self::DarkAnsi,
        Self::LightAnsi,
        Self::DarkDaltonized,
        Self::LightDaltonized,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Default => "Default",
            Self::Ocean => "Ocean",
            Self::Amber => "Amber",
            Self::Mimocode => "Mimocode",
            Self::Mono => "Mono",
            Self::RosePine => "Rose Pine",
            Self::Terminal => "Terminal",
            Self::DarkAnsi => "Dark ANSI",
            Self::LightAnsi => "Light ANSI",
            Self::DarkDaltonized => "Dark Dalton",
            Self::LightDaltonized => "Light Dalton",
        }
    }

    pub const fn config_value(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Ocean => "ocean",
            Self::Amber => "amber",
            Self::Mimocode => "mimocode",
            Self::Mono => "mono",
            Self::RosePine => "rose-pine",
            Self::Terminal => "terminal",
            Self::DarkAnsi => "dark-ansi",
            Self::LightAnsi => "light-ansi",
            Self::DarkDaltonized => "dark-daltonized",
            Self::LightDaltonized => "light-daltonized",
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash, Default)]
#[serde(rename_all = "lowercase")]
pub enum NotificationStyle {
    #[default]
    Off,
    Bel,
    Osc9,
}

impl NotificationStyle {
    pub const ALL: [Self; 3] = [Self::Off, Self::Bel, Self::Osc9];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Bel => "BEL",
            Self::Osc9 => "OSC 9",
        }
    }

    pub const fn config_value(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Bel => "bel",
            Self::Osc9 => "osc9",
        }
    }
}

/// When to emit OSC 9;4 progress while a turn is running.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash, Default)]
#[serde(rename_all = "lowercase")]
pub enum TerminalProgressMode {
    /// Emit only on ConEmu, Windows Terminal, Ghostty 1.2+, and iTerm2 3.6.6+.
    #[default]
    Auto,
    /// Emit on this terminal even when it was not detected.
    On,
    /// Never emit progress or title markers.
    Off,
}

fn terminal_progress_is_auto(mode: &TerminalProgressMode) -> bool {
    *mode == TerminalProgressMode::Auto
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash, Default)]
#[serde(rename_all = "lowercase")]
pub enum MouseMode {
    #[default]
    Scroll,
    Off,
}

impl MouseMode {
    pub const ALL: [Self; 2] = [Self::Scroll, Self::Off];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Scroll => "Scroll",
            Self::Off => "Off",
        }
    }

    pub const fn config_value(self) -> &'static str {
        match self {
            Self::Scroll => "scroll",
            Self::Off => "off",
        }
    }

    pub const fn toggled(self) -> Self {
        match self {
            Self::Scroll => Self::Off,
            Self::Off => Self::Scroll,
        }
    }
}

pub fn notification_sequence(style: NotificationStyle, passthrough: bool) -> Option<String> {
    match style {
        NotificationStyle::Off => None,
        NotificationStyle::Bel => Some("\u{7}".into()),
        NotificationStyle::Osc9 => {
            let osc9 = "\u{1b}]9;ca: ready\u{7}";
            Some(if passthrough {
                format!("\u{1b}Ptmux;\u{1b}{osc9}\u{1b}\\")
            } else {
                osc9.into()
            })
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum StatusField {
    Messages,
    Tokens,
    ContextPercent,
    Model,
    Profile,
    Mode,
    Workspace,
    GitBranch,
    GenerationSpeed,
    SittingCost,
    Custom,
    SendHint,
    HistoryHint,
    CommandsHint,
}

impl StatusField {
    pub const ALL: [Self; 14] = [
        Self::Messages,
        Self::Tokens,
        Self::ContextPercent,
        Self::Model,
        Self::Profile,
        Self::Mode,
        Self::Workspace,
        Self::GitBranch,
        Self::GenerationSpeed,
        Self::SittingCost,
        Self::Custom,
        Self::SendHint,
        Self::HistoryHint,
        Self::CommandsHint,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Messages => "Messages",
            Self::Tokens => "Tokens",
            Self::ContextPercent => "Context percent",
            Self::Model => "Model",
            Self::Profile => "Profile",
            Self::Mode => "Mode",
            Self::Workspace => "Workspace",
            Self::GitBranch => "Git branch",
            Self::GenerationSpeed => "Generation speed",
            Self::SittingCost => "Sitting cost",
            Self::Custom => "Custom command",
            Self::SendHint => "Send hint",
            Self::HistoryHint => "History hint",
            Self::CommandsHint => "Commands hint",
        }
    }

    pub const fn config_value(self) -> &'static str {
        match self {
            Self::Messages => "messages",
            Self::Tokens => "tokens",
            Self::ContextPercent => "context_percent",
            Self::Model => "model",
            Self::Profile => "profile",
            Self::Mode => "mode",
            Self::Workspace => "workspace",
            Self::GitBranch => "git_branch",
            Self::GenerationSpeed => "generation_speed",
            Self::SittingCost => "sitting_cost",
            Self::Custom => "custom",
            Self::SendHint => "send_hint",
            Self::HistoryHint => "history_hint",
            Self::CommandsHint => "commands_hint",
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct TranscriptConfig {
    #[serde(default)]
    pub timestamps: bool,
    #[serde(default)]
    pub assistant_footers: bool,
}

fn default_status_fields() -> Vec<StatusField> {
    vec![
        StatusField::ContextPercent,
        StatusField::Messages,
        StatusField::Tokens,
        StatusField::SendHint,
        StatusField::HistoryHint,
        StatusField::CommandsHint,
    ]
}

fn default_refresh_secs() -> u64 {
    DEFAULT_STATUS_REFRESH_SECS
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StatuslineConfig {
    #[serde(default = "default_status_fields")]
    pub fields: Vec<StatusField>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_command: Option<String>,
    #[serde(default)]
    pub custom_enabled: bool,
    #[serde(default = "default_refresh_secs")]
    pub refresh_secs: u64,
}

impl Default for StatuslineConfig {
    fn default() -> Self {
        Self {
            fields: default_status_fields(),
            custom_command: None,
            custom_enabled: false,
            refresh_secs: DEFAULT_STATUS_REFRESH_SECS,
        }
    }
}

impl std::fmt::Debug for StatuslineConfig {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("StatuslineConfig")
            .field("fields", &self.fields)
            .field(
                "custom_command",
                &self.custom_command.as_ref().map(|_| "[REDACTED]"),
            )
            .field("custom_enabled", &self.custom_enabled)
            .field("refresh_secs", &self.refresh_secs)
            .finish()
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct AnimationConfig {
    #[serde(default = "default_animation_fps")]
    pub fps: u8,
    /// Static working marks, and no redraw whose only purpose is an animation frame.
    #[serde(default)]
    pub reduced_motion: bool,
}

impl AnimationConfig {
    /// `fps = 0` is the same switch as `reduced_motion`.
    pub const fn motion_reduced(self) -> bool {
        self.reduced_motion || self.fps == 0
    }
}

impl Default for AnimationConfig {
    fn default() -> Self {
        Self {
            fps: default_animation_fps(),
            reduced_motion: false,
        }
    }
}

fn default_animation_fps() -> u8 {
    30
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash, Default)]
#[serde(rename_all = "lowercase")]
pub enum BulletStyle {
    #[default]
    Diamond,
    Dot,
    SmallCircle,
    Circle,
    SmallTriangle,
    Triangle,
    None,
}

impl BulletStyle {
    pub const ALL: [Self; 7] = [
        Self::Diamond,
        Self::Dot,
        Self::SmallCircle,
        Self::Circle,
        Self::SmallTriangle,
        Self::Triangle,
        Self::None,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Diamond => "Diamond",
            Self::Dot => "Dot",
            Self::SmallCircle => "Small circle",
            Self::Circle => "Circle",
            Self::SmallTriangle => "Small triangle",
            Self::Triangle => "Triangle",
            Self::None => "None",
        }
    }

    pub const fn config_value(self) -> &'static str {
        match self {
            Self::Diamond => "diamond",
            Self::Dot => "dot",
            Self::SmallCircle => "smallcircle",
            Self::Circle => "circle",
            Self::SmallTriangle => "smalltriangle",
            Self::Triangle => "triangle",
            Self::None => "none",
        }
    }

    pub const fn glyph(self) -> &'static str {
        match self {
            Self::Diamond => "◆",
            Self::Dot => "·",
            Self::SmallCircle => "•",
            Self::Circle => "●",
            Self::SmallTriangle => "▸",
            Self::Triangle => "▶",
            Self::None => "",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ToolBlockStyle {
    #[serde(default)]
    pub muted_collapsed: bool,
    #[serde(default)]
    pub dim_details: bool,
    #[serde(default)]
    pub bullet: BulletStyle,
}

impl Default for ToolBlockStyle {
    fn default() -> Self {
        Self {
            muted_collapsed: true,
            dim_details: true,
            bullet: BulletStyle::Diamond,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ThinkingBlockStyle {
    #[serde(default = "default_true")]
    pub accent_enabled: bool,
    #[serde(default = "default_true")]
    pub animate: bool,
    #[serde(default = "default_three")]
    pub truncated_lines: usize,
}

impl Default for ThinkingBlockStyle {
    fn default() -> Self {
        Self {
            accent_enabled: true,
            animate: true,
            truncated_lines: 3,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EditBlockStyle {
    #[serde(default = "default_true")]
    pub indent: bool,
    #[serde(default)]
    pub dual_line_numbers: bool,
    #[serde(default = "default_hunk_separator")]
    pub hunk_separator: String,
}

fn default_hunk_separator() -> String {
    "…".into()
}

fn default_true() -> bool {
    true
}


pub const SCREEN_READER_ENV: &str = "CA_SCREEN_READER";
pub const SCREEN_READER_SELECTION_OPEN: &str = "\u{27e6}";
pub const SCREEN_READER_SELECTION_CLOSE: &str = "\u{27e7}";

pub fn screen_reader_from_env() -> Option<bool> {
    let value = std::env::var_os(SCREEN_READER_ENV)?;
    let text = value.to_string_lossy();
    Some(!matches!(
        text.trim().to_ascii_lowercase().as_str(),
        "0" | "false" | "no" | "off"
    ))
}

pub fn screen_reader_enabled(config_flag: bool) -> bool {
    screen_reader_from_env().unwrap_or(config_flag)
}

pub fn screen_reader_selection(text: &str) -> String {
    format!("{SCREEN_READER_SELECTION_OPEN}{text}{SCREEN_READER_SELECTION_CLOSE}")
}

fn default_three() -> usize {
    3
}

impl Default for EditBlockStyle {
    fn default() -> Self {
        Self {
            indent: true,
            dual_line_numbers: false,
            hunk_separator: default_hunk_separator(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct BlockStyleConfig {
    #[serde(default)]
    pub tool: ToolBlockStyle,
    #[serde(default)]
    pub thinking: ThinkingBlockStyle,
    #[serde(default)]
    pub edit: EditBlockStyle,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ScrollbarConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub gap_left: u16,
    #[serde(default)]
    pub gap_right: u16,
}

impl Default for ScrollbarConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            gap_left: 0,
            gap_right: 0,
        }
    }
}

/// How `/diff` lays out a review. `auto` is unified below 110 columns and
/// side by side at 110 or wider.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum DiffView {
    #[default]
    Auto,
    Split,
    Unified,
}

pub const DIFF_SPLIT_MIN_COLUMNS: u16 = 110;

impl DiffView {
    pub const fn split(self, columns: u16) -> bool {
        match self {
            Self::Split => true,
            Self::Unified => false,
            Self::Auto => columns >= DIFF_SPLIT_MIN_COLUMNS,
        }
    }
}

fn diff_view_is_auto(view: &DiffView) -> bool {
    matches!(view, DiffView::Auto)
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UiConfig {
    #[serde(default)]
    pub theme: UiTheme,
    #[serde(default)]
    pub notification: NotificationStyle,
    /// OSC 9;4 tab progress. `auto` emits only on terminals that support it.
    #[serde(default, skip_serializing_if = "terminal_progress_is_auto")]
    pub terminal_progress: TerminalProgressMode,
    /// Add working, waiting, and done to the terminal title.
    #[serde(default, skip_serializing_if = "is_false")]
    pub terminal_progress_title: bool,
    #[serde(default)]
    pub status_indicators: bool,
    #[serde(default)]
    pub mouse: MouseMode,
    #[serde(default)]
    pub statusline: StatuslineConfig,
    #[serde(default)]
    pub transcript: TranscriptConfig,
    #[serde(default)]
    pub animation: AnimationConfig,
    #[serde(default)]
    pub compact_mode: bool,
    /// Pre-send task review. Off sends the next message without that review.
    #[serde(default)]
    pub filter_preview: bool,
    #[serde(default)]
    pub line_numbers: bool,
    /// `[ui] max_prose_width`. Unset wraps assistant prose at the terminal width.
    /// A column count wraps that prose on a wider terminal. Code blocks, tables,
    /// and fenced diffs keep the full width.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_prose_width: Option<u16>,
    #[serde(default)]
    pub show_thinking: bool,
    #[serde(default)]
    pub vim_mode: bool,
    #[serde(default)]
    pub blocks: BlockStyleConfig,
    #[serde(default)]
    pub auto_dark_theme: Option<UiTheme>,
    #[serde(default)]
    pub auto_light_theme: Option<UiTheme>,
    #[serde(default)]
    pub code_theme: Option<String>,
    #[serde(default)]
    pub scrollbar: ScrollbarConfig,
    /// Notes beside each settings row. On keeps the note on that row.
    #[serde(default = "default_true")]
    pub setting_descriptions: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub screen_reader: bool,
    /// `auto` follows `COLORTERM` and `TERM`. An explicit value forces that depth.
    #[serde(default)]
    pub color_depth: crate::terminal_awareness::ColorDepthSetting,
    /// Review diff layout for `/diff`: `auto`, `split`, or `unified`.
    #[serde(default, skip_serializing_if = "diff_view_is_auto")]
    pub diff_view: DiffView,
}

impl Default for UiConfig {
    fn default() -> Self {
        Self {
            theme: UiTheme::default(),
            notification: NotificationStyle::default(),
            terminal_progress: TerminalProgressMode::default(),
            terminal_progress_title: false,
            status_indicators: false,
            mouse: MouseMode::default(),
            statusline: StatuslineConfig::default(),
            transcript: TranscriptConfig::default(),
            animation: AnimationConfig::default(),
            compact_mode: false,
            filter_preview: false,
            line_numbers: false,
            max_prose_width: None,
            show_thinking: false,
            vim_mode: false,
            blocks: BlockStyleConfig::default(),
            auto_dark_theme: None,
            auto_light_theme: None,
            code_theme: None,
            scrollbar: ScrollbarConfig::default(),
            setting_descriptions: true,
            screen_reader: false,
            color_depth: crate::terminal_awareness::ColorDepthSetting::Auto,
            diff_view: DiffView::Auto,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatuslineUpdate {
    pub fields: Vec<StatusField>,
    pub custom_enabled: bool,
}

impl std::fmt::Debug for UiConfig {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("UiConfig")
            .field("theme", &self.theme)
            .field("notification", &self.notification)
            .field("terminal_progress", &self.terminal_progress)
            .field("terminal_progress_title", &self.terminal_progress_title)
            .field("status_indicators", &self.status_indicators)
            .field("screen_reader", &self.screen_reader)
            .field("mouse", &self.mouse)
            .field("statusline", &self.statusline)
            .field("transcript", &self.transcript)
            .finish()
    }
}

impl UiConfig {
    pub fn is_default(&self) -> bool {
        self == &Self::default()
    }

    pub fn validate(&self) -> Result<(), UiConfigError> {
        let mut seen = std::collections::HashSet::new();
        if self
            .statusline
            .fields
            .iter()
            .any(|field| !seen.insert(*field))
        {
            return Err(UiConfigError::DuplicateField);
        }
        if self.statusline.refresh_secs == 0
            || self.statusline.refresh_secs > MAX_STATUS_REFRESH_SECS
        {
            return Err(UiConfigError::InvalidRefreshInterval);
        }
        if let Some(command) = self.statusline.custom_command.as_deref() {
            if command.trim().is_empty()
                || command.len() > MAX_STATUS_COMMAND_BYTES
                || command
                    .chars()
                    .any(|ch| ch == '\0' || ch == '\r' || ch == '\n')
            {
                return Err(UiConfigError::InvalidCustomCommand);
            }
        }
        if self.statusline.custom_enabled && self.statusline.custom_command.is_none() {
            return Err(UiConfigError::MissingCustomCommand);
        }
        if self.max_prose_width == Some(0) {
            return Err(UiConfigError::InvalidProseWidth);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, thiserror::Error, PartialEq, Eq)]
pub enum UiConfigError {
    #[error("statusline fields must not contain duplicates")]
    DuplicateField,
    #[error("statusline refresh must be between 1 and 3600 seconds")]
    InvalidRefreshInterval,
    #[error("custom status command must be one non-empty line of at most 1024 bytes")]
    InvalidCustomCommand,
    #[error("custom status command cannot be enabled until a command is configured")]
    MissingCustomCommand,
    #[error("max prose width must be at least 1 column")]
    InvalidProseWidth,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusCommandOutput {
    pub text: String,
    pub truncated: bool,
}

#[derive(Debug, Clone, thiserror::Error, PartialEq, Eq)]
pub enum StatusCommandError {
    #[error("custom status commands require a native sandbox")]
    SandboxUnavailable,
    #[error("custom status command could not be started")]
    StartFailed,
    #[error("custom status command timed out")]
    TimedOut,
    #[error("custom status command failed")]
    Failed,
    #[error("custom status command returned no text")]
    Empty,
    #[error("custom status command returned invalid UTF-8")]
    InvalidOutput,
}

#[derive(Debug, Clone)]
pub struct StatusCommandRunner {
    backend: crate::sandbox::SandboxBackend,
    enforce_network_denial: bool,
}

impl Default for StatusCommandRunner {
    fn default() -> Self {
        Self {
            backend: crate::sandbox::SandboxBackend::new(crate::sandbox::SandboxMode::Required),
            enforce_network_denial: true,
        }
    }
}

impl StatusCommandRunner {
    #[cfg(test)]
    fn with_backend(backend: crate::sandbox::SandboxBackend, enforce_network_denial: bool) -> Self {
        Self {
            backend,
            enforce_network_denial,
        }
    }

    pub async fn run(
        &self,
        command_text: &str,
        cwd: &Path,
        roots: &[PathBuf],
    ) -> Result<StatusCommandOutput, StatusCommandError> {
        if !self.enforce_network_denial {
            return Err(StatusCommandError::SandboxUnavailable);
        }
        let temporary_directory =
            std::env::temp_dir().join(format!("ca-status-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&temporary_directory).map_err(|_| StatusCommandError::StartFailed)?;
        let prepared = self
            .backend
            .prepare_shell(
                command_text,
                &crate::sandbox::SandboxPolicy {
                    roots: roots.to_vec(),
                    read_only_roots: Vec::new(),
                    temporary_directory: temporary_directory.clone(),
                    network_allowed: false,
                    host_credentials: true,
                    proxy_port: None,
                    hide_other_processes: false,
                },
            )
            .map_err(|_| StatusCommandError::SandboxUnavailable);
        let prepared = match prepared {
            Ok(prepared) => prepared,
            Err(error) => {
                let _ = std::fs::remove_dir_all(&temporary_directory);
                return Err(error);
            }
        };

        let mut process = tokio::process::Command::new(prepared.program);
        process
            .args(prepared.arguments)
            .current_dir(cwd)
            .env_clear()
            .env(
                "PATH",
                "/usr/bin:/bin:/usr/sbin:/sbin:/opt/homebrew/bin:/usr/local/bin",
            )
            .env("TMPDIR", &temporary_directory)
            .env("CA_PROJECT_DIR", cwd)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            process.as_std_mut().process_group(0);
        }
        let mut child = match process.spawn() {
            Ok(child) => child,
            Err(_) => {
                let _ = std::fs::remove_dir_all(&temporary_directory);
                return Err(StatusCommandError::StartFailed);
            }
        };
        let pid = child.id();
        let mut guard = StatusProcessGuard::new(pid, temporary_directory);
        let stdout_reader = tokio::spawn(read_bounded(
            child.stdout.take(),
            STATUS_COMMAND_CONTENT_BYTES,
        ));
        let stderr_reader = tokio::spawn(read_bounded(child.stderr.take(), 0));
        let status = tokio::time::timeout(STATUS_COMMAND_TIMEOUT, child.wait()).await;
        guard.terminate();
        if status.is_err() {
            let _ = child.start_kill();
        }
        let _ = child.wait().await;
        let stdout = stdout_reader.await.unwrap_or_default();
        let _ = stderr_reader.await;
        guard.complete();
        match status {
            Err(_) => return Err(StatusCommandError::TimedOut),
            Ok(Err(_)) => return Err(StatusCommandError::Failed),
            Ok(Ok(status)) if !status.success() => return Err(StatusCommandError::Failed),
            Ok(Ok(_)) => (),
        }
        let (source, retained_bytes) = valid_utf8_prefix(&stdout.kept)?;
        let safe = crate::terminal_text::sanitize_terminal_text(source);
        let one_line = safe.split_whitespace().collect::<Vec<_>>().join(" ");
        if one_line.is_empty() {
            return Err(StatusCommandError::Empty);
        }
        let omitted = stdout.total.saturating_sub(retained_bytes);
        let text = if omitted == 0 {
            one_line
        } else {
            format!("{one_line}… [{omitted} bytes omitted]")
        };
        Ok(StatusCommandOutput {
            truncated: omitted > 0,
            text,
        })
    }
}

#[derive(Default)]
struct BoundedRead {
    kept: Vec<u8>,
    total: usize,
}

async fn read_bounded<R>(reader: Option<R>, limit: usize) -> BoundedRead
where
    R: tokio::io::AsyncRead + Unpin,
{
    let Some(mut reader) = reader else {
        return BoundedRead::default();
    };
    let mut result = BoundedRead::default();
    let mut buffer = [0_u8; 1024];
    loop {
        match reader.read(&mut buffer).await {
            Ok(0) | Err(_) => break,
            Ok(read) => {
                result.total = result.total.saturating_add(read);
                let remaining = limit.saturating_sub(result.kept.len());
                result
                    .kept
                    .extend_from_slice(&buffer[..read.min(remaining)]);
            }
        }
    }
    result
}

fn valid_utf8_prefix(bytes: &[u8]) -> Result<(&str, usize), StatusCommandError> {
    match std::str::from_utf8(bytes) {
        Ok(value) => Ok((value, bytes.len())),
        Err(error) if error.error_len().is_none() => {
            let end = error.valid_up_to();
            std::str::from_utf8(&bytes[..end])
                .map(|value| (value, end))
                .map_err(|_| StatusCommandError::InvalidOutput)
        }
        Err(_) => Err(StatusCommandError::InvalidOutput),
    }
}

fn terminate_process_group(pid: Option<u32>) {
    #[cfg(unix)]
    if let Some(pid) = pid {
        let _ = nix::sys::signal::killpg(
            nix::unistd::Pid::from_raw(pid as i32),
            nix::sys::signal::Signal::SIGKILL,
        );
    }
}

struct StatusProcessGuard {
    pid: Option<u32>,
    temporary_directory: PathBuf,
    armed: bool,
}

impl StatusProcessGuard {
    fn new(pid: Option<u32>, temporary_directory: PathBuf) -> Self {
        Self {
            pid,
            temporary_directory,
            armed: true,
        }
    }

    fn terminate(&self) {
        terminate_process_group(self.pid);
    }

    fn complete(&mut self) {
        self.armed = false;
        let _ = std::fs::remove_dir_all(&self.temporary_directory);
    }
}

impl Drop for StatusProcessGuard {
    fn drop(&mut self) {
        if self.armed {
            self.terminate();
            let _ = std::fs::remove_dir_all(&self.temporary_directory);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn defaults_preserve_existing_status_surface() {
        let config = UiConfig::default();
        assert_eq!(config.theme, UiTheme::Default);
        assert_eq!(config.notification, NotificationStyle::Off);
        assert_eq!(config.terminal_progress, TerminalProgressMode::Auto);
        assert!(!config.terminal_progress_title);
        assert!(!config.status_indicators);
        assert!(!config.filter_preview);
        assert!(!config.line_numbers);
        assert!(!config.show_thinking);
        assert!(!config.vim_mode);
        assert!(!config.screen_reader);
        assert!(config.setting_descriptions);
        let missing: UiConfig = toml::from_str("").unwrap();
        assert!(missing.setting_descriptions);
        assert_eq!(missing.code_theme, None);
        let hidden: UiConfig = toml::from_str("setting_descriptions = false").unwrap();
        assert!(!hidden.setting_descriptions);
        assert_eq!(config.code_theme, None);
        assert_eq!(config.mouse, MouseMode::Scroll);
        assert_eq!(
            config.color_depth,
            crate::terminal_awareness::ColorDepthSetting::Auto
        );
        assert_eq!(config.statusline.fields, default_status_fields());
        assert!(!config.statusline.custom_enabled);
        assert!(!config.transcript.timestamps);
        assert!(!config.transcript.assistant_footers);
        assert!(config.validate().is_ok());
        assert!(!config.animation.motion_reduced());
        assert_eq!(config.animation.fps, 30);
    }

    #[test]
    fn reduced_motion_defaults_off_and_fps_zero_is_equivalent() {
        let missing: UiConfig = toml::from_str("").unwrap();
        assert!(!missing.animation.reduced_motion);
        assert_eq!(missing.animation.fps, 30);
        assert!(!missing.animation.motion_reduced());

        let flagged: UiConfig = toml::from_str("[animation]\nreduced_motion = true\n").unwrap();
        assert!(flagged.animation.reduced_motion);
        assert_eq!(flagged.animation.fps, 30);
        assert!(flagged.animation.motion_reduced());

        let zero_fps: UiConfig = toml::from_str("[animation]\nfps = 0\n").unwrap();
        assert!(!zero_fps.animation.reduced_motion);
        assert!(zero_fps.animation.motion_reduced());

        let both_off: UiConfig =
            toml::from_str("[animation]\nfps = 30\nreduced_motion = false\n").unwrap();
        assert!(!both_off.animation.motion_reduced());
        assert!(both_off.validate().is_ok());
    }

    #[test]
    fn context_percent_is_on_by_default_and_parses_as_context_percent() {
        assert_eq!(StatusField::ContextPercent.label(), "Context percent");
        assert_eq!(
            StatusField::ContextPercent.config_value(),
            "context_percent"
        );
        assert_eq!(
            default_status_fields().first().copied(),
            Some(StatusField::ContextPercent)
        );
        let config: UiConfig = toml::from_str(
            r#"
[statusline]
fields = ["context_percent"]
"#,
        )
        .unwrap();
        assert_eq!(config.statusline.fields, vec![StatusField::ContextPercent]);
        assert!(config.validate().is_ok());
        let missing: UiConfig = toml::from_str("").unwrap();
        assert!(missing
            .statusline
            .fields
            .contains(&StatusField::ContextPercent));
    }

    #[test]
    fn code_theme_parses_and_unknown_names_still_validate() {
        let named: UiConfig = toml::from_str("code_theme = \"InspiredGitHub\"\n").unwrap();
        assert_eq!(named.code_theme.as_deref(), Some("InspiredGitHub"));
        assert!(named.validate().is_ok());
        let unknown: UiConfig = toml::from_str("code_theme = \"not-a-theme\"\n").unwrap();
        assert_eq!(unknown.code_theme.as_deref(), Some("not-a-theme"));
        assert!(unknown.validate().is_ok());
        let blank: UiConfig = toml::from_str("code_theme = \"  \"\n").unwrap();
        assert_eq!(
            crate::markdown::effective_syntax_theme(
                true,
                Some("base16-ocean.dark"),
                blank.code_theme.as_deref()
            ),
            Some("base16-ocean.dark")
        );
    }

    #[test]
    fn transcript_metadata_and_usage_status_fields_are_explicit_and_default_off() {
        let config: UiConfig = toml::from_str(
            r#"
[transcript]
timestamps = true
assistant_footers = true

[statusline]
fields = ["generation_speed", "sitting_cost"]
"#,
        )
        .unwrap();
        assert!(config.transcript.timestamps);
        assert!(config.transcript.assistant_footers);
        assert_eq!(
            config.statusline.fields,
            vec![StatusField::GenerationSpeed, StatusField::SittingCost]
        );
        assert!(config.validate().is_ok());
    }

    #[test]
    fn notification_config_and_terminal_sequences_are_exact() {
        let config: UiConfig = toml::from_str("notification = \"osc9\"\n").unwrap();
        assert_eq!(config.notification, NotificationStyle::Osc9);
        assert_eq!(
            notification_sequence(NotificationStyle::Bel, false).as_deref(),
            Some("\u{7}")
        );
        let plain = "\u{1b}]9;ca: ready\u{7}";
        assert_eq!(
            notification_sequence(NotificationStyle::Osc9, false).as_deref(),
            Some(plain)
        );
        assert_eq!(
            notification_sequence(NotificationStyle::Osc9, true),
            Some(format!("\u{1b}Ptmux;\u{1b}{plain}\u{1b}\\"))
        );
        assert_eq!(notification_sequence(NotificationStyle::Off, false), None);
    }

    #[test]
    fn max_prose_width_is_unset_until_a_column_count_is_configured() {
        let config = UiConfig::default();
        assert_eq!(config.max_prose_width, None);
        assert!(config.is_default());
        let missing: UiConfig = toml::from_str("").unwrap();
        assert_eq!(missing.max_prose_width, None);
        let set: UiConfig = toml::from_str("max_prose_width = 100\n").unwrap();
        assert_eq!(set.max_prose_width, Some(100));
        assert!(set.validate().is_ok());
        assert!(!set.is_default());
        let mut themed = UiConfig::default();
        themed.compact_mode = true;
        let stored = toml::to_string(&themed).unwrap();
        assert!(!stored.contains("max_prose_width"));
        let mut zero = UiConfig::default();
        zero.max_prose_width = Some(0);
        assert_eq!(zero.validate(), Err(UiConfigError::InvalidProseWidth));
    }

    #[test]
    fn terminal_progress_config_accepts_auto_on_and_off() {
        let missing: UiConfig = toml::from_str("").unwrap();
        assert_eq!(missing.terminal_progress, TerminalProgressMode::Auto);
        assert!(!missing.terminal_progress_title);
        let enabled: UiConfig =
            toml::from_str("terminal_progress = \"on\"\nterminal_progress_title = true\n").unwrap();
        assert_eq!(enabled.terminal_progress, TerminalProgressMode::On);
        assert!(enabled.terminal_progress_title);
        let disabled: UiConfig = toml::from_str("terminal_progress = \"off\"\n").unwrap();
        assert_eq!(disabled.terminal_progress, TerminalProgressMode::Off);
        assert!(toml::from_str::<UiConfig>("terminal_progress = \"maybe\"\n").is_err());
        assert!(!enabled.is_default());
        assert!(missing.is_default());
    }

    #[test]
    fn color_depth_and_ansi_themes_parse_from_config() {
        let missing: UiConfig = toml::from_str("").unwrap();
        assert_eq!(
            missing.color_depth,
            crate::terminal_awareness::ColorDepthSetting::Auto
        );
        let depth: UiConfig = toml::from_str("color_depth = \"ansi256\"\n").unwrap();
        assert_eq!(
            depth.color_depth,
            crate::terminal_awareness::ColorDepthSetting::Ansi256
        );
        let forced: UiConfig = toml::from_str("color_depth = \"24bit\"\n").unwrap();
        assert_eq!(
            forced.color_depth,
            crate::terminal_awareness::ColorDepthSetting::Truecolor
        );
        for (value, theme) in [
            ("dark-ansi", UiTheme::DarkAnsi),
            ("light-ansi", UiTheme::LightAnsi),
            ("dark-daltonized", UiTheme::DarkDaltonized),
            ("light-daltonized", UiTheme::LightDaltonized),
        ] {
            let parsed: UiConfig = toml::from_str(&format!("theme = \"{value}\"\n")).unwrap();
            assert_eq!(parsed.theme, theme);
            assert_eq!(theme.config_value(), value);
            assert!(theme.label().len() <= 12, "{}", theme.label());
        }
    }

    #[test]
    fn mouse_mode_defaults_to_scroll_and_accepts_explicit_off() {
        let defaulted: UiConfig = toml::from_str("").unwrap();
        assert_eq!(defaulted.mouse, MouseMode::Scroll);
        let disabled: UiConfig = toml::from_str("mouse = \"off\"\n").unwrap();
        assert_eq!(disabled.mouse, MouseMode::Off);
    }

    #[test]
    fn validation_rejects_duplicates_missing_commands_and_bad_intervals() {
        let mut config = UiConfig::default();
        config.statusline.fields.push(StatusField::Messages);
        assert_eq!(config.validate(), Err(UiConfigError::DuplicateField));
        config.statusline.fields.pop();
        config.statusline.custom_enabled = true;
        assert_eq!(config.validate(), Err(UiConfigError::MissingCustomCommand));
        config.statusline.custom_enabled = false;
        config.statusline.refresh_secs = 0;
        assert_eq!(
            config.validate(),
            Err(UiConfigError::InvalidRefreshInterval)
        );
    }

    #[tokio::test]
    async fn runner_requires_an_enforceable_sandbox() {
        let runner = StatusCommandRunner::with_backend(
            crate::sandbox::SandboxBackend::new(crate::sandbox::SandboxMode::PolicyOnly),
            false,
        );
        let output = runner.run("printf unsafe", Path::new("/tmp"), &[]).await;
        assert_eq!(output, Err(StatusCommandError::SandboxUnavailable));
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn fake_required_sandbox_proves_profile_network_denial_and_output_bound() {
        let temp = tempfile::tempdir().unwrap();
        let fake = temp.path().join("sandbox-exec");
        std::fs::write(
            &fake,
            "#!/bin/sh\nprofile=$2\ncase \"$profile\" in *'(deny network*)'*) ;; *) exit 9 ;; esac\nshift 2\nexec \"$@\"\n",
        )
        .unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let backend = crate::sandbox::SandboxBackend::with_executable(
            crate::sandbox::SandboxMode::Required,
            fake,
        );
        let runner = StatusCommandRunner::with_backend(backend, true);
        let payload = [b"ready\n".as_slice(), &[b'x'; 5000]].concat();
        std::fs::write(temp.path().join("output"), &payload).unwrap();
        let result = runner
            .run(
                "cat \"$CA_PROJECT_DIR/output\"",
                temp.path(),
                &[temp.path().to_path_buf()],
            )
            .await
            .unwrap();
        assert!(result.truncated);
        assert!(result.text.starts_with("ready "));
        assert!(result.text.contains("bytes omitted"));
        assert!(result.text.contains(&format!(
            "{} bytes omitted",
            payload.len() - STATUS_COMMAND_CONTENT_BYTES
        )));
        assert!(result.text.len() <= STATUS_COMMAND_OUTPUT_BYTES);
    }

    #[tokio::test]
    async fn aborting_runner_kills_the_full_process_group() {
        let temp = tempfile::tempdir().unwrap();
        let fake = temp.path().join("sandbox-exec");
        std::fs::write(&fake, "#!/bin/sh\nshift 2\nexec \"$@\"\n").unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let runner = StatusCommandRunner::with_backend(
            crate::sandbox::SandboxBackend::with_executable(
                crate::sandbox::SandboxMode::Required,
                fake,
            ),
            true,
        );
        let marker = temp.path().join("descendant-survived");
        let command = format!("(sleep 1; printf leaked > '{}') & wait", marker.display());
        let cwd = temp.path().to_path_buf();
        let root = cwd.clone();
        let task = tokio::spawn(async move { runner.run(&command, &cwd, &[root]).await });
        tokio::time::sleep(Duration::from_millis(100)).await;
        task.abort();
        let _ = task.await;
        tokio::time::sleep(Duration::from_millis(1_100)).await;
        assert!(!marker.exists());
    }

    #[test]
    fn screen_reader_config_and_env_override() {
        let missing: UiConfig = toml::from_str("").unwrap();
        assert!(!missing.screen_reader);
        assert!(missing.is_default());
        let enabled: UiConfig = toml::from_str("screen_reader = true\n").unwrap();
        assert!(enabled.screen_reader);
        assert!(!enabled.is_default());
        let serialized = toml::to_string(&enabled).unwrap();
        assert!(serialized.contains("screen_reader = true"));
        assert!(!toml::to_string(&UiConfig::default())
            .unwrap()
            .contains("screen_reader"));
        assert_eq!(
            screen_reader_selection("run once"),
            format!("{SCREEN_READER_SELECTION_OPEN}run once{SCREEN_READER_SELECTION_CLOSE}")
        );

        struct Restore(Option<std::ffi::OsString>);
        impl Drop for Restore {
            fn drop(&mut self) {
                match self.0.take() {
                    Some(value) => std::env::set_var(SCREEN_READER_ENV, value),
                    None => std::env::remove_var(SCREEN_READER_ENV),
                }
            }
        }
        let _restore = Restore(std::env::var_os(SCREEN_READER_ENV));
        std::env::remove_var(SCREEN_READER_ENV);
        assert!(!screen_reader_enabled(false));
        assert!(screen_reader_enabled(true));
        std::env::set_var(SCREEN_READER_ENV, "1");
        assert!(screen_reader_enabled(false));
        std::env::set_var(SCREEN_READER_ENV, "");
        assert_eq!(screen_reader_from_env(), Some(true));
        for token in ["0", "false", "no", "off", "OFF"] {
            std::env::set_var(SCREEN_READER_ENV, token);
            assert!(!screen_reader_enabled(true), "{token}");
        }
    }

    #[test]
    fn diff_view_defaults_to_auto_and_accepts_split_or_unified() {
        let missing: UiConfig = toml::from_str("").unwrap();
        assert_eq!(missing.diff_view, DiffView::Auto);
        assert!(!DiffView::Auto.split(109));
        assert!(DiffView::Auto.split(110));
        assert!(DiffView::Auto.split(200));
        assert!(DiffView::Split.split(20));
        assert!(!DiffView::Unified.split(200));
        let split: UiConfig = toml::from_str("diff_view = \"split\"\n").unwrap();
        assert_eq!(split.diff_view, DiffView::Split);
        let unified: UiConfig = toml::from_str("diff_view = \"unified\"\n").unwrap();
        assert_eq!(unified.diff_view, DiffView::Unified);
        assert!(toml::from_str::<UiConfig>("diff_view = \"columns\"\n").is_err());
        let mut saved = UiConfig::default();
        saved.theme = UiTheme::Ocean;
        let text = toml::to_string(&saved).unwrap();
        assert!(
            !text.contains("diff_view"),
            "the default auto layout stays out of saved config: {text}"
        );
        saved.diff_view = DiffView::Unified;
        let text = toml::to_string(&saved).unwrap();
        assert!(
            text.contains("unified"),
            "an explicit layout is saved: {text}"
        );
    }
}
