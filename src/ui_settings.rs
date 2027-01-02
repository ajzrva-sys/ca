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
    /// Catppuccin Mocha. Dark built-in from the published palette.
    CatppuccinMocha,
    /// Catppuccin Latte. Light built-in from the published palette.
    CatppuccinLatte,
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
    pub const ALL: [Self; 13] = [
        Self::Default,
        Self::Ocean,
        Self::Amber,
        Self::Mimocode,
        Self::Mono,
        Self::RosePine,
        Self::CatppuccinMocha,
        Self::CatppuccinLatte,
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
            Self::CatppuccinMocha => "Catppuccin Mocha",
            Self::CatppuccinLatte => "Catppuccin Latte",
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
            Self::CatppuccinMocha => "catppuccin-mocha",
            Self::CatppuccinLatte => "catppuccin-latte",
            Self::Terminal => "terminal",
            Self::DarkAnsi => "dark-ansi",
            Self::LightAnsi => "light-ansi",
            Self::DarkDaltonized => "dark-daltonized",
            Self::LightDaltonized => "light-daltonized",
        }
    }

    pub fn from_config_value(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|theme| theme.config_value() == value)
    }

    pub const fn builtin_names() -> &'static str {
        "default, ocean, amber, mimocode, mono, rose-pine, or terminal"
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
    /// File stem of a theme under the config or project `themes/` directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_theme: Option<String>,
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
            user_theme: None,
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
            .field("user_theme", &self.user_theme)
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
                    host_credentials_writable: true,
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

const MAX_USER_THEME_FILES: usize = 32;
const MAX_USER_THEME_BYTES: u64 = 64 * 1024;
const USER_THEME_POLL_INTERVAL: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeColorSlot {
    Accent,
    Heading,
    HeadingText,
    Link,
    Plan,
    Text,
    AccentForeground,
    TitleHintBackground,
    Surface,
    CodeBackground,
    Border,
    Muted,
    Strong,
    Warning,
    Error,
    Success,
    DiffInsertFg,
    DiffInsertBg,
    DiffDeleteFg,
    DiffDeleteBg,
    DiffHunkFg,
    DiffFileHeaderFg,
    PasteFg,
    PasteBg,
    MdH1,
    MdH2,
    MdH3,
    MdH4,
    MdH5,
    MdH6,
    StateNeedsInput,
    StateCompleted,
    StateFailed,
    StateBlocked,
    StateIdle,
    StateWorking,
    ScrollbarFg,
    ScrollbarBg,
    SelectionBorder,
    HoverBorder,
    ApprovalPending,
    ApprovalAccept,
    ApprovalDeny,
    BannerFg,
    BannerBg,
    ToolFrame,
    SearchMatchText,
    SearchMatchBg,
    Categorical0,
    Categorical1,
    Categorical2,
    Categorical3,
    Categorical4,
    Categorical5,
    Categorical6,
    Categorical7,
}

impl ThemeColorSlot {
    pub const ALL: [Self; 56] = [
        Self::Accent,
        Self::Heading,
        Self::HeadingText,
        Self::Link,
        Self::Plan,
        Self::Text,
        Self::AccentForeground,
        Self::TitleHintBackground,
        Self::Surface,
        Self::CodeBackground,
        Self::Border,
        Self::Muted,
        Self::Strong,
        Self::Warning,
        Self::Error,
        Self::Success,
        Self::DiffInsertFg,
        Self::DiffInsertBg,
        Self::DiffDeleteFg,
        Self::DiffDeleteBg,
        Self::DiffHunkFg,
        Self::DiffFileHeaderFg,
        Self::PasteFg,
        Self::PasteBg,
        Self::MdH1,
        Self::MdH2,
        Self::MdH3,
        Self::MdH4,
        Self::MdH5,
        Self::MdH6,
        Self::StateNeedsInput,
        Self::StateCompleted,
        Self::StateFailed,
        Self::StateBlocked,
        Self::StateIdle,
        Self::StateWorking,
        Self::ScrollbarFg,
        Self::ScrollbarBg,
        Self::SelectionBorder,
        Self::HoverBorder,
        Self::ApprovalPending,
        Self::ApprovalAccept,
        Self::ApprovalDeny,
        Self::BannerFg,
        Self::BannerBg,
        Self::ToolFrame,
        Self::SearchMatchText,
        Self::SearchMatchBg,
        Self::Categorical0,
        Self::Categorical1,
        Self::Categorical2,
        Self::Categorical3,
        Self::Categorical4,
        Self::Categorical5,
        Self::Categorical6,
        Self::Categorical7,
    ];

    pub const fn key(self) -> &'static str {
        match self {
            Self::Accent => "accent",
            Self::Heading => "heading",
            Self::HeadingText => "heading_text",
            Self::Link => "link",
            Self::Plan => "plan",
            Self::Text => "text",
            Self::AccentForeground => "accent_foreground",
            Self::TitleHintBackground => "title_hint_background",
            Self::Surface => "surface",
            Self::CodeBackground => "code_background",
            Self::Border => "border",
            Self::Muted => "muted",
            Self::Strong => "strong",
            Self::Warning => "warning",
            Self::Error => "error",
            Self::Success => "success",
            Self::DiffInsertFg => "diff_insert_fg",
            Self::DiffInsertBg => "diff_insert_bg",
            Self::DiffDeleteFg => "diff_delete_fg",
            Self::DiffDeleteBg => "diff_delete_bg",
            Self::DiffHunkFg => "diff_hunk_fg",
            Self::DiffFileHeaderFg => "diff_file_header_fg",
            Self::PasteFg => "paste_fg",
            Self::PasteBg => "paste_bg",
            Self::MdH1 => "md_h1",
            Self::MdH2 => "md_h2",
            Self::MdH3 => "md_h3",
            Self::MdH4 => "md_h4",
            Self::MdH5 => "md_h5",
            Self::MdH6 => "md_h6",
            Self::StateNeedsInput => "state_needs_input",
            Self::StateCompleted => "state_completed",
            Self::StateFailed => "state_failed",
            Self::StateBlocked => "state_blocked",
            Self::StateIdle => "state_idle",
            Self::StateWorking => "state_working",
            Self::ScrollbarFg => "scrollbar_fg",
            Self::ScrollbarBg => "scrollbar_bg",
            Self::SelectionBorder => "selection_border",
            Self::HoverBorder => "hover_border",
            Self::ApprovalPending => "approval_pending",
            Self::ApprovalAccept => "approval_accept",
            Self::ApprovalDeny => "approval_deny",
            Self::BannerFg => "banner_fg",
            Self::BannerBg => "banner_bg",
            Self::ToolFrame => "tool_frame",
            Self::SearchMatchText => "search_match_text",
            Self::SearchMatchBg => "search_match_bg",
            Self::Categorical0 => "categorical_0",
            Self::Categorical1 => "categorical_1",
            Self::Categorical2 => "categorical_2",
            Self::Categorical3 => "categorical_3",
            Self::Categorical4 => "categorical_4",
            Self::Categorical5 => "categorical_5",
            Self::Categorical6 => "categorical_6",
            Self::Categorical7 => "categorical_7",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|slot| slot.key() == name)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeColor {
    Rgb(u8, u8, u8),
    Black,
    Red,
    Green,
    Yellow,
    Blue,
    Magenta,
    Cyan,
    White,
    Gray,
    DarkGray,
    LightRed,
    LightGreen,
    LightYellow,
    LightBlue,
    LightMagenta,
    LightCyan,
    Reset,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UserThemeParse {
    Applied {
        base: UiTheme,
        overrides: Vec<(ThemeColorSlot, ThemeColor)>,
        syntax_theme: Option<String>,
    },
    Rejected {
        base: Option<UiTheme>,
        error: String,
    },
}

pub fn parse_user_theme_json(text: &str) -> UserThemeParse {
    let value: serde_json::Value = match serde_json::from_str(text) {
        Ok(value) => value,
        Err(error) => {
            return UserThemeParse::Rejected {
                base: None,
                error: format!("theme file is not valid JSON: {error}"),
            };
        }
    };
    let Some(object) = value.as_object() else {
        return UserThemeParse::Rejected {
            base: None,
            error: "theme file must be a JSON object with a base theme".into(),
        };
    };
    let base = match object.get("base") {
        Some(serde_json::Value::String(name)) => {
            let name = name.trim();
            match UiTheme::from_config_value(name) {
                Some(theme) => Some(theme),
                None => {
                    return UserThemeParse::Rejected {
                        base: None,
                        error: format!(
                            "unknown base theme `{name}`; expected {}",
                            UiTheme::builtin_names()
                        ),
                    };
                }
            }
        }
        Some(_) => {
            return UserThemeParse::Rejected {
                base: None,
                error: "base must be the name of a built-in theme".into(),
            };
        }
        None => {
            return UserThemeParse::Rejected {
                base: None,
                error: "theme file requires a base built-in theme".into(),
            };
        }
    };
    let mut overrides = Vec::new();
    let mut syntax_theme = None;
    let mut errors = Vec::new();
    for (key, value) in object {
        if key == "base" {
            continue;
        }
        if key == "syntax_theme" {
            match value
                .as_str()
                .map(str::trim)
                .filter(|name| !name.is_empty())
            {
                Some(name) if crate::markdown::bundled_syntax_theme(name).is_some() => {
                    syntax_theme = Some(name.to_string());
                }
                Some(name) => errors.push(format!("unknown syntax theme `{name}`")),
                None => errors.push("syntax_theme must be a bundled theme name".into()),
            }
            continue;
        }
        let Some(slot) = ThemeColorSlot::parse(key) else {
            errors.push(format!("unknown theme key `{key}`"));
            continue;
        };
        match parse_theme_color(value) {
            Ok(color) => overrides.push((slot, color)),
            Err(error) => errors.push(format!("{key}: {error}")),
        }
    }
    if errors.is_empty() {
        UserThemeParse::Applied {
            base: base.unwrap_or_default(),
            overrides,
            syntax_theme,
        }
    } else {
        UserThemeParse::Rejected {
            base,
            error: join_theme_errors(&errors),
        }
    }
}

fn join_theme_errors(errors: &[String]) -> String {
    const SHOWN: usize = 4;
    if errors.len() <= SHOWN {
        return errors.join("; ");
    }
    let extra = errors.len() - SHOWN;
    format!(
        "{}; and {extra} more",
        errors
            .iter()
            .take(SHOWN)
            .cloned()
            .collect::<Vec<_>>()
            .join("; ")
    )
}

pub fn parse_theme_color(value: &serde_json::Value) -> Result<ThemeColor, String> {
    let Some(text) = value.as_str() else {
        return Err("expected a color string such as #rrggbb".into());
    };
    parse_theme_color_str(text)
}

pub fn parse_theme_color_str(text: &str) -> Result<ThemeColor, String> {
    let text = text.trim();
    if let Some(hex) = text.strip_prefix('#') {
        return parse_hex_color(hex);
    }
    if let Some(inner) = text
        .strip_prefix("rgb(")
        .and_then(|rest| rest.strip_suffix(')'))
    {
        return parse_rgb_color(inner);
    }
    match text.to_ascii_lowercase().as_str() {
        "black" => Ok(ThemeColor::Black),
        "red" => Ok(ThemeColor::Red),
        "green" => Ok(ThemeColor::Green),
        "yellow" => Ok(ThemeColor::Yellow),
        "blue" => Ok(ThemeColor::Blue),
        "magenta" => Ok(ThemeColor::Magenta),
        "cyan" => Ok(ThemeColor::Cyan),
        "white" => Ok(ThemeColor::White),
        "gray" | "grey" => Ok(ThemeColor::Gray),
        "darkgray" | "darkgrey" | "dark-gray" | "dark_gray" => Ok(ThemeColor::DarkGray),
        "lightred" | "light-red" | "light_red" => Ok(ThemeColor::LightRed),
        "lightgreen" | "light-green" | "light_green" => Ok(ThemeColor::LightGreen),
        "lightyellow" | "light-yellow" | "light_yellow" => Ok(ThemeColor::LightYellow),
        "lightblue" | "light-blue" | "light_blue" => Ok(ThemeColor::LightBlue),
        "lightmagenta" | "light-magenta" | "light_magenta" => Ok(ThemeColor::LightMagenta),
        "lightcyan" | "light-cyan" | "light_cyan" => Ok(ThemeColor::LightCyan),
        "reset" => Ok(ThemeColor::Reset),
        _ => Err(format!(
            "`{text}` is not a color; use #RGB, #RRGGBB, rgb(r, g, b), or a named ANSI color"
        )),
    }
}

fn parse_hex_color(hex: &str) -> Result<ThemeColor, String> {
    let expanded = match hex.len() {
        3 | 6 => hex.to_string(),
        length => {
            return Err(format!(
                "#{hex} has {length} hex digits; use #RGB or #RRGGBB"
            ));
        }
    };
    if !expanded.chars().all(|ch| ch.is_ascii_hexdigit()) {
        return Err(format!("#{hex} is not hexadecimal"));
    }
    let digits = if hex.len() == 3 {
        let chars: Vec<char> = hex.chars().collect();
        format!("{0}{0}{1}{1}{2}{2}", chars[0], chars[1], chars[2])
    } else {
        expanded
    };
    let value =
        u32::from_str_radix(&digits, 16).map_err(|_| format!("#{hex} is not hexadecimal"))?;
    Ok(ThemeColor::Rgb(
        ((value >> 16) & 0xff) as u8,
        ((value >> 8) & 0xff) as u8,
        (value & 0xff) as u8,
    ))
}

fn parse_rgb_color(inner: &str) -> Result<ThemeColor, String> {
    let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
    if parts.len() != 3 {
        return Err("rgb() needs three components from 0 to 255".into());
    }
    let mut channels = [0u8; 3];
    for (index, part) in parts.iter().enumerate() {
        if part.is_empty() || !part.chars().all(|ch| ch.is_ascii_digit()) {
            return Err(format!("rgb() component `{part}` is not an integer"));
        }
        let value: u16 = part
            .parse()
            .map_err(|_| format!("rgb() component `{part}` is not an integer"))?;
        if value > 255 {
            return Err(format!("rgb() component {value} is outside 0 to 255"));
        }
        channels[index] = value as u8;
    }
    Ok(ThemeColor::Rgb(channels[0], channels[1], channels[2]))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserThemeOrigin {
    Config,
    Project,
}

impl UserThemeOrigin {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Config => "config",
            Self::Project => "project",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserThemeFile {
    pub id: String,
    pub origin: UserThemeOrigin,
    pub path: PathBuf,
    pub base: UiTheme,
    pub overrides: Vec<(ThemeColorSlot, ThemeColor)>,
    pub syntax_theme: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ThemeSourceBytes {
    Read(Vec<u8>),
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ThemeSource {
    path: PathBuf,
    origin: UserThemeOrigin,
    bytes: ThemeSourceBytes,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ThemeChoice {
    Builtin(UiTheme),
    User { id: String, base: UiTheme },
}

impl ThemeChoice {
    pub fn base(&self) -> UiTheme {
        match self {
            Self::Builtin(theme) | Self::User { base: theme, .. } => *theme,
        }
    }

    pub fn user_id(&self) -> Option<&str> {
        match self {
            Self::Builtin(_) => None,
            Self::User { id, .. } => Some(id.as_str()),
        }
    }

    pub fn saved_label(&self) -> String {
        match self {
            Self::Builtin(theme) => theme.label().to_string(),
            Self::User { id, .. } => id.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ThemeRow {
    Builtin(UiTheme),
    User(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserThemePoll {
    pub changed: bool,
    pub notice: Option<String>,
}

impl UserThemePoll {
    fn unchanged() -> Self {
        Self {
            changed: false,
            notice: None,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct UserThemeState {
    pub config_themes: Option<PathBuf>,
    pub active: Option<String>,
    pub themes: Vec<UserThemeFile>,
    pub warning: Option<String>,
    sources: Vec<ThemeSource>,
    checked_at: Option<std::time::Instant>,
    booted: bool,
}

impl UserThemeState {
    pub fn poll(&mut self, cwd: &Path, now: std::time::Instant, force: bool) -> UserThemePoll {
        let Some(config_themes) = self.config_themes.clone() else {
            return UserThemePoll::unchanged();
        };
        if !force {
            if let Some(checked) = self.checked_at {
                if now.saturating_duration_since(checked) < USER_THEME_POLL_INTERVAL {
                    return UserThemePoll::unchanged();
                }
            }
        }
        self.checked_at = Some(now);
        let project_themes = cwd.join(".ca").join("themes");
        let (sources, warning) = read_theme_sources(&config_themes, &project_themes);
        if sources == self.sources && warning == self.warning && self.booted {
            return UserThemePoll::unchanged();
        }
        let previous = self.themes.clone();
        let first = !self.booted;
        self.sources = sources;
        self.warning = warning;
        self.themes = themes_from_sources(&self.sources);
        self.booted = true;
        let changed = previous != self.themes;
        let notice = self
            .active
            .as_deref()
            .and_then(|id| active_theme_notice(id, &previous, &self.themes, first));
        UserThemePoll { changed, notice }
    }

    pub fn active_file(&self) -> Option<&UserThemeFile> {
        let id = self.active.as_deref()?;
        self.themes.iter().find(|theme| theme.id == id)
    }
}

fn active_theme_notice(
    id: &str,
    previous: &[UserThemeFile],
    current: &[UserThemeFile],
    first: bool,
) -> Option<String> {
    let before = previous.iter().find(|theme| theme.id == id);
    let after = current.iter().find(|theme| theme.id == id);
    if !first && before == after {
        return None;
    }
    match after {
        None => Some(format!(
            "User theme `{id}` was not found; using the built-in theme"
        )),
        Some(theme) => match theme.error.as_deref() {
            Some(error) => Some(format!(
                "User theme `{id}` was rejected: {error}; using {}",
                theme.base.label()
            )),
            None if first => None,
            None => Some(format!("User theme `{id}` reloaded")),
        },
    }
}

#[cfg(test)]
pub fn load_user_themes(
    config_themes: &Path,
    project_themes: &Path,
) -> (Vec<UserThemeFile>, Option<String>) {
    let (sources, warning) = read_theme_sources(config_themes, project_themes);
    (themes_from_sources(&sources), warning)
}

fn read_theme_sources(
    config_themes: &Path,
    project_themes: &Path,
) -> (Vec<ThemeSource>, Option<String>) {
    let mut warnings = Vec::new();
    let mut sources = Vec::new();
    push_theme_dir(
        &mut sources,
        &mut warnings,
        config_themes,
        UserThemeOrigin::Config,
    );
    push_theme_dir(
        &mut sources,
        &mut warnings,
        project_themes,
        UserThemeOrigin::Project,
    );
    sources.sort_by(|left, right| left.path.cmp(&right.path));
    let warning = if warnings.is_empty() {
        None
    } else {
        Some(warnings.join("; "))
    };
    (sources, warning)
}

fn push_theme_dir(
    sources: &mut Vec<ThemeSource>,
    warnings: &mut Vec<String>,
    dir: &Path,
    origin: UserThemeOrigin,
) {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
        Err(error) => {
            warnings.push(format!(
                "could not read {} themes in {}: {error}",
                origin.label(),
                dir.display()
            ));
            return;
        }
    };
    let mut names = Vec::new();
    for entry in entries {
        let Ok(entry) = entry else {
            continue;
        };
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            warnings.push(format!(
                "skipped a non-UTF-8 theme file name in {}",
                dir.display()
            ));
            continue;
        };
        if !name.ends_with(".json") || name.starts_with('.') {
            continue;
        }
        names.push(name.to_string());
    }
    names.sort();
    if names.len() > MAX_USER_THEME_FILES {
        let skipped = names.len() - MAX_USER_THEME_FILES;
        warnings.push(format!(
            "{skipped} theme files were skipped in {}; only {MAX_USER_THEME_FILES} load from each directory",
            dir.display()
        ));
        names.truncate(MAX_USER_THEME_FILES);
    }
    for name in names {
        let path = dir.join(&name);
        let bytes = match std::fs::metadata(&path) {
            Ok(metadata) if metadata.is_file() => read_theme_bytes(&path, metadata.len()),
            Ok(_) => continue,
            Err(error) => ThemeSourceBytes::Failed(format!("could not read {name}: {error}")),
        };
        sources.push(ThemeSource {
            path,
            origin,
            bytes,
        });
    }
}

fn read_theme_bytes(path: &Path, len: u64) -> ThemeSourceBytes {
    if len > MAX_USER_THEME_BYTES {
        return ThemeSourceBytes::Failed(format!(
            "theme file is larger than {MAX_USER_THEME_BYTES} bytes"
        ));
    }
    match std::fs::read(path) {
        Ok(bytes) if bytes.len() as u64 > MAX_USER_THEME_BYTES => ThemeSourceBytes::Failed(
            format!("theme file is larger than {MAX_USER_THEME_BYTES} bytes"),
        ),
        Ok(bytes) => ThemeSourceBytes::Read(bytes),
        Err(error) => ThemeSourceBytes::Failed(format!("could not read theme file: {error}")),
    }
}

fn themes_from_sources(sources: &[ThemeSource]) -> Vec<UserThemeFile> {
    let mut themes: Vec<UserThemeFile> = Vec::new();
    for source in sources
        .iter()
        .filter(|source| source.origin == UserThemeOrigin::Config)
    {
        let theme = theme_from_source(source);
        if themes.iter().any(|existing| existing.id == theme.id) {
            continue;
        }
        themes.push(theme);
    }
    for source in sources
        .iter()
        .filter(|source| source.origin == UserThemeOrigin::Project)
    {
        let theme = theme_from_source(source);
        if let Some(existing) = themes.iter_mut().find(|existing| existing.id == theme.id) {
            *existing = theme;
        } else {
            themes.push(theme);
        }
    }
    themes.sort_by(|left, right| left.id.cmp(&right.id));
    themes
}

fn theme_from_source(source: &ThemeSource) -> UserThemeFile {
    let file_name = source
        .path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("theme.json");
    let id_error = theme_file_id(file_name).err();
    let id = theme_file_id(file_name)
        .ok()
        .unwrap_or_else(|| file_name.trim_end_matches(".json").to_string());
    let parsed = match &source.bytes {
        ThemeSourceBytes::Failed(error) => UserThemeParse::Rejected {
            base: None,
            error: error.clone(),
        },
        ThemeSourceBytes::Read(bytes) => match std::str::from_utf8(bytes) {
            Ok(text) => parse_user_theme_json(text),
            Err(_) => UserThemeParse::Rejected {
                base: None,
                error: "theme file is not UTF-8".into(),
            },
        },
    };
    let (base, overrides, syntax_theme, parse_error) = match parsed {
        UserThemeParse::Applied {
            base,
            overrides,
            syntax_theme,
        } => (base, overrides, syntax_theme, None),
        UserThemeParse::Rejected { base, error } => {
            (base.unwrap_or_default(), Vec::new(), None, Some(error))
        }
    };
    let error = match (id_error, parse_error) {
        (Some(id_error), Some(parse_error)) => Some(format!("{id_error}; {parse_error}")),
        (Some(id_error), None) => Some(id_error),
        (None, Some(parse_error)) => Some(parse_error),
        (None, None) => None,
    };
    let (overrides, syntax_theme) = if error.is_some() {
        (Vec::new(), None)
    } else {
        (overrides, syntax_theme)
    };
    UserThemeFile {
        id,
        origin: source.origin,
        path: source.path.clone(),
        base,
        overrides,
        syntax_theme,
        error,
    }
}

fn theme_file_id(file_name: &str) -> Result<String, String> {
    let Some(stem) = file_name.strip_suffix(".json") else {
        return Err(format!("theme file `{file_name}` must end in .json"));
    };
    if stem.is_empty() || stem.len() > 64 {
        return Err(format!(
            "theme file `{file_name}` must use an id of 1 to 64 characters"
        ));
    }
    let valid = stem.chars().enumerate().all(|(index, ch)| {
        ch.is_ascii_lowercase() || ch.is_ascii_digit() || (index > 0 && (ch == '-' || ch == '_'))
    });
    if !valid {
        return Err(format!(
            "theme file `{file_name}` must use lowercase letters, digits, '-' or '_'"
        ));
    }
    if UiTheme::from_config_value(stem).is_some() {
        return Err(format!(
            "theme file `{file_name}` uses built-in name `{stem}`; rename the file"
        ));
    }
    Ok(stem.to_string())
}

pub fn theme_id_is_selectable(id: &str) -> bool {
    theme_file_id(&format!("{id}.json")).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::{Deserialize, Serialize};
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn defaults_preserve_existing_status_surface() {
        let config = UiConfig::default();
        assert_eq!(config.theme, UiTheme::Default);
        assert!(config.user_theme.is_none());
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
        assert!(missing.user_theme.is_none());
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

    #[test]
    fn user_theme_accepts_base_and_known_palette_fields() {
        let parsed = parse_user_theme_json(
            r##"{"base":"ocean","accent":"#abc","surface":"rgb(1, 2, 3)","text":"reset"}"##,
        );
        let UserThemeParse::Applied {
            base,
            overrides,
            syntax_theme,
        } = parsed
        else {
            panic!("expected a valid theme, got {parsed:?}");
        };
        assert_eq!(base, UiTheme::Ocean);
        assert!(syntax_theme.is_none());
        assert_eq!(
            overrides,
            vec![
                (ThemeColorSlot::Accent, ThemeColor::Rgb(0xaa, 0xbb, 0xcc)),
                (ThemeColorSlot::Surface, ThemeColor::Rgb(1, 2, 3)),
                (ThemeColorSlot::Text, ThemeColor::Reset),
            ]
        );
        assert_eq!(ThemeColorSlot::ALL.len(), 56);
        assert!(ThemeColorSlot::parse("not_a_slot").is_none());
    }

    #[test]
    fn user_theme_rejects_unknown_keys_and_bad_colors_but_keeps_base() {
        let unknown = parse_user_theme_json(r##"{"base":"amber","background":"#fff"}"##);
        let UserThemeParse::Rejected { base, error } = unknown else {
            panic!("unknown key should be rejected");
        };
        assert_eq!(base, Some(UiTheme::Amber));
        assert!(error.contains("unknown theme key `background`"), "{error}");

        let color = parse_user_theme_json(r##"{"base":"mono","accent":"#1234"}"##);
        let UserThemeParse::Rejected { base, error } = color else {
            panic!("bad color should be rejected");
        };
        assert_eq!(base, Some(UiTheme::Mono));
        assert!(error.contains("accent:"), "{error}");
        assert!(error.contains("4 hex digits"), "{error}");

        let missing = parse_user_theme_json(r##"{"accent":"#fff"}"##);
        let UserThemeParse::Rejected { base, error } = missing else {
            panic!("missing base should be rejected");
        };
        assert_eq!(base, None);
        assert!(error.contains("requires a base"), "{error}");

        let named = parse_user_theme_json(r##"{"base":"neon","accent":"#fff"}"##);
        let UserThemeParse::Rejected { base, error } = named else {
            panic!("unknown base should be rejected");
        };
        assert_eq!(base, None);
        assert!(error.contains("unknown base theme `neon`"), "{error}");
        assert!(parse_theme_color_str("nope").is_err());
        assert!(parse_theme_color_str("grey").is_ok());
    }

    #[test]
    fn user_theme_files_load_from_config_and_project_and_reload() {
        let temp = tempfile::tempdir().unwrap();
        let config_themes = temp.path().join("config").join("themes");
        let project = temp.path().join("project");
        let project_themes = project.join(".ca").join("themes");
        std::fs::create_dir_all(&config_themes).unwrap();
        std::fs::create_dir_all(&project_themes).unwrap();
        std::fs::write(
            config_themes.join("dusk.json"),
            r##"{"base":"ocean","accent":"#111111"}"##,
        )
        .unwrap();
        std::fs::write(config_themes.join("notes.txt"), "not a theme").unwrap();
        std::fs::write(
            config_themes.join("ocean.json"),
            r##"{"base":"default","accent":"#abcdef"}"##,
        )
        .unwrap();
        std::fs::write(
            project_themes.join("dusk.json"),
            r##"{"base":"amber","surface":"#222222"}"##,
        )
        .unwrap();
        std::fs::write(
            project_themes.join("pine.json"),
            r#"{"base":"rose-pine","nope":true}"#,
        )
        .unwrap();

        let (themes, warning) = load_user_themes(&config_themes, &project_themes);
        assert!(warning.is_none(), "{warning:?}");
        let dusk = themes.iter().find(|theme| theme.id == "dusk").unwrap();
        assert_eq!(dusk.origin, UserThemeOrigin::Project);
        assert_eq!(dusk.base, UiTheme::Amber);
        assert!(dusk.error.is_none(), "{:?}", dusk.error);
        assert_eq!(
            dusk.overrides,
            vec![(ThemeColorSlot::Surface, ThemeColor::Rgb(0x22, 0x22, 0x22))]
        );
        let builtin = themes.iter().find(|theme| theme.id == "ocean").unwrap();
        assert!(
            builtin.error.as_deref().unwrap().contains("built-in"),
            "{builtin:?}"
        );
        assert!(builtin.overrides.is_empty());
        assert_eq!(builtin.base, UiTheme::Default);
        let pine = themes.iter().find(|theme| theme.id == "pine").unwrap();
        assert_eq!(pine.base, UiTheme::RosePine);
        assert!(pine
            .error
            .as_deref()
            .unwrap()
            .contains("unknown theme key `nope`"));
        assert!(pine.overrides.is_empty());
        assert!(themes.iter().all(|theme| theme.id != "notes"));

        let mut state = UserThemeState {
            config_themes: Some(config_themes.clone()),
            active: Some("pine".into()),
            ..UserThemeState::default()
        };
        let now = std::time::Instant::now();
        let first = state.poll(&project, now, true);
        assert!(first.changed);
        let notice = first.notice.unwrap_or_default();
        assert!(notice.contains("using Rose Pine"), "{notice}");
        let quiet = state.poll(&project, now, true);
        assert!(!quiet.changed);
        assert!(quiet.notice.is_none());

        std::fs::write(
            project_themes.join("pine.json"),
            r##"{"base":"rose-pine","accent":"#abcdef"}"##,
        )
        .unwrap();
        let reloaded = state.poll(&project, now + Duration::from_secs(2), false);
        assert!(reloaded.changed);
        assert_eq!(
            reloaded.notice.as_deref(),
            Some("User theme `pine` reloaded")
        );
        let pine = state
            .themes
            .iter()
            .find(|theme| theme.id == "pine")
            .unwrap();
        assert!(pine.error.is_none(), "{:?}", pine.error);
        assert_eq!(
            pine.overrides,
            vec![(ThemeColorSlot::Accent, ThemeColor::Rgb(0xab, 0xcd, 0xef))]
        );

        std::fs::write(
            project_themes.join("pine.json"),
            r#"{"base":"rose-pine","accent":"nope"}"#,
        )
        .unwrap();
        let rejected = state.poll(&project, now + Duration::from_secs(3), true);
        assert!(rejected.notice.unwrap().contains("using Rose Pine"));
        let pine = state
            .themes
            .iter()
            .find(|theme| theme.id == "pine")
            .unwrap();
        assert!(pine.overrides.is_empty());
        assert_eq!(pine.base, UiTheme::RosePine);
    }

    #[test]
    fn missing_user_theme_falls_back_without_a_catalog_entry() {
        let temp = tempfile::tempdir().unwrap();
        let config_themes = temp.path().join("themes");
        std::fs::create_dir_all(&config_themes).unwrap();
        let mut state = UserThemeState {
            config_themes: Some(config_themes),
            active: Some("missing".into()),
            ..UserThemeState::default()
        };
        let poll = state.poll(temp.path(), std::time::Instant::now(), true);
        assert!(poll.notice.unwrap().contains("was not found"));
        assert!(state.active_file().is_none());
    }

    #[derive(Serialize, Deserialize)]
    struct ThemeWire {
        theme: UiTheme,
    }

    #[test]
    fn catppuccin_themes_round_trip_as_theme_and_auto_pins() {
        assert!(UiTheme::ALL.contains(&UiTheme::CatppuccinMocha));
        assert!(UiTheme::ALL.contains(&UiTheme::CatppuccinLatte));
        assert_eq!(UiTheme::CatppuccinMocha.label(), "Catppuccin Mocha");
        assert_eq!(UiTheme::CatppuccinLatte.label(), "Catppuccin Latte");
        let config: UiConfig = toml::from_str(
            r#"
theme = "catppuccin-mocha"
auto_dark_theme = "catppuccin-mocha"
auto_light_theme = "catppuccin-latte"
"#,
        )
        .unwrap();
        assert_eq!(config.theme, UiTheme::CatppuccinMocha);
        assert_eq!(config.auto_dark_theme, Some(UiTheme::CatppuccinMocha));
        assert_eq!(config.auto_light_theme, Some(UiTheme::CatppuccinLatte));
        let labels: std::collections::BTreeSet<_> =
            UiTheme::ALL.iter().map(|theme| theme.label()).collect();
        assert_eq!(labels.len(), UiTheme::ALL.len());
        for theme in UiTheme::ALL {
            let wire = toml::to_string(&ThemeWire { theme }).unwrap();
            assert_eq!(wire.trim(), format!("theme = \"{}\"", theme.config_value()));
            let parsed: ThemeWire = toml::from_str(&wire).unwrap();
            assert_eq!(parsed.theme, theme);
        }
        let manager = crate::app::ThemeManagerState {
            saved_theme: ThemeChoice::Builtin(UiTheme::CatppuccinMocha),
            selected_idx: 1,
            filter: "catppuccin".into(),
            busy: false,
            notice: None,
            error: None,
        };
        assert_eq!(
            manager.filtered_rows(&[]),
            vec![
                ThemeRow::Builtin(UiTheme::CatppuccinMocha),
                ThemeRow::Builtin(UiTheme::CatppuccinLatte)
            ]
        );
        assert_eq!(
            manager.selected_theme(&[]),
            Some(ThemeChoice::Builtin(UiTheme::CatppuccinLatte))
        );
    }
}
