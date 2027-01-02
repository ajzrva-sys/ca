use crate::app::{AppState, PartialToolCall, Role, ToolCall, ToolStatus, TranscriptBlockKey};
use crate::markdown;
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Margin, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, Paragraph, Wrap};

#[path = "transcript_cache.rs"]
mod transcript_cache;
pub(crate) use transcript_cache::TranscriptCache;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[allow(dead_code)] // Fields used by compact mode, block styling, and scrollbar features
pub(super) struct ThemePalette {
    pub(super) accent: Color,
    pub(super) heading: Color,
    heading_text: Color,
    link: Color,
    plan: Color,
    pub(super) text: Color,
    pub(super) accent_foreground: Color,
    title_hint_background: Color,
    pub(super) surface: Color,
    code_background: Color,
    pub(super) border: Color,
    pub(super) muted: Color,
    strong: Color,
    pub(super) warning: Color,
    pub(super) error: Color,
    success: Color,
    // Diff colors
    diff_insert_fg: Color,
    diff_insert_bg: Color,
    diff_delete_fg: Color,
    diff_delete_bg: Color,
    diff_hunk_fg: Color,
    diff_file_header_fg: Color,
    // Paste / selection colors
    paste_fg: Color,
    paste_bg: Color,
    // Markdown heading hierarchy
    md_h1: Color,
    md_h2: Color,
    md_h3: Color,
    md_h4: Color,
    md_h5: Color,
    md_h6: Color,
    // Semantic state colors
    pub(super) state_needs_input: Color,
    state_completed: Color,
    pub(super) state_failed: Color,
    state_blocked: Color,
    pub(super) state_idle: Color,
    pub(super) state_working: Color,
    // Scrollbar
    scrollbar_fg: Color,
    scrollbar_bg: Color,
    // Borders
    selection_border: Color,
    hover_border: Color,
    // Approval affordances
    approval_pending: Color,
    approval_accept: Color,
    approval_deny: Color,
    // Filter banner
    banner_fg: Color,
    banner_bg: Color,
    // Tool / activity frames
    tool_frame: Color,
    pub(super) search_match_text: Color,
    pub(super) search_match_bg: Color,
    /// Eight hues for running children. A uniform list means Mono or `NO_COLOR`.
    pub(super) categorical: [Color; CHILD_ACCENT_COUNT],
    syntax_theme: Option<&'static str>,
}

pub(super) const CHILD_ACCENT_COUNT: usize = 8;

const MONO_CHILD_ACCENTS: [Color; CHILD_ACCENT_COUNT] = [Color::White; CHILD_ACCENT_COUNT];

const DEFAULT_CHILD_ACCENTS: [Color; CHILD_ACCENT_COUNT] = [
    Color::Rgb(232, 185, 69),
    Color::Rgb(173, 127, 255),
    Color::Rgb(244, 107, 147),
    Color::Rgb(86, 190, 208),
    Color::Rgb(118, 199, 127),
    Color::Rgb(239, 146, 74),
    Color::Rgb(137, 183, 235),
    Color::Rgb(214, 153, 235),
];

const OCEAN_CHILD_ACCENTS: [Color; CHILD_ACCENT_COUNT] = [
    Color::Rgb(113, 183, 255),
    Color::Rgb(144, 221, 181),
    Color::Rgb(255, 196, 120),
    Color::Rgb(255, 140, 170),
    Color::Rgb(186, 154, 255),
    Color::Rgb(120, 220, 230),
    Color::Rgb(255, 160, 110),
    Color::Rgb(230, 230, 140),
];

const AMBER_CHILD_ACCENTS: [Color; CHILD_ACCENT_COUNT] = [
    Color::Rgb(255, 184, 77),
    Color::Rgb(126, 211, 91),
    Color::Rgb(120, 180, 255),
    Color::Rgb(255, 120, 140),
    Color::Rgb(190, 150, 255),
    Color::Rgb(90, 200, 200),
    Color::Rgb(255, 140, 70),
    Color::Rgb(230, 210, 120),
];

const MIMOCODE_CHILD_ACCENTS: [Color; CHILD_ACCENT_COUNT] = [
    Color::Rgb(255, 106, 0),
    Color::Rgb(137, 147, 255),
    Color::Rgb(194, 226, 164),
    Color::Rgb(255, 91, 95),
    Color::Rgb(255, 194, 35),
    Color::Rgb(120, 210, 220),
    Color::Rgb(220, 140, 255),
    Color::Rgb(255, 160, 120),
];

const ROSE_PINE_CHILD_ACCENTS: [Color; CHILD_ACCENT_COUNT] = [
    Color::Rgb(235, 111, 146),
    Color::Rgb(246, 193, 119),
    Color::Rgb(156, 207, 216),
    Color::Rgb(196, 167, 231),
    Color::Rgb(166, 218, 149),
    Color::Rgb(235, 188, 186),
    Color::Rgb(62, 180, 200),
    Color::Rgb(224, 160, 210),
];

const TERMINAL_CHILD_ACCENTS: [Color; CHILD_ACCENT_COUNT] = [
    Color::Blue,
    Color::Green,
    Color::Cyan,
    Color::Magenta,
    Color::LightBlue,
    Color::LightGreen,
    Color::LightCyan,
    Color::LightMagenta,
];

const LIGHT_CHILD_ACCENTS: [Color; CHILD_ACCENT_COUNT] = [
    Color::Rgb(0, 90, 180),
    Color::Rgb(0, 120, 70),
    Color::Rgb(160, 80, 0),
    Color::Rgb(160, 30, 70),
    Color::Rgb(90, 50, 160),
    Color::Rgb(0, 110, 130),
    Color::Rgb(170, 60, 10),
    Color::Rgb(110, 40, 130),
];

pub(super) fn child_accent_index(key: &str) -> usize {
    let mut hash: u32 = 0x811c_9dc5;
    for byte in key.as_bytes() {
        hash ^= u32::from(*byte);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    (hash as usize) % CHILD_ACCENT_COUNT
}

pub(super) fn child_accent_key(
    id: Option<crate::agent::subagent::AgentId>,
    name: Option<&str>,
) -> String {
    if let Some(id) = id {
        return id.to_string();
    }
    let name = name.unwrap_or("").trim();
    if name.is_empty() { "agent" } else { name }.to_string()
}

pub(super) fn child_accent(theme: &ThemePalette, key: &str) -> Color {
    theme.categorical[child_accent_index(key)]
}

fn categorical_accents(theme: &ThemePalette) -> bool {
    let first = theme.categorical[0];
    theme
        .categorical
        .iter()
        .skip(1)
        .any(|color| *color != first)
}

fn active_child_color(
    theme: &ThemePalette,
    id: Option<crate::agent::subagent::AgentId>,
    name: Option<&str>,
) -> Option<Color> {
    categorical_accents(theme).then(|| child_accent(theme, &child_accent_key(id, name)))
}

fn split_cells_owned(value: &str, width: usize) -> (String, String) {
    if width == 0 {
        return (String::new(), value.to_string());
    }
    let mut cells = 0;
    for (index, character) in value.char_indices() {
        let next = cells + unicode_width::UnicodeWidthChar::width(character).unwrap_or(0);
        if next > width {
            return (value[..index].to_string(), value[index..].to_string());
        }
        cells = next;
    }
    (value.to_string(), String::new())
}

impl ThemePalette {
    fn map_colors(self, map: impl Fn(Color) -> Color) -> Self {
        let categorical = self.categorical.map(&map);
        let syntax_theme = self.syntax_theme;
        let mut colors = self.color_slots().map(|(_, color)| color);
        for color in &mut colors {
            *color = map(*color);
        }
        let mut palette = Self::from_colors(colors);
        palette.categorical = categorical;
        palette.syntax_theme = syntax_theme;
        palette
    }

    pub(super) fn color_slots(&self) -> [(&'static str, Color); 48] {
        [
            ("accent", self.accent),
            ("heading", self.heading),
            ("heading_text", self.heading_text),
            ("link", self.link),
            ("plan", self.plan),
            ("text", self.text),
            ("accent_foreground", self.accent_foreground),
            ("title_hint_background", self.title_hint_background),
            ("surface", self.surface),
            ("code_background", self.code_background),
            ("border", self.border),
            ("muted", self.muted),
            ("strong", self.strong),
            ("warning", self.warning),
            ("error", self.error),
            ("success", self.success),
            ("diff_insert_fg", self.diff_insert_fg),
            ("diff_insert_bg", self.diff_insert_bg),
            ("diff_delete_fg", self.diff_delete_fg),
            ("diff_delete_bg", self.diff_delete_bg),
            ("diff_hunk_fg", self.diff_hunk_fg),
            ("diff_file_header_fg", self.diff_file_header_fg),
            ("paste_fg", self.paste_fg),
            ("paste_bg", self.paste_bg),
            ("md_h1", self.md_h1),
            ("md_h2", self.md_h2),
            ("md_h3", self.md_h3),
            ("md_h4", self.md_h4),
            ("md_h5", self.md_h5),
            ("md_h6", self.md_h6),
            ("state_needs_input", self.state_needs_input),
            ("state_completed", self.state_completed),
            ("state_failed", self.state_failed),
            ("state_blocked", self.state_blocked),
            ("state_idle", self.state_idle),
            ("state_working", self.state_working),
            ("scrollbar_fg", self.scrollbar_fg),
            ("scrollbar_bg", self.scrollbar_bg),
            ("selection_border", self.selection_border),
            ("hover_border", self.hover_border),
            ("approval_pending", self.approval_pending),
            ("approval_accept", self.approval_accept),
            ("approval_deny", self.approval_deny),
            ("banner_fg", self.banner_fg),
            ("banner_bg", self.banner_bg),
            ("tool_frame", self.tool_frame),
            ("search_match_text", self.search_match_text),
            ("search_match_bg", self.search_match_bg),
        ]
    }

    fn from_colors(colors: [Color; 48]) -> Self {
        let [accent, heading, heading_text, link, plan, text, accent_foreground, title_hint_background, surface, code_background, border, muted, strong, warning, error, success, diff_insert_fg, diff_insert_bg, diff_delete_fg, diff_delete_bg, diff_hunk_fg, diff_file_header_fg, paste_fg, paste_bg, md_h1, md_h2, md_h3, md_h4, md_h5, md_h6, state_needs_input, state_completed, state_failed, state_blocked, state_idle, state_working, scrollbar_fg, scrollbar_bg, selection_border, hover_border, approval_pending, approval_accept, approval_deny, banner_fg, banner_bg, tool_frame, search_match_text, search_match_bg] =
            colors;
        Self {
            accent,
            heading,
            heading_text,
            link,
            plan,
            text,
            accent_foreground,
            title_hint_background,
            surface,
            code_background,
            border,
            muted,
            strong,
            warning,
            error,
            success,
            diff_insert_fg,
            diff_insert_bg,
            diff_delete_fg,
            diff_delete_bg,
            diff_hunk_fg,
            diff_file_header_fg,
            paste_fg,
            paste_bg,
            md_h1,
            md_h2,
            md_h3,
            md_h4,
            md_h5,
            md_h6,
            state_needs_input,
            state_completed,
            state_failed,
            state_blocked,
            state_idle,
            state_working,
            scrollbar_fg,
            scrollbar_bg,
            selection_border,
            hover_border,
            approval_pending,
            approval_accept,
            approval_deny,
            banner_fg,
            banner_bg,
            tool_frame,
            search_match_text,
            search_match_bg,
            categorical: MONO_CHILD_ACCENTS,
            syntax_theme: None,
        }
    }
}

fn active_theme(state: &AppState) -> crate::ui_settings::UiTheme {
    if let Some(manager) = state.theme_manager.as_ref() {
        if let Some(row) = manager.selected_row(&state.user_themes.themes) {
            return match row {
                crate::ui_settings::ThemeRow::Builtin(theme) => theme,
                crate::ui_settings::ThemeRow::User(id) => state
                    .user_themes
                    .themes
                    .iter()
                    .find(|theme| theme.id == id)
                    .map(|theme| theme.base)
                    .unwrap_or(state.ui_theme),
            };
        }
    } else if let Some(theme) = state.user_themes.active_file() {
        return theme.base;
    }
    state.ui_theme
}

fn active_user_theme_file(state: &AppState) -> Option<&crate::ui_settings::UserThemeFile> {
    if no_color_enabled() {
        return None;
    }
    let id = if let Some(manager) = state.theme_manager.as_ref() {
        match manager.selected_row(&state.user_themes.themes)? {
            crate::ui_settings::ThemeRow::Builtin(_) => return None,
            crate::ui_settings::ThemeRow::User(id) => id,
        }
    } else {
        state.user_themes.active.clone()?
    };
    let theme = state
        .user_themes
        .themes
        .iter()
        .find(|theme| theme.id == id)?;
    theme.error.is_none().then_some(theme)
}

pub(super) fn standalone_palette() -> ThemePalette {
    mono_palette()
}

fn mono_palette() -> ThemePalette {
    ThemePalette {
        accent: Color::White,
        heading: Color::White,
        heading_text: Color::White,
        link: Color::White,
        plan: Color::White,
        text: Color::White,
        accent_foreground: Color::Black,
        title_hint_background: Color::DarkGray,
        surface: Color::Black,
        code_background: Color::DarkGray,
        border: Color::Gray,
        muted: Color::Gray,
        strong: Color::White,
        warning: Color::White,
        error: Color::LightRed,
        success: Color::White,
        diff_insert_fg: Color::White,
        diff_insert_bg: Color::Reset,
        diff_delete_fg: Color::LightRed,
        diff_delete_bg: Color::Reset,
        diff_hunk_fg: Color::Gray,
        diff_file_header_fg: Color::White,
        paste_fg: Color::White,
        paste_bg: Color::DarkGray,
        md_h1: Color::White,
        md_h2: Color::White,
        md_h3: Color::White,
        md_h4: Color::Gray,
        md_h5: Color::Gray,
        md_h6: Color::Gray,
        state_needs_input: Color::White,
        state_completed: Color::White,
        state_failed: Color::LightRed,
        state_blocked: Color::White,
        state_idle: Color::Gray,
        state_working: Color::White,
        scrollbar_fg: Color::Gray,
        scrollbar_bg: Color::Black,
        selection_border: Color::White,
        hover_border: Color::Gray,
        approval_pending: Color::White,
        approval_accept: Color::White,
        approval_deny: Color::LightRed,
        banner_fg: Color::Black,
        banner_bg: Color::White,
        tool_frame: Color::Gray,
        search_match_text: Color::Black,
        search_match_bg: Color::White,
        categorical: MONO_CHILD_ACCENTS,
        syntax_theme: None,
    }
}

const MOCHA_CHILD_ACCENTS: [Color; CHILD_ACCENT_COUNT] = [
    Color::Rgb(203, 166, 247),
    Color::Rgb(137, 180, 250),
    Color::Rgb(166, 227, 161),
    Color::Rgb(250, 179, 135),
    Color::Rgb(249, 226, 175),
    Color::Rgb(243, 139, 168),
    Color::Rgb(137, 220, 235),
    Color::Rgb(180, 190, 254),
];

const LATTE_CHILD_ACCENTS: [Color; CHILD_ACCENT_COUNT] = [
    Color::Rgb(136, 57, 239),
    Color::Rgb(30, 102, 245),
    Color::Rgb(64, 160, 43),
    Color::Rgb(254, 100, 11),
    Color::Rgb(223, 142, 29),
    Color::Rgb(210, 15, 57),
    Color::Rgb(4, 165, 229),
    Color::Rgb(114, 135, 253),
];

fn catppuccin_mocha_palette() -> ThemePalette {
    ThemePalette {
        accent: Color::Rgb(203, 166, 247),
        heading: Color::Rgb(180, 190, 254),
        heading_text: Color::Rgb(205, 214, 244),
        link: Color::Rgb(137, 180, 250),
        plan: Color::Rgb(166, 227, 161),
        text: Color::Rgb(205, 214, 244),
        accent_foreground: Color::Rgb(30, 30, 46),
        title_hint_background: Color::Rgb(49, 50, 68),
        surface: Color::Rgb(30, 30, 46),
        code_background: Color::Rgb(24, 24, 37),
        border: Color::Rgb(108, 112, 134),
        muted: Color::Rgb(127, 132, 156),
        strong: Color::Rgb(250, 179, 135),
        warning: Color::Rgb(249, 226, 175),
        error: Color::Rgb(243, 139, 168),
        success: Color::Rgb(166, 227, 161),
        diff_insert_fg: Color::Rgb(166, 227, 161),
        diff_insert_bg: Color::Rgb(49, 50, 68),
        diff_delete_fg: Color::Rgb(243, 139, 168),
        diff_delete_bg: Color::Rgb(69, 71, 90),
        diff_hunk_fg: Color::Rgb(250, 179, 135),
        diff_file_header_fg: Color::Rgb(137, 180, 250),
        paste_fg: Color::Rgb(205, 214, 244),
        paste_bg: Color::Rgb(49, 50, 68),
        md_h1: Color::Rgb(243, 139, 168),
        md_h2: Color::Rgb(250, 179, 135),
        md_h3: Color::Rgb(249, 226, 175),
        md_h4: Color::Rgb(166, 227, 161),
        md_h5: Color::Rgb(116, 199, 236),
        md_h6: Color::Rgb(180, 190, 254),
        state_needs_input: Color::Rgb(249, 226, 175),
        state_completed: Color::Rgb(166, 227, 161),
        state_failed: Color::Rgb(243, 139, 168),
        state_blocked: Color::Rgb(250, 179, 135),
        state_idle: Color::Rgb(127, 132, 156),
        state_working: Color::Rgb(137, 180, 250),
        scrollbar_fg: Color::Rgb(108, 112, 134),
        scrollbar_bg: Color::Rgb(24, 24, 37),
        selection_border: Color::Rgb(180, 190, 254),
        hover_border: Color::Rgb(137, 220, 235),
        approval_pending: Color::Rgb(249, 226, 175),
        approval_accept: Color::Rgb(166, 227, 161),
        approval_deny: Color::Rgb(243, 139, 168),
        banner_fg: Color::Rgb(30, 30, 46),
        banner_bg: Color::Rgb(203, 166, 247),
        tool_frame: Color::Rgb(88, 91, 112),
        search_match_text: Color::Rgb(30, 30, 46),
        search_match_bg: Color::Rgb(249, 226, 175),
        categorical: MOCHA_CHILD_ACCENTS,
        syntax_theme: Some("base16-mocha.dark"),
    }
}

fn catppuccin_latte_palette() -> ThemePalette {
    ThemePalette {
        accent: Color::Rgb(136, 57, 239),
        heading: Color::Rgb(114, 135, 253),
        heading_text: Color::Rgb(76, 79, 105),
        link: Color::Rgb(30, 102, 245),
        plan: Color::Rgb(64, 160, 43),
        text: Color::Rgb(76, 79, 105),
        accent_foreground: Color::Rgb(239, 241, 245),
        title_hint_background: Color::Rgb(204, 208, 218),
        surface: Color::Rgb(239, 241, 245),
        code_background: Color::Rgb(230, 233, 239),
        border: Color::Rgb(156, 160, 176),
        muted: Color::Rgb(140, 143, 161),
        strong: Color::Rgb(254, 100, 11),
        warning: Color::Rgb(223, 142, 29),
        error: Color::Rgb(210, 15, 57),
        success: Color::Rgb(64, 160, 43),
        diff_insert_fg: Color::Rgb(64, 160, 43),
        diff_insert_bg: Color::Rgb(204, 208, 218),
        diff_delete_fg: Color::Rgb(210, 15, 57),
        diff_delete_bg: Color::Rgb(188, 192, 204),
        diff_hunk_fg: Color::Rgb(254, 100, 11),
        diff_file_header_fg: Color::Rgb(30, 102, 245),
        paste_fg: Color::Rgb(76, 79, 105),
        paste_bg: Color::Rgb(204, 208, 218),
        md_h1: Color::Rgb(210, 15, 57),
        md_h2: Color::Rgb(254, 100, 11),
        md_h3: Color::Rgb(223, 142, 29),
        md_h4: Color::Rgb(64, 160, 43),
        md_h5: Color::Rgb(32, 159, 181),
        md_h6: Color::Rgb(114, 135, 253),
        state_needs_input: Color::Rgb(223, 142, 29),
        state_completed: Color::Rgb(64, 160, 43),
        state_failed: Color::Rgb(210, 15, 57),
        state_blocked: Color::Rgb(254, 100, 11),
        state_idle: Color::Rgb(140, 143, 161),
        state_working: Color::Rgb(30, 102, 245),
        scrollbar_fg: Color::Rgb(156, 160, 176),
        scrollbar_bg: Color::Rgb(230, 233, 239),
        selection_border: Color::Rgb(114, 135, 253),
        hover_border: Color::Rgb(4, 165, 229),
        approval_pending: Color::Rgb(223, 142, 29),
        approval_accept: Color::Rgb(64, 160, 43),
        approval_deny: Color::Rgb(210, 15, 57),
        banner_fg: Color::Rgb(239, 241, 245),
        banner_bg: Color::Rgb(136, 57, 239),
        tool_frame: Color::Rgb(172, 176, 190),
        search_match_text: Color::Rgb(76, 79, 105),
        search_match_bg: Color::Rgb(223, 142, 29),
        categorical: LATTE_CHILD_ACCENTS,
        syntax_theme: Some("InspiredGitHub"),
    }
}

pub(super) fn palette(state: &AppState) -> ThemePalette {
    let mut palette = base_palette(state);
    if let Some(theme) = active_user_theme_file(state) {
        apply_user_theme_overrides(&mut palette, &theme.overrides);
        if let Some(name) = theme.syntax_theme.as_deref() {
            palette.syntax_theme = crate::markdown::bundled_syntax_theme(name);
        }
    }
    quantize_palette(palette, state.color_depth)
}

fn quantize_palette(
    palette: ThemePalette,
    depth: crate::terminal_awareness::ColorDepth,
) -> ThemePalette {
    if depth == crate::terminal_awareness::ColorDepth::TrueColor {
        return palette;
    }
    palette.map_colors(|color| quantize_color(color, depth))
}

fn quantize_color(color: Color, depth: crate::terminal_awareness::ColorDepth) -> Color {
    let Color::Rgb(red, green, blue) = color else {
        return color;
    };
    match crate::terminal_awareness::quantize_rgb(red, green, blue, depth) {
        crate::terminal_awareness::QuantizedColor::Rgb(red, green, blue) => {
            Color::Rgb(red, green, blue)
        }
        crate::terminal_awareness::QuantizedColor::Indexed(index) => Color::Indexed(index),
        crate::terminal_awareness::QuantizedColor::Ansi(index) => ansi16_named(index),
    }
}

fn ansi16_named(index: u8) -> Color {
    const NAMED: [Color; 16] = [
        Color::Black,
        Color::Red,
        Color::Green,
        Color::Yellow,
        Color::Blue,
        Color::Magenta,
        Color::Cyan,
        Color::Gray,
        Color::DarkGray,
        Color::LightRed,
        Color::LightGreen,
        Color::LightYellow,
        Color::LightBlue,
        Color::LightMagenta,
        Color::LightCyan,
        Color::White,
    ];
    NAMED.get(index as usize).copied().unwrap_or(Color::Gray)
}

#[cfg(test)]
#[derive(Clone, Copy, PartialEq, Eq)]
enum TestColorMode {
    Color,
    NoColor,
    Env,
}

#[cfg(test)]
thread_local! {
    static TEST_COLOR: std::cell::Cell<TestColorMode> =
        const { std::cell::Cell::new(TestColorMode::Color) };
}

#[cfg(test)]
pub(super) struct ForceColorGuard {
    previous: TestColorMode,
}

#[cfg(test)]
impl ForceColorGuard {
    pub(super) fn new() -> Self {
        Self::set(TestColorMode::Color)
    }

    pub(super) fn no_color() -> Self {
        Self::set(TestColorMode::NoColor)
    }

    pub(super) fn production_env() -> Self {
        Self::set(TestColorMode::Env)
    }

    fn set(mode: TestColorMode) -> Self {
        let previous = TEST_COLOR.with(|cell| cell.replace(mode));
        Self { previous }
    }
}

#[cfg(test)]
impl Drop for ForceColorGuard {
    fn drop(&mut self) {
        TEST_COLOR.with(|cell| cell.set(self.previous));
    }
}

fn no_color_from_env() -> bool {
    std::env::var_os("NO_COLOR").is_some()
}

pub(super) fn no_color_enabled() -> bool {
    #[cfg(test)]
    match TEST_COLOR.with(|cell| cell.get()) {
        TestColorMode::Color => return false,
        TestColorMode::NoColor => return true,
        TestColorMode::Env => {}
    }
    no_color_from_env()
}

#[cfg(test)]
thread_local! {
    static PINNED_SHIFT_ENTER_NEWLINE_HINT: std::cell::Cell<Option<bool>> =
        const { std::cell::Cell::new(None) };
}

#[cfg(test)]
pub(super) struct ShiftEnterNewlineHintGuard {
    previous: Option<bool>,
}

#[cfg(test)]
impl ShiftEnterNewlineHintGuard {
    pub(super) fn pin(advertised: bool) -> Self {
        let previous = PINNED_SHIFT_ENTER_NEWLINE_HINT.with(|cell| cell.replace(Some(advertised)));
        Self { previous }
    }
}

#[cfg(test)]
impl Drop for ShiftEnterNewlineHintGuard {
    fn drop(&mut self) {
        PINNED_SHIFT_ENTER_NEWLINE_HINT.with(|cell| cell.set(self.previous));
    }
}

fn shift_enter_newline_hint_advertised() -> bool {
    #[cfg(test)]
    if let Some(pinned) = PINNED_SHIFT_ENTER_NEWLINE_HINT.with(std::cell::Cell::get) {
        return pinned;
    }
    cfg!(target_os = "macos")
}

fn base_palette(state: &AppState) -> ThemePalette {
    if no_color_enabled() {
        return mono_palette();
    }
    let theme = active_theme(state);
    let light_auto = state.theme_manager.is_none()
        && state.user_themes.active.is_none()
        && state.terminal_theme_auto
        && state.terminal_appearance == Some(crate::terminal_awareness::TerminalAppearance::Light);
    if light_auto {
        let mut colors = ThemePalette {
            accent: Color::Blue,
            heading: Color::Blue,
            heading_text: Color::Black,
            link: Color::Blue,
            plan: Color::Green,
            text: Color::Black,
            accent_foreground: Color::White,
            title_hint_background: Color::Gray,
            surface: Color::White,
            code_background: Color::Gray,
            border: Color::DarkGray,
            muted: Color::DarkGray,
            strong: Color::Black,
            warning: Color::Rgb(160, 96, 0),
            error: Color::Red,
            success: Color::Green,
            diff_insert_fg: Color::Rgb(0, 128, 0),
            diff_insert_bg: Color::Rgb(220, 245, 220),
            diff_delete_fg: Color::Rgb(180, 0, 0),
            diff_delete_bg: Color::Rgb(255, 220, 220),
            diff_hunk_fg: Color::Blue,
            diff_file_header_fg: Color::Blue,
            paste_fg: Color::Black,
            paste_bg: Color::Rgb(200, 220, 255),
            md_h1: Color::Blue,
            md_h2: Color::Blue,
            md_h3: Color::Rgb(0, 100, 180),
            md_h4: Color::Rgb(0, 100, 180),
            md_h5: Color::Rgb(80, 80, 80),
            md_h6: Color::Rgb(80, 80, 80),
            state_needs_input: Color::Rgb(180, 130, 0),
            state_completed: Color::Green,
            state_failed: Color::Red,
            state_blocked: Color::Rgb(200, 120, 0),
            state_idle: Color::DarkGray,
            state_working: Color::Blue,
            scrollbar_fg: Color::DarkGray,
            scrollbar_bg: Color::Reset,
            selection_border: Color::Blue,
            hover_border: Color::Rgb(100, 150, 200),
            approval_pending: Color::Rgb(160, 96, 0),
            approval_accept: Color::Green,
            approval_deny: Color::Red,
            banner_fg: FILTER_BANNER_FG,
            banner_bg: FILTER_BANNER_BG,
            tool_frame: Color::DarkGray,
            search_match_text: Color::Black,
            search_match_bg: Color::Rgb(255, 214, 64),
            categorical: LIGHT_CHILD_ACCENTS,
            syntax_theme: None,
        };
        colors.syntax_theme = crate::markdown::effective_syntax_theme(
            theme != crate::ui_settings::UiTheme::Mono,
            Some(crate::markdown::LIGHT_AUTO_SYNTAX_THEME),
            state.code_theme.as_deref(),
        );
        return colors;
    }
    let mut colors = match theme {
        crate::ui_settings::UiTheme::Default => ThemePalette {
            accent: Color::Rgb(189, 147, 249),
            heading: Color::Rgb(214, 214, 214),
            heading_text: Color::Rgb(214, 214, 214),
            link: Color::Rgb(137, 183, 235),
            plan: Color::Rgb(151, 190, 122),
            text: Color::Rgb(214, 214, 214),
            accent_foreground: Color::Rgb(17, 17, 17),
            title_hint_background: Color::Rgb(38, 38, 38),
            surface: Color::Rgb(17, 17, 17),
            code_background: Color::Rgb(30, 30, 30),
            border: Color::Rgb(83, 83, 89),
            muted: Color::Rgb(139, 139, 139),
            strong: Color::Rgb(235, 235, 235),
            warning: Color::Rgb(229, 190, 111),
            error: Color::Rgb(240, 126, 126),
            success: Color::Rgb(134, 173, 100),
            diff_insert_fg: Color::Rgb(151, 190, 122),
            diff_insert_bg: Color::Rgb(24, 49, 24),
            diff_delete_fg: Color::Rgb(240, 126, 126),
            diff_delete_bg: Color::Rgb(61, 27, 27),
            diff_hunk_fg: Color::Rgb(137, 183, 235),
            diff_file_header_fg: Color::Rgb(214, 214, 214),
            paste_fg: Color::Rgb(214, 214, 214),
            paste_bg: Color::Rgb(42, 42, 57),
            md_h1: Color::Rgb(235, 235, 235),
            md_h2: Color::Rgb(214, 214, 214),
            md_h3: Color::Rgb(189, 147, 249),
            md_h4: Color::Rgb(189, 147, 249),
            md_h5: Color::Rgb(139, 139, 139),
            md_h6: Color::Rgb(139, 139, 139),
            state_needs_input: Color::Rgb(229, 190, 111),
            state_completed: Color::Rgb(134, 173, 100),
            state_failed: Color::Rgb(240, 126, 126),
            state_blocked: Color::Rgb(229, 190, 111),
            state_idle: Color::Rgb(139, 139, 139),
            state_working: Color::Rgb(139, 139, 139),
            scrollbar_fg: Color::Rgb(83, 83, 89),
            scrollbar_bg: Color::Rgb(17, 17, 17),
            selection_border: Color::Rgb(189, 147, 249),
            hover_border: Color::Rgb(139, 139, 139),
            approval_pending: Color::Rgb(229, 190, 111),
            approval_accept: Color::Rgb(151, 190, 122),
            approval_deny: Color::Rgb(240, 126, 126),
            banner_fg: FILTER_BANNER_FG,
            banner_bg: FILTER_BANNER_BG,
            tool_frame: Color::Rgb(83, 83, 89),
            search_match_text: Color::Rgb(17, 17, 17),
            search_match_bg: Color::Rgb(214, 168, 48),
            categorical: DEFAULT_CHILD_ACCENTS,
            syntax_theme: None,
        },
        crate::ui_settings::UiTheme::Ocean => ThemePalette {
            accent: Color::Rgb(82, 165, 255),
            heading: Color::Rgb(113, 183, 255),
            heading_text: Color::Rgb(113, 183, 255),
            link: Color::Rgb(113, 183, 255),
            plan: Color::Rgb(144, 221, 181),
            text: Color::Rgb(232, 242, 250),
            accent_foreground: Color::Black,
            title_hint_background: Color::Rgb(25, 55, 82),
            surface: Color::Rgb(18, 34, 48),
            code_background: Color::Rgb(18, 34, 48),
            border: Color::Rgb(67, 96, 121),
            muted: Color::Rgb(102, 128, 153),
            strong: Color::Rgb(255, 207, 112),
            warning: Color::Rgb(255, 196, 87),
            error: Color::Rgb(255, 107, 107),
            success: Color::Rgb(91, 214, 153),
            diff_insert_fg: Color::Rgb(91, 214, 153),
            diff_insert_bg: Color::Rgb(20, 55, 40),
            diff_delete_fg: Color::Rgb(255, 107, 107),
            diff_delete_bg: Color::Rgb(65, 25, 30),
            diff_hunk_fg: Color::Rgb(113, 183, 255),
            diff_file_header_fg: Color::Rgb(113, 183, 255),
            paste_fg: Color::Rgb(232, 242, 250),
            paste_bg: Color::Rgb(30, 60, 100),
            md_h1: Color::Rgb(82, 165, 255),
            md_h2: Color::Rgb(90, 175, 255),
            md_h3: Color::Rgb(113, 183, 255),
            md_h4: Color::Rgb(113, 183, 255),
            md_h5: Color::Rgb(102, 128, 153),
            md_h6: Color::Rgb(102, 128, 153),
            state_needs_input: Color::Rgb(255, 196, 87),
            state_completed: Color::Rgb(91, 214, 153),
            state_failed: Color::Rgb(255, 107, 107),
            state_blocked: Color::Rgb(255, 165, 87),
            state_idle: Color::Rgb(102, 128, 153),
            state_working: Color::Rgb(82, 165, 255),
            scrollbar_fg: Color::Rgb(67, 96, 121),
            scrollbar_bg: Color::Rgb(18, 34, 48),
            selection_border: Color::Rgb(82, 165, 255),
            hover_border: Color::Rgb(100, 150, 200),
            approval_pending: Color::Rgb(229, 190, 111),
            approval_accept: Color::Rgb(144, 221, 181),
            approval_deny: Color::Rgb(240, 126, 126),
            banner_fg: Color::Black,
            banner_bg: Color::Rgb(82, 165, 255),
            tool_frame: Color::Rgb(83, 83, 89),
            search_match_text: Color::Black,
            search_match_bg: Color::Rgb(255, 207, 112),
            categorical: OCEAN_CHILD_ACCENTS,
            syntax_theme: None,
        },
        crate::ui_settings::UiTheme::Amber => ThemePalette {
            accent: Color::Rgb(255, 184, 77),
            heading: Color::Rgb(255, 197, 109),
            heading_text: Color::Rgb(255, 197, 109),
            link: Color::Rgb(255, 197, 109),
            plan: Color::Rgb(171, 220, 133),
            text: Color::Rgb(244, 235, 218),
            accent_foreground: Color::Black,
            title_hint_background: Color::Rgb(79, 58, 28),
            surface: Color::Rgb(38, 31, 20),
            code_background: Color::Rgb(38, 31, 20),
            border: Color::Rgb(108, 84, 49),
            muted: Color::Rgb(145, 119, 78),
            strong: Color::Rgb(255, 211, 92),
            warning: Color::Yellow,
            error: Color::Rgb(255, 99, 92),
            success: Color::Rgb(126, 211, 91),
            diff_insert_fg: Color::Rgb(126, 211, 91),
            diff_insert_bg: Color::Rgb(30, 50, 25),
            diff_delete_fg: Color::Rgb(255, 99, 92),
            diff_delete_bg: Color::Rgb(60, 25, 25),
            diff_hunk_fg: Color::Rgb(255, 197, 109),
            diff_file_header_fg: Color::Rgb(255, 197, 109),
            paste_fg: Color::Rgb(244, 235, 218),
            paste_bg: Color::Rgb(70, 55, 30),
            md_h1: Color::Rgb(255, 184, 77),
            md_h2: Color::Rgb(255, 197, 109),
            md_h3: Color::Rgb(255, 207, 130),
            md_h4: Color::Rgb(255, 207, 130),
            md_h5: Color::Rgb(145, 119, 78),
            md_h6: Color::Rgb(145, 119, 78),
            state_needs_input: Color::Yellow,
            state_completed: Color::Rgb(126, 211, 91),
            state_failed: Color::Rgb(255, 99, 92),
            state_blocked: Color::Rgb(255, 165, 77),
            state_idle: Color::Rgb(145, 119, 78),
            state_working: Color::Rgb(255, 184, 77),
            scrollbar_fg: Color::Rgb(108, 84, 49),
            scrollbar_bg: Color::Rgb(38, 31, 20),
            selection_border: Color::Rgb(255, 184, 77),
            hover_border: Color::Rgb(200, 150, 80),
            approval_pending: Color::Rgb(229, 190, 111),
            approval_accept: Color::Rgb(151, 190, 122),
            approval_deny: Color::Rgb(240, 126, 126),
            banner_fg: Color::Black,
            banner_bg: Color::Rgb(200, 150, 80),
            tool_frame: Color::Rgb(83, 83, 89),
            search_match_text: Color::Rgb(38, 31, 20),
            search_match_bg: Color::Rgb(255, 211, 92),
            categorical: AMBER_CHILD_ACCENTS,
            syntax_theme: None,
        },
        crate::ui_settings::UiTheme::Mimocode => ThemePalette {
            accent: Color::Rgb(255, 106, 0),
            heading: Color::Rgb(137, 147, 255),
            heading_text: Color::Rgb(137, 147, 255),
            link: Color::Rgb(137, 147, 255),
            plan: Color::Rgb(194, 226, 164),
            text: Color::Rgb(235, 235, 235),
            accent_foreground: Color::Black,
            title_hint_background: Color::Rgb(22, 22, 22),
            surface: Color::Rgb(30, 30, 30),
            code_background: Color::Rgb(30, 30, 30),
            border: Color::Rgb(91, 91, 91),
            muted: Color::Rgb(132, 132, 132),
            strong: Color::Rgb(255, 194, 35),
            warning: Color::Rgb(255, 194, 35),
            error: Color::Rgb(255, 91, 95),
            success: Color::Rgb(194, 226, 164),
            diff_insert_fg: Color::Rgb(194, 226, 164),
            diff_insert_bg: Color::Rgb(25, 45, 25),
            diff_delete_fg: Color::Rgb(255, 91, 95),
            diff_delete_bg: Color::Rgb(55, 20, 22),
            diff_hunk_fg: Color::Rgb(137, 147, 255),
            diff_file_header_fg: Color::Rgb(137, 147, 255),
            paste_fg: Color::Rgb(235, 235, 235),
            paste_bg: Color::Rgb(50, 50, 70),
            md_h1: Color::Rgb(255, 106, 0),
            md_h2: Color::Rgb(137, 147, 255),
            md_h3: Color::Rgb(160, 170, 255),
            md_h4: Color::Rgb(160, 170, 255),
            md_h5: Color::Rgb(132, 132, 132),
            md_h6: Color::Rgb(132, 132, 132),
            state_needs_input: Color::Rgb(255, 194, 35),
            state_completed: Color::Rgb(194, 226, 164),
            state_failed: Color::Rgb(255, 91, 95),
            state_blocked: Color::Rgb(255, 150, 50),
            state_idle: Color::Rgb(132, 132, 132),
            state_working: Color::Rgb(255, 106, 0),
            scrollbar_fg: Color::Rgb(91, 91, 91),
            scrollbar_bg: Color::Rgb(30, 30, 30),
            selection_border: Color::Rgb(255, 106, 0),
            hover_border: Color::Rgb(180, 120, 60),
            approval_pending: Color::Rgb(229, 190, 111),
            approval_accept: Color::Rgb(151, 190, 122),
            approval_deny: Color::Rgb(240, 126, 126),
            banner_fg: Color::Black,
            banner_bg: Color::Rgb(189, 147, 249),
            tool_frame: Color::Rgb(83, 83, 89),
            search_match_text: Color::Black,
            search_match_bg: Color::Rgb(255, 194, 35),
            categorical: MIMOCODE_CHILD_ACCENTS,
            syntax_theme: None,
        },
        crate::ui_settings::UiTheme::Mono => ThemePalette {
            accent: Color::White,
            heading: Color::White,
            heading_text: Color::White,
            link: Color::White,
            plan: Color::White,
            text: Color::White,
            accent_foreground: Color::Black,
            title_hint_background: Color::DarkGray,
            surface: Color::Black,
            code_background: Color::DarkGray,
            border: Color::Gray,
            muted: Color::Gray,
            strong: Color::White,
            warning: Color::White,
            error: Color::LightRed,
            success: Color::White,
            diff_insert_fg: Color::White,
            diff_insert_bg: Color::Reset,
            diff_delete_fg: Color::LightRed,
            diff_delete_bg: Color::Reset,
            diff_hunk_fg: Color::Gray,
            diff_file_header_fg: Color::White,
            paste_fg: Color::White,
            paste_bg: Color::DarkGray,
            md_h1: Color::White,
            md_h2: Color::White,
            md_h3: Color::White,
            md_h4: Color::Gray,
            md_h5: Color::Gray,
            md_h6: Color::Gray,
            state_needs_input: Color::White,
            state_completed: Color::White,
            state_failed: Color::LightRed,
            state_blocked: Color::White,
            state_idle: Color::Gray,
            state_working: Color::White,
            scrollbar_fg: Color::Gray,
            scrollbar_bg: Color::Black,
            selection_border: Color::White,
            hover_border: Color::Gray,
            approval_pending: Color::White,
            approval_accept: Color::White,
            approval_deny: Color::LightRed,
            banner_fg: Color::Black,
            banner_bg: Color::White,
            tool_frame: Color::Gray,
            search_match_text: Color::Black,
            search_match_bg: Color::White,
            categorical: MONO_CHILD_ACCENTS,
            syntax_theme: None,
        },
        crate::ui_settings::UiTheme::RosePine => ThemePalette {
            accent: Color::Rgb(196, 167, 231),
            heading: Color::Rgb(196, 167, 231),
            heading_text: Color::Rgb(224, 222, 244),
            link: Color::Rgb(156, 207, 216),
            plan: Color::Rgb(166, 218, 149),
            text: Color::Rgb(224, 222, 244),
            accent_foreground: Color::Black,
            title_hint_background: Color::Rgb(38, 36, 53),
            surface: Color::Rgb(34, 33, 48),
            code_background: Color::Rgb(38, 36, 53),
            border: Color::Rgb(87, 82, 121),
            muted: Color::Rgb(124, 118, 157),
            strong: Color::Rgb(235, 188, 186),
            warning: Color::Rgb(246, 193, 119),
            error: Color::Rgb(235, 111, 146),
            success: Color::Rgb(166, 218, 149),
            diff_insert_fg: Color::Rgb(166, 218, 149),
            diff_insert_bg: Color::Rgb(25, 45, 30),
            diff_delete_fg: Color::Rgb(235, 111, 146),
            diff_delete_bg: Color::Rgb(55, 20, 30),
            diff_hunk_fg: Color::Rgb(196, 167, 231),
            diff_file_header_fg: Color::Rgb(196, 167, 231),
            paste_fg: Color::Rgb(224, 222, 244),
            paste_bg: Color::Rgb(50, 45, 70),
            md_h1: Color::Rgb(196, 167, 231),
            md_h2: Color::Rgb(196, 167, 231),
            md_h3: Color::Rgb(210, 190, 240),
            md_h4: Color::Rgb(210, 190, 240),
            md_h5: Color::Rgb(124, 118, 157),
            md_h6: Color::Rgb(124, 118, 157),
            state_needs_input: Color::Rgb(246, 193, 119),
            state_completed: Color::Rgb(166, 218, 149),
            state_failed: Color::Rgb(235, 111, 146),
            state_blocked: Color::Rgb(246, 193, 119),
            state_idle: Color::Rgb(124, 118, 157),
            state_working: Color::Rgb(196, 167, 231),
            scrollbar_fg: Color::Rgb(87, 82, 121),
            scrollbar_bg: Color::Rgb(34, 33, 48),
            selection_border: Color::Rgb(196, 167, 231),
            hover_border: Color::Rgb(140, 120, 180),
            approval_pending: Color::Rgb(229, 190, 111),
            approval_accept: Color::Rgb(151, 190, 122),
            approval_deny: Color::Rgb(240, 126, 126),
            banner_fg: Color::Black,
            banner_bg: Color::Rgb(140, 120, 180),
            tool_frame: Color::Rgb(83, 83, 89),
            search_match_text: Color::Rgb(34, 33, 48),
            search_match_bg: Color::Rgb(246, 193, 119),
            categorical: ROSE_PINE_CHILD_ACCENTS,
            syntax_theme: None,
        },
        crate::ui_settings::UiTheme::CatppuccinMocha => catppuccin_mocha_palette(),
        crate::ui_settings::UiTheme::CatppuccinLatte => catppuccin_latte_palette(),
        crate::ui_settings::UiTheme::Terminal => ThemePalette {
            accent: Color::Cyan,
            heading: Color::Cyan,
            heading_text: Color::Reset,
            link: Color::Blue,
            plan: Color::Green,
            text: Color::Reset,
            accent_foreground: Color::Black,
            title_hint_background: Color::Reset,
            surface: Color::Reset,
            code_background: Color::Reset,
            border: Color::Reset,
            muted: Color::DarkGray,
            strong: Color::Reset,
            warning: Color::Yellow,
            error: Color::Red,
            success: Color::Green,
            diff_insert_fg: Color::Green,
            diff_insert_bg: Color::Rgb(24, 49, 24),
            diff_delete_fg: Color::Red,
            diff_delete_bg: Color::Rgb(61, 27, 27),
            diff_hunk_fg: Color::Cyan,
            diff_file_header_fg: Color::Reset,
            paste_fg: Color::Reset,
            paste_bg: Color::DarkGray,
            md_h1: Color::Cyan,
            md_h2: Color::Blue,
            md_h3: Color::Magenta,
            md_h4: Color::Magenta,
            md_h5: Color::DarkGray,
            md_h6: Color::DarkGray,
            state_needs_input: Color::Yellow,
            state_completed: Color::Green,
            state_failed: Color::Red,
            state_blocked: Color::Yellow,
            state_idle: Color::DarkGray,
            state_working: Color::Cyan,
            scrollbar_fg: Color::DarkGray,
            scrollbar_bg: Color::Reset,
            selection_border: Color::Cyan,
            hover_border: Color::Blue,
            approval_pending: Color::Yellow,
            approval_accept: Color::Green,
            approval_deny: Color::Red,
            banner_fg: Color::Black,
            banner_bg: Color::Cyan,
            tool_frame: Color::DarkGray,
            search_match_text: Color::Black,
            search_match_bg: Color::Yellow,
            categorical: TERMINAL_CHILD_ACCENTS,
            syntax_theme: None,
        },
        crate::ui_settings::UiTheme::DarkAnsi => dark_ansi_palette(),
        crate::ui_settings::UiTheme::LightAnsi => light_ansi_palette(),
        crate::ui_settings::UiTheme::DarkDaltonized => dark_daltonized_palette(),
        crate::ui_settings::UiTheme::LightDaltonized => light_daltonized_palette(),
    };
    colors.syntax_theme = crate::markdown::effective_syntax_theme(
        theme != crate::ui_settings::UiTheme::Mono,
        crate::markdown::syntax_theme_for_ui_theme(theme),
        state.code_theme.as_deref(),
    );
    colors
}

const DARK_DALTON_CHILD_ACCENTS: [Color; CHILD_ACCENT_COUNT] = [
    Color::Rgb(100, 140, 255),
    Color::Rgb(255, 160, 40),
    Color::Rgb(255, 214, 102),
    Color::Rgb(186, 146, 255),
    Color::Rgb(120, 200, 255),
    Color::Rgb(255, 120, 80),
    Color::Rgb(180, 180, 255),
    Color::Rgb(255, 180, 140),
];

const LIGHT_DALTON_CHILD_ACCENTS: [Color; CHILD_ACCENT_COUNT] = [
    Color::Rgb(0, 75, 180),
    Color::Rgb(150, 20, 0),
    Color::Rgb(135, 105, 0),
    Color::Rgb(100, 40, 170),
    Color::Rgb(0, 90, 140),
    Color::Rgb(170, 60, 10),
    Color::Rgb(70, 70, 160),
    Color::Rgb(90, 50, 0),
];

fn dark_ansi_palette() -> ThemePalette {
    ThemePalette {
        accent: Color::LightCyan,
        heading: Color::White,
        heading_text: Color::White,
        link: Color::LightBlue,
        plan: Color::LightGreen,
        text: Color::Gray,
        accent_foreground: Color::Black,
        title_hint_background: Color::DarkGray,
        surface: Color::Black,
        code_background: Color::Black,
        border: Color::DarkGray,
        muted: Color::DarkGray,
        strong: Color::White,
        warning: Color::Yellow,
        error: Color::LightRed,
        success: Color::LightGreen,
        diff_insert_fg: Color::Black,
        diff_insert_bg: Color::Green,
        diff_delete_fg: Color::Black,
        diff_delete_bg: Color::Red,
        diff_hunk_fg: Color::LightCyan,
        diff_file_header_fg: Color::White,
        paste_fg: Color::Gray,
        paste_bg: Color::DarkGray,
        md_h1: Color::White,
        md_h2: Color::LightCyan,
        md_h3: Color::LightBlue,
        md_h4: Color::LightBlue,
        md_h5: Color::DarkGray,
        md_h6: Color::DarkGray,
        state_needs_input: Color::Yellow,
        state_completed: Color::LightGreen,
        state_failed: Color::LightRed,
        state_blocked: Color::Yellow,
        state_idle: Color::DarkGray,
        state_working: Color::LightCyan,
        scrollbar_fg: Color::DarkGray,
        scrollbar_bg: Color::Black,
        selection_border: Color::LightCyan,
        hover_border: Color::Gray,
        approval_pending: Color::Yellow,
        approval_accept: Color::LightGreen,
        approval_deny: Color::LightRed,
        banner_fg: Color::Black,
        banner_bg: Color::LightCyan,
        tool_frame: Color::DarkGray,
        search_match_text: Color::Black,
        search_match_bg: Color::Yellow,
        categorical: TERMINAL_CHILD_ACCENTS,
        syntax_theme: None,
    }
}

fn light_ansi_palette() -> ThemePalette {
    ThemePalette {
        accent: Color::Blue,
        heading: Color::Blue,
        heading_text: Color::Black,
        link: Color::Blue,
        plan: Color::Green,
        text: Color::Black,
        accent_foreground: Color::White,
        title_hint_background: Color::Gray,
        surface: Color::White,
        code_background: Color::Gray,
        border: Color::DarkGray,
        muted: Color::DarkGray,
        strong: Color::Black,
        warning: Color::Yellow,
        error: Color::Red,
        success: Color::Green,
        diff_insert_fg: Color::Black,
        diff_insert_bg: Color::Green,
        diff_delete_fg: Color::White,
        diff_delete_bg: Color::Red,
        diff_hunk_fg: Color::Blue,
        diff_file_header_fg: Color::Black,
        paste_fg: Color::Black,
        paste_bg: Color::Gray,
        md_h1: Color::Blue,
        md_h2: Color::Blue,
        md_h3: Color::Magenta,
        md_h4: Color::Magenta,
        md_h5: Color::DarkGray,
        md_h6: Color::DarkGray,
        state_needs_input: Color::Yellow,
        state_completed: Color::Green,
        state_failed: Color::Red,
        state_blocked: Color::Yellow,
        state_idle: Color::DarkGray,
        state_working: Color::Blue,
        scrollbar_fg: Color::DarkGray,
        scrollbar_bg: Color::White,
        selection_border: Color::Blue,
        hover_border: Color::DarkGray,
        approval_pending: Color::Yellow,
        approval_accept: Color::Green,
        approval_deny: Color::Red,
        banner_fg: Color::White,
        banner_bg: Color::Blue,
        tool_frame: Color::DarkGray,
        search_match_text: Color::Black,
        search_match_bg: Color::Yellow,
        categorical: TERMINAL_CHILD_ACCENTS,
        syntax_theme: None,
    }
}

fn dark_daltonized_palette() -> ThemePalette {
    ThemePalette {
        accent: Color::Rgb(100, 140, 255),
        heading: Color::Rgb(244, 246, 248),
        heading_text: Color::Rgb(244, 246, 248),
        link: Color::Rgb(100, 140, 255),
        plan: Color::Rgb(186, 146, 255),
        text: Color::Rgb(244, 246, 248),
        accent_foreground: Color::Rgb(22, 24, 29),
        title_hint_background: Color::Rgb(40, 44, 56),
        surface: Color::Rgb(22, 24, 29),
        code_background: Color::Rgb(30, 33, 42),
        border: Color::Rgb(86, 92, 108),
        muted: Color::Rgb(174, 178, 188),
        strong: Color::Rgb(255, 214, 102),
        warning: Color::Rgb(245, 200, 40),
        error: Color::Rgb(255, 100, 50),
        success: Color::Rgb(100, 140, 255),
        diff_insert_fg: Color::Rgb(120, 160, 255),
        diff_insert_bg: Color::Rgb(20, 36, 88),
        diff_delete_fg: Color::Rgb(255, 100, 50),
        diff_delete_bg: Color::Rgb(60, 20, 8),
        diff_hunk_fg: Color::Rgb(100, 140, 255),
        diff_file_header_fg: Color::Rgb(244, 246, 248),
        paste_fg: Color::Rgb(244, 246, 248),
        paste_bg: Color::Rgb(36, 40, 64),
        md_h1: Color::Rgb(244, 246, 248),
        md_h2: Color::Rgb(244, 246, 248),
        md_h3: Color::Rgb(100, 140, 255),
        md_h4: Color::Rgb(100, 140, 255),
        md_h5: Color::Rgb(174, 178, 188),
        md_h6: Color::Rgb(174, 178, 188),
        state_needs_input: Color::Rgb(245, 200, 40),
        state_completed: Color::Rgb(100, 140, 255),
        state_failed: Color::Rgb(255, 100, 50),
        state_blocked: Color::Rgb(245, 200, 40),
        state_idle: Color::Rgb(174, 178, 188),
        state_working: Color::Rgb(100, 140, 255),
        scrollbar_fg: Color::Rgb(86, 92, 108),
        scrollbar_bg: Color::Rgb(22, 24, 29),
        selection_border: Color::Rgb(100, 140, 255),
        hover_border: Color::Rgb(174, 178, 188),
        approval_pending: Color::Rgb(245, 200, 40),
        approval_accept: Color::Rgb(100, 140, 255),
        approval_deny: Color::Rgb(255, 100, 50),
        banner_fg: Color::Rgb(22, 24, 29),
        banner_bg: Color::Rgb(100, 140, 255),
        tool_frame: Color::Rgb(86, 92, 108),
        search_match_text: Color::Rgb(22, 24, 29),
        search_match_bg: Color::Rgb(255, 214, 102),
        categorical: DARK_DALTON_CHILD_ACCENTS,
        syntax_theme: None,
    }
}

fn light_daltonized_palette() -> ThemePalette {
    ThemePalette {
        accent: Color::Rgb(0, 75, 180),
        heading: Color::Rgb(27, 30, 36),
        heading_text: Color::Rgb(27, 30, 36),
        link: Color::Rgb(0, 75, 180),
        plan: Color::Rgb(100, 40, 170),
        text: Color::Rgb(27, 30, 36),
        accent_foreground: Color::Rgb(247, 248, 250),
        title_hint_background: Color::Rgb(230, 233, 240),
        surface: Color::Rgb(247, 248, 250),
        code_background: Color::Rgb(236, 239, 244),
        border: Color::Rgb(186, 190, 200),
        muted: Color::Rgb(80, 86, 99),
        strong: Color::Rgb(27, 30, 36),
        warning: Color::Rgb(135, 105, 0),
        error: Color::Rgb(150, 20, 0),
        success: Color::Rgb(0, 75, 180),
        diff_insert_fg: Color::Rgb(0, 75, 180),
        diff_insert_bg: Color::Rgb(214, 228, 250),
        diff_delete_fg: Color::Rgb(150, 20, 0),
        diff_delete_bg: Color::Rgb(252, 226, 214),
        diff_hunk_fg: Color::Rgb(0, 75, 180),
        diff_file_header_fg: Color::Rgb(27, 30, 36),
        paste_fg: Color::Rgb(27, 30, 36),
        paste_bg: Color::Rgb(230, 233, 240),
        md_h1: Color::Rgb(27, 30, 36),
        md_h2: Color::Rgb(27, 30, 36),
        md_h3: Color::Rgb(0, 75, 180),
        md_h4: Color::Rgb(0, 75, 180),
        md_h5: Color::Rgb(80, 86, 99),
        md_h6: Color::Rgb(80, 86, 99),
        state_needs_input: Color::Rgb(135, 105, 0),
        state_completed: Color::Rgb(0, 75, 180),
        state_failed: Color::Rgb(150, 20, 0),
        state_blocked: Color::Rgb(135, 105, 0),
        state_idle: Color::Rgb(80, 86, 99),
        state_working: Color::Rgb(0, 75, 180),
        scrollbar_fg: Color::Rgb(140, 146, 160),
        scrollbar_bg: Color::Rgb(247, 248, 250),
        selection_border: Color::Rgb(0, 75, 180),
        hover_border: Color::Rgb(80, 86, 99),
        approval_pending: Color::Rgb(135, 105, 0),
        approval_accept: Color::Rgb(0, 75, 180),
        approval_deny: Color::Rgb(150, 20, 0),
        banner_fg: Color::Rgb(247, 248, 250),
        banner_bg: Color::Rgb(0, 75, 180),
        tool_frame: Color::Rgb(186, 190, 200),
        search_match_text: Color::Rgb(27, 30, 36),
        search_match_bg: Color::Rgb(255, 220, 120),
        categorical: LIGHT_DALTON_CHILD_ACCENTS,
        syntax_theme: None,
    }
}

fn ratatui_theme_color(color: crate::ui_settings::ThemeColor) -> Color {
    use crate::ui_settings::ThemeColor;
    match color {
        ThemeColor::Rgb(red, green, blue) => Color::Rgb(red, green, blue),
        ThemeColor::Black => Color::Black,
        ThemeColor::Red => Color::Red,
        ThemeColor::Green => Color::Green,
        ThemeColor::Yellow => Color::Yellow,
        ThemeColor::Blue => Color::Blue,
        ThemeColor::Magenta => Color::Magenta,
        ThemeColor::Cyan => Color::Cyan,
        ThemeColor::White => Color::White,
        ThemeColor::Gray => Color::Gray,
        ThemeColor::DarkGray => Color::DarkGray,
        ThemeColor::LightRed => Color::LightRed,
        ThemeColor::LightGreen => Color::LightGreen,
        ThemeColor::LightYellow => Color::LightYellow,
        ThemeColor::LightBlue => Color::LightBlue,
        ThemeColor::LightMagenta => Color::LightMagenta,
        ThemeColor::LightCyan => Color::LightCyan,
        ThemeColor::Reset => Color::Reset,
    }
}

fn apply_user_theme_overrides(
    palette: &mut ThemePalette,
    overrides: &[(
        crate::ui_settings::ThemeColorSlot,
        crate::ui_settings::ThemeColor,
    )],
) {
    use crate::ui_settings::ThemeColorSlot;
    for (slot, color) in overrides {
        let color = ratatui_theme_color(*color);
        match slot {
            ThemeColorSlot::Accent => palette.accent = color,
            ThemeColorSlot::Heading => palette.heading = color,
            ThemeColorSlot::HeadingText => palette.heading_text = color,
            ThemeColorSlot::Link => palette.link = color,
            ThemeColorSlot::Plan => palette.plan = color,
            ThemeColorSlot::Text => palette.text = color,
            ThemeColorSlot::AccentForeground => palette.accent_foreground = color,
            ThemeColorSlot::TitleHintBackground => palette.title_hint_background = color,
            ThemeColorSlot::Surface => palette.surface = color,
            ThemeColorSlot::CodeBackground => palette.code_background = color,
            ThemeColorSlot::Border => palette.border = color,
            ThemeColorSlot::Muted => palette.muted = color,
            ThemeColorSlot::Strong => palette.strong = color,
            ThemeColorSlot::Warning => palette.warning = color,
            ThemeColorSlot::Error => palette.error = color,
            ThemeColorSlot::Success => palette.success = color,
            ThemeColorSlot::DiffInsertFg => palette.diff_insert_fg = color,
            ThemeColorSlot::DiffInsertBg => palette.diff_insert_bg = color,
            ThemeColorSlot::DiffDeleteFg => palette.diff_delete_fg = color,
            ThemeColorSlot::DiffDeleteBg => palette.diff_delete_bg = color,
            ThemeColorSlot::DiffHunkFg => palette.diff_hunk_fg = color,
            ThemeColorSlot::DiffFileHeaderFg => palette.diff_file_header_fg = color,
            ThemeColorSlot::PasteFg => palette.paste_fg = color,
            ThemeColorSlot::PasteBg => palette.paste_bg = color,
            ThemeColorSlot::MdH1 => palette.md_h1 = color,
            ThemeColorSlot::MdH2 => palette.md_h2 = color,
            ThemeColorSlot::MdH3 => palette.md_h3 = color,
            ThemeColorSlot::MdH4 => palette.md_h4 = color,
            ThemeColorSlot::MdH5 => palette.md_h5 = color,
            ThemeColorSlot::MdH6 => palette.md_h6 = color,
            ThemeColorSlot::StateNeedsInput => palette.state_needs_input = color,
            ThemeColorSlot::StateCompleted => palette.state_completed = color,
            ThemeColorSlot::StateFailed => palette.state_failed = color,
            ThemeColorSlot::StateBlocked => palette.state_blocked = color,
            ThemeColorSlot::StateIdle => palette.state_idle = color,
            ThemeColorSlot::StateWorking => palette.state_working = color,
            ThemeColorSlot::ScrollbarFg => palette.scrollbar_fg = color,
            ThemeColorSlot::ScrollbarBg => palette.scrollbar_bg = color,
            ThemeColorSlot::SelectionBorder => palette.selection_border = color,
            ThemeColorSlot::HoverBorder => palette.hover_border = color,
            ThemeColorSlot::ApprovalPending => palette.approval_pending = color,
            ThemeColorSlot::ApprovalAccept => palette.approval_accept = color,
            ThemeColorSlot::ApprovalDeny => palette.approval_deny = color,
            ThemeColorSlot::BannerFg => palette.banner_fg = color,
            ThemeColorSlot::BannerBg => palette.banner_bg = color,
            ThemeColorSlot::ToolFrame => palette.tool_frame = color,
            ThemeColorSlot::SearchMatchText => palette.search_match_text = color,
            ThemeColorSlot::SearchMatchBg => palette.search_match_bg = color,
            ThemeColorSlot::Categorical0 => palette.categorical[0] = color,
            ThemeColorSlot::Categorical1 => palette.categorical[1] = color,
            ThemeColorSlot::Categorical2 => palette.categorical[2] = color,
            ThemeColorSlot::Categorical3 => palette.categorical[3] = color,
            ThemeColorSlot::Categorical4 => palette.categorical[4] = color,
            ThemeColorSlot::Categorical5 => palette.categorical[5] = color,
            ThemeColorSlot::Categorical6 => palette.categorical[6] = color,
            ThemeColorSlot::Categorical7 => palette.categorical[7] = color,
        }
    }
}

fn painted(fg: Color, bg: Color) -> Style {
    let style = Style::default().fg(fg);
    if bg == Color::Reset {
        style
    } else {
        style.bg(bg)
    }
}

pub(super) fn transcript_fallback_style(theme: ThemePalette) -> Style {
    painted(theme.text, theme.surface)
}

pub(super) fn apply_transcript_fallback_style(mut style: Style, theme: ThemePalette) -> Style {
    if theme.text != Color::Reset && matches!(style.fg, None | Some(Color::Reset)) {
        style.fg = Some(theme.text);
    }
    if theme.surface != Color::Reset && matches!(style.bg, None | Some(Color::Reset)) {
        style.bg = Some(theme.surface);
    }
    style
}

pub(super) fn apply_transcript_fallback_line(
    mut line: Line<'static>,
    theme: ThemePalette,
) -> Line<'static> {
    line.style = apply_transcript_fallback_style(line.style, theme);
    for span in &mut line.spans {
        span.style = apply_transcript_fallback_style(span.style, theme);
    }
    line
}

fn markdown_palette(theme: ThemePalette) -> markdown::MarkdownPalette {
    markdown::MarkdownPalette {
        text: theme.text,
        heading: theme.heading,
        heading_text: theme.heading_text,
        accent: theme.accent,
        link: theme.link,
        strong: theme.strong,
        muted: theme.muted,
        border: theme.border,
        code_background: theme.code_background,
        syntax_highlighting: true,
        md_h1: theme.md_h1,
        md_h2: theme.md_h2,
        md_h3: theme.md_h3,
        md_h4: theme.md_h4,
        md_h5: theme.md_h5,
        md_h6: theme.md_h6,
        syntax_theme: theme.syntax_theme,
    }
}

/// Returns the RGB components of the current theme's accent color.
pub fn theme_accent_rgb(state: &AppState) -> (u8, u8, u8) {
    let accent = palette(state).accent;
    match accent {
        Color::Rgb(r, g, b) => (r, g, b),
        Color::Indexed(index) => crate::terminal_awareness::xterm_rgb(index),
        Color::Cyan => (0, 255, 255),
        Color::Blue => (0, 0, 255),
        Color::White => (255, 255, 255),
        _ => (0, 255, 255),
    }
}

pub(crate) const PROVIDER_PANE_LABEL: &str = "TO PROVIDER";
/// Cyan from the confidential classification bar, with black text.
pub(crate) const FILTER_BANNER_BG: Color = Color::Rgb(92, 227, 254);
pub(crate) const FILTER_BANNER_FG: Color = Color::Black;

pub fn render(frame: &mut ratatui::Frame, state: &AppState) {
    render_with_version_label(frame, state, super::VERSION_LABEL);
}

pub(super) fn render_with_version_label(
    frame: &mut ratatui::Frame,
    state: &AppState,
    version_label: &str,
) {
    let presentation = filter_presentation(state);
    let (status, below) = split_filter_status(frame.area(), state, &presentation);
    if status.is_some() && below.height < 2 {
        state.provider_pane.clear_viewport();
        paint_filter_status(frame, status, state, &presentation);
        return;
    }
    let (area, provider) = split_provider_pane(below, state);
    state.provider_pane.set_frame_open(provider.is_some());
    let Some(deck) = state.pane_deck.as_ref().filter(|deck| !deck.is_single()) else {
        render_pane(frame, area, state, true, version_label);
        paint_provider_pane(frame, provider, state);
        paint_filter_status(frame, status, state, &presentation);
        return;
    };

    for (id, region) in deck.layout().regions(area) {
        let Some(pane) = deck.pane(state, id) else {
            continue;
        };
        let focused = deck.focused() == id;
        let activity = if pane.interaction.is_some() {
            "approval"
        } else if pane.streaming.is_some() || pane.turn_lifecycle.is_active() {
            "working"
        } else if !pane.pending_job_completions.is_empty() {
            "done"
        } else {
            "idle"
        };
        let title = format!(
            " {} pane {} · {} ",
            if focused { "●" } else { "○" },
            id,
            activity
        );
        frame.render_widget(
            Block::default()
                .title(title)
                .borders(Borders::ALL)
                .border_style(Style::default().fg(if focused {
                    palette(pane).accent
                } else {
                    palette(pane).border
                })),
            region,
        );
        let inner = region.inner(Margin {
            horizontal: 1,
            vertical: 1,
        });
        render_pane(frame, inner, pane, focused, version_label);
    }
    paint_provider_pane(frame, provider, state);
    paint_filter_status(frame, status, state, &presentation);
}

fn split_filter_status(
    area: Rect,
    state: &AppState,
    presentation: &crate::provider_filter::FilterPresentation,
) -> (Option<Rect>, Rect) {
    let show = presentation.status != crate::provider_filter::FilterStatus::Off
        || review_status_line(state).is_some();
    if !show || area.height == 0 || area.width == 0 {
        return (None, area);
    }
    (
        Some(Rect { height: 1, ..area }),
        Rect {
            y: area.y.saturating_add(1),
            height: area.height.saturating_sub(1),
            ..area
        },
    )
}

fn paint_filter_status(
    frame: &mut ratatui::Frame,
    row: Option<Rect>,
    state: &AppState,
    presentation: &crate::provider_filter::FilterPresentation,
) {
    use crate::provider_filter::FilterStatus;
    let Some(row) = row else { return };
    let theme = palette(state);
    if presentation.status == crate::provider_filter::FilterStatus::Off {
        if let Some(text) = review_status_line(state) {
            let color = if text.starts_with("Filter off") {
                theme.muted
            } else {
                theme.warning
            };
            let text = crate::tui::selection::truncate_cells(&text, usize::from(row.width));
            frame.render_widget(
                Paragraph::new(text).style(painted(color, theme.surface)),
                row,
            );
        }
        return;
    }
    if presentation.status == crate::provider_filter::FilterStatus::Active {
        if let Some(context) = state
            .request_store
            .privacy_context()
            .filter(|context| context.enabled())
        {
            let label = if review_gate_shown(state) {
                "Filter on"
            } else {
                "Filter off"
            };
            let text = format!("{label} · {}", context.summary());
            let text = crate::tui::selection::truncate_cells(&text, usize::from(row.width));
            frame.render_widget(
                Paragraph::new(text).style(painted(theme.muted, theme.surface)),
                row,
            );
            return;
        }
    }
    let (label, detail, color) = match presentation.status {
        FilterStatus::Off => return,
        FilterStatus::Empty => ("Filter on", "Nothing armed", theme.warning),
        FilterStatus::Active => ("Filter active", presentation.detail.as_str(), theme.muted),
        FilterStatus::Stopped => ("Filter stopped", presentation.detail.as_str(), theme.error),
    };
    let text = if detail.is_empty() {
        label.to_string()
    } else {
        format!("{label} · {detail}")
    };
    let text = crate::tui::selection::truncate_cells(&text, usize::from(row.width));
    frame.render_widget(
        Paragraph::new(text).style(painted(color, theme.surface)),
        row,
    );
}

fn review_gate_shown(state: &AppState) -> bool {
    state.task_filter_preview_enabled
        && !state
            .current_model
            .as_ref()
            .is_some_and(|model| crate::chatgpt_plan_auth::skips_provider_filter(&model.provider))
}

/// Status text while the legacy process filter is off.
/// Project privacy still rewrites the Active row in `paint_filter_status`.
fn review_status_line(state: &AppState) -> Option<String> {
    let _ = state;
    None
}

fn filter_presentation(state: &AppState) -> crate::provider_filter::FilterPresentation {
    let _ = state;
    crate::provider_filter::current().presentation()
}

fn filter_summary_text(state: &AppState) -> String {
    filter_presentation(state).detail
}

fn classified_style(theme: &ThemePalette) -> Style {
    Style::default()
        .fg(theme.banner_fg)
        .bg(theme.banner_bg)
        .add_modifier(Modifier::BOLD)
}

fn paint_classified_row(frame: &mut ratatui::Frame, area: Rect, label: &str, theme: &ThemePalette) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    frame.buffer_mut().set_string(
        area.x,
        area.y,
        classified_banner_text(label, area.width as usize),
        classified_style(theme),
    );
}

/// One centered label on a solid bar. The label is the only text.
fn classified_banner_text(label: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    let label: String = label.chars().take(width).collect();
    let pad = width - label.len();
    let left = pad / 2;
    let mut line = " ".repeat(left);
    line.push_str(&label);
    line.push_str(&" ".repeat(pad - left));
    line
}

fn split_provider_pane(area: Rect, state: &AppState) -> (Rect, Option<Rect>) {
    let width = provider_pane_width(area, state);
    if width == 0 {
        return (area, None);
    }
    (
        Rect {
            x: area.x,
            y: area.y,
            width: area.width.saturating_sub(width),
            height: area.height,
        },
        Some(Rect {
            x: area.x.saturating_add(area.width.saturating_sub(width)),
            y: area.y,
            width,
            height: area.height,
        }),
    )
}

fn provider_pane_width(area: Rect, state: &AppState) -> u16 {
    if !state.provider_pane.visible.get() || state.privacy_editor.is_some() {
        return 0;
    }
    if area.width < 80 || area.height < 8 {
        return 0;
    }
    let pane = u16::try_from(u32::from(area.width) * 2 / 5).unwrap_or(area.width);
    let pane = pane.clamp(28, area.width / 2);
    if area.width.saturating_sub(pane) < 40 {
        return 0;
    }
    pane
}

fn paint_provider_pane(frame: &mut ratatui::Frame, pane: Option<Rect>, state: &AppState) {
    let Some(pane) = pane else {
        state.provider_pane.clear_viewport();
        return;
    };
    if pane.width < 12 || pane.height < 3 {
        state.provider_pane.clear_viewport();
        return;
    }
    let style = classified_style(&palette(state));
    let top = Rect {
        x: pane.x,
        y: pane.y,
        width: pane.width,
        height: 1,
    };
    let bottom = Rect {
        x: pane.x,
        y: pane.y.saturating_add(pane.height.saturating_sub(1)),
        width: pane.width,
        height: 1,
    };
    let theme = palette(state);
    paint_classified_row(frame, top, PROVIDER_PANE_LABEL, &theme);
    let generation = state.provider_pane.generation();
    let status = if generation == 0 {
        "Waiting for request".to_string()
    } else {
        let working = if state.streaming.is_some() {
            " · working"
        } else {
            ""
        };
        format!("Latest request {generation}{working}")
    };
    paint_classified_row(frame, bottom, &status, &theme);
    let content = Rect {
        x: pane.x.saturating_add(1),
        y: pane.y.saturating_add(1),
        width: pane.width.saturating_sub(1),
        height: pane.height.saturating_sub(2),
    };
    for row in content.y..content.y.saturating_add(content.height) {
        frame.buffer_mut().set_string(pane.x, row, " ", style);
    }
    let text = provider_copy_text(state);
    let theme = palette(state);
    let paragraph = Paragraph::new(text.as_str())
        .style(Style::default().fg(theme.text).bg(theme.surface))
        .wrap(Wrap { trim: false });
    let line_count = paragraph.line_count(content.width);
    state
        .provider_pane
        .set_viewport(pane, content.height, line_count);
    frame.render_widget(paragraph.scroll((state.provider_pane.scroll(), 0)), content);
}

fn provider_copy_text(state: &AppState) -> String {
    let summary = filter_summary_text(state);
    let body = state.provider_pane.text();
    if summary.is_empty() {
        body.to_string()
    } else if body.is_empty() {
        summary
    } else {
        format!("{summary}\n{body}")
    }
}

fn place_composer_image(frame: &mut ratatui::Frame, area: Rect, state: &AppState) -> Rect {
    let Some(preview) = state.composer_image_frame() else {
        return area;
    };
    let rows = crate::tui::image_preview::frame_rows(area.height);
    if rows == 0 {
        if state.show_image_hint_row.get() || area.width == 0 || area.height == 0 {
            return area;
        }
        let theme = palette(state);
        let hint = crate::tui::selection::truncate_cells(&preview.hint, area.width as usize);
        frame.render_widget(
            Paragraph::new(Span::styled(hint, Style::default().fg(theme.muted))),
            Rect {
                x: area.x,
                y: area.y + area.height - 1,
                width: area.width,
                height: 1,
            },
        );
        return Rect {
            x: area.x,
            y: area.y,
            width: area.width,
            height: area.height.saturating_sub(1),
        };
    }
    let theme = palette(state);
    let frame_area = Rect {
        x: area.x,
        y: area.y,
        width: area.width,
        height: rows,
    };
    let title = crate::tui::selection::truncate_cells(
        &preview.caption,
        area.width.saturating_sub(4) as usize,
    );
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.border))
        .title(title)
        .title_style(Style::default().fg(theme.muted))
        .title_alignment(Alignment::Center);
    let mut picture = block.inner(frame_area);
    frame.render_widget(block, frame_area);
    if let Some(path) = preview.path.as_deref() {
        if picture.height > 0 && picture.width > 0 {
            let text = crate::tui::selection::truncate_cells(
                &format!("Path: {path}"),
                picture.width as usize,
            );
            frame.render_widget(
                Paragraph::new(Span::styled(text, Style::default().fg(theme.muted))),
                Rect {
                    x: picture.x,
                    y: picture.y + picture.height - 1,
                    width: picture.width,
                    height: 1,
                },
            );
            picture.height = picture.height.saturating_sub(1);
        }
    }
    if let Some(image) = state.pasted_images.get(preview.ordinal) {
        state
            .image_preview
            .borrow_mut()
            .draw(frame, picture, preview.ordinal, image);
    }
    Rect {
        x: area.x,
        y: area.y.saturating_add(rows),
        width: area.width,
        height: area.height.saturating_sub(rows),
    }
}

struct PaneChromeRows {
    input_height: u16,
    identity_rows: u16,
    card_rows: u16,
    browser_rows: u16,
    search_rows: u16,
    key_rows: u16,
}

fn pane_chrome_rows(state: &AppState, area: Rect, focused: bool) -> PaneChromeRows {
    let composer_width = area.width.saturating_sub(2) as usize;
    let composer_layout = crate::tui::composer::ComposerLayout::new(
        &state.input,
        state.input_cursor,
        composer_width,
        2,
    );
    let composer_rows = composer_layout
        .visible_window(state.composer_ui.viewport_top)
        .end
        .saturating_sub(
            composer_layout
                .visible_window(state.composer_ui.viewport_top)
                .top,
        ) as u16;
    let queue_rows = state.input_queue.len().min(3) as u16 + u16::from(state.input_queue.len() > 3);
    let attachment_rows = state.image_composer_hint_rows(area.height);
    let paste_preview_rows = u16::from(
        state
            .composer_ui
            .active_large_paste_index(state.input_cursor)
            .is_some(),
    ) * (crate::tui::composer::PASTE_PREVIEW_ROWS as u16 + 1);
    let mut input_height = state
        .input_height
        .max(2 + composer_rows + queue_rows + attachment_rows + paste_preview_rows);
    let compact = state.ui_compact_mode;
    let key_rows: u16 = 1;
    let mut identity_rows: u16 = u16::from(!compact);
    let browser_card = if focused {
        crate::browser::BrowserManager::displayed_card()
    } else {
        crate::browser::BrowserCard::default()
    };
    let mut browser_rows = if browser_card.visible() { 6 } else { 0 };
    let approval_card = pin_card_height(state, area.width) > 0;
    let group_rows = if approval_card {
        0
    } else {
        group_feed_card_height(state, area.width)
    };
    let receipt_rows = if approval_card || group_rows > 0 || state.turn_lifecycle.is_active() {
        0
    } else {
        turn_receipt_card_height(state, area.width)
    };
    let mut card_rows = if approval_card {
        pin_card_height(state, area.width)
    } else if group_rows > 0 {
        group_rows
    } else {
        receipt_rows
    };
    let search_rows = u16::from(state.transcript_search.is_some());
    let chrome = |input, identity, card, browser| {
        input + key_rows + identity + card + browser + search_rows + 1
    };
    if area.height < chrome(input_height, identity_rows, card_rows, browser_rows) {
        identity_rows = 0;
    }
    if area.height < chrome(input_height, identity_rows, card_rows, browser_rows) {
        let overflow = chrome(input_height, identity_rows, card_rows, browser_rows) - area.height;
        card_rows = card_rows.saturating_sub(overflow);
    }
    if area.height < chrome(input_height, identity_rows, card_rows, browser_rows) {
        let overflow = chrome(input_height, identity_rows, card_rows, browser_rows) - area.height;
        browser_rows = browser_rows.saturating_sub(overflow);
    }
    if area.height < chrome(input_height, identity_rows, card_rows, browser_rows) {
        input_height = area
            .height
            .saturating_sub(key_rows + identity_rows + card_rows + browser_rows + search_rows + 1);
    }
    PaneChromeRows {
        input_height,
        identity_rows,
        card_rows,
        browser_rows,
        search_rows,
        key_rows,
    }
}

fn focused_approval_pane(state: &AppState) -> &AppState {
    state
        .pane_deck
        .as_ref()
        .filter(|deck| !deck.is_single())
        .and_then(|deck| deck.pane(state, deck.focused()))
        .unwrap_or(state)
}

fn focused_approval_pane_area(state: &AppState, frame: Rect) -> Rect {
    let presentation = filter_presentation(state);
    let (_, below) = split_filter_status(frame, state, &presentation);
    let (area, _) = split_provider_pane(below, state);
    let Some(deck) = state.pane_deck.as_ref().filter(|deck| !deck.is_single()) else {
        return area;
    };
    deck.layout()
        .regions(area)
        .into_iter()
        .find_map(|(id, region)| (id == deck.focused()).then_some(region))
        .map(|region| {
            region.inner(Margin {
                horizontal: 1,
                vertical: 1,
            })
        })
        .unwrap_or(area)
}

pub(crate) fn approval_card_metrics_for_frame(state: &AppState, frame: Rect) -> (u16, usize) {
    let pane = focused_approval_pane(state);
    let area = focused_approval_pane_area(state, frame);
    let chrome = pane_chrome_rows(pane, area, true);
    (area.width, usize::from(chrome.card_rows.saturating_sub(2)))
}

fn render_pane(
    frame: &mut ratatui::Frame,
    area: Rect,
    state: &AppState,
    focused: bool,
    version_label: &str,
) {
    state.composer_ui.queue_action_hits.borrow_mut().clear();
    if let Some(editor) = state.privacy_editor.as_ref() {
        editor.set_review_gate(state.task_filter_preview_enabled);
        let request = state.provider_pane.text();
        let exact = state
            .request_store
            .privacy_context()
            .and_then(|context| context.outbound_snapshot());
        let preview = if let Some(exact) = &exact {
            crate::tui::privacy::RequestView {
                generation: exact.generation,
                original: Some(&exact.original),
                sent: &exact.sent,
                changes: Some(&exact.changes),
                latest: &exact.latest,
                sources: &exact.sources,
                opaque_blocks: exact.opaque_blocks,
                complete: true,
                working: state.streaming.is_some(),
            }
        } else {
            crate::tui::privacy::RequestView {
                generation: state.provider_pane.generation(),
                original: None,
                sent: &request,
                changes: None,
                latest: "",
                sources: &[],
                opaque_blocks: 0,
                complete: false,
                working: state.streaming.is_some(),
            }
        };
        crate::tui::privacy::render_with_version_label(
            frame,
            area,
            editor,
            version_label,
            palette(state),
            preview,
        );
        return;
    }
    if let Some(editor) = state.personality_editor.as_ref() {
        crate::tui::personality::render_with_version_label(
            frame,
            area,
            editor,
            version_label,
            palette(state),
        );
        return;
    }
    let theme = palette(state);
    frame.render_widget(
        Block::default().style(painted(theme.text, theme.surface)),
        area,
    );
    if state.dashboard.open {
        crate::tui::dashboard::render_with_version_label(frame, area, state, version_label);
        if state.session_picker_open {
            render_session_picker(frame, area, state);
        }
        if state.pager_open {
            render_pager(frame, area, state);
        }
        if state.slash_palette_open {
            render_slash_palette(frame, area, state);
        }
        return;
    }
    let attachment_rows = state.image_composer_hint_rows(area.height);
    state.show_image_hint_row.set(attachment_rows > 0);
    let chrome = pane_chrome_rows(state, area, focused);
    let input_height = chrome.input_height;
    let key_rows = chrome.key_rows;
    let identity_rows = chrome.identity_rows;
    let card_rows = chrome.card_rows;
    let browser_rows = chrome.browser_rows;
    let search_rows = chrome.search_rows;
    let approval_card = pin_card_height(state, area.width) > 0;
    let group_rows = if approval_card {
        0
    } else {
        group_feed_card_height(state, area.width)
    };
    let receipt_rows = if approval_card || group_rows > 0 || state.turn_lifecycle.is_active() {
        0
    } else {
        turn_receipt_card_height(state, area.width)
    };
    let browser_card = if focused {
        crate::browser::BrowserManager::displayed_card()
    } else {
        crate::browser::BrowserCard::default()
    };
    let notice_rows = status_notice_rows(state, area.width);
    let activity_rows = background_activity_rows(
        state,
        area.height.saturating_sub(
            input_height
                + key_rows
                + identity_rows
                + card_rows
                + browser_rows
                + notice_rows
                + search_rows
                + 1,
        ),
    );

    let mut constraints = vec![Constraint::Min(1)];
    if search_rows > 0 {
        constraints.push(Constraint::Length(search_rows));
    }
    constraints.extend([
        Constraint::Length(notice_rows),
        Constraint::Length(activity_rows),
    ]);
    if browser_rows > 0 {
        constraints.push(Constraint::Length(browser_rows));
    }
    constraints.extend([
        Constraint::Length(card_rows),     // pinned question or approval
        Constraint::Length(input_height),  // input box (dynamic)
        Constraint::Length(identity_rows), // session identity
        Constraint::Length(key_rows),      // keys for the current focus
    ]);
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints(constraints)
        .split(area);
    let mut next = 0;
    let conversation = chunks[next];
    next += 1;
    let search_bar = if search_rows > 0 {
        let area = chunks[next];
        next += 1;
        Some(area)
    } else {
        None
    };
    let notice = chunks[next];
    next += 1;
    let activity = chunks[next];
    next += 1;
    let browser_area = if browser_rows > 0 {
        let area = chunks[next];
        next += 1;
        Some(area)
    } else {
        None
    };
    let pinned = chunks[next];
    next += 1;
    let input = chunks[next];
    next += 1;
    let identity = chunks[next];
    next += 1;
    let keys = chunks[next];

    let conversation = place_composer_image(frame, conversation, state);
    let transcript_top = render_conversation(frame, conversation, state, focused);
    if let Some(area) = search_bar {
        render_transcript_search_bar(frame, area, state);
    }
    render_toast(frame, notice, state);
    render_background_activity(frame, activity, state);
    if let Some(area) = browser_area {
        render_browser_card(frame, area, state, &browser_card);
    }
    if approval_card {
        render_pin_card(frame, pinned, state);
    } else if group_rows > 0 {
        render_group_feed_card(frame, pinned, state);
    } else if receipt_rows > 0 {
        render_turn_receipt_card(frame, pinned, state);
    }
    render_input(frame, input, state, focused);
    render_identity(frame, identity, state);
    render_key_row(frame, keys, state);
    state.transcript_scroll.capture_selectable_frame_at(
        frame.buffer_mut(),
        conversation,
        u32::from(transcript_top),
    );
    state.transcript_scroll.render_selection(frame.buffer_mut());
    paint_transcript_search(frame, conversation, state);

    if !focused {
        state.transcript_scroll.clear_activity_hit_targets();
        state.transcript_scroll.clear_user_prompt_hit_targets();
        return;
    }

    if state.plan_workflow_graph.is_some() {
        render_plan_workflow_graph(frame, area, state);
    }
    if state.model_picker_open {
        render_model_picker(frame, area, state);
    }
    if state.config_hub.is_some() {
        render_config_hub(frame, area, state);
    }
    if state.sandbox_hub.is_some() {
        render_sandbox_hub(frame, area, state);
    }
    if state.context_limit_editor.is_some() {
        render_context_limit_editor(frame, area, state);
    }
    if state.provider_manager.is_some() {
        render_provider_manager(frame, area, state);
    }
    if state.provider_discovery.is_some() {
        render_provider_discovery(frame, area, state);
    }
    if state.provider_editor.is_some() {
        render_provider_editor(frame, area, state);
    }
    if state.model_prompt_cache_editor.is_some() {
        render_model_prompt_cache_editor(frame, area, state);
    }
    if state.provider_auth.is_some() {
        render_provider_auth(frame, area, state);
    }
    if state.slash_palette_open {
        render_slash_palette(frame, area, state);
    }
    if state.session_picker_open {
        render_session_picker(frame, area, state);
    }
    if state.session_portability.is_some() {
        render_session_portability(frame, area, state);
    }
    if state.session_retention.is_some() {
        render_session_retention(frame, area, state);
    }
    if state.timeline_open {
        render_timeline(frame, area, state);
    }
    if state.queue_view_open {
        render_queue_view(frame, area, state);
    }
    if state.pager_open {
        render_pager(frame, area, state);
    }
    if state.usage_modal.is_some() {
        crate::tui::dashboard::render_usage_modal(frame, area, state);
    }
    if state.file_picker_open {
        render_file_picker(frame, area, state);
    }
    if state.composer_ui.path_completion.open {
        render_path_completion(frame, area, state);
    }
    if state.change_review.open {
        render_change_review(frame, area, state);
    }
    if state.change_walkthrough.is_some() {
        render_change_walkthrough(frame, area, state);
    }
    if state.terminal_manager.is_some() {
        render_terminal_manager(frame, area, state);
    }
    if state.theme_manager.is_some() {
        render_theme_manager(frame, area, state);
    }
    if state.copy_picker.is_some() {
        render_copy_picker(frame, area, state);
    }
    if state.notification_picker.is_some() {
        render_notification_picker(frame, area, state);
    }
    if state.command_output_picker.is_some() {
        render_command_output_picker(frame, area, state);
    }
    if state.output_full_confirmation.is_some() {
        render_output_full_confirmation(frame, area, state);
    }
    if state.scratch_delete_confirmation.is_some() {
        render_scratch_delete_confirmation(frame, area, state);
    }
    if state.route_preset_picker.is_some() {
        render_route_preset_picker(frame, area, state);
    }
    if state.reasoning_picker.is_some() {
        render_reasoning_picker(frame, area, state);
    }
    if state.route_preset_overwrite.is_some() {
        render_route_preset_overwrite(frame, area, state);
    }
    if state.statusline_manager.is_some() {
        render_statusline_manager(frame, area, state);
    }
    if state.jobs_view_open {
        render_jobs_view(frame, area, state);
    }
    if state.btw.is_some() {
        render_btw(frame, area, state);
    }
    if state.voice.is_some() {
        render_voice(frame, area, state);
    }
    if state.history_search.is_some() {
        render_history_search(frame, area, state);
    }
    if state.prompt_stash.is_some() {
        render_prompt_stash(frame, area, state);
    }
    if state.hook_manager.is_some() {
        render_hook_manager(frame, area, state);
    }
    if state.permission_manager.is_some() {
        render_permission_manager(frame, area, state);
    }
    if state.memory_manager.is_some() {
        render_memory_manager(frame, area, state);
    }
    if state.multi_run_manager.is_some() {
        render_multi_run_manager(frame, area, state);
    }
    if state.task_graph_manager.is_some() {
        render_task_graph_manager(frame, area, state);
    }
    if state.keymap_hub.is_some() {
        render_keymap_hub(frame, area, state);
    }
    if state.workflow_preview.is_some() {
        render_workflow_preview(frame, area, state);
    }
    if state.workflow_clear_confirmation.is_some() {
        render_workflow_clear_confirmation(frame, area, state);
    }
    if state.worktree_cleanup_confirmation.is_some() {
        render_worktree_cleanup_confirmation(frame, area, state);
    }
    if state.worktree_setup_confirmation.is_some() {
        render_worktree_setup_confirmation(frame, area, state);
    }
    if state.support_bundle_confirmation.is_some() {
        render_support_bundle_confirmation(frame, area, state);
    }
    if state.setup_import_confirmation.is_some() {
        render_setup_import_confirmation(frame, area, state);
    }
    if state.workspace_trust_prompt {
        render_workspace_trust_prompt(frame, area, state);
    }
    if let Some(confirmation) = &state.trace_delete_confirmation {
        render_trace_delete_confirmation(frame, area, confirmation, &palette(state));
    }
    if let Some(init) = &state.project_init {
        render_project_init(frame, area, init, &palette(state));
    }
    if state.loop_guard_interaction.is_some() {
        render_loop_guard_interaction(frame, area, state);
    }
    if transcript_activity_clicks_blocked(state) {
        state.transcript_scroll.clear_activity_hit_targets();
    }
    if state.debug_render_overlay {
        render_runtime_debug_overlay(frame, area, state);
    }
    if !queue_chips_accept_clicks(state) {
        state.composer_ui.queue_action_hits.borrow_mut().clear();
    }
}

fn render_runtime_debug_overlay(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    if area.width < 24 || area.height < 8 {
        return;
    }
    let snapshot = state.runtime_diagnostics.render_snapshot();
    let width = 36.min(area.width.saturating_sub(2));
    let height = 11.min(area.height.saturating_sub(1));
    let popup = Rect::new(
        area.right().saturating_sub(width + 1),
        area.y.saturating_add(1),
        width,
        height,
    );
    let theme = palette(state);
    let (builds, blocks, bytes, pending) = state.transcript_cache.debug_stats();
    let border = if snapshot.repaint_highlight {
        theme.warning
    } else {
        theme.accent
    };
    if snapshot.repaint_highlight {
        frame.render_widget(crate::tui::overlay::plain_block(theme.warning), area);
    }
    let lines = vec![
        Line::from(format!("Redraws          {}", snapshot.redraw_count)),
        Line::from(format!("Dirty regions    {}", snapshot.dirty_regions)),
        Line::from(format!(
            "Last / max frame {} / {} ms",
            snapshot.last_frame_ms, snapshot.max_frame_ms
        )),
        Line::from(format!("Render failures  {}", snapshot.render_failures)),
        Line::from(format!("Repaint rate     {}/s", snapshot.repaint_rate)),
        Line::from(format!(
            "Highlight        {}",
            if snapshot.repaint_highlight {
                "on"
            } else {
                "off"
            }
        )),
        Line::from(format!("Cache layouts    {builds} · {blocks} blocks")),
        Line::from(format!(
            "Cached payload   {} · {}",
            bytes.map_or_else(|| "busy".into(), |bytes| format!("{} KiB", bytes / 1024)),
            if pending { "building" } else { "ready" }
        )),
    ];
    frame.render_widget(Clear, popup);
    frame.render_widget(
        Paragraph::new(lines)
            .style(Style::default().fg(theme.text).bg(theme.surface))
            .block(crate::tui::overlay::standard_block(
                " Render diagnostics ",
                border,
            )),
        popup,
    );
}

fn status_notice_body(toast: &crate::app::UiToast) -> String {
    let text = crate::terminal_text::sanitize_terminal_text(&toast.message);
    if toast.is_sticky() {
        format!("{text} · Esc dismiss")
    } else {
        text
    }
}

fn status_notice_rows(state: &AppState, width: u16) -> u16 {
    if width < 8 {
        return 0;
    }
    let Some(toast) = notice_toast(state) else {
        return 0;
    };
    let body = status_notice_body(&toast);
    let inner = width.saturating_sub(3).max(1);
    let rows = u16::try_from(
        Paragraph::new(body.as_str())
            .wrap(Wrap { trim: false })
            .line_count(inner),
    )
    .unwrap_or(1);
    rows.clamp(1, 2)
}

fn render_toast(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    if area.width < 8 || area.height < 1 {
        return;
    }
    let Some(toast) = notice_toast(state) else {
        return;
    };
    let theme = palette(state);
    let body = status_notice_body(&toast);
    let color = match toast.kind {
        crate::app::ToastKind::Success => theme.accent,
        crate::app::ToastKind::Error => theme.error,
    };
    frame.render_widget(Clear, area);
    frame.render_widget(
        Paragraph::new(body)
            .wrap(Wrap { trim: false })
            .style(Style::default().fg(theme.text).bg(theme.surface))
            .block(
                Block::default()
                    .borders(Borders::LEFT)
                    .padding(ratatui::widgets::Padding::horizontal(1))
                    .border_style(Style::default().fg(color))
                    .style(Style::default().bg(theme.surface)),
            ),
        area,
    );
}

fn render_loop_guard_interaction(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    let Some(interaction) = state.loop_guard_interaction.as_ref() else {
        return;
    };
    let width = 72.min(area.width.saturating_sub(2));
    let height = if interaction.cancel_confirmation {
        13
    } else {
        15
    }
    .min(area.height.saturating_sub(2));
    let popup = centered_rect(width, height, area);
    frame.render_widget(Clear, popup);
    let theme = palette(state);
    let block = crate::tui::overlay::standard_block(" Low-yield loop paused ", theme.warning);
    let inner = block.inner(popup);
    frame.render_widget(block, popup);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let evidence = crate::terminal_text::sanitize_terminal_text(&interaction.incident.evidence);
    let mut lines = vec![
        Line::from(Span::styled(evidence, Style::default().fg(theme.warning))),
        Line::from(""),
    ];
    if interaction.cancel_confirmation {
        lines.push(Line::from(
            "Cancel the current turn? Completed tool changes remain.",
        ));
        lines.push(Line::from(""));
        let keep_style = if interaction.cancel_confirm_selected {
            Style::default().fg(theme.muted)
        } else {
            Style::default()
                .fg(theme.accent_foreground)
                .bg(theme.surface)
        };
        let cancel_style = if interaction.cancel_confirm_selected {
            Style::default()
                .fg(theme.accent_foreground)
                .bg(theme.approval_deny)
        } else {
            Style::default().fg(theme.muted)
        };
        lines.push(Line::from(vec![
            Span::styled(" Keep paused ", keep_style),
            Span::raw("  "),
            Span::styled(" Cancel turn ", cancel_style),
        ]));
        lines.push(Line::from(""));
        lines.push(crate::tui::overlay::footer_hint(
            "←/→ choose · Enter confirm · Esc back",
            theme.muted,
        ));
    } else {
        lines.push(Line::from("Choose how to continue:"));
        lines.push(Line::from(""));
        let choices = [
            (
                crate::loop_guard::LoopGuardDecision::Replan,
                " Replan ",
                "require a materially different next approach",
            ),
            (
                crate::loop_guard::LoopGuardDecision::Continue,
                " Continue ",
                "suppress this guard for the rest of the turn",
            ),
            (
                crate::loop_guard::LoopGuardDecision::Cancel,
                " Cancel ",
                "open a safe confirmation",
            ),
        ];
        for (decision, label, description) in choices {
            let style = if interaction.selected == decision {
                Style::default()
                    .fg(theme.accent_foreground)
                    .bg(theme.approval_pending)
            } else {
                Style::default().fg(theme.text)
            };
            lines.push(Line::from(vec![
                Span::styled(label, style),
                Span::raw(format!("  {description}")),
            ]));
        }
        lines.push(Line::from(""));
        lines.push(crate::tui::overlay::footer_hint(
            "←/→ choose · Enter select · r replan · o continue · c cancel",
            theme.muted,
        ));
    }
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
}

fn render_project_init(
    frame: &mut ratatui::Frame,
    area: Rect,
    init: &crate::app::ProjectInitState,
    theme: &ThemePalette,
) {
    use crate::app::ProjectInitPhase;
    frame.render_widget(Clear, area);
    let block =
        crate::tui::overlay::standard_block(" Initialize project instructions ", theme.accent);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    let footer_height = if init.phase == ProjectInitPhase::Preview {
        2
    } else {
        1
    };
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(1), Constraint::Length(footer_height)])
        .split(inner);
    let mut lines = vec![
        Line::from(format!("Target: {}", init.root.join("AGENTS.md").display())),
        Line::from(""),
    ];
    match init.phase {
        ProjectInitPhase::Preparing => {
            lines.push(Line::from(Span::styled(
                "Collecting bounded evidence and drafting with one tool-free request…",
                Style::default().fg(theme.accent),
            )));
            lines.push(Line::from(
                "Esc or Ctrl+C cancels without changing the workspace.",
            ));
        }
        ProjectInitPhase::Writing => {
            lines.push(Line::from(Span::styled(
                "Revalidating evidence and creating AGENTS.md safely…",
                Style::default().fg(theme.accent),
            )));
        }
        ProjectInitPhase::Preview => {
            lines.push(Line::from(Span::styled(
                "Preview — no file has been written",
                Style::default().fg(theme.warning),
            )));
            lines.push(Line::from(""));
            if let Some(draft) = &init.draft {
                lines.extend(
                    crate::terminal_text::sanitize_terminal_text(&draft.content)
                        .lines()
                        .map(|line| Line::from(line.to_string())),
                );
            }
        }
    }
    if let Some(error) = &init.error {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            crate::terminal_text::sanitize_terminal_text(error),
            Style::default().fg(theme.error),
        )));
    }
    frame.render_widget(
        Paragraph::new(lines)
            .scroll((init.scroll, 0))
            .wrap(Wrap { trim: false }),
        chunks[0],
    );
    if init.phase == ProjectInitPhase::Preview {
        let cancel = if init.create_selected {
            Style::default().fg(theme.muted)
        } else {
            Style::default()
                .fg(theme.accent_foreground)
                .bg(theme.accent)
        };
        let create = if init.create_selected {
            Style::default()
                .fg(theme.accent_foreground)
                .bg(theme.success)
        } else {
            Style::default().fg(theme.muted)
        };
        frame.render_widget(
            Paragraph::new(vec![
                Line::from(vec![
                    Span::styled(" Cancel ", cancel),
                    Span::raw("  "),
                    Span::styled(" Create AGENTS.md ", create),
                ]),
                crate::tui::overlay::footer_hint(
                    "←/→ choose · ↑↓/Pg scroll · Enter select · Esc cancel",
                    theme.muted,
                ),
            ]),
            chunks[1],
        );
    } else {
        let footer = if init.phase == ProjectInitPhase::Preparing {
            crate::tui::overlay::esc_cancel_hint(theme.muted)
        } else {
            crate::tui::overlay::footer_hint("Writing is completing", theme.muted)
        };
        frame.render_widget(Paragraph::new(vec![footer]), chunks[1]);
    }
}

fn render_trace_delete_confirmation(
    frame: &mut ratatui::Frame,
    area: Rect,
    confirmation: &crate::app::TraceDeleteConfirmation,
    theme: &ThemePalette,
) {
    let width = 64.min(area.width.saturating_sub(4));
    let height =
        if confirmation.error.is_some() { 12 } else { 10 }.min(area.height.saturating_sub(4));
    let modal = centered_rect(width, height, area);
    let size = if confirmation.bytes >= 1024 * 1024 {
        format!("{:.1} MiB", confirmation.bytes as f64 / (1024.0 * 1024.0))
    } else if confirmation.bytes >= 1024 {
        format!("{:.1} KiB", confirmation.bytes as f64 / 1024.0)
    } else {
        format!("{} B", confirmation.bytes)
    };
    let mut lines = vec![
        Line::from(Span::styled(
            "Delete provider trace?",
            Style::default()
                .fg(theme.strong)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
        Line::from(format!("{} · {size}", confirmation.trace_id)),
        Line::from("This permanently removes exactly this trace file."),
        Line::from("Provider requests, sessions, and other traces are unchanged."),
        Line::from(""),
    ];
    if let Some(error) = &confirmation.error {
        lines.push(Line::from(Span::styled(
            crate::terminal_text::sanitize_terminal_text(error),
            Style::default().fg(theme.error),
        )));
        lines.push(Line::from(""));
    }
    let (cancel_style, delete_style) = if confirmation.delete_selected {
        (
            Style::default().fg(theme.text),
            Style::default()
                .fg(theme.accent_foreground)
                .bg(theme.approval_deny),
        )
    } else {
        (
            Style::default()
                .fg(theme.accent_foreground)
                .bg(theme.accent),
            Style::default().fg(theme.text),
        )
    };
    lines.push(Line::from(vec![
        Span::styled(" Cancel ", cancel_style),
        Span::raw("   "),
        Span::styled(" Delete ", delete_style),
    ]));
    lines.push(crate::tui::overlay::footer_hint(
        "←/→ choose · Enter confirm · Esc cancel",
        theme.muted,
    ));

    frame.render_widget(Clear, modal);
    frame.render_widget(
        Paragraph::new(lines)
            .block(crate::tui::overlay::plain_block(theme.approval_deny))
            .wrap(Wrap { trim: false }),
        modal,
    );
}

fn render_multi_run_manager(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    let Some(manager) = state.multi_run_manager.as_ref() else {
        return;
    };
    let width = 100.min(area.width.saturating_sub(2));
    let height = 31.min(area.height.saturating_sub(2));
    let popup = centered_rect(width, height, area);
    frame.render_widget(Clear, popup);
    let theme = palette(state);
    let block =
        crate::tui::overlay::standard_block(" Multi-run · isolated candidates ", theme.accent);
    let inner = block.inner(popup);
    frame.render_widget(block, popup);
    let mut lines = Vec::new();
    if manager.editing {
        lines.extend([
            Line::from(Span::styled(
                "One request, independent worktrees, explicit judging",
                Style::default().add_modifier(Modifier::BOLD),
            )),
            Line::from(format!(
                "Candidates: {} (↑↓ change; maximum {})",
                manager.candidate_count,
                crate::multi_run::MAX_CANDIDATES
            )),
            Line::from(""),
            Line::from(vec![
                Span::styled("> ", Style::default().fg(theme.accent)),
                Span::raw(if manager.draft_request.is_empty() {
                    "describe the task…"
                } else {
                    manager.draft_request.as_str()
                }),
            ]),
            Line::from(""),
            crate::tui::overlay::footer_hint(
                "Enter preview · Esc close · no worktrees or provider calls yet",
                theme.muted,
            ),
        ]);
    } else if let Some(run) = manager.run.as_ref() {
        lines.push(Line::from(vec![
            Span::styled(
                run.status.label(),
                Style::default().fg(match run.status {
                    crate::multi_run::MultiRunStatus::Failed => theme.error,
                    crate::multi_run::MultiRunStatus::ReadyToJudge
                    | crate::multi_run::MultiRunStatus::Judged
                    | crate::multi_run::MultiRunStatus::Applied
                    | crate::multi_run::MultiRunStatus::Complete => theme.success,
                    crate::multi_run::MultiRunStatus::Running
                    | crate::multi_run::MultiRunStatus::CreatingWorktrees
                    | crate::multi_run::MultiRunStatus::Judging
                    | crate::multi_run::MultiRunStatus::Fusing
                    | crate::multi_run::MultiRunStatus::Applying => theme.warning,
                    _ => theme.text,
                }),
            ),
            Span::raw(format!(
                " · {} candidates · cost estimate shown per route when configured",
                run.candidates.len()
            )),
        ]));
        lines.push(Line::from(Span::styled(
            "Pick one completed candidate to apply it. Unpicked drafts are discarded after confirm.",
            Style::default().fg(theme.muted),
        )));
        if inner.height >= 22 {
            lines.push(Line::from(""));
        }
        let cost_summary_rows = if run
            .candidates
            .iter()
            .all(|candidate| candidate.status.terminal())
        {
            if matches!(run.status, crate::multi_run::MultiRunStatus::Applied) {
                3
            } else {
                2
            }
        } else {
            0
        };
        let available = inner.height.saturating_sub(12 + cost_summary_rows) as usize;
        let start = run.selected_idx.saturating_sub(available.saturating_sub(1));
        for (index, candidate) in run
            .candidates
            .iter()
            .enumerate()
            .skip(start)
            .take(available)
        {
            let selected = index == run.selected_idx;
            let worktree = candidate
                .worktree_id
                .map(|id| id.to_string()[..8].to_string())
                .unwrap_or_else(|| "planned".into());
            let evidence = candidate.evidence.as_ref().map_or_else(
                || "evidence pending".into(),
                |evidence| {
                    format!(
                        "{} changes · {} omitted",
                        evidence.changed_entries, evidence.omitted_bytes
                    )
                },
            );
            let actual_cost = candidate
                .actual_cost
                .map(|cost| format!("${cost}"))
                .unwrap_or_else(|| "unknown".into());
            let line = Line::from(format!(
                "{} {} · {} · {} · est {} · actual {}",
                if selected { "▶" } else { " " },
                candidate.definition.id.label(),
                candidate.definition.route.label(),
                candidate.status.label(),
                candidate.estimated_cost,
                actual_cost
            ));
            lines.push(if selected {
                line.style(
                    Style::default()
                        .bg(theme.accent)
                        .fg(theme.accent_foreground),
                )
            } else {
                line
            });
            lines.push(Line::from(format!("  worktree {worktree} · {evidence}")));
            if selected {
                if let Some(summary) = candidate.summary.as_deref() {
                    lines.push(Line::from(format!(
                        "  summary: {}",
                        crate::terminal_text::sanitize_terminal_text(summary)
                    )));
                }
                if let Some(preview) = candidate.diff_preview.as_deref() {
                    for line in preview.lines().take(6) {
                        lines.push(Line::from(format!(
                            "  {}",
                            crate::terminal_text::sanitize_terminal_text(line)
                        )));
                    }
                }
            }
        }
        if run
            .candidates
            .iter()
            .all(|candidate| candidate.status.terminal())
        {
            let report = crate::multi_run::cost_per_accepted(run);
            let spent = report
                .total
                .map(|cost| format!("${cost}"))
                .unwrap_or_else(|| "unknown".into());
            let partial = if report.partial { " (partial)" } else { "" };
            lines.push(Line::from(format!(
                "Spent {spent} on {} candidates{partial}",
                report.candidate_count
            )));
            if report.accepted == 1 {
                let per_accepted = report
                    .per_accepted
                    .map(|cost| format!("${cost}"))
                    .unwrap_or_else(|| "unknown".into());
                lines.push(Line::from(format!(
                    "Cost per accepted draft: {per_accepted}{partial}"
                )));
            }
        }
        if let Some(judgment) = &run.judgment {
            if run.fusion.is_none() {
                lines.push(Line::from(""));
            }
            lines.push(Line::from(format!(
                "Judge selected {} · {}",
                judgment.winner.label(),
                crate::terminal_text::sanitize_terminal_text(&judgment.rationale)
            )));
        }
        if let Some(fusion) = &run.fusion {
            let plan = crate::terminal_text::sanitize_terminal_text(&fusion.plan);
            let plan = if inner.width < 80 {
                let budget = inner.width.saturating_sub(28) as usize;
                let mut clipped = plan.chars().take(budget).collect::<String>();
                if plan.chars().count() > budget {
                    clipped.push('…');
                }
                clipped
            } else {
                plan
            };
            lines.push(Line::from(format!(
                "Fusion proposal: {} / worktree {} · {}",
                fusion.source.label(),
                &fusion.worktree_id.to_string()[..8],
                plan
            )));
        }
        if !run
            .candidates
            .iter()
            .all(|candidate| candidate.status.terminal())
        {
            lines.push(Line::from(""));
        }
        let controls = match run.status {
            crate::multi_run::MultiRunStatus::Preview => {
                "Enter route · Shift+S start · Esc close · ↑↓ navigate"
            }
            crate::multi_run::MultiRunStatus::CreatingWorktrees
            | crate::multi_run::MultiRunStatus::Running => {
                "Shift+A/D approve/deny waiting candidate · Shift+C cancel · Esc close"
            }
            crate::multi_run::MultiRunStatus::ReadyToJudge => {
                "Enter pick selected · Shift+R refresh · Shift+J optional judge · Esc close"
            }
            crate::multi_run::MultiRunStatus::Judged => {
                "Enter pick selected · Shift+R refresh · Shift+F fusion proposal · Esc close"
            }
            _ => "Shift+R refresh evidence · Esc close",
        };
        lines.push(crate::tui::overlay::footer_hint(controls, theme.muted));
    }
    if manager.busy {
        lines.push(Line::from(Span::styled(
            "Working… controls are locked",
            Style::default().fg(theme.warning),
        )));
    } else if let Some(error) = &manager.error {
        lines.push(Line::from(Span::styled(
            crate::terminal_text::sanitize_terminal_text(error),
            Style::default().fg(theme.error),
        )));
    } else if let Some(notice) = &manager.notice {
        lines.push(Line::from(Span::styled(
            crate::terminal_text::sanitize_terminal_text(notice),
            Style::default().fg(theme.success),
        )));
    }
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);

    if let Some(confirmation) = &manager.confirmation {
        let confirm_area = centered_rect(70.min(area.width.saturating_sub(4)), 10, area);
        frame.render_widget(Clear, confirm_area);
        let verb = match confirmation.action {
            crate::app::MultiRunConfirmationAction::Start => "Start candidates",
            crate::app::MultiRunConfirmationAction::Cancel => "Cancel live candidates",
            crate::app::MultiRunConfirmationAction::Judge => "Run read-only judge",
            crate::app::MultiRunConfirmationAction::Fuse => "Create fusion proposal",
            crate::app::MultiRunConfirmationAction::Pick => "Apply selected draft",
        };
        let pick = matches!(
            confirmation.action,
            crate::app::MultiRunConfirmationAction::Pick
        );
        let body = vec![
            Line::from(verb),
            Line::from(if pick {
                "This copies the selected candidate into the current workspace."
            } else {
                "This may use provider tokens."
            }),
            Line::from(if pick {
                "Unpicked candidate worktrees are discarded. Nothing is chosen automatically."
            } else {
                "Files are never merged automatically."
            }),
            Line::from(""),
            Line::from(if confirmation.confirm_selected {
                "  Cancel     [ Confirm ]"
            } else {
                "[ Cancel ]     Confirm"
            }),
            Line::from("Arrow/Tab choose · Enter confirm · Esc cancel"),
        ];
        frame.render_widget(
            Paragraph::new(body).block(crate::tui::overlay::standard_block(
                " Confirm multi-run action ",
                theme.warning,
            )),
            confirm_area,
        );
    }
}

fn render_workflow_preview(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    let Some(preview) = state.workflow_preview.as_ref() else {
        return;
    };
    let width = 92.min(area.width.saturating_sub(2));
    let height = 26.min(area.height.saturating_sub(2));
    let popup = centered_rect(width, height, area);
    frame.render_widget(Clear, popup);
    let theme = palette(state);
    let title = if preview.resume_existing {
        " Resume workflow "
    } else {
        " Run workflow "
    };
    let block = crate::tui::overlay::standard_block(title, theme.accent);
    let inner = block.inner(popup);
    frame.render_widget(block, popup);
    let mut lines = crate::workflow::render_preview(preview)
        .lines()
        .map(|line| Line::from(crate::terminal_text::sanitize_terminal_text(line)))
        .collect::<Vec<_>>();
    lines.push(Line::from(""));
    lines.push(Line::from(vec![
        Span::styled(
            if preview.run_selected {
                "  Cancel  "
            } else {
                "▶ Cancel  "
            },
            if preview.run_selected {
                Style::default()
            } else {
                Style::default()
                    .bg(theme.accent)
                    .fg(theme.accent_foreground)
            },
        ),
        Span::raw("   "),
        Span::styled(
            if preview.run_selected {
                if preview.resume_existing {
                    "▶ Resume  "
                } else {
                    "▶ Run  "
                }
            } else if preview.resume_existing {
                "  Resume  "
            } else {
                "  Run  "
            },
            if preview.run_selected {
                Style::default()
                    .bg(theme.accent)
                    .fg(theme.accent_foreground)
            } else {
                Style::default()
            },
        ),
    ]));
    lines.push(crate::tui::overlay::footer_hint(
        "Arrow/Tab choose · Enter confirm · Esc close",
        theme.muted,
    ));
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
}

fn render_plan_workflow_graph(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    let Some(graph) = state.plan_workflow_graph.as_ref() else {
        return;
    };
    let theme = palette(state);
    frame.render_widget(Clear, area);
    let block = crate::tui::overlay::standard_block(" Plan workflow ", theme.plan);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(1),
            Constraint::Length(4),
        ])
        .split(inner);
    let work = state
        .work_state
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let Some(workflow) = work.plan_workflow.as_ref() else {
        frame.render_widget(
            Paragraph::new(
                "No plan workflow yet.\nUse /plan run <request>, or create a plan and /plan send.",
            )
            .wrap(Wrap { trim: false }),
            chunks[0],
        );
        frame.render_widget(
            Paragraph::new(vec![
                Line::from(crate::terminal_text::sanitize_terminal_text(
                    state.status_message.as_deref().unwrap_or_default(),
                )),
                Line::from("S Send plan · E Execute plan"),
                Line::from("Esc close"),
            ])
            .style(Style::default().fg(theme.plan)),
            chunks[2],
        );
        return;
    };
    frame.render_widget(
        Paragraph::new(vec![
            Line::from(Span::styled(
                crate::terminal_text::sanitize_terminal_text(&workflow.goal),
                Style::default().add_modifier(Modifier::BOLD),
            )),
            Line::from(format!(
                "{:?} · {} stages · {} agents · {}",
                workflow.status,
                workflow.steps.len(),
                workflow.participants.len(),
                if graph.participants {
                    "Agents"
                } else {
                    "Handoffs"
                }
            )),
        ])
        .wrap(Wrap { trim: false }),
        chunks[0],
    );
    let mut lines = Vec::new();
    let count = if graph.participants {
        workflow.participants.len()
    } else {
        workflow.steps.len()
    };
    let selected = graph.selected_idx.min(count.saturating_sub(1));
    let visible = usize::from(chunks[1].height / 4).max(1);
    let start = selected
        .saturating_sub(visible / 2)
        .min(count.saturating_sub(visible));
    let width = usize::from(chunks[1].width.saturating_sub(4));
    if graph.participants {
        for (index, participant) in workflow
            .participants
            .iter()
            .enumerate()
            .skip(start)
            .take(visible)
        {
            let prefix = if index == selected { "▶" } else { " " };
            let style = if index == selected {
                Style::default().bg(theme.plan).fg(theme.accent_foreground)
            } else {
                Style::default().fg(theme.text)
            };
            lines.push(Line::from(Span::styled(
                format!(
                    "{prefix} {}",
                    crate::terminal_text::sanitize_terminal_text(&participant.id)
                ),
                style,
            )));
            lines.push(Line::from(format!(
                "  {}",
                crate::tui::selection::truncate_cells(
                    &crate::terminal_text::sanitize_terminal_text(&format!(
                        "{}/{}",
                        participant.route.provider, participant.route.model
                    )),
                    width
                )
            )));
            lines.push(Line::from("  Enter drafts a handoff to this agent"));
            lines.push(Line::from(""));
        }
    } else {
        for (index, stage) in workflow.steps.iter().enumerate().skip(start).take(visible) {
            let prefix = if index == selected { "▶" } else { " " };
            let style = if index == selected {
                Style::default().bg(theme.plan).fg(theme.accent_foreground)
            } else {
                Style::default().fg(theme.text)
            };
            let label = format!(
                "{prefix} {}. {:?} · {} · {:?}",
                index + 1,
                stage.role,
                stage.participant,
                stage.status
            );
            lines.push(Line::from(Span::styled(
                crate::tui::selection::truncate_cells(
                    &crate::terminal_text::sanitize_terminal_text(&label),
                    usize::from(chunks[1].width),
                ),
                style,
            )));
            lines.push(Line::from(format!(
                "  {}",
                crate::tui::selection::truncate_cells(
                    &crate::terminal_text::sanitize_terminal_text(&format!(
                        "{}/{}",
                        stage.route.provider, stage.route.model
                    )),
                    width
                )
            )));
            let result = stage
                .result_snapshot
                .and_then(|snapshot| workflow.snapshots.get(snapshot))
                .map(|snapshot| format!("Plan revision {}", snapshot.plan.revision))
                .or_else(|| {
                    stage.accepted.map(|accepted| {
                        if accepted {
                            "Accepted".into()
                        } else {
                            "Changes requested".into()
                        }
                    })
                })
                .unwrap_or_else(|| "Enter opens plan and feedback".into());
            lines.push(Line::from(format!("  {result}")));
            lines.push(Line::from(if index + 1 < count { "  ↓" } else { "" }));
        }
    }
    frame.render_widget(Paragraph::new(lines), chunks[1]);
    let notice = state
        .status_message
        .as_deref()
        .or(workflow.notice.as_deref())
        .unwrap_or_default();
    frame.render_widget(
        Paragraph::new(vec![
            Line::from(crate::tui::selection::truncate_cells(
                &crate::terminal_text::sanitize_terminal_text(notice),
                usize::from(chunks[2].width),
            )),
            Line::from(if graph.participants {
                "↑↓ select · Enter draft handoff · Tab handoffs"
            } else {
                "↑↓ select · Enter inspect · Tab agents/handoffs"
            }),
            Line::from("S Send · E Execute · P Pause/Resume · C Cancel"),
            Line::from(format!(
                "Esc close · {}/{}",
                if count == 0 { 0 } else { selected + 1 },
                count
            )),
        ])
        .style(Style::default().fg(theme.plan)),
        chunks[2],
    );
}

fn render_task_graph_manager(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    let Some(manager) = state.task_graph_manager.as_ref() else {
        return;
    };
    let width = 96.min(area.width.saturating_sub(2));
    let height = 30.min(area.height.saturating_sub(2));
    let popup = centered_rect(width, height, area);
    frame.render_widget(Clear, popup);
    let theme = palette(state);
    let block = crate::tui::overlay::standard_block(" Tasks and agent graph ", theme.accent);
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    let work = state
        .work_state
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .clone();
    let mut lines = Vec::new();
    let Some(plan) = work.plan.as_ref() else {
        lines.push(Line::from("No plan tasks. Use /plan to propose one."));
        lines.push(Line::from(""));
        lines.push(crate::tui::overlay::footer_hint("Esc close", theme.muted));
        frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
        return;
    };
    if manager.detail_open {
        let filter = manager.filter.trim().to_ascii_lowercase();
        let visible = plan
            .tasks
            .iter()
            .enumerate()
            .filter(|(_, task)| {
                filter.is_empty()
                    || task.title.to_ascii_lowercase().contains(&filter)
                    || task.id.to_string().contains(&filter)
            })
            .collect::<Vec<_>>();
        if let Some((index, task)) =
            visible.get(manager.selected_idx.min(visible.len().saturating_sub(1)))
        {
            let color = task_identity_color(*index);
            lines.push(Line::from(Span::styled(
                format!(
                    "#{} {} · {:?}",
                    index + 1,
                    task.title,
                    task.agent_runtime.state
                ),
                Style::default().fg(color),
            )));
            lines.push(Line::from(format!(
                "Depends on: {}",
                task_dependency_labels(plan, task)
            )));
            let live = task
                .agent_runtime
                .attempts
                .last()
                .and_then(|attempt| attempt.agent_id)
                .and_then(|id| state.live_agent_activity.iter().find(|row| row.id.0 == id));
            if let Some(failure) = &task.agent_runtime.failure {
                lines.push(Line::from(Span::styled(
                    crate::terminal_text::sanitize_terminal_text(failure),
                    Style::default().fg(theme.error),
                )));
            }
            let output = live
                .map(|row| row.recent_output.as_str())
                .filter(|text| !text.is_empty())
                .or_else(|| {
                    task.agent_runtime
                        .attempts
                        .last()
                        .and_then(|attempt| attempt.summary.as_deref())
                })
                .unwrap_or("No output yet.");
            let mut wrapped = output
                .lines()
                .flat_map(|line| {
                    wrap_plan_text(
                        &crate::terminal_text::sanitize_terminal_text(line),
                        usize::from(inner.width.max(1)),
                    )
                })
                .collect::<Vec<_>>();
            if let Some(progress) = live.and_then(|row| task_progress(row)) {
                wrapped.extend(progress.lines().flat_map(|line| {
                    wrap_plan_text(
                        &crate::terminal_text::sanitize_terminal_text(line),
                        usize::from(inner.width.max(1)),
                    )
                }));
            }
            let header_rows = Paragraph::new(lines.clone())
                .wrap(Wrap { trim: false })
                .line_count(inner.width.max(1));
            let count = usize::from(inner.height).saturating_sub(header_rows + 1);
            for line in wrapped.iter().skip(wrapped.len().saturating_sub(count)) {
                lines.push(Line::from(Span::styled(
                    line.clone(),
                    Style::default().fg(color),
                )));
            }
        }
        lines.push(Line::from("↑↓ select task · Enter/Esc back to map"));
        frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
        return;
    }
    lines.push(Line::from(vec![
        Span::styled(
            crate::terminal_text::sanitize_terminal_text(&plan.title),
            Style::default().add_modifier(Modifier::BOLD),
        ),
        Span::raw(format!(
            " · plan {:?} · graph {:?} · revision {}",
            plan.status, work.agent_graph.status, plan.revision
        )),
    ]));
    if state.agent_graph_busy {
        lines.push(Line::from(Span::styled(
            "Updating agent graph… controls are temporarily locked",
            Style::default().fg(theme.warning),
        )));
    }
    lines.push(Line::from(format!("> {}", manager.filter)));
    lines.push(Line::from(""));
    let filter = manager.filter.trim().to_ascii_lowercase();
    let visible = plan
        .tasks
        .iter()
        .filter(|task| {
            filter.is_empty()
                || task.title.to_ascii_lowercase().contains(&filter)
                || task.id.to_string().contains(&filter)
        })
        .collect::<Vec<_>>();
    if visible.is_empty() {
        lines.push(Line::from("No matching tasks"));
    } else {
        let selected = manager.selected_idx.min(visible.len().saturating_sub(1));
        let start = selected
            .saturating_sub(4)
            .min(visible.len().saturating_sub(8));
        for (index, task) in visible.iter().enumerate().skip(start).take(8) {
            let selected_row = index == selected;
            let prefix = if selected_row { "▶" } else { " " };
            let graph_state = task
                .agent
                .as_ref()
                .map(|_| format!("{:?}", task.agent_runtime.state))
                .unwrap_or_else(|| format!("{:?}", task.status));
            let identity_index = plan
                .tasks
                .iter()
                .position(|candidate| candidate.id == task.id)
                .unwrap_or(index);
            let title = if work.automatic_task_map {
                format!("#{} {}", identity_index + 1, task.title)
            } else {
                task.title.clone()
            };
            let text = format!(
                "{prefix} {:<18} {:<46} attempt {}/{}",
                graph_state,
                crate::terminal_text::sanitize_terminal_text(&title),
                task.agent_runtime.attempts.len(),
                task.agent.as_ref().map_or(0, |agent| agent.max_attempts)
            );
            lines.push(Line::from(Span::styled(
                text,
                if selected_row {
                    Style::default()
                        .bg(theme.accent)
                        .fg(theme.accent_foreground)
                } else if work.automatic_task_map {
                    Style::default().fg(task_identity_color(identity_index))
                } else {
                    Style::default()
                },
            )));
        }
        let task = visible[selected];
        if work.automatic_task_map {
            lines.push(Line::from(format!(
                "Depends on: {}",
                task_dependency_labels(plan, task)
            )));
            if let Some(output) = task
                .agent_runtime
                .attempts
                .last()
                .and_then(|attempt| attempt.summary.as_deref())
            {
                for line in output.lines().take(3) {
                    lines.push(Line::from(crate::terminal_text::sanitize_terminal_text(
                        line,
                    )));
                }
            }
        }
        lines.push(Line::from(""));
        lines.push(Line::from(format!("Task ID: {}", task.id)));
        if let Some(agent) = &task.agent {
            let dependencies = if agent.depends_on.is_empty() {
                "none".to_string()
            } else {
                agent
                    .depends_on
                    .iter()
                    .map(|id| id.to_string().chars().take(8).collect::<String>())
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            let worktree = agent
                .worktree_id
                .map(|id| id.to_string().chars().take(8).collect::<String>())
                .unwrap_or_else(|| "current workspace".into());
            lines.push(Line::from(format!(
                "Dependencies: {dependencies} · Worktree: {worktree}"
            )));
            lines.push(Line::from(format!(
                "Grants: tools [{}] · {} path(s) · {} command(s) · network {}",
                agent.grant.tools.join(", "),
                agent.grant.paths.len(),
                agent.grant.commands.len(),
                if agent.grant.network {
                    "requested"
                } else {
                    "denied"
                }
            )));
            let evidence = agent
                .evidence
                .iter()
                .map(|gate| match gate {
                    crate::agent_graph::AgentEvidenceGate::AssistantOutput => {
                        "assistant output".into()
                    }
                    crate::agent_graph::AgentEvidenceGate::ToolSuccess { tool } => {
                        format!("{tool} success")
                    }
                    crate::agent_graph::AgentEvidenceGate::Artifact(predicate) => {
                        format!("artifact {}", predicate.path)
                    }
                    crate::agent_graph::AgentEvidenceGate::ClosedCommand(_) => {
                        "closed command".into()
                    }
                    crate::agent_graph::AgentEvidenceGate::HumanReview => "human review".into(),
                })
                .collect::<Vec<String>>()
                .join(", ");
            lines.push(Line::from(format!("Evidence: {evidence}")));
            if let Some(receipt) = task
                .agent_runtime
                .attempts
                .last()
                .and_then(|attempt| attempt.verification_receipt.as_ref())
            {
                let attempt = task
                    .agent_runtime
                    .attempts
                    .last()
                    .expect("receipt came from the last attempt");
                let receipt_valid = if receipt.disposition
                    == crate::agent_graph::AgentVerificationDisposition::Pass
                {
                    crate::agent_graph::task_completion_verified(
                        work.agent_graph.verification_binding(),
                        task,
                    )
                } else {
                    crate::agent_graph::verification_receipt_valid(
                        work.agent_graph.verification_binding(),
                        task.id,
                        agent,
                        attempt,
                    )
                };
                if !receipt_valid {
                    lines.push(Line::from(Span::styled(
                        "Verification: stale/invalid receipt",
                        Style::default().fg(theme.warning),
                    )));
                } else {
                    let color = match receipt.disposition {
                        crate::agent_graph::AgentVerificationDisposition::Pass => theme.success,
                        crate::agent_graph::AgentVerificationDisposition::Fail => theme.error,
                        crate::agent_graph::AgentVerificationDisposition::Inconclusive => {
                            theme.warning
                        }
                    };
                    lines.push(Line::from(Span::styled(
                        format!(
                            "Verification: {:?} · receipt {}",
                            receipt.disposition,
                            receipt.receipt_sha256.get(..12).unwrap_or("invalid")
                        ),
                        Style::default().fg(color),
                    )));
                }
            } else if task.agent_runtime.state == crate::agent_graph::AgentTaskState::Completed
                && agent.verification_contract.is_none()
            {
                lines.push(Line::from(Span::styled(
                    "Verification: legacy-unverified",
                    Style::default().fg(theme.warning),
                )));
            }
        } else {
            lines.push(Line::from(format!(
                "Ordinary task · status {:?} · owner {}",
                task.status,
                task.owner.as_deref().unwrap_or("unassigned")
            )));
            lines.push(Line::from(
                "Configure dependency and grant metadata in plan mode to run it as an agent graph.",
            ));
        }
        if !task.evidence.is_empty() {
            lines.push(Line::from(format!(
                "Recorded evidence: {}",
                task.evidence.len()
            )));
            for evidence in task.evidence.iter().take(2) {
                lines.push(Line::from(format!(
                    "- {}: {}",
                    evidence.event_id,
                    crate::terminal_text::sanitize_terminal_text(&evidence.note)
                )));
            }
        }
        if let Some(failure) = &task.agent_runtime.failure {
            lines.push(Line::from(Span::styled(
                format!(
                    "Failure: {}",
                    crate::terminal_text::sanitize_terminal_text(failure)
                ),
                Style::default().fg(theme.error),
            )));
        }
    }
    if let Some(error) = &manager.error {
        lines.push(Line::from(Span::styled(
            format!(
                "Error: {}",
                crate::terminal_text::sanitize_terminal_text(error)
            ),
            Style::default().fg(theme.error),
        )));
    } else if let Some(notice) = &manager.notice {
        lines.push(Line::from(Span::styled(
            crate::terminal_text::sanitize_terminal_text(notice),
            Style::default().fg(theme.success),
        )));
    }
    lines.push(Line::from(""));
    lines.push(crate::tui::overlay::footer_hint(
        "Shift+S start/resume · Shift+P pause · Shift+R retry · Shift+C cancel · Esc close",
        theme.muted,
    ));
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);

    if let Some(confirmation) = &manager.confirmation {
        let confirm_area = centered_rect(
            72.min(area.width.saturating_sub(4)),
            10.min(area.height.saturating_sub(4)),
            area,
        );
        frame.render_widget(Clear, confirm_area);
        let title = match confirmation.action {
            crate::app::TaskGraphConfirmationAction::Start => " Start agent graph ",
            crate::app::TaskGraphConfirmationAction::Cancel => " Cancel agent graph ",
            crate::app::TaskGraphConfirmationAction::Retry(_) => " Retry agent task ",
            crate::app::TaskGraphConfirmationAction::Review(_) => " Record human review ",
        };
        let text = match confirmation.action {
            crate::app::TaskGraphConfirmationAction::Start => {
                "Start dependency-ready child agents? Existing approval, sandbox, tool, and workspace policy still apply."
            }
            crate::app::TaskGraphConfirmationAction::Cancel => {
                "Cancel graph scheduling? Child changes are not rolled back and worktrees/branches are preserved."
            }
            crate::app::TaskGraphConfirmationAction::Retry(_) => {
                "Approve one new attempt? Failed attempts remain recorded and descendants stay blocked until this task succeeds."
            }
            crate::app::TaskGraphConfirmationAction::Review(_) => {
                "Record an explicit human pass for this task's human-review gate? Other artifact and command gates must already pass."
            }
        };
        let selected_chip = Style::default()
            .bg(theme.accent)
            .fg(theme.accent_foreground);
        let cancel_style = if confirmation.confirm_selected {
            Style::default()
        } else {
            selected_chip
        };
        let confirm_style = if confirmation.confirm_selected {
            selected_chip
        } else {
            Style::default()
        };
        let block = crate::tui::overlay::standard_block(title, theme.accent);
        let inner = block.inner(confirm_area);
        frame.render_widget(block, confirm_area);
        frame.render_widget(
            Paragraph::new(vec![
                Line::from(text),
                Line::from(""),
                Line::from(vec![
                    Span::styled(
                        if confirmation.confirm_selected {
                            "  Cancel  "
                        } else {
                            "▶ Cancel  "
                        },
                        cancel_style,
                    ),
                    Span::raw("   "),
                    Span::styled(
                        if confirmation.confirm_selected {
                            "▶ Confirm  "
                        } else {
                            "  Confirm  "
                        },
                        confirm_style,
                    ),
                ]),
                crate::tui::overlay::footer_hint(
                    "Arrow/Tab choose · Enter confirm · Esc close",
                    theme.muted,
                ),
            ])
            .wrap(Wrap { trim: false }),
            inner,
        );
    }
}

fn render_workflow_clear_confirmation(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    let Some(confirm_selected) = state.workflow_clear_confirmation else {
        return;
    };
    let popup = centered_rect(62.min(area.width.saturating_sub(2)), 10, area);
    frame.render_widget(Clear, popup);
    let theme = palette(state);
    let block = crate::tui::overlay::standard_block(" Clear workflow state? ", theme.warning);
    let inner = block.inner(popup);
    frame.render_widget(block, popup);
    let workflow = state
        .workflow_run
        .as_ref()
        .map(|run| run.definition_id.as_str())
        .unwrap_or("workflow");
    let lines = vec![
        Line::from(format!(
            "Clear {workflow} state? Definition and transcript remain unchanged."
        )),
        Line::from(""),
        Line::from(vec![
            Span::styled(
                if confirm_selected {
                    "  Cancel  "
                } else {
                    "▶ Cancel  "
                },
                if confirm_selected {
                    Style::default()
                } else {
                    Style::default()
                        .bg(theme.accent)
                        .fg(theme.accent_foreground)
                },
            ),
            Span::raw("   "),
            Span::styled(
                if confirm_selected {
                    "▶ Clear  "
                } else {
                    "  Clear  "
                },
                if confirm_selected {
                    Style::default()
                        .bg(theme.approval_deny)
                        .fg(theme.accent_foreground)
                } else {
                    Style::default()
                },
            ),
        ]),
        crate::tui::overlay::footer_hint(
            "Arrow/Tab choose · Enter confirm · Esc close",
            theme.muted,
        ),
    ];
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
}

fn render_worktree_cleanup_confirmation(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    let Some(confirmation) = state.worktree_cleanup_confirmation.as_ref() else {
        return;
    };
    let popup = centered_rect(
        70.min(area.width.saturating_sub(2)),
        if confirmation.error.is_some() { 14 } else { 12 },
        area,
    );
    frame.render_widget(Clear, popup);
    let theme = palette(state);
    let block = crate::tui::overlay::standard_block(" Clean up worktree? ", theme.warning);
    let inner = block.inner(popup);
    frame.render_widget(block, popup);
    let mut lines = vec![
        Line::from(format!(
            "Remove the clean worktree directory for {}?",
            confirmation.label
        )),
        Line::from(format!("Branch {} will be preserved.", confirmation.branch)),
        Line::from("No merge, commit, stash, or branch deletion will run."),
        Line::from(""),
        Line::from(vec![
            Span::styled(
                if confirmation.remove_selected {
                    "  Cancel  "
                } else {
                    "▶ Cancel  "
                },
                if confirmation.remove_selected {
                    Style::default()
                } else {
                    Style::default()
                        .bg(theme.accent)
                        .fg(theme.accent_foreground)
                },
            ),
            Span::raw("   "),
            Span::styled(
                if confirmation.busy {
                    "  Removing…  "
                } else if confirmation.remove_selected {
                    "▶ Remove  "
                } else {
                    "  Remove  "
                },
                if confirmation.remove_selected {
                    Style::default()
                        .bg(theme.approval_deny)
                        .fg(theme.accent_foreground)
                } else {
                    Style::default()
                },
            ),
        ]),
        crate::tui::overlay::footer_hint(
            if confirmation.busy {
                "Cleanup is running; controls are locked"
            } else {
                "Arrow/Tab choose · Enter confirm · Esc close"
            },
            theme.muted,
        ),
    ];
    if let Some(error) = &confirmation.error {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            crate::terminal_text::sanitize_terminal_text(error),
            Style::default().fg(theme.error),
        )));
    }
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
}

fn render_worktree_setup_confirmation(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    let Some(confirmation) = state.worktree_setup_confirmation.as_ref() else {
        return;
    };
    let step_lines = confirmation.preview.steps.len().saturating_mul(2);
    let popup_height = (16usize + step_lines + usize::from(confirmation.error.is_some()))
        .min(area.height.saturating_sub(2) as usize) as u16;
    let popup = centered_rect(
        86.min(area.width.saturating_sub(2)),
        popup_height.max(12),
        area,
    );
    frame.render_widget(Clear, popup);
    let theme = palette(state);
    let block = crate::tui::overlay::standard_block(" Worktree setup preview ", theme.warning);
    let inner = block.inner(popup);
    frame.render_widget(block, popup);
    let preview = &confirmation.preview;
    let mut lines = vec![
        Line::from(format!(
            "Worktree: {} · base {}",
            preview.label, preview.base_ref
        )),
        Line::from(format!(
            "Source: {} · SHA-256 {}",
            preview.source_kind.label(),
            &preview.source_sha256[..12]
        )),
        Line::from(format!("Approval digest: {}", preview.digest)),
        Line::from("Setup is local, bounded, and is not run until you choose Run."),
        Line::from(""),
    ];
    for (index, step) in preview.steps.iter().enumerate() {
        lines.push(Line::from(format!(
            "{}. {} · cwd={} · sandbox={} · network={}",
            index + 1,
            step.name,
            step.cwd.display(),
            step.sandbox,
            if step.network { "allowed" } else { "denied" }
        )));
        lines.push(Line::from(format!(
            "   {} {}",
            step.program,
            step.args.join(" ")
        )));
    }
    if let Some(error) = confirmation.error.as_deref() {
        lines.push(Line::from(Span::styled(
            format!("Setup failed; worktree retained: {error}"),
            Style::default().fg(theme.error),
        )));
    }
    lines.extend([
        Line::from(""),
        Line::from(vec![
            Span::styled(
                if confirmation.run_selected {
                    "  Skip  "
                } else {
                    "▶ Skip  "
                },
                if confirmation.run_selected {
                    Style::default()
                } else {
                    Style::default()
                        .bg(theme.accent)
                        .fg(theme.accent_foreground)
                },
            ),
            Span::raw("   "),
            Span::styled(
                if confirmation.busy {
                    "  Running…  "
                } else if confirmation.run_selected {
                    "▶ Run  "
                } else {
                    "  Run  "
                },
                if confirmation.run_selected {
                    Style::default()
                        .bg(theme.warning)
                        .fg(theme.accent_foreground)
                } else {
                    Style::default()
                },
            ),
        ]),
        crate::tui::overlay::footer_hint(
            "Arrow/Tab choose · Enter confirm · Esc skip",
            theme.muted,
        ),
    ]);
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
}

fn render_support_bundle_confirmation(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    let Some(confirmation) = state.support_bundle_confirmation.as_ref() else {
        return;
    };
    let preview = confirmation.plan.preview();
    let visible_entries = preview.entries.len().min(8);
    let popup_height = (14 + visible_entries + usize::from(confirmation.error.is_some()))
        .min(area.height.saturating_sub(2) as usize) as u16;
    let popup = centered_rect(
        86.min(area.width.saturating_sub(2)),
        popup_height.max(12),
        area,
    );
    frame.render_widget(Clear, popup);
    let theme = palette(state);
    let block = crate::tui::overlay::standard_block(" Support bundle preview ", theme.warning);
    let inner = block.inner(popup);
    frame.render_widget(block, popup);
    let mut lines = vec![
        Line::from(format!(
            "Profile {} · {} entries · {} bytes uncompressed",
            preview.profile,
            preview.entries.len(),
            preview.total_uncompressed_bytes
        )),
        Line::from("Contains typed doctor/audit/health/provenance metadata and safe runtime logs."),
        Line::from("Excludes prompts, transcripts, tool content, provider payloads, raw paths, URLs, environment values, and credentials."),
        Line::from(""),
    ];
    for entry in preview.entries.iter().take(visible_entries) {
        lines.push(Line::from(format!(
            "{} · {} bytes · {}",
            entry.name,
            entry.bytes,
            &entry.sha256[..12]
        )));
    }
    if preview.entries.len() > visible_entries {
        lines.push(Line::from(format!(
            "… {} more entries",
            preview.entries.len() - visible_entries
        )));
    }
    if let Some(error) = confirmation.error.as_deref() {
        lines.push(Line::from(Span::styled(
            format!("Creation failed: {error}"),
            Style::default().fg(theme.error),
        )));
    }
    lines.extend([
        Line::from(""),
        Line::from(vec![
            Span::styled(
                if confirmation.create_selected {
                    "  Cancel  "
                } else {
                    "▶ Cancel  "
                },
                if confirmation.create_selected {
                    Style::default()
                } else {
                    Style::default()
                        .bg(theme.accent)
                        .fg(theme.accent_foreground)
                },
            ),
            Span::raw("   "),
            Span::styled(
                if confirmation.busy {
                    "  Creating…  "
                } else if confirmation.create_selected {
                    "▶ Create  "
                } else {
                    "  Create  "
                },
                if confirmation.create_selected {
                    Style::default()
                        .bg(theme.warning)
                        .fg(theme.accent_foreground)
                } else {
                    Style::default()
                },
            ),
        ]),
        crate::tui::overlay::footer_hint(
            "Arrow/Tab choose · Enter confirm · Esc cancel",
            theme.muted,
        ),
    ]);
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
}

fn render_setup_import_confirmation(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    let Some(confirmation) = state.setup_import_confirmation.as_ref() else {
        return;
    };
    let preview = &confirmation.preview;
    let visible_files = preview.files.len().min(6);
    let popup_height = (15
        + visible_files
        + usize::from(!preview.skipped.is_empty())
        + usize::from(!preview.collisions.is_empty())
        + usize::from(confirmation.error.is_some()))
    .min(area.height.saturating_sub(2) as usize) as u16;
    let popup = centered_rect(
        90.min(area.width.saturating_sub(2)),
        popup_height.max(13),
        area,
    );
    frame.render_widget(Clear, popup);
    let theme = palette(state);
    let block = crate::tui::overlay::standard_block(" Claude setup import preview ", theme.warning);
    let inner = block.inner(popup);
    frame.render_widget(block, popup);
    let mut lines = vec![
        Line::from(format!(
            "{} scope · {} files · {} input bytes",
            preview.scope.label(),
            preview.files.len(),
            preview.total_source_bytes
        )),
        Line::from(format!("Source: {}", preview.source_root)),
        Line::from(format!("Target: {}", preview.target_root)),
        Line::from(format!("Digest: {}", preview.digest)),
        Line::from("Imports inert instructions, conditional rules, prompt commands, and valid skills only."),
        Line::from("Settings, credentials, hooks, MCP, permissions, shell, and account data remain excluded."),
        Line::from(""),
        Line::from(vec![
            Span::styled(
                if confirmation.apply_selected {
                    "  Cancel  "
                } else {
                    "▶ Cancel  "
                },
                if confirmation.apply_selected {
                    Style::default()
                } else {
                    Style::default()
                        .bg(theme.accent)
                        .fg(theme.accent_foreground)
                },
            ),
            Span::raw("  "),
            Span::styled(
                if confirmation.apply_selected {
                    "▶ Apply exact preview  "
                } else {
                    "  Apply exact preview  "
                },
                if confirmation.apply_selected && preview.collisions.is_empty() {
                    Style::default()
                        .bg(theme.warning)
                        .fg(theme.accent_foreground)
                } else if confirmation.apply_selected {
                    Style::default().fg(theme.muted)
                } else {
                    Style::default()
                },
            ),
        ]),
        crate::tui::overlay::footer_hint(
            "Left/Right/Tab choose · Up/Down details · Enter confirm · Esc cancel",
            theme.muted,
        ),
        Line::from(""),
    ];
    for file in preview
        .files
        .iter()
        .skip(confirmation.scroll)
        .take(visible_files)
    {
        lines.push(Line::from(format!(
            "{} · {} · {}",
            file.kind,
            file.target,
            &file.target_sha256[..12]
        )));
    }
    if preview.files.len().saturating_sub(confirmation.scroll) > visible_files {
        lines.push(Line::from(format!(
            "… {} more files",
            preview.files.len() - confirmation.scroll - visible_files
        )));
    }
    if !preview.skipped.is_empty() {
        lines.push(Line::from(format!(
            "{} excluded file(s) listed in the preview",
            preview.skipped.len()
        )));
    }
    if !preview.collisions.is_empty() {
        lines.push(Line::from(Span::styled(
            format!("Blocked: {} target collision(s)", preview.collisions.len()),
            Style::default().fg(theme.error),
        )));
    }
    if let Some(error) = confirmation.error.as_deref() {
        lines.push(Line::from(Span::styled(
            format!("Apply failed: {error}"),
            Style::default().fg(theme.error),
        )));
    }
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
}

fn render_hook_manager(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    let Some(manager) = state.hook_manager.as_ref() else {
        return;
    };
    let width = 88.min(area.width.saturating_sub(2));
    let height = 24.min(area.height.saturating_sub(2));
    let popup = centered_rect(width, height, area);
    frame.render_widget(Clear, popup);
    let theme = palette(state);
    let block = crate::tui::overlay::standard_block(" Hooks ", theme.accent);
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    let filter = manager.filter.trim().to_ascii_lowercase();
    let visible = manager
        .entries
        .iter()
        .filter(|entry| {
            filter.is_empty()
                || entry.event.as_str().contains(&filter)
                || (entry.enabled && "enabled".contains(&filter))
                || (!entry.enabled && "disabled".contains(&filter))
        })
        .collect::<Vec<_>>();
    let mut lines = vec![
        Line::from(vec![
            Span::styled("> ", Style::default().fg(theme.accent)),
            Span::raw(if manager.filter.is_empty() {
                "type to filter…"
            } else {
                manager.filter.as_str()
            }),
        ]),
        Line::from(format!(
            "{} hooks · {}",
            manager.entries.len(),
            manager.network_enforcement
        )),
        Line::from(format!(
            "Config: {}",
            crate::terminal_text::sanitize_terminal_text(&manager.config_path)
        )),
        Line::from(""),
    ];
    if manager.busy {
        lines.push(Line::from(Span::styled(
            if manager.testing {
                "Testing hook… Esc or Ctrl+C cancels"
            } else {
                "Updating hooks…"
            },
            Style::default().fg(theme.warning),
        )));
    } else if visible.is_empty() {
        lines.push(Line::from(Span::styled(
            "No matching hooks",
            Style::default().fg(theme.muted),
        )));
    } else {
        let available_rows = inner.height.saturating_sub(10) as usize;
        let start = manager
            .selected_idx
            .saturating_sub(available_rows.saturating_sub(1));
        for (visible_index, entry) in visible.iter().enumerate().skip(start).take(available_rows) {
            let selected = visible_index == manager.selected_idx;
            let result = entry.last_result.as_ref().map_or_else(
                || "not tested".into(),
                |result| format!("{} · {} ms", result.status.label(), result.duration_ms),
            );
            let text = format!(
                "{} {:<24} {:<8} {:>3}s  {:<11} {}",
                if selected { "▶" } else { " " },
                entry.event.as_str(),
                if entry.enabled { "enabled" } else { "disabled" },
                entry.timeout_secs,
                if entry.fail_closed {
                    "fail-closed"
                } else {
                    "fail-open"
                },
                result,
            );
            lines.push(Line::from(Span::styled(
                text,
                if selected {
                    Style::default()
                        .bg(theme.accent)
                        .fg(theme.accent_foreground)
                } else if entry.enabled {
                    Style::default().fg(theme.text)
                } else {
                    Style::default().fg(theme.muted)
                },
            )));
        }
    }
    if let Some(notice) = &manager.notice {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            crate::terminal_text::sanitize_terminal_text(notice),
            Style::default().fg(theme.success),
        )));
    }
    if let Some(error) = &manager.error {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            crate::terminal_text::sanitize_terminal_text(error),
            Style::default().fg(theme.error),
        )));
    }
    lines.push(Line::from(""));
    lines.push(crate::tui::overlay::footer_hint(
        "Space toggle · ⇧T test · ⇧R reload · Esc close",
        theme.muted,
    ));
    if !manager.writes_enabled {
        lines.push(Line::from(Span::styled(
            "Bare profile: view only; commands stay in config.toml",
            Style::default().fg(theme.warning),
        )));
    }
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
}

fn render_permission_manager(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    let Some(manager) = state.permission_manager.as_ref() else {
        return;
    };
    let width = 88.min(area.width.saturating_sub(2));
    let height = 22.min(area.height.saturating_sub(2));
    let popup = centered_rect(width, height, area);
    frame.render_widget(Clear, popup);
    let theme = palette(state);
    let block = crate::tui::overlay::standard_block(" Permissions ", theme.accent);
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    let filter = manager.filter.trim().to_ascii_lowercase();
    let visible = manager
        .entries
        .iter()
        .filter(|entry| {
            filter.is_empty()
                || format!("{:?} {}", entry.decision, entry.matcher)
                    .to_ascii_lowercase()
                    .contains(&filter)
        })
        .collect::<Vec<_>>();
    let mut lines = vec![
        Line::from(vec![
            Span::styled("> ", Style::default().fg(theme.accent)),
            Span::raw(if manager.filter.is_empty() {
                "type to filter…"
            } else {
                manager.filter.as_str()
            }),
        ]),
        Line::from(format!(
            "{} rules · persistent changes {}",
            manager.entries.len(),
            if manager.writes_enabled {
                "enabled"
            } else {
                "disabled"
            }
        )),
        Line::from(""),
    ];
    if visible.is_empty() {
        lines.push(Line::from(Span::styled(
            "No matching permission rules",
            Style::default().fg(theme.muted),
        )));
    } else {
        let narrow_rows = popup.width < 70;
        let available_rows = inner.height.saturating_sub(8) as usize;
        let row_height = if narrow_rows { 2 } else { 1 };
        let capacity = (available_rows / row_height).max(1);
        let range = crate::tui::selection::ListViewport::default().visible(
            manager.selected_idx,
            visible.len(),
            capacity,
        );
        for (visible_index, entry) in visible
            .iter()
            .enumerate()
            .skip(range.start)
            .take(range.len())
        {
            let selected = visible_index == manager.selected_idx;
            let source = match entry.source {
                crate::app::PermissionEntrySource::Legacy(_) => "legacy",
                crate::app::PermissionEntrySource::Rich(_) => "config",
                crate::app::PermissionEntrySource::Session(_) => "session",
            };
            let decision = format!("{:?}", entry.decision).to_ascii_lowercase();
            let label = format!(
                "{} {:<7} {:<7}",
                if selected { "▶" } else { " " },
                decision,
                source,
            );
            let row = crate::tui::selection::layout_row(
                &label,
                &entry.matcher,
                inner.width as usize,
                narrow_rows,
            );
            let style = if selected {
                Style::default()
                    .bg(theme.accent)
                    .fg(theme.accent_foreground)
            } else {
                Style::default()
            };
            if row.stacked {
                lines.push(Line::from(row.label).style(style));
                lines.push(Line::from(row.description).style(style));
            } else {
                lines.push(
                    Line::from(format!("{}{}{}", row.label, row.gap, row.description)).style(style),
                );
            }
        }
    }
    lines.push(Line::from(""));
    if manager.busy {
        lines.push(Line::from(Span::styled(
            "Removing permission rule…",
            Style::default().fg(theme.warning),
        )));
    } else if let Some(error) = &manager.error {
        lines.push(Line::from(Span::styled(
            crate::terminal_text::sanitize_terminal_text(error),
            Style::default().fg(theme.error),
        )));
    } else if let Some(notice) = &manager.notice {
        lines.push(Line::from(Span::styled(
            crate::terminal_text::sanitize_terminal_text(notice),
            Style::default().fg(theme.success),
        )));
    }
    lines.push(Line::from("Shift+D remove · Esc close · ↑↓ navigate"));
    let paragraph = Paragraph::new(lines).wrap(Wrap { trim: false });
    frame.render_widget(paragraph, inner);

    if let Some(confirmation) = &manager.confirmation {
        let confirm = centered_rect(
            72.min(area.width.saturating_sub(4)),
            if manager.error.is_some() { 11 } else { 9 },
            area,
        );
        frame.render_widget(Clear, confirm);
        let block = crate::tui::overlay::standard_block(" Remove permission rule? ", theme.warning);
        let mut body = vec![Line::from(crate::terminal_text::sanitize_terminal_text(
            &confirmation.label,
        ))];
        if let Some(error) = &manager.error {
            body.push(Line::from(Span::styled(
                crate::terminal_text::sanitize_terminal_text(error),
                Style::default().fg(theme.error),
            )));
        }
        body.extend([
            Line::from(""),
            Line::from(if confirmation.delete_selected {
                "  Cancel     [ Remove ]"
            } else {
                "[ Cancel ]     Remove"
            }),
            crate::tui::overlay::footer_hint("Enter confirm · Esc cancel · ←→ choose", theme.muted),
        ]);
        frame.render_widget(
            Paragraph::new(body).block(block).wrap(Wrap { trim: false }),
            confirm,
        );
    }
}

fn render_memory_manager(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    let Some(manager) = state.memory_manager.as_ref() else {
        return;
    };
    let width = 94.min(area.width.saturating_sub(2));
    let height = 25.min(area.height.saturating_sub(2));
    let popup = centered_rect(width, height, area);
    frame.render_widget(Clear, popup);
    let theme = palette(state);
    let block = crate::tui::overlay::standard_block(" Memory ", theme.accent);
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    let view_label = match manager.view {
        crate::app::MemoryManagerView::User => "User",
        crate::app::MemoryManagerView::Workspace => "Workspace",
        crate::app::MemoryManagerView::Proposals => "Proposals",
    };
    let (recall, generation) = match manager.view {
        crate::app::MemoryManagerView::User => (manager.user_recall, manager.user_generation),
        crate::app::MemoryManagerView::Workspace => {
            (manager.workspace_recall, manager.workspace_generation)
        }
        crate::app::MemoryManagerView::Proposals => (false, false),
    };
    let mut lines = vec![
        Line::from(vec![
            Span::styled("[", Style::default().fg(theme.muted)),
            Span::styled(view_label, Style::default().fg(theme.accent)),
            Span::styled("]", Style::default().fg(theme.muted)),
            Span::raw("  Tab switch scope"),
        ]),
        Line::from(vec![
            Span::styled("> ", Style::default().fg(theme.accent)),
            Span::raw(if manager.filter.is_empty() {
                "type to filter…"
            } else {
                manager.filter.as_str()
            }),
        ]),
    ];
    if manager.view != crate::app::MemoryManagerView::Proposals {
        lines.push(Line::from(format!(
            "Recall {} · proposals {} · writes {}",
            if recall { "on" } else { "off" },
            if generation { "on" } else { "off" },
            if manager.writes_enabled {
                "enabled"
            } else {
                "disabled"
            }
        )));
    } else {
        lines.push(Line::from(format!(
            "{} pending · never persisted before acceptance",
            state.memory_proposals.len()
        )));
    }
    lines.push(Line::from(""));

    let filter = manager.filter.trim().to_ascii_lowercase();
    let available = inner.height.saturating_sub(10) as usize;
    if manager.view == crate::app::MemoryManagerView::Proposals {
        let visible = state
            .memory_proposals
            .iter()
            .filter(|proposal| {
                filter.is_empty()
                    || format!("{:?} {}", proposal.kind, proposal.text)
                        .to_ascii_lowercase()
                        .contains(&filter)
            })
            .collect::<Vec<_>>();
        if visible.is_empty() {
            lines.push(Line::from(Span::styled(
                "No pending proposals",
                Style::default().fg(theme.muted),
            )));
        }
        for (index, proposal) in visible.iter().enumerate().take(available) {
            let text = crate::terminal_text::sanitize_terminal_text(&proposal.text)
                .replace(['\n', '\r'], " ");
            let line = Line::from(format!(
                "{} {:<22} {}",
                if index == manager.selected_idx {
                    "▶"
                } else {
                    " "
                },
                proposal.kind.label(),
                text
            ));
            lines.push(if index == manager.selected_idx {
                line.style(
                    Style::default()
                        .bg(theme.accent)
                        .fg(theme.accent_foreground),
                )
            } else {
                line
            });
        }
    } else {
        let records = match manager.view {
            crate::app::MemoryManagerView::User => &state.user_memory_records,
            crate::app::MemoryManagerView::Workspace => &state.workspace_memory_records,
            crate::app::MemoryManagerView::Proposals => unreachable!(),
        };
        let visible = records
            .iter()
            .filter(|record| {
                filter.is_empty()
                    || format!("{:?} {}", record.kind, record.text)
                        .to_ascii_lowercase()
                        .contains(&filter)
            })
            .collect::<Vec<_>>();
        if visible.is_empty() {
            lines.push(Line::from(Span::styled(
                "No matching memory entries",
                Style::default().fg(theme.muted),
            )));
        }
        let start = manager
            .selected_idx
            .saturating_sub(available.saturating_sub(1));
        for (index, record) in visible.iter().enumerate().skip(start).take(available) {
            let text = crate::terminal_text::sanitize_terminal_text(&record.text)
                .replace(['\n', '\r'], " ");
            let line = Line::from(format!(
                "{} {:<22} {}",
                if index == manager.selected_idx {
                    "▶"
                } else {
                    " "
                },
                record.kind.label(),
                text
            ));
            lines.push(if index == manager.selected_idx {
                line.style(
                    Style::default()
                        .bg(theme.accent)
                        .fg(theme.accent_foreground),
                )
            } else {
                line
            });
        }
    }
    lines.push(Line::from(""));
    if let Some(editor) = &manager.editor {
        lines.push(Line::from(Span::styled(
            format!("{} · Tab changes kind", editor.kind.label()),
            Style::default().fg(theme.warning),
        )));
        lines.push(Line::from(format!("> {}", editor.text)));
        lines.push(Line::from("Enter save · Esc cancel"));
    } else if let Some(confirmation) = &manager.confirmation {
        let action = match confirmation.action {
            crate::app::MemoryConfirmationAction::Delete { .. } => "Delete memory entry?",
            crate::app::MemoryConfirmationAction::AcceptProposal { .. } => {
                "Accept proposal and persist it?"
            }
        };
        lines.push(Line::from(Span::styled(
            action,
            Style::default().fg(theme.warning),
        )));
        lines.push(Line::from(if confirmation.confirm_selected {
            "  Cancel     [Confirm]"
        } else {
            " [Cancel]     Confirm"
        }));
    } else if manager.busy {
        lines.push(Line::from(Span::styled(
            "Updating memory…",
            Style::default().fg(theme.warning),
        )));
    } else if let Some(error) = &manager.error {
        lines.push(Line::from(Span::styled(
            crate::terminal_text::sanitize_terminal_text(error),
            Style::default().fg(theme.error),
        )));
    } else if let Some(notice) = &manager.notice {
        lines.push(Line::from(Span::styled(
            crate::terminal_text::sanitize_terminal_text(notice),
            Style::default().fg(theme.success),
        )));
    } else {
        lines.push(Line::from(
            "Shift+A add · Shift+E edit · Shift+D delete/reject · Shift+R recall · Shift+G proposals · Shift+X export · Esc close",
        ));
    }
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
}

fn render_keymap_hub(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    let Some(hub) = state.keymap_hub.as_ref() else {
        return;
    };
    let width = 84.min(area.width.saturating_sub(2));
    let height = 23.min(area.height.saturating_sub(2));
    let popup = centered_rect(width, height, area);
    let theme = palette(state);
    let filter = hub.filter.trim().to_ascii_lowercase();
    let visible = crate::keymap::KeyAction::ALL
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
        .collect::<Vec<_>>();
    let selected = hub.selected_idx.min(visible.len().saturating_sub(1));
    let mut items = vec![
        ListItem::new(Line::from(Span::styled(
            " Keyboard shortcuts",
            Style::default()
                .fg(theme.strong)
                .add_modifier(Modifier::BOLD),
        ))),
        ListItem::new(Line::from(vec![
            Span::styled(" > ", Style::default().fg(theme.accent)),
            Span::styled(
                if hub.filter.is_empty() {
                    "type to filter…"
                } else {
                    &hub.filter
                },
                Style::default().fg(theme.text),
            ),
        ])),
        ListItem::new(""),
    ];
    if visible.is_empty() {
        items.push(ListItem::new(Span::styled(
            "  No matching shortcuts",
            Style::default().fg(theme.muted),
        )));
    } else {
        let capacity = height.saturating_sub(11).max(1) as usize;
        let start = selected.saturating_add(1).saturating_sub(capacity);
        for (index, action) in visible.iter().enumerate().skip(start).take(capacity) {
            let active = index == selected;
            let marker = if active { "▸" } else { " " };
            let customized = if state.keymap_customized.contains(action) {
                "  custom"
            } else {
                ""
            };
            let line = if width < 70 {
                format!(
                    " {marker} {} · {}{}",
                    action.label(),
                    state.keymap.display_binding(*action),
                    customized
                )
            } else {
                format!(
                    " {marker} {:<25} {:<24}{customized}",
                    action.label(),
                    state.keymap.display_binding(*action)
                )
            };
            items.push(ListItem::new(Span::styled(
                pad_right(&line, width.saturating_sub(2) as usize),
                if active {
                    Style::default()
                        .fg(theme.accent_foreground)
                        .bg(theme.accent)
                } else {
                    Style::default().fg(theme.text)
                },
            )));
        }
    }
    items.push(ListItem::new(""));
    if width < 70 {
        items.push(ListItem::new(Span::styled(
            "  Fixed: Ctrl+R Sessions · Ctrl+C cancel/quit",
            Style::default().fg(theme.muted),
        )));
        items.push(ListItem::new(Span::styled(
            "  Enter/Esc and modal decisions are fixed",
            Style::default().fg(theme.muted),
        )));
    } else {
        items.push(ListItem::new(Span::styled(
            "  Fixed: Ctrl+R Sessions · Ctrl+C cancel/quit · Enter/Esc and modal decisions",
            Style::default().fg(theme.muted),
        )));
    }
    if let Some(capture) = &hub.capture {
        let instruction = capture.first.map_or_else(
            || {
                format!(
                    "Press the first key for {} · Esc cancel",
                    capture.action.label()
                )
            },
            |first| {
                if width < 70 {
                    format!("{first} captured · Enter one stroke · next key two")
                } else {
                    format!(
                        "Captured {first} · Enter saves one stroke · press a second key · Esc cancel"
                    )
                }
            },
        );
        items.push(ListItem::new(Span::styled(
            instruction,
            Style::default().fg(theme.warning),
        )));
    } else if hub.saving {
        items.push(ListItem::new(Span::styled(
            "Saving…",
            Style::default().fg(theme.warning),
        )));
    } else if hub.writes_enabled {
        items.push(ListItem::new(crate::tui::overlay::footer_hint(
            if width < 70 {
                "Enter capture · ⇧R reset · Esc close · ↑↓ move"
            } else {
                "Enter capture · ⇧R reset selected · Esc close · ↑↓ navigate"
            },
            theme.muted,
        )));
    } else {
        items.push(ListItem::new(crate::tui::overlay::footer_hint(
            "View only in bare mode · Esc close · ↑↓ navigate",
            theme.muted,
        )));
    }
    if let Some(notice) = &hub.notice {
        items.push(ListItem::new(Span::styled(
            crate::terminal_text::sanitize_terminal_text(notice),
            Style::default().fg(theme.success),
        )));
    }
    if let Some(error) = &hub.error {
        items.push(ListItem::new(Span::styled(
            format!(
                "Error: {}",
                crate::terminal_text::sanitize_terminal_text(error)
            ),
            Style::default().fg(theme.error),
        )));
    }
    frame.render_widget(Clear, popup);
    frame.render_widget(
        List::new(items).block(crate::tui::overlay::standard_block(
            " Keymap ",
            theme.accent,
        )),
        popup,
    );
}

fn render_history_search(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    let Some(history) = state.history_search.as_ref() else {
        return;
    };
    let width = 84.min(area.width.saturating_sub(2));
    let height = 21.min(area.height.saturating_sub(2));
    let popup = centered_rect(width, height, area);
    let theme = palette(state);
    let filter = history.filter.to_ascii_lowercase();
    let visible = state
        .input_history
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, entry)| filter.is_empty() || entry.to_ascii_lowercase().contains(&filter))
        .collect::<Vec<_>>();
    let selected = history.selected_idx.min(visible.len().saturating_sub(1));
    let mut items = vec![
        ListItem::new(Line::from(Span::styled(
            " Input history · newest first",
            Style::default()
                .fg(theme.strong)
                .add_modifier(Modifier::BOLD),
        ))),
        ListItem::new(Line::from(vec![
            Span::styled(" > ", Style::default().fg(theme.accent)),
            Span::styled(
                if history.filter.is_empty() {
                    "type to filter…"
                } else {
                    &history.filter
                },
                Style::default().fg(theme.text),
            ),
        ])),
        ListItem::new(Span::styled(
            format!("  {} matching · process only", visible.len()),
            Style::default().fg(theme.muted),
        )),
        ListItem::new(""),
    ];
    if visible.is_empty() {
        items.push(ListItem::new(Span::styled(
            "  No matching input history",
            Style::default().fg(theme.muted),
        )));
    } else {
        let capacity = height.saturating_sub(8).max(1) as usize;
        let start = selected.saturating_add(1).saturating_sub(capacity);
        for (index, (_, entry)) in visible.iter().enumerate().skip(start).take(capacity) {
            let active = index == selected;
            let marker = if active { "▸" } else { " " };
            let safe = crate::terminal_text::sanitize_terminal_text(entry).replace('\n', " ↵ ");
            let max = width.saturating_sub(6) as usize;
            let mut shown = safe.chars().take(max).collect::<String>();
            if safe.chars().count() > max {
                shown.push('…');
            }
            items.push(ListItem::new(Span::styled(
                pad_right(
                    &format!(" {marker} {shown}"),
                    width.saturating_sub(2) as usize,
                ),
                if active {
                    Style::default()
                        .fg(theme.accent_foreground)
                        .bg(theme.accent)
                } else {
                    Style::default().fg(theme.text)
                },
            )));
        }
    }
    items.push(ListItem::new(""));
    items.push(ListItem::new(crate::tui::overlay::footer_hint(
        if width < 70 {
            "Enter restore · Esc close · ↑↓ move · PgUp/PgDn"
        } else {
            "Enter restore as draft · Esc close · ↑↓ navigate · PgUp/PgDn page"
        },
        theme.muted,
    )));
    frame.render_widget(Clear, popup);
    frame.render_widget(
        List::new(items).block(crate::tui::overlay::standard_block(
            " History ",
            theme.accent,
        )),
        popup,
    );
}

fn prompt_stash_age(
    created_at: chrono::DateTime<chrono::Utc>,
    snapshot_at: chrono::DateTime<chrono::Utc>,
) -> String {
    let seconds = snapshot_at
        .signed_duration_since(created_at)
        .num_seconds()
        .max(0);
    match seconds {
        0..=59 => "now".into(),
        60..=3_599 => format!("{}m", seconds / 60),
        3_600..=86_399 => format!("{}h", seconds / 3_600),
        _ => format!("{}d", seconds / 86_400),
    }
}

fn prompt_stash_preview(text: &str, maximum: usize) -> String {
    let safe = crate::terminal_text::sanitize_terminal_text(text);
    let collapsed = safe.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut preview = collapsed.chars().take(maximum).collect::<String>();
    if collapsed.chars().count() > maximum {
        preview.push('…');
    }
    preview
}

fn render_prompt_stash(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    let Some(picker) = state.prompt_stash.as_ref() else {
        return;
    };
    let width = 86.min(area.width.saturating_sub(2));
    let height = 22.min(area.height.saturating_sub(2));
    let popup = centered_rect(width, height, area);
    let theme = palette(state);
    let selected = picker
        .selected_idx
        .min(picker.entries.len().saturating_sub(1));
    let mut items = vec![
        ListItem::new(Line::from(Span::styled(
            " Saved composer drafts · newest first",
            Style::default()
                .fg(theme.strong)
                .add_modifier(Modifier::BOLD),
        ))),
        ListItem::new(Span::styled(
            format!(
                "  {} of {} entries · 64 KiB each · 1 MiB total",
                picker.entries.len(),
                crate::prompt_stash::MAX_ENTRIES
            ),
            Style::default().fg(theme.muted),
        )),
        ListItem::new(""),
    ];
    if picker.entries.is_empty() {
        items.push(ListItem::new(Span::styled(
            if picker.writes_enabled {
                "  No saved drafts · use /stash save or Ctrl+X S"
            } else {
                "  Persistent drafts are unavailable in bare mode"
            },
            Style::default().fg(theme.muted),
        )));
    } else {
        let capacity = height.saturating_sub(11).max(2) as usize;
        let start = selected.saturating_add(1).saturating_sub(capacity);
        for (index, entry) in picker.entries.iter().enumerate().skip(start).take(capacity) {
            let active = index == selected;
            let marker = if active { "▸" } else { " " };
            let age = prompt_stash_age(entry.created_at, picker.snapshot_at);
            let lines = entry.line_count();
            let reserved = if width < 54 { 22 } else { 28 };
            let preview =
                prompt_stash_preview(&entry.text, width.saturating_sub(reserved) as usize);
            let line_label = if lines == 1 { "line" } else { "lines" };
            let row = format!(" {marker} {age:>4} · {lines:>3} {line_label:<5} · {preview}");
            items.push(ListItem::new(Span::styled(
                pad_right(&row, width.saturating_sub(2) as usize),
                if active {
                    Style::default()
                        .fg(theme.accent_foreground)
                        .bg(theme.accent)
                } else {
                    Style::default().fg(theme.text)
                },
            )));
        }
        if let Some(entry) = picker.selected() {
            items.push(ListItem::new(""));
            items.push(ListItem::new(Span::styled(
                "  Preview",
                Style::default()
                    .fg(theme.muted)
                    .add_modifier(Modifier::BOLD),
            )));
            let safe = crate::terminal_text::sanitize_terminal_text(&entry.text);
            for line in safe.lines().take(3) {
                items.push(ListItem::new(Span::styled(
                    format!(
                        "  {}",
                        prompt_stash_preview(line, width.saturating_sub(6) as usize)
                    ),
                    Style::default().fg(theme.muted),
                )));
            }
        }
    }
    items.push(ListItem::new(""));
    let controls = if picker.busy {
        "Working…"
    } else if picker.writes_enabled {
        "Enter restore/swap · d twice delete · Esc close · ↑↓ navigate"
    } else {
        "View only in bare mode · Esc close"
    };
    items.push(ListItem::new(crate::tui::overlay::footer_hint(
        format!("  {controls}").as_str(),
        theme.muted,
    )));
    if let Some(notice) = &picker.notice {
        items.push(ListItem::new(Span::styled(
            format!("  {}", crate::terminal_text::sanitize_terminal_text(notice)),
            Style::default().fg(theme.success),
        )));
    }
    if let Some(error) = &picker.error {
        items.push(ListItem::new(Span::styled(
            format!(
                "  Error: {}",
                crate::terminal_text::sanitize_terminal_text(error)
            ),
            Style::default().fg(theme.error),
        )));
    }
    frame.render_widget(Clear, popup);
    frame.render_widget(
        List::new(items).block(crate::tui::overlay::standard_block(
            " Prompt Stash ",
            theme.accent,
        )),
        popup,
    );
}

fn render_btw(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    let Some(btw) = state.btw.as_ref() else {
        return;
    };
    let width = 88.min(area.width.saturating_sub(2));
    let height = 22.min(area.height.saturating_sub(2));
    let popup = centered_rect(width, height, area);
    let theme = palette(state);
    let mut lines = vec![
        Line::from(""),
        Line::from(vec![
            Span::styled("Model  ", Style::default().fg(theme.muted)),
            Span::raw(format!("{}/{}", btw.provider, btw.model)),
        ]),
        Line::from(""),
        Line::from(Span::styled(
            "Question",
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        )),
    ];
    if btw.status == crate::app::BtwStatus::Editing {
        lines.push(Line::from(vec![
            Span::raw("> "),
            Span::raw(btw.question[..btw.cursor].to_string()),
            Span::styled("▏", Style::default().fg(theme.accent)),
            Span::raw(btw.question[btw.cursor..].to_string()),
        ]));
    } else {
        lines.push(Line::from(format!("> {}", btw.question)));
    }
    lines.push(Line::from(""));
    let (status, style) = match &btw.status {
        crate::app::BtwStatus::Editing => ("Ready", Style::default().fg(theme.muted)),
        crate::app::BtwStatus::Running => ("Answering…", Style::default().fg(theme.warning)),
        crate::app::BtwStatus::Complete => ("Answer", Style::default().fg(theme.success)),
        crate::app::BtwStatus::Failed(_) => ("Could not answer", Style::default().fg(theme.error)),
        crate::app::BtwStatus::Cancelled => ("Cancelled", Style::default().fg(theme.warning)),
    };
    lines.push(Line::from(Span::styled(
        status,
        style.add_modifier(Modifier::BOLD),
    )));
    match &btw.status {
        crate::app::BtwStatus::Editing => lines.push(Line::from(Span::styled(
            "This answer stays out of the conversation and saved session.",
            Style::default().fg(theme.muted),
        ))),
        crate::app::BtwStatus::Running if btw.answer.is_empty() => {
            lines.push(Line::from(Span::styled(
                "Waiting for the provider…",
                Style::default().fg(theme.muted),
            )))
        }
        crate::app::BtwStatus::Failed(error) => {
            if !btw.answer.is_empty() {
                lines.extend(btw.answer.lines().map(|line| Line::from(line.to_string())));
                lines.push(Line::from(""));
            }
            lines.push(Line::from(Span::styled(
                error.clone(),
                Style::default().fg(theme.error),
            )));
        }
        crate::app::BtwStatus::Cancelled if btw.answer.is_empty() => lines.push(Line::from(
            Span::styled("No side answer was kept.", Style::default().fg(theme.muted)),
        )),
        _ => lines.extend(btw.answer.lines().map(|line| Line::from(line.to_string()))),
    }
    lines.push(Line::from(""));
    lines.push(crate::tui::overlay::footer_hint(
        match btw.status {
            crate::app::BtwStatus::Editing => "Enter ask · Esc close",
            crate::app::BtwStatus::Running => "Esc cancel side question · ↑↓ scroll",
            _ => "Enter/Esc close · ↑↓ scroll",
        },
        theme.muted,
    ));
    frame.render_widget(Clear, popup);
    frame.render_widget(
        Paragraph::new(Text::from(lines))
            .block(crate::tui::overlay::standard_block(
                " BTW · ephemeral ",
                theme.accent,
            ))
            .scroll((btw.scroll, 0))
            .wrap(Wrap { trim: false }),
        popup,
    );
}

fn render_voice(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    let Some(voice) = state.voice.as_ref() else {
        return;
    };
    let width = 68.min(area.width.saturating_sub(2));
    let height = if voice.error.is_some() { 12 } else { 10 };
    let popup = centered_rect(width, height.min(area.height.saturating_sub(2)), area);
    frame.render_widget(Clear, popup);
    let theme = palette(state);
    let block = crate::tui::overlay::standard_block(" Voice input ", theme.accent);
    let inner = block.inner(popup);
    frame.render_widget(block, popup);
    let (status, style, detail, controls) = match voice.phase {
        crate::voice::VoicePhase::Ready => (
            "Ready",
            Style::default().fg(theme.muted),
            "No microphone audio is captured until you press Space.",
            "Space start recording · Esc close",
        ),
        crate::voice::VoicePhase::Recording => (
            "Recording…",
            Style::default().fg(theme.warning),
            "Audio remains process-only and is discarded after transcription.",
            "Space/Enter stop and transcribe · Esc discard",
        ),
        crate::voice::VoicePhase::Transcribing => (
            "Transcribing…",
            Style::default().fg(theme.warning),
            "The result becomes an editable draft and is never sent automatically.",
            "Esc cancel and discard",
        ),
        crate::voice::VoicePhase::Failed => (
            "Could not transcribe",
            Style::default().fg(theme.error),
            "Nothing was added to the conversation or saved session.",
            "Space retry · Esc close",
        ),
    };
    let mut lines = vec![
        Line::from(Span::styled(status, style)),
        Line::from(""),
        Line::from(detail),
    ];
    if let Some(error) = &voice.error {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            crate::terminal_text::sanitize_terminal_text(error),
            Style::default().fg(theme.error),
        )));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        controls,
        Style::default().fg(theme.muted),
    )));
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
}

fn render_provider_discovery(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    let Some(discovery) = state.provider_discovery.as_ref() else {
        return;
    };
    let width = 88.min(area.width.saturating_sub(4));
    let height = 22.min(area.height.saturating_sub(2));
    let popup = centered_rect(width, height, area);
    let theme = palette(state);
    let mut lines = Vec::new();
    lines.push(Line::from(""));
    if discovery.scanning {
        lines.push(Line::from(Span::styled(
            "Scanning approved 127.0.0.1 ports…",
            Style::default().fg(theme.warning),
        )));
    } else if let Some(error) = discovery.error.as_ref() {
        lines.push(Line::from(Span::styled(
            format!("Discovery failed: {error}"),
            Style::default().fg(theme.error),
        )));
    } else if discovery.candidates.is_empty() {
        lines.push(Line::from("No compatible local providers found."));
        lines.push(Line::from(Span::styled(
            "Start a local OpenAI-compatible server, then rescan.",
            Style::default().fg(theme.muted),
        )));
    } else {
        lines.push(Line::from(Span::styled(
            format!(
                "{} compatible local {}",
                discovery.candidates.len(),
                if discovery.candidates.len() == 1 {
                    "provider"
                } else {
                    "providers"
                }
            ),
            Style::default().fg(theme.muted),
        )));
        lines.push(Line::from(""));
        for (index, candidate) in discovery.candidates.iter().enumerate() {
            let models = candidate
                .models
                .iter()
                .take(2)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ");
            let more = if candidate.models.len() > 2 {
                format!(" +{}", candidate.models.len() - 2)
            } else {
                String::new()
            };
            let row = format!(
                "{} {} · {} · {models}{more}",
                if index == discovery.selected_idx {
                    "▶"
                } else {
                    " "
                },
                candidate.provider_id,
                model_count_label(candidate.models.len())
            );
            let style = if index == discovery.selected_idx {
                Style::default()
                    .fg(theme.accent_foreground)
                    .bg(theme.accent)
            } else {
                Style::default().fg(theme.text)
            };
            lines.push(Line::from(Span::styled(row, style)));
        }
    }
    lines.push(Line::from(""));
    lines.push(crate::tui::overlay::footer_hint(
        if discovery.scanning {
            "Esc cancel and close"
        } else {
            "Enter add · ⇧R rescan · Esc close · ↑↓ navigate"
        },
        theme.muted,
    ));
    frame.render_widget(Clear, popup);
    frame.render_widget(
        Paragraph::new(Text::from(lines))
            .block(crate::tui::overlay::standard_block(
                " Local provider discovery ",
                theme.accent,
            ))
            .wrap(Wrap { trim: false }),
        popup,
    );
}

fn render_provider_manager(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    let Some(manager) = state.provider_manager.as_ref() else {
        return;
    };
    let theme = palette(state);
    match &manager.view {
        crate::app::ProviderManagerView::Providers => {
            render_provider_list(frame, area, state, manager)
        }
        crate::app::ProviderManagerView::Models { provider } => {
            render_provider_models(frame, area, state, manager, provider)
        }
        crate::app::ProviderManagerView::Templates { return_to } => {
            render_provider_templates(frame, area, manager, *return_to, &theme)
        }
        crate::app::ProviderManagerView::SetupProviders => {
            render_provider_setup_list(frame, area, state, manager)
        }
        crate::app::ProviderManagerView::SetupProvider { provider } => {
            render_provider_setup_provider(frame, area, state, manager, provider)
        }
        crate::app::ProviderManagerView::SetupFinish => {
            render_provider_setup_finish(frame, area, state, manager)
        }
    }
    if let Some(confirmation) = manager.delete_confirmation.as_ref() {
        render_provider_delete_confirmation(frame, area, manager, confirmation, &theme);
    }
}

fn render_provider_auth(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    let Some(auth) = state.provider_auth.as_ref() else {
        return;
    };
    let shows_mimo_discount = auth.provider == crate::provider_connect::FirstClassProvider::Mimo
        && matches!(
            auth.stage,
            crate::app::ProviderAuthStage::MethodPicker
                | crate::app::ProviderAuthStage::PlanPicker
                | crate::app::ProviderAuthStage::TermPicker
                | crate::app::ProviderAuthStage::PlanUsdInput
                | crate::app::ProviderAuthStage::PriceConfirmation
        );
    let width = 86.min(area.width.saturating_sub(2));
    let height = (if shows_mimo_discount { 22 } else { 20 }).min(area.height.saturating_sub(2));
    let popup = centered_rect(width, height, area);
    let theme = palette(state);
    let mut lines = vec![
        Line::from(""),
        Line::from(Span::styled(
            format!("Connect {}", auth.provider.display_name()),
            Style::default()
                .fg(theme.strong)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
        Line::from(crate::terminal_text::sanitize_terminal_text(&auth.prompt)),
    ];
    if auth.bare {
        lines.push(Line::from(Span::styled(
            "Bare profile: this credential is memory-only and cannot become the saved default.",
            Style::default().fg(theme.warning),
        )));
    }
    if shows_mimo_discount {
        lines.push(Line::from(Span::styled(
            format!("Token Plan: {}", crate::pricing::MIMO_OFF_PEAK_COPY),
            Style::default().fg(theme.muted),
        )));
    }
    if auth.url.is_some() {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            "Authorization URL ready.",
            Style::default().fg(theme.accent),
        )));
        lines.push(Line::from(
            "Ctrl+Y copies it and opens a borderless selectable handoff.",
        ));
    }
    let picker_items: Option<Vec<String>> = match auth.stage {
        crate::app::ProviderAuthStage::MethodPicker => Some(
            auth.mimo_method_options()
                .into_iter()
                .map(|method| match method {
                    crate::app::MimoSetupMethod::SavedTokenPlan => format!(
                        "Use saved Token Plan credential ({}; no sign-in)",
                        auth.saved_mimo_region
                            .map_or("unknown region", crate::pricing::MimoRegion::label)
                    ),
                    crate::app::MimoSetupMethod::Browser => {
                        "Browser authorization (API or Token Plan)".into()
                    }
                    crate::app::MimoSetupMethod::ManualTokenPlan => {
                        "Manual Token Plan key (delegation eligible)".into()
                    }
                })
                .collect(),
        ),
        crate::app::ProviderAuthStage::RegionPicker => Some(
            crate::pricing::MimoRegion::ALL
                .iter()
                .map(|region| format!("{} · {}", region.label(), region.token_plan_url()))
                .collect(),
        ),
        crate::app::ProviderAuthStage::PlanPicker => Some(
            crate::pricing::MimoPlanTier::ALL
                .iter()
                .map(|tier| tier.label().to_string())
                .collect(),
        ),
        crate::app::ProviderAuthStage::TermPicker => Some(
            crate::pricing::MimoPlanTerm::ALL
                .iter()
                .map(|term| term.label().to_string())
                .collect(),
        ),
        _ => None,
    };
    if let Some(items) = picker_items {
        lines.push(Line::from(""));
        for (index, item) in items.iter().enumerate() {
            let style = if index == auth.selected_index {
                Style::default()
                    .fg(theme.accent_foreground)
                    .bg(theme.accent)
            } else {
                Style::default().fg(theme.text)
            };
            lines.push(Line::from(Span::styled(
                format!(
                    "{} {item}",
                    if index == auth.selected_index {
                        "▸"
                    } else {
                        " "
                    }
                ),
                style,
            )));
        }
    }
    if let Some(code) = auth.code.as_deref() {
        lines.push(Line::from(""));
        lines.push(Line::from(vec![
            Span::styled("One-time code: ", Style::default().fg(theme.accent)),
            Span::styled(
                crate::terminal_text::sanitize_terminal_text(code),
                Style::default()
                    .fg(theme.strong)
                    .add_modifier(Modifier::BOLD),
            ),
        ]));
    }
    if auth.stage == crate::app::ProviderAuthStage::SecretInput {
        let masked = "•".repeat(auth.input.len().min(width.saturating_sub(8) as usize));
        lines.push(Line::from(""));
        lines.push(Line::from(vec![
            Span::styled("> ", Style::default().fg(theme.accent)),
            Span::styled(masked, Style::default().fg(theme.text)),
        ]));
    }
    if auth.stage == crate::app::ProviderAuthStage::PlanUsdInput {
        lines.push(Line::from(""));
        lines.push(Line::from(vec![
            Span::styled("$ ", Style::default().fg(theme.accent)),
            Span::styled(
                crate::terminal_text::sanitize_terminal_text(&auth.metadata_input),
                Style::default().fg(theme.text),
            ),
        ]));
    }
    if auth.stage == crate::app::ProviderAuthStage::PriceConfirmation {
        lines.push(Line::from(""));
        let cancel = if auth.selected_index == 0 {
            Style::default()
                .fg(theme.accent_foreground)
                .bg(theme.accent)
        } else {
            Style::default().fg(theme.text)
        };
        let confirm = if auth.selected_index == 1 {
            Style::default()
                .fg(theme.accent_foreground)
                .bg(theme.warning)
        } else {
            Style::default().fg(theme.text)
        };
        lines.push(Line::from(vec![
            Span::styled(
                if auth.selected_index == 0 {
                    "▸ Cancel "
                } else {
                    "  Cancel "
                },
                cancel,
            ),
            Span::raw("   "),
            Span::styled(
                if auth.selected_index == 1 {
                    "▸ Confirm actual USD "
                } else {
                    "  Confirm actual USD "
                },
                confirm,
            ),
        ]));
    }
    if let Some(error) = auth.error.as_deref() {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            crate::terminal_text::sanitize_terminal_text(error),
            Style::default().fg(theme.error),
        )));
    }
    lines.push(Line::from(""));
    lines.push(crate::tui::overlay::footer_hint(
        match auth.stage {
            crate::app::ProviderAuthStage::MethodPicker
            | crate::app::ProviderAuthStage::RegionPicker
            | crate::app::ProviderAuthStage::PlanPicker
            | crate::app::ProviderAuthStage::TermPicker => {
                "↑↓ choose · Enter continue · Esc cancel"
            }
            crate::app::ProviderAuthStage::SecretInput if auth.url.is_some() => {
                "Ctrl+Y copy/show URL · Enter continue · Esc cancel"
            }
            crate::app::ProviderAuthStage::SecretInput => "Enter continue · Esc cancel",
            crate::app::ProviderAuthStage::PlanUsdInput => {
                "Enter continue · decimal USD only · Esc cancel"
            }
            crate::app::ProviderAuthStage::PriceConfirmation => {
                "←→ choose · Enter confirm · Esc cancel"
            }
            crate::app::ProviderAuthStage::Failed => "Enter retry · Esc close",
            crate::app::ProviderAuthStage::Probing => "Testing one isolated request… · Esc cancel",
            crate::app::ProviderAuthStage::Starting if auth.bare => {
                "Enter continue without saving · Esc cancel"
            }
            _ if auth.url.is_some() => {
                "Ctrl+Y copy/show URL · Waiting for authorization… · Esc cancel"
            }
            _ => "Waiting for authorization… · Esc cancel",
        },
        theme.muted,
    ));
    frame.render_widget(Clear, popup);
    frame.render_widget(
        Paragraph::new(Text::from(lines))
            .block(crate::tui::overlay::standard_block(
                " Provider authentication ",
                theme.accent,
            ))
            .wrap(Wrap { trim: false }),
        popup,
    );
}

fn render_provider_setup_list(
    frame: &mut ratatui::Frame,
    area: Rect,
    state: &AppState,
    manager: &crate::app::ProviderManagerState,
) {
    let pw = 82.min(area.width.saturating_sub(4));
    let ph = 22.min(area.height.saturating_sub(2));
    let pa = centered_rect(pw, ph, area);
    let theme = palette(state);
    let filter = manager.provider_filter.to_ascii_lowercase();
    let visible = manager
        .providers
        .iter()
        .filter(|entry| crate::tui::input::provider_matches_filter(entry, &filter))
        .collect::<Vec<_>>();
    let selected = manager
        .selected_provider_idx
        .min(visible.len().saturating_sub(1));
    let working = manager
        .providers
        .iter()
        .filter(|entry| {
            state
                .provider_checks
                .get(&entry.id)
                .is_some_and(|status| status.working_model().is_some())
        })
        .count();
    let mut items = vec![
        ListItem::new(Span::styled(
            " Provider setup",
            Style::default()
                .fg(theme.strong)
                .add_modifier(Modifier::BOLD),
        )),
        ListItem::new(Span::styled(
            " Tests send one tiny isolated request; provider usage may apply.",
            Style::default().fg(theme.warning),
        )),
        ListItem::new(Line::from(vec![
            Span::styled("> ", Style::default().fg(theme.accent)),
            Span::styled(
                if manager.provider_filter.is_empty() {
                    "type to filter providers…"
                } else {
                    &manager.provider_filter
                },
                Style::default().fg(theme.text),
            ),
        ])),
        ListItem::new(Span::styled(
            format!("  {working} of {} working", manager.providers.len()),
            Style::default().fg(theme.muted),
        )),
        ListItem::new(""),
    ];
    let capacity = ph.saturating_sub(12).max(1) as usize;
    let start = selected.saturating_add(1).saturating_sub(capacity);
    for (index, entry) in visible.iter().enumerate().skip(start).take(capacity) {
        let is_selected = index == selected;
        let style = if is_selected {
            Style::default()
                .fg(theme.accent_foreground)
                .bg(theme.accent)
        } else {
            Style::default().fg(theme.text)
        };
        let (check, _) = provider_check_label(state.provider_checks.get(&entry.id), &theme);
        let label = format!(
            "{}{} · {} · {}",
            if is_selected { "▸ " } else { "  " },
            crate::terminal_text::sanitize_terminal_text(&entry.id),
            provider_credential_label(&entry.api_key_source),
            check
        );
        items.push(ListItem::new(Span::styled(
            pad_right(&label, pw.saturating_sub(2) as usize),
            style,
        )));
    }
    if visible.is_empty() {
        items.push(ListItem::new(Span::styled(
            if manager.providers.is_empty() {
                "  No providers configured. ⇧P templates · ⇧A custom"
            } else {
                "  No matching providers"
            },
            Style::default().fg(theme.muted),
        )));
    }
    items.push(ListItem::new(""));
    if let Some(error) = manager.error.as_deref() {
        items.push(ListItem::new(Span::styled(
            error,
            Style::default().fg(theme.error),
        )));
    }
    items.push(ListItem::new(crate::tui::overlay::footer_hint(
        "Enter details · ⇧T test · ⇧E edit · ⇧F finish",
        theme.muted,
    )));
    items.push(ListItem::new(crate::tui::overlay::footer_hint(
        "⇧P templates · ⇧O OpenAI · ⇧A custom",
        theme.muted,
    )));
    items.push(ListItem::new(crate::tui::overlay::footer_hint(
        "Esc close · ↑↓ move · PgUp/PgDn · Home/End",
        theme.muted,
    )));
    frame.render_widget(Clear, pa);
    frame.render_widget(
        List::new(items).block(crate::tui::overlay::plain_block(theme.accent)),
        pa,
    );
}

fn render_provider_setup_provider(
    frame: &mut ratatui::Frame,
    area: Rect,
    state: &AppState,
    manager: &crate::app::ProviderManagerState,
    provider: &str,
) {
    let pw = 76.min(area.width.saturating_sub(4));
    let ph = 16.min(area.height.saturating_sub(4));
    let pa = centered_rect(pw, ph, area);
    let theme = palette(state);
    let entry = manager.providers.iter().find(|entry| entry.id == provider);
    let (status, color) = provider_check_label(state.provider_checks.get(provider), &theme);
    let test_model = state
        .provider_checks
        .get(provider)
        .and_then(crate::provider_probe::ProviderCheckStatus::working_model)
        .map(str::to_owned)
        .or_else(|| {
            state
                .current_model
                .as_ref()
                .filter(|model| model.provider == provider)
                .map(|model| model.id.clone())
        })
        .or_else(|| entry.and_then(|entry| entry.configured_models.first().cloned()))
        .unwrap_or_else(|| "none configured".into());
    let endpoint = entry.map_or("", |entry| entry.base_url.as_str());
    let credential = entry.map_or_else(
        || "no credential".into(),
        |entry| provider_credential_label(&entry.api_key_source),
    );
    let lines = vec![
        Line::from(""),
        Line::from(Span::styled(
            format!(
                "Provider setup: {}",
                crate::terminal_text::sanitize_terminal_text(provider)
            ),
            Style::default()
                .fg(theme.strong)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(format!(
            "Endpoint: {}",
            truncate_middle_chars(
                &crate::terminal_text::sanitize_terminal_text(endpoint),
                pw.saturating_sub(12) as usize,
            )
        )),
        Line::from(format!("Credential: {credential}")),
        Line::from(format!(
            "Test model: {}",
            crate::terminal_text::sanitize_terminal_text(&test_model)
        )),
        Line::from(""),
        Line::from(Span::styled(
            format!("Status: {status}"),
            Style::default().fg(color),
        )),
        Line::from(""),
        crate::tui::overlay::footer_hint(
            if state.provider_check_running.as_deref() == Some(provider) {
                "Testing… Esc cancel"
            } else {
                "⇧T test provider · ⇧E edit settings/key · ⇧A add model"
            },
            theme.muted,
        ),
        crate::tui::overlay::footer_hint("⇧R refresh models · Esc checklist", theme.muted),
    ];
    frame.render_widget(Clear, pa);
    frame.render_widget(
        Paragraph::new(Text::from(lines)).block(crate::tui::overlay::plain_block(theme.accent)),
        pa,
    );
}

fn render_provider_setup_finish(
    frame: &mut ratatui::Frame,
    area: Rect,
    state: &AppState,
    manager: &crate::app::ProviderManagerState,
) {
    let pw = 72.min(area.width.saturating_sub(4));
    let ph = 16.min(area.height.saturating_sub(4));
    let pa = centered_rect(pw, ph, area);
    let theme = palette(state);
    let passing = manager
        .providers
        .iter()
        .filter_map(|entry| {
            state
                .provider_checks
                .get(&entry.id)
                .and_then(crate::provider_probe::ProviderCheckStatus::working_model)
                .map(|model| (entry.id.as_str(), model))
        })
        .collect::<Vec<_>>();
    let selected = manager
        .selected_model_idx
        .min(passing.len().saturating_sub(1));
    let mut items = vec![
        ListItem::new(Span::styled(
            " Choose a working default",
            Style::default()
                .fg(theme.strong)
                .add_modifier(Modifier::BOLD),
        )),
        ListItem::new(""),
    ];
    for (index, (provider, model)) in passing.iter().enumerate() {
        let is_selected = index == selected;
        let label = format!(
            "{}{} / {}",
            if is_selected { "▸ " } else { "  " },
            crate::terminal_text::sanitize_terminal_text(provider),
            crate::terminal_text::sanitize_terminal_text(model)
        );
        let style = if is_selected {
            Style::default()
                .fg(theme.accent_foreground)
                .bg(theme.accent)
        } else {
            Style::default().fg(theme.success)
        };
        items.push(ListItem::new(Span::styled(
            pad_right(&label, pw.saturating_sub(2) as usize),
            style,
        )));
    }
    items.push(ListItem::new(""));
    if manager.busy {
        items.push(ListItem::new(Span::styled(
            "Saving default…",
            Style::default().fg(theme.warning),
        )));
    } else if let Some(error) = manager.error.as_deref() {
        items.push(ListItem::new(Span::styled(
            error,
            Style::default().fg(theme.error),
        )));
    }
    items.push(ListItem::new(crate::tui::overlay::footer_hint(
        "Enter select and finish · Esc checklist · ↑↓ move",
        theme.muted,
    )));
    frame.render_widget(Clear, pa);
    frame.render_widget(
        List::new(items).block(crate::tui::overlay::plain_block(theme.accent)),
        pa,
    );
}

fn provider_check_label(
    status: Option<&crate::provider_probe::ProviderCheckStatus>,
    theme: &ThemePalette,
) -> (String, Color) {
    use crate::provider_probe::ProviderCheckStatus;
    match status {
        None => ("not checked".into(), theme.muted),
        Some(ProviderCheckStatus::Checking) => ("testing…".into(), theme.warning),
        Some(ProviderCheckStatus::Working { .. }) => ("working".into(), theme.success),
        Some(ProviderCheckStatus::MissingEnvironment { variable }) => {
            (format!("env {variable} missing"), theme.warning)
        }
        Some(ProviderCheckStatus::CredentialRejected) => {
            ("credential rejected (401)".into(), theme.error)
        }
        Some(ProviderCheckStatus::AccessDenied) => ("access denied (HTTP 403)".into(), theme.error),
        Some(ProviderCheckStatus::TimedOut) => ("timed out".into(), theme.warning),
        Some(ProviderCheckStatus::CannotConnect) => ("cannot connect".into(), theme.error),
        Some(ProviderCheckStatus::EndpointNotFound) => {
            ("endpoint not found (HTTP 404)".into(), theme.error)
        }
        Some(ProviderCheckStatus::RateLimited) => ("rate limited (HTTP 429)".into(), theme.warning),
        Some(ProviderCheckStatus::ProviderError {
            status: Some(status),
        }) => (format!("provider error (HTTP {status})"), theme.error),
        Some(ProviderCheckStatus::ProviderError { status: None }) => {
            ("provider request failed".into(), theme.error)
        }
        Some(ProviderCheckStatus::InvalidResponse) => {
            ("invalid or incomplete response".into(), theme.error)
        }
        Some(ProviderCheckStatus::NeedsModel) => ("needs a model".into(), theme.warning),
        Some(ProviderCheckStatus::AuthenticationRequired) => {
            ("authentication required".into(), theme.warning)
        }
    }
}

fn render_provider_list(
    frame: &mut ratatui::Frame,
    area: Rect,
    state: &AppState,
    manager: &crate::app::ProviderManagerState,
) {
    let pw = 74.min(area.width.saturating_sub(4));
    let ph = 20.min(area.height.saturating_sub(4));
    let pa = centered_rect(pw, ph, area);
    let theme = palette(state);
    let filter = manager.provider_filter.to_ascii_lowercase();
    let visible = manager
        .providers
        .iter()
        .filter(|entry| crate::tui::input::provider_matches_filter(entry, &filter))
        .collect::<Vec<_>>();
    let selected = manager
        .selected_provider_idx
        .min(visible.len().saturating_sub(1));
    let configured_count = manager
        .providers
        .iter()
        .filter(|entry| entry.configured)
        .count();
    let mut items = vec![
        ListItem::new(Span::styled(
            " Providers",
            Style::default()
                .fg(theme.strong)
                .add_modifier(Modifier::BOLD),
        )),
        ListItem::new(""),
        ListItem::new(Line::from(vec![
            Span::styled("> ", Style::default().fg(theme.accent)),
            Span::styled(
                if manager.provider_filter.is_empty() {
                    "type to filter…"
                } else {
                    &manager.provider_filter
                },
                Style::default().fg(theme.text),
            ),
        ])),
        ListItem::new(Span::styled(
            format!(
                "  {}/{} matches · 4 quick-connect routes · {} configured provider{}",
                if visible.is_empty() { 0 } else { selected + 1 },
                visible.len(),
                configured_count,
                if configured_count == 1 { "" } else { "s" }
            ),
            Style::default().fg(theme.muted),
        )),
        ListItem::new(""),
    ];
    let narrow_rows = pw < 64;
    let available_rows = ph.saturating_sub(12).max(1) as usize;
    let row_height = if narrow_rows { 2 } else { 1 };
    let capacity = (available_rows / row_height).max(1);
    let range =
        crate::tui::selection::ListViewport::default().visible(selected, visible.len(), capacity);
    for (index, entry) in visible
        .iter()
        .enumerate()
        .skip(range.start)
        .take(range.len())
    {
        let is_selected = index == selected;
        let is_current = state
            .current_model
            .as_ref()
            .is_some_and(|model| model.provider == entry.id);
        let style = if is_selected {
            Style::default()
                .fg(theme.accent_foreground)
                .bg(theme.accent)
        } else {
            Style::default().fg(theme.text)
        };
        let provider_name = crate::provider_connect::FirstClassProvider::for_id(&entry.id)
            .map_or(entry.id.as_str(), |provider| provider.display_name());
        let connection = if entry.connected {
            "connected"
        } else {
            "disconnected"
        };
        let label = format!(
            "{}{}",
            if is_selected { "▸ " } else { "  " },
            crate::terminal_text::sanitize_terminal_text(provider_name),
        );
        let description = format!(
            "{} · {}{}",
            connection,
            if entry.configured {
                model_count_label(entry.configured_models.len())
            } else {
                "not configured".into()
            },
            if is_current { " · current" } else { "" }
        );
        let row_width = pw.saturating_sub(2) as usize;
        let row = crate::tui::selection::layout_row(
            &label,
            &description,
            row_width.saturating_sub(1),
            narrow_rows,
        );
        if row.stacked {
            items.push(ListItem::new(Span::styled(
                pad_right(&row.label, row_width),
                style,
            )));
            items.push(ListItem::new(Span::styled(
                pad_right(&row.description, row_width),
                style,
            )));
        } else {
            items.push(ListItem::new(Span::styled(
                pad_right(
                    &format!("{}{}{}", row.label, row.gap, row.description),
                    row_width,
                ),
                style,
            )));
        }
    }
    if visible.is_empty() {
        items.push(ListItem::new(Span::styled(
            if manager.providers.is_empty() {
                "  No providers configured. ⇧P templates · ⇧A custom"
            } else {
                "  No matching providers"
            },
            Style::default().fg(theme.muted),
        )));
    }
    items.push(ListItem::new(""));
    if manager.busy {
        items.push(ListItem::new(Span::styled(
            "Saving provider changes…",
            Style::default().fg(theme.warning),
        )));
    } else if let Some(error) = manager.error.as_deref() {
        items.push(ListItem::new(Span::styled(
            error,
            Style::default().fg(theme.error),
        )));
    }
    items.push(ListItem::new(crate::tui::overlay::footer_hint(
        "Enter connect/models · ⇧L reconnect · ⇧P templates",
        theme.muted,
    )));
    items.push(ListItem::new(crate::tui::overlay::footer_hint(
        "⇧A custom · ⇧E edit · ⇧D delete · ⇧R refresh",
        theme.muted,
    )));
    items.push(ListItem::new(crate::tui::overlay::footer_hint(
        "Esc close · ↑↓ wrap · PgUp/PgDn · Home/End",
        theme.muted,
    )));
    frame.render_widget(Clear, pa);
    frame.render_widget(
        List::new(items).block(crate::tui::overlay::plain_block(theme.accent)),
        pa,
    );
}

fn render_provider_templates(
    frame: &mut ratatui::Frame,
    area: Rect,
    manager: &crate::app::ProviderManagerState,
    return_to: crate::app::ProviderTemplateReturn,
    theme: &ThemePalette,
) {
    let pw = 82.min(area.width.saturating_sub(4));
    let ph = 22.min(area.height.saturating_sub(2));
    let pa = centered_rect(pw, ph, area);
    let visible = crate::tui::input::filtered_provider_templates(manager);
    let selected = manager
        .selected_template_idx
        .min(visible.len().saturating_sub(1));
    let ready = crate::provider_templates::ALL
        .iter()
        .filter(|template| {
            matches!(
                template.availability,
                crate::provider_templates::Availability::Ready(_)
            )
        })
        .count();
    let mut items = vec![
        ListItem::new(Span::styled(
            " Provider templates",
            Style::default()
                .fg(theme.strong)
                .add_modifier(Modifier::BOLD),
        )),
        ListItem::new(Span::styled(
            " Select a compatible template to review before saving.",
            Style::default().fg(theme.muted),
        )),
        ListItem::new(Line::from(vec![
            Span::styled("> ", Style::default().fg(theme.accent)),
            Span::styled(
                if manager.template_filter.is_empty() {
                    "type to filter names, aliases, or key env…"
                } else {
                    &manager.template_filter
                },
                Style::default().fg(theme.text),
            ),
        ])),
        ListItem::new(Span::styled(
            format!(
                "  {ready} ready · {} need integration",
                crate::provider_templates::ALL.len().saturating_sub(ready)
            ),
            Style::default().fg(theme.muted),
        )),
        ListItem::new(""),
    ];
    let capacity = ph.saturating_sub(11).max(1) as usize;
    let start = selected.saturating_add(1).saturating_sub(capacity);
    for (index, template) in visible.iter().enumerate().skip(start).take(capacity) {
        let is_selected = index == selected;
        let configured = manager
            .providers
            .iter()
            .any(|entry| entry.id == template.provider_id);
        let status = if configured {
            "configured"
        } else {
            template.availability.label()
        };
        let raw = format!(
            "{}{} · {}",
            if is_selected { "▸ " } else { "  " },
            crate::terminal_text::sanitize_terminal_text(template.display_name),
            status
        );
        let label = truncate_middle_chars(&raw, pw.saturating_sub(2) as usize);
        let style = if is_selected {
            Style::default()
                .fg(theme.accent_foreground)
                .bg(theme.accent)
        } else if configured {
            Style::default().fg(theme.success)
        } else if template.is_installable() {
            Style::default().fg(theme.text)
        } else {
            Style::default().fg(theme.warning)
        };
        items.push(ListItem::new(Span::styled(
            pad_right(&label, pw.saturating_sub(2) as usize),
            style,
        )));
    }
    if visible.is_empty() {
        items.push(ListItem::new(Span::styled(
            "  No matching provider templates",
            Style::default().fg(theme.muted),
        )));
    }
    items.push(ListItem::new(""));
    if let Some(error) = manager.error.as_deref() {
        items.push(ListItem::new(Span::styled(
            truncate_middle_chars(error, pw.saturating_sub(2) as usize),
            Style::default().fg(theme.error),
        )));
    }
    items.push(ListItem::new(crate::tui::overlay::footer_hint(
        "Enter review · ↑↓ move · PgUp/PgDn · Home/End",
        theme.muted,
    )));
    items.push(ListItem::new(crate::tui::overlay::footer_hint(
        match return_to {
            crate::app::ProviderTemplateReturn::Providers => {
                "Esc providers · unavailable rows show requirements"
            }
            crate::app::ProviderTemplateReturn::SetupProviders => {
                "Esc setup · unavailable rows show requirements"
            }
        },
        theme.muted,
    )));
    frame.render_widget(Clear, pa);
    frame.render_widget(
        List::new(items).block(crate::tui::overlay::plain_block(theme.accent)),
        pa,
    );
}

fn render_provider_models(
    frame: &mut ratatui::Frame,
    area: Rect,
    state: &AppState,
    manager: &crate::app::ProviderManagerState,
    provider: &str,
) {
    let pw = 76.min(area.width.saturating_sub(4));
    let ph = 22.min(area.height.saturating_sub(2));
    let pa = centered_rect(pw, ph, area);
    let theme = palette(state);
    let entry = manager.providers.iter().find(|entry| entry.id == provider);
    let filter = manager.model_filter.to_ascii_lowercase();
    let visible = state
        .model_list
        .iter()
        .filter(|model| model.provider == provider)
        .filter(|model| crate::tui::input::model_matches_filter(model, &filter))
        .collect::<Vec<_>>();
    let selected = manager
        .selected_model_idx
        .min(visible.len().saturating_sub(1));
    let endpoint = entry.map_or("", |entry| entry.base_url.as_str());
    let credential = entry.map_or("none".into(), |entry| {
        provider_credential_label(&entry.api_key_source)
    });
    let catalog = state
        .model_catalog_provider_status
        .get(provider)
        .map(String::as_str)
        .unwrap_or(if state.model_catalog_refreshing {
            "refreshing"
        } else {
            "configured only"
        });
    let mut items = vec![
        ListItem::new(Span::styled(
            format!(
                " Provider: {}",
                crate::terminal_text::sanitize_terminal_text(provider)
            ),
            Style::default()
                .fg(theme.strong)
                .add_modifier(Modifier::BOLD),
        )),
        ListItem::new(Span::styled(
            format!(
                " Endpoint: {}",
                truncate_middle_chars(
                    &crate::terminal_text::sanitize_terminal_text(endpoint),
                    pw.saturating_sub(13) as usize
                )
            ),
            Style::default().fg(theme.muted),
        )),
        ListItem::new(Span::styled(
            format!(
                " Credential: {credential} · {}",
                crate::terminal_text::sanitize_terminal_text(catalog)
            ),
            Style::default().fg(theme.muted),
        )),
        ListItem::new(""),
        ListItem::new(Line::from(vec![
            Span::styled("> ", Style::default().fg(theme.accent)),
            Span::styled(
                if manager.model_filter.is_empty() {
                    "type to filter models…"
                } else {
                    &manager.model_filter
                },
                Style::default().fg(theme.text),
            ),
        ])),
        ListItem::new(""),
    ];
    let capacity = ph.saturating_sub(12).max(1) as usize;
    let start = selected.saturating_add(1).saturating_sub(capacity);
    for (index, model) in visible.iter().enumerate().skip(start).take(capacity) {
        let is_selected = index == selected;
        let is_current = state.current_model.as_ref() == Some(*model);
        let configured = entry.is_some_and(|entry| entry.configured_models.contains(&model.id));
        let style = if is_selected {
            Style::default()
                .fg(theme.accent_foreground)
                .bg(theme.accent)
        } else {
            Style::default().fg(theme.text)
        };
        let label = format!(
            "{}{}{}{}",
            if is_selected { "▸ " } else { "  " },
            crate::terminal_text::sanitize_terminal_text(&model.display_name),
            if state.model_is_configured_only(model) {
                " · configured only"
            } else if configured {
                " · configured"
            } else {
                " · available"
            },
            if is_current { " · current" } else { "" }
        );
        items.push(ListItem::new(Span::styled(
            pad_right(&label, pw.saturating_sub(2) as usize),
            style,
        )));
    }
    if visible.is_empty() {
        items.push(ListItem::new(Span::styled(
            "  No matching models. ⇧A add model",
            Style::default().fg(theme.muted),
        )));
    }
    items.push(ListItem::new(""));
    if manager.busy {
        items.push(ListItem::new(Span::styled(
            "Saving provider changes…",
            Style::default().fg(theme.warning),
        )));
    } else if let Some(error) = manager.error.as_deref() {
        items.push(ListItem::new(Span::styled(
            error,
            Style::default().fg(theme.error),
        )));
    }
    items.push(ListItem::new(crate::tui::overlay::footer_hint(
        "Enter select · ⇧A add model · ⇧E edit/add · ⇧C cache",
        theme.muted,
    )));
    items.push(ListItem::new(crate::tui::overlay::footer_hint(
        "⇧S settings · ⇧R refresh · ⇧D delete provider · Esc providers",
        theme.muted,
    )));
    frame.render_widget(Clear, pa);
    frame.render_widget(
        List::new(items).block(crate::tui::overlay::plain_block(theme.accent)),
        pa,
    );
}

fn render_provider_delete_confirmation(
    frame: &mut ratatui::Frame,
    area: Rect,
    manager: &crate::app::ProviderManagerState,
    confirmation: &crate::app::ProviderDeleteConfirmation,
    theme: &ThemePalette,
) {
    let pw = 68.min(area.width.saturating_sub(4));
    let ph = 12.min(area.height.saturating_sub(4));
    let pa = centered_rect(pw, ph, area);
    let replacement = confirmation.replacement.as_ref().map_or_else(
        || "Current model will not change".to_string(),
        |model| format!("Switch to {}/{}", model.provider, model.id),
    );
    let key_line = if confirmation.provider == "openai-codex" {
        "ca will attempt OpenAI token revocation, then delete the local Codex cache."
    } else if matches!(confirmation.provider.as_str(), "mimo" | "deepseek") {
        "The saved credential is deleted locally; this does not revoke its upstream API key."
    } else if confirmation.removes_keychain {
        "The saved credential will also be deleted."
    } else {
        "No saved credential is attached to this provider."
    };
    let cancel_style = if !confirmation.confirm_selected {
        Style::default()
            .fg(theme.accent_foreground)
            .bg(theme.accent)
    } else {
        Style::default().fg(theme.text)
    };
    let delete_style = if confirmation.confirm_selected {
        Style::default()
            .fg(theme.accent_foreground)
            .bg(theme.approval_deny)
    } else {
        Style::default().fg(theme.error)
    };
    let configured_models = match confirmation.configured_model_count {
        1 => "1 configured model".to_string(),
        count => format!("{count} configured models"),
    };
    let lines = vec![
        Line::from(""),
        Line::from(Span::styled(
            format!("Delete provider {}?", confirmation.provider),
            Style::default()
                .fg(theme.strong)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(format!(
            "Removes {configured_models} and provider-scoped settings."
        )),
        Line::from(key_line),
        Line::from(replacement),
        Line::from(""),
        Line::from(vec![
            Span::styled("  Cancel  ", cancel_style),
            Span::raw("    "),
            Span::styled("  Delete  ", delete_style),
        ]),
        Line::from(""),
        crate::tui::overlay::footer_hint(
            if manager.busy {
                "Deleting provider…"
            } else {
                "←→ choose · Enter confirm · Esc cancel"
            },
            theme.muted,
        ),
    ];
    frame.render_widget(Clear, pa);
    frame.render_widget(
        Paragraph::new(Text::from(lines)).block(crate::tui::overlay::standard_block(
            " Delete provider ",
            theme.approval_deny,
        )),
        pa,
    );
}

fn provider_credential_label(source: &crate::config::ProviderApiKeySource) -> String {
    match source {
        crate::config::ProviderApiKeySource::ApplicationDefaultCredentials => {
            "Application Default Credentials".into()
        }
        crate::config::ProviderApiKeySource::None => "no credential".into(),
        crate::config::ProviderApiKeySource::Environment(environment) => {
            format!("env {environment}")
        }
        crate::config::ProviderApiKeySource::Keychain => "saved credential".into(),
        crate::config::ProviderApiKeySource::Hidden => "credential configured".into(),
    }
}

fn model_count_label(count: usize) -> String {
    format!("{count} {}", if count == 1 { "model" } else { "models" })
}

fn compact_token_count(tokens: u64) -> String {
    if tokens >= 1_000 {
        format!("{}K", tokens / 1_000)
    } else {
        tokens.to_string()
    }
}

fn workspace_basename(cwd: &str) -> String {
    std::path::Path::new(cwd)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| cwd.to_string())
}

fn context_meter(state: &AppState) -> Option<String> {
    let window = state.current_context_window_tokens?;
    if window == 0 {
        return None;
    }
    Some(format!(
        "{}/{}",
        compact_token_count(state.current_context_tokens),
        compact_token_count(window)
    ))
}

fn auto_compact_countdown(state: &AppState, width: u16) -> Option<(String, StatuslineTone)> {
    if width < 40 {
        return None;
    }
    let remaining = crate::context::auto_compact_tokens_remaining(
        state.current_context_tokens,
        state.current_auto_compact_threshold,
    )?;
    let tone = if remaining == 0
        || state
            .current_auto_compact_threshold
            .is_some_and(|threshold| remaining.saturating_mul(10) <= threshold)
    {
        StatuslineTone::Warning
    } else {
        StatuslineTone::Muted
    };
    let label = if remaining == 0 {
        "compact due".to_string()
    } else if width < 72 {
        format!("{} left", compact_token_count(remaining))
    } else {
        format!("compact in {}", compact_token_count(remaining))
    };
    Some((label, tone))
}

fn prompt_cache_indicator(state: &AppState, width: u16) -> Option<(String, StatuslineTone)> {
    if width < 48 {
        return None;
    }
    let life = state.prompt_cache_life.get()?;
    match life.temperature {
        crate::prompt_cache_warm::Temperature::Unknown => None,
        crate::prompt_cache_warm::Temperature::Cold => {
            Some(("cache cold".into(), StatuslineTone::Warning))
        }
        crate::prompt_cache_warm::Temperature::Warm => {
            let minutes = crate::prompt_cache_warm::cache_minutes_remaining(life.remaining);
            let tone = if minutes == 0 {
                StatuslineTone::Warning
            } else {
                StatuslineTone::Muted
            };
            let label = if width < 72 {
                if minutes == 0 {
                    "cache <1m".into()
                } else {
                    format!("cache {minutes}m")
                }
            } else if minutes == 0 {
                "cache warm, expires in <1 min".into()
            } else {
                format!("cache warm, expires in {minutes} min")
            };
            Some((label, tone))
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StatuslineTone {
    Muted,
    Warning,
    Error,
}

struct StatuslineText {
    text: String,
    tone: StatuslineTone,
}

fn context_percent_tone(percent: u16) -> StatuslineTone {
    if percent >= 95 {
        StatuslineTone::Error
    } else if percent >= 80 {
        StatuslineTone::Warning
    } else {
        StatuslineTone::Muted
    }
}

fn statusline_tone_color(tone: StatuslineTone, theme: &ThemePalette) -> Color {
    match tone {
        StatuslineTone::Muted => theme.muted,
        StatuslineTone::Warning => theme.warning,
        StatuslineTone::Error => theme.error,
    }
}

fn push_identity(parts: &mut Vec<(String, StatuslineTone)>, text: String, tone: StatuslineTone) {
    let text = crate::terminal_text::sanitize_terminal_text(&text);
    if !text.is_empty() {
        parts.push((text, tone));
    }
}

fn identity_segments(state: &AppState, width: u16) -> Vec<(String, StatuslineTone)> {
    let mut parts = Vec::new();
    let workspace = workspace_basename(&state.cwd);
    if !workspace.is_empty() {
        push_identity(&mut parts, workspace, StatuslineTone::Muted);
    }
    let model = state
        .current_model
        .as_ref()
        .map(|model| model.display_name.as_str())
        .unwrap_or("auto");
    let model = state
        .reasoning_effort
        .map_or_else(|| model.to_string(), |effort| format!("{model} ({effort})"));
    push_identity(&mut parts, format!("model {model}"), StatuslineTone::Muted);
    if let Some(context) = context_meter(state) {
        push_identity(&mut parts, context, StatuslineTone::Muted);
    }
    if let Some((text, tone)) = auto_compact_countdown(state, width) {
        push_identity(&mut parts, text, tone);
    }
    if let Some((text, tone)) = prompt_cache_indicator(state, width) {
        push_identity(&mut parts, text, tone);
    }
    if state.turn_lifecycle.phase == crate::activity::ActivityPhase::Paused {
        push_identity(
            &mut parts,
            state
                .status_message
                .as_deref()
                .filter(|message| message.starts_with("Paused"))
                .unwrap_or("Paused")
                .to_string(),
            StatuslineTone::Muted,
        );
    } else {
        match state.approval {
            crate::app::ApprovalMode::Allowlist => {}
            crate::app::ApprovalMode::AutoReview => {
                push_identity(&mut parts, "auto-review".into(), StatuslineTone::Muted);
            }
            crate::app::ApprovalMode::RunEverything => {
                push_identity(&mut parts, "yolo".into(), StatuslineTone::Muted);
            }
        }
    }
    for field in &state.statusline_fields {
        let value = match field {
            crate::ui_settings::StatusField::Model
            | crate::ui_settings::StatusField::Workspace
            | crate::ui_settings::StatusField::SendHint
            | crate::ui_settings::StatusField::HistoryHint
            | crate::ui_settings::StatusField::CommandsHint => None,
            _ => statusline_field_value(state, field, false),
        };
        if let Some(value) = value {
            push_identity(&mut parts, value.text, value.tone);
        }
    }
    for detail in identity_operational_details(state) {
        push_identity(&mut parts, detail, StatuslineTone::Muted);
    }
    parts
}

fn identity_operational_details(state: &AppState) -> Vec<String> {
    let mut details = Vec::new();
    if !state.run_capabilities.session_persistence
        && !matches!(state.active_profile, crate::runtime::ActiveProfile::Bare)
    {
        details.push("no session".into());
    }
    if let Some(goal) = state.goal_state.as_ref() {
        let status = if state.goal_evaluating {
            "evaluating"
        } else {
            goal.status.label()
        };
        let mut detail = format!(
            "goal {} {}/{}",
            status, goal.continuations, goal.limits.max_continuations
        );
        let condition = goal_footer_condition(&goal.condition);
        if !condition.is_empty() {
            detail.push(' ');
            detail.push_str(&condition);
        }
        details.push(detail);
    }
    if let Some(run) = state
        .workflow_run
        .as_ref()
        .filter(|run| !run.status.is_terminal())
    {
        let step = run
            .current_step
            .as_deref()
            .map_or_else(String::new, |step| format!(" · {step}"));
        details.push(format!("workflow {}{step}", run.status.label()));
    }
    if let Some(record) = state.attached_worktree.as_ref() {
        details.push(format!("wt {}", record.label));
    }
    if let Some(run) = state
        .multi_run_manager
        .as_ref()
        .and_then(|manager| manager.run.as_ref())
        .or(state.multi_run_stashed.as_ref())
        .filter(|run| run.status != crate::multi_run::MultiRunStatus::Complete)
    {
        details.push(format!("multi-run {}", run.status.label()));
    }
    if let Some(status) = crate::outbound_redaction::status_line() {
        details.push(status);
    }
    details
}

fn render_identity(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    if area.height == 0 || area.width == 0 {
        return;
    }
    let theme = palette(state);
    let segments = identity_segments(state, area.width);
    let full = segments
        .iter()
        .map(|(text, _)| text.as_str())
        .collect::<Vec<_>>()
        .join(" · ");
    let shown = crate::tui::selection::truncate_cells(&full, area.width as usize);
    let line = if shown == full {
        let mut spans = Vec::with_capacity(segments.len().saturating_mul(2));
        for (index, (text, tone)) in segments.into_iter().enumerate() {
            if index > 0 {
                spans.push(Span::styled(" · ", Style::default().fg(theme.muted)));
            }
            spans.push(Span::styled(
                text,
                Style::default().fg(statusline_tone_color(tone, &theme)),
            ));
        }
        Line::from(spans)
    } else {
        Line::from(Span::styled(shown, Style::default().fg(theme.muted)))
    };
    frame.render_widget(Paragraph::new(line), area);
}

fn running_key_line(state: &AppState) -> Option<String> {
    let queue_binding = state
        .keymap
        .display_binding(crate::keymap::KeyAction::QueueInput);
    let steer_binding = state
        .keymap
        .display_binding(crate::keymap::KeyAction::SaveOrSteer);
    if state.hook_running
        || state.attachment_resolution_busy
        || state.review_in_flight
        || state.foreground_job.is_some()
        || (state.turn_lifecycle.is_active()
            && (state.interaction.is_some() || state.approval_queue.is_active()))
    {
        Some("Esc stop · Ctrl+C stop".to_string())
    } else if state.input_queue.editing_id.is_some() {
        if state.turn_lifecycle.is_active() {
            Some(format!(
                "Esc stop · Enter send now · {queue_binding} save to queue"
            ))
        } else {
            Some(format!("Enter send now · {queue_binding} save to queue"))
        }
    } else if state.turn_lifecycle.is_active() {
        let mode = state.busy_submit_mode.label();
        if state.input.trim().is_empty() && !state.input_queue.is_empty() {
            Some(format!("Esc stop · {mode} · Alt+S · Enter send now"))
        } else {
            Some(format!(
                "Esc stop · {mode} · Alt+S · Enter {mode} · {steer_binding} send now"
            ))
        }
    } else if !state.input_queue.is_empty() {
        Some(format!(
            "{} edit latest · /queue view all",
            state
                .keymap
                .display_binding(crate::keymap::KeyAction::EditLastQueued)
        ))
    } else {
        None
    }
}

fn newline_key_line() -> &'static str {
    if shift_enter_newline_hint_advertised() {
        "Enter send · Shift+Enter newline · Ctrl+J newline"
    } else {
        "Enter send · Ctrl+J newline"
    }
}

fn scrollback_key_line(state: &AppState) -> String {
    if state.interaction_parked {
        "Tab question · ↑↓ select · ←→ fold · Enter open · Alt+Q quote".into()
    } else {
        "↑↓ select · ←→ fold · Enter open · Alt+Q quote · Tab composer".into()
    }
}

fn question_key_line(state: &AppState) -> Option<String> {
    let interaction = state.interaction.as_ref()?;
    if state.interaction_parked {
        return None;
    }
    if interaction.parks_on_escape() {
        Some("Tab choice · Enter submit · Esc park".into())
    } else {
        Some("Enter submit · Esc cancel".into())
    }
}

fn key_line(state: &AppState) -> String {
    if state.slash_palette_open || state.file_picker_open || state.composer_ui.path_completion.open
    {
        return "↑↓ select · Tab complete · Enter choose · Esc dismiss".into();
    }
    if state.transcript_link_mode.is_some() {
        return "type hint · c copy · o/Enter open · Esc cancel".into();
    }
    if state.composer_focus == crate::app::ComposerFocus::Scrollback {
        return scrollback_key_line(state);
    }
    if let Some(question) = question_key_line(state) {
        return question;
    }
    if let Some(editor) = state.approval_queue.command_editor() {
        return if editor.saving {
            "Checking command… · Esc cancel".into()
        } else {
            "Ctrl+S save · Enter newline · Esc cancel".into()
        };
    }
    if state.approval_queue.current().is_some() {
        if state
            .approval_queue
            .yolo_confirm_pending(std::time::Instant::now())
        {
            return crate::app::YOLO_CONFIRM_PROMPT.into();
        }
        let rows = crate::app::approval_rows(state);
        if let Some(action) = rows
            .get(state.approval_queue.selected_index(&rows))
            .copied()
        {
            return format!(
                "Enter confirm “{}” · ↑↓ select · 1-{} pick · Esc deny",
                action.label(),
                rows.len()
            );
        }
    }
    if let Some(message) = state
        .status_message
        .as_deref()
        .filter(|message| message.contains("Press Esc"))
    {
        return crate::terminal_text::sanitize_terminal_text(message);
    }
    if let Some(running) = running_key_line(state) {
        return running;
    }
    if !state.input.trim().is_empty() {
        return newline_key_line().into();
    }
    "/ commands · Ctrl+\\ dashboard · ↑ history".into()
}

fn scroll_suffix(state: &AppState) -> String {
    let offset = state.transcript_scroll.bottom_offset();
    if offset == 0 {
        return String::new();
    }
    let unseen = state.transcript_scroll.unseen_messages;
    if unseen == 0 {
        format!("{offset} rows up · Ctrl+End")
    } else {
        format!("{offset} rows up · {unseen} new · Ctrl+End")
    }
}

fn render_key_row(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    if area.height == 0 || area.width == 0 {
        return;
    }
    let theme = palette(state);
    let left = key_line(state);
    let suffix = scroll_suffix(state);
    let width = area.width as usize;
    let suffix_width = unicode_width::UnicodeWidthStr::width(suffix.as_str());
    let left_width = unicode_width::UnicodeWidthStr::width(left.as_str());
    let show_suffix = !suffix.is_empty() && left_width + 2 + suffix_width <= width;
    let budget = if show_suffix {
        width.saturating_sub(suffix_width + 2)
    } else {
        width
    };
    let left = crate::tui::selection::truncate_cells(&left, budget);
    frame.render_widget(
        Paragraph::new(Span::styled(left, Style::default().fg(theme.muted))),
        area,
    );
    if show_suffix {
        frame.render_widget(
            Paragraph::new(Span::styled(
                suffix.clone(),
                Style::default().fg(theme.accent),
            ))
            .alignment(Alignment::Right),
            Rect::new(
                area.right().saturating_sub(suffix_width as u16),
                area.y,
                suffix_width as u16,
                1,
            ),
        );
    }
}

const GOAL_CONDITION_CELLS: usize = 48;

fn goal_footer_condition(condition: &str) -> String {
    let sanitized = crate::terminal_text::sanitize_terminal_text(condition);
    let collapsed = sanitized.split_whitespace().collect::<Vec<_>>().join(" ");
    crate::tui::selection::truncate_cells(&collapsed, GOAL_CONDITION_CELLS)
}

#[derive(Clone, Copy)]
enum ExplorationCallRef<'a> {
    Complete(&'a ToolCall),
    Partial(&'a PartialToolCall),
}

impl<'a> ExplorationCallRef<'a> {
    fn id(self) -> Option<&'a str> {
        match self {
            Self::Complete(call) => Some(&call.id),
            Self::Partial(call) => call.id.as_deref(),
        }
    }

    fn name(self) -> Option<&'a str> {
        match self {
            Self::Complete(call) => Some(&call.name),
            Self::Partial(call) => call.name.as_deref(),
        }
    }

    fn arguments(self) -> &'a str {
        match self {
            Self::Complete(call) => &call.arguments,
            Self::Partial(call) => &call.arguments,
        }
    }

    fn is_active(self) -> bool {
        match self {
            Self::Complete(call) => {
                matches!(call.status, ToolStatus::Pending | ToolStatus::Running)
            }
            Self::Partial(_) => true,
        }
    }

    fn is_error(self) -> bool {
        matches!(self, Self::Complete(call) if call.status == ToolStatus::Error)
    }
}

pub(crate) struct ExplorationGroup<'a> {
    pub(crate) key: TranscriptBlockKey,
    calls: Vec<ExplorationCallRef<'a>>,
}

impl ExplorationGroup<'_> {
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.calls.len()
    }
}

fn is_exploration_tool(name: &str) -> bool {
    crate::agent::registry::ToolRegistry::builtins().presentation(name)
        == crate::agent::registry::ToolPresentation::Exploration
}

fn activity_tool_kind(name: &str) -> Option<crate::agent::registry::ToolActivityKind> {
    match crate::agent::registry::ToolRegistry::builtins().presentation(name) {
        crate::agent::registry::ToolPresentation::Activity(kind) => Some(kind),
        crate::agent::registry::ToolPresentation::Ordinary
        | crate::agent::registry::ToolPresentation::Exploration => None,
    }
}

#[derive(Clone, Copy)]
enum ActivityCallRef<'a> {
    Complete(&'a ToolCall),
    Partial(&'a PartialToolCall),
}

impl<'a> ActivityCallRef<'a> {
    fn id(self) -> Option<&'a str> {
        match self {
            Self::Complete(call) => Some(&call.id),
            Self::Partial(call) => call.id.as_deref(),
        }
    }

    fn name(self) -> Option<&'a str> {
        match self {
            Self::Complete(call) => Some(&call.name),
            Self::Partial(call) => call.name.as_deref(),
        }
    }

    fn kind(self) -> Option<crate::agent::registry::ToolActivityKind> {
        self.name().and_then(activity_tool_kind)
    }

    fn is_active(self) -> bool {
        match self {
            Self::Complete(call) => {
                matches!(call.status, ToolStatus::Pending | ToolStatus::Running)
            }
            Self::Partial(_) => true,
        }
    }

    fn is_error(self) -> bool {
        matches!(self, Self::Complete(call) if call.status == ToolStatus::Error)
    }
}

pub(crate) struct ActivityGroup<'a> {
    pub(crate) key: TranscriptBlockKey,
    calls: Vec<ActivityCallRef<'a>>,
}

impl ActivityGroup<'_> {
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.calls.len()
    }
}

fn finish_activity_group<'a>(
    current: &mut Vec<ActivityCallRef<'a>>,
    groups: &mut Vec<ActivityGroup<'a>>,
) {
    let Some(first_id) = current.first().and_then(|call| call.id()) else {
        current.clear();
        return;
    };
    if current.len() >= 2 {
        if let Some(key) = TranscriptBlockKey::tool_calls(first_id) {
            groups.push(ActivityGroup {
                key,
                calls: std::mem::take(current),
            });
            return;
        }
    }
    current.clear();
}

fn collect_activity_call<'a>(
    call: ActivityCallRef<'a>,
    current: &mut Vec<ActivityCallRef<'a>>,
    groups: &mut Vec<ActivityGroup<'a>>,
) {
    if call.id().is_some_and(|id| !id.is_empty()) && call.kind().is_some() {
        current.push(call);
    } else {
        finish_activity_group(current, groups);
    }
}

pub(crate) fn activity_groups(state: &AppState) -> Vec<ActivityGroup<'_>> {
    let mut groups = Vec::new();
    let mut current = Vec::new();
    let mut current_turn = None;
    let mut annotations = std::collections::HashMap::new();
    for annotation in &state.transcript_annotations {
        annotations
            .entry(annotation.message_timestamp)
            .or_insert(annotation.turn_id);
    }
    for message in &state.messages {
        if current.is_empty() {
            current_turn = None;
        }
        let message_turn = annotations.get(&message.timestamp).copied();
        if !current.is_empty()
            && current_turn
                .zip(message_turn)
                .is_some_and(|(current, next)| current != next)
        {
            finish_activity_group(&mut current, &mut groups);
            current_turn = None;
        }
        match message.role {
            Role::User => {
                finish_activity_group(&mut current, &mut groups);
                current_turn = None;
            }
            Role::Assistant => {
                if !message.content.trim().is_empty()
                    || message
                        .thinking
                        .as_deref()
                        .is_some_and(|thinking| !thinking.trim().is_empty())
                {
                    finish_activity_group(&mut current, &mut groups);
                    current_turn = None;
                }
                current_turn = current_turn.or(message_turn);
                if let Some(calls) = &message.tool_calls {
                    for call in calls {
                        collect_activity_call(
                            ActivityCallRef::Complete(call),
                            &mut current,
                            &mut groups,
                        );
                    }
                }
            }
            Role::System | Role::Tool => {}
        }
    }
    if let Some(streaming) = &state.streaming {
        if !current.is_empty()
            && current_turn
                .zip(state.active_agent_turn_id)
                .is_some_and(|(current, next)| current != next)
        {
            finish_activity_group(&mut current, &mut groups);
        }
        if !streaming.content.trim().is_empty()
            || streaming
                .thinking
                .as_deref()
                .is_some_and(|thinking| !thinking.trim().is_empty())
        {
            finish_activity_group(&mut current, &mut groups);
        }
        for call in &streaming.tool_calls {
            collect_activity_call(ActivityCallRef::Partial(call), &mut current, &mut groups);
        }
    }
    finish_activity_group(&mut current, &mut groups);
    groups
}

fn activity_group_starting_with<'a>(
    groups: &'a [ActivityGroup<'a>],
    id: &str,
) -> Option<&'a ActivityGroup<'a>> {
    groups.iter().find(|group| {
        matches!(
            &group.key,
            TranscriptBlockKey::ToolCalls { first_call_id } if first_call_id == id
        )
    })
}

fn activity_call_belongs_to_group(groups: &[ActivityGroup<'_>], id: &str) -> bool {
    groups.iter().any(|group| {
        group
            .calls
            .iter()
            .any(|call| call.id().is_some_and(|call_id| call_id == id))
    })
}

fn finish_exploration_group<'a>(
    current: &mut Vec<ExplorationCallRef<'a>>,
    groups: &mut Vec<ExplorationGroup<'a>>,
) {
    let Some(first_id) = current.first().and_then(|call| call.id()) else {
        current.clear();
        return;
    };
    if let Some(key) = TranscriptBlockKey::tool_calls(first_id) {
        groups.push(ExplorationGroup {
            key,
            calls: std::mem::take(current),
        });
    } else {
        current.clear();
    }
}

fn collect_exploration_call<'a>(
    call: ExplorationCallRef<'a>,
    current: &mut Vec<ExplorationCallRef<'a>>,
    groups: &mut Vec<ExplorationGroup<'a>>,
) {
    if call.id().is_some_and(|id| !id.is_empty()) && call.name().is_some_and(is_exploration_tool) {
        current.push(call);
    } else {
        finish_exploration_group(current, groups);
    }
}

pub(crate) fn exploration_groups(state: &AppState) -> Vec<ExplorationGroup<'_>> {
    let mut groups = Vec::new();
    let mut current = Vec::new();
    for message in &state.messages {
        match message.role {
            Role::User => finish_exploration_group(&mut current, &mut groups),
            Role::Assistant => {
                if !message.content.trim().is_empty()
                    || message
                        .thinking
                        .as_deref()
                        .is_some_and(|thinking| !thinking.trim().is_empty())
                {
                    finish_exploration_group(&mut current, &mut groups);
                }
                if let Some(calls) = &message.tool_calls {
                    for call in calls {
                        collect_exploration_call(
                            ExplorationCallRef::Complete(call),
                            &mut current,
                            &mut groups,
                        );
                    }
                }
            }
            Role::System | Role::Tool => {}
        }
    }
    if let Some(streaming) = &state.streaming {
        if !streaming.content.trim().is_empty()
            || streaming
                .thinking
                .as_deref()
                .is_some_and(|thinking| !thinking.trim().is_empty())
        {
            finish_exploration_group(&mut current, &mut groups);
        }
        for call in &streaming.tool_calls {
            collect_exploration_call(ExplorationCallRef::Partial(call), &mut current, &mut groups);
        }
    }
    finish_exploration_group(&mut current, &mut groups);
    groups
}

fn group_starting_with<'a>(
    groups: &'a [ExplorationGroup<'a>],
    id: &str,
) -> Option<&'a ExplorationGroup<'a>> {
    groups.iter().find(|group| {
        matches!(
            &group.key,
            TranscriptBlockKey::ToolCalls { first_call_id } if first_call_id == id
        )
    })
}

fn ordinary_tool_block_key(call: &ToolCall) -> Option<TranscriptBlockKey> {
    let output = call.output.as_deref()?;
    let safe_output = crate::terminal_text::sanitize_terminal_text(output);
    if (call.name == "send_message" && safe_output.starts_with("[SEND_MESSAGE] "))
        || safe_output.starts_with("@@ ")
    {
        None
    } else {
        TranscriptBlockKey::tool_calls(&call.id)
    }
}

fn identical_spawn_failure_run(calls: &[ToolCall], start: usize) -> Option<&[ToolCall]> {
    let first = calls.get(start)?;
    if first.name != "spawn_agent" || first.status != ToolStatus::Error {
        return None;
    }
    let output = first.output.as_deref()?;
    let length = calls[start..]
        .iter()
        .take_while(|call| {
            call.name == "spawn_agent"
                && call.status == ToolStatus::Error
                && call.output.as_deref() == Some(output)
        })
        .count();
    (length > 1).then(|| &calls[start..start + length])
}

fn spawn_failure_task_summary(call: &ToolCall) -> String {
    let safe_arguments = crate::terminal_text::sanitize_terminal_text(&call.arguments);
    serde_json::from_str::<serde_json::Value>(&safe_arguments)
        .ok()
        .and_then(|value| value.get("task")?.as_str().map(str::to_string))
        .filter(|task| !task.is_empty())
        .map_or_else(|| truncate(&safe_arguments, 72), |task| truncate(&task, 72))
}

pub(crate) fn latest_expandable_block_key(state: &AppState) -> Option<TranscriptBlockKey> {
    let groups = exploration_groups(state);
    let activity = activity_groups(state);
    let mut latest = None;
    for message in &state.messages {
        if let Some(calls) = &message.tool_calls {
            let mut index = 0;
            while index < calls.len() {
                if let Some(group) = identical_spawn_failure_run(calls, index) {
                    latest = TranscriptBlockKey::tool_calls(&group[0].id);
                    index += group.len();
                    continue;
                }
                let call = &calls[index];
                if let Some(group) = activity_group_starting_with(&activity, &call.id) {
                    latest = Some(group.key.clone());
                } else if activity_call_belongs_to_group(&activity, &call.id) {
                    // The group's stable key is owned by its first call.
                } else if let Some(group) = group_starting_with(&groups, &call.id) {
                    latest = Some(group.key.clone());
                } else if !is_exploration_tool(&call.name) {
                    if let Some(key) = ordinary_tool_block_key(call) {
                        latest = Some(key);
                    }
                }
                index += 1;
            }
        }
    }
    if let Some(streaming) = &state.streaming {
        for call in &streaming.tool_calls {
            if let Some(id) = call.id.as_deref() {
                if let Some(group) = activity_group_starting_with(&activity, id) {
                    latest = Some(group.key.clone());
                } else if activity_call_belongs_to_group(&activity, id) {
                    // The group's stable key is owned by its first call.
                } else if let Some(group) = group_starting_with(&groups, id) {
                    latest = Some(group.key.clone());
                }
            }
        }
    }
    latest
}

fn exploration_action_summary(call: ExplorationCallRef<'_>) -> String {
    let name = crate::terminal_text::sanitize_terminal_text(call.name().unwrap_or("tool"));
    let arguments = crate::terminal_text::sanitize_terminal_text(call.arguments());
    let details = serde_json::from_str::<serde_json::Value>(&arguments)
        .ok()
        .and_then(|value| {
            let object = value.as_object()?;
            let mut selected = Vec::new();
            for field in ["path", "relative_path", "query", "pattern", "url", "server"] {
                if let Some(value) = object.get(field).and_then(serde_json::Value::as_str) {
                    if !value.is_empty() && !selected.contains(&value) {
                        selected.push(value);
                    }
                }
            }
            (!selected.is_empty()).then(|| selected.join(" · "))
        })
        .unwrap_or(arguments);
    if details.is_empty() || details == "{}" {
        name
    } else {
        format!("{name} {}", truncate(&details, 72))
    }
}

fn render_exploration_group(
    lines: &mut Vec<Line<'static>>,
    group: &ExplorationGroup<'_>,
    width: u16,
    expanded: bool,
    state: &AppState,
) {
    let theme = &palette(state);
    let clock = motion_clock(state);
    let screen_reader = state.screen_reader;
    let cwd = state.cwd.as_str();
    let (label, icon, style) = if group.calls.iter().any(|call| call.is_active()) {
        (
            "Exploring…",
            if screen_reader {
                "running"
            } else {
                working_mark(clock.reduced_motion)
            },
            Style::default().fg(theme.state_working),
        )
    } else if group.calls.iter().any(|call| call.is_error()) {
        (
            "Explored with errors",
            if screen_reader { "failed" } else { "✗" },
            Style::default().fg(theme.error),
        )
    } else {
        (
            "Explored",
            if screen_reader { "accepted" } else { "✓" },
            Style::default().fg(theme.success),
        )
    };
    lines.push(Line::from(vec![
        Span::raw("  "),
        Span::styled(
            format!("{icon} {label}"),
            style.add_modifier(Modifier::BOLD),
        ),
    ]));
    if expanded {
        for call in &group.calls {
            match call {
                ExplorationCallRef::Complete(call) => render_tool_call(
                    lines,
                    call,
                    ToolCallPaint {
                        area_width: width,
                        expanded: true,
                        semantic: None,
                        theme,
                        clock,
                        screen_reader,
                        cwd,
                        activity_note: None,
                    },
                ),
                ExplorationCallRef::Partial(call) => render_partial_tool_call(
                    lines,
                    call,
                    theme,
                    screen_reader,
                    clock.reduced_motion,
                ),
            }
        }
    } else {
        for call in group.calls.iter().take(12) {
            lines.push(Line::from(Span::styled(
                format!("    {}", exploration_action_summary(*call)),
                Style::default().fg(theme.muted),
            )));
            if let ExplorationCallRef::Complete(complete) = call {
                push_tool_lock_wait(lines, complete, state);
            }
        }
        if group.calls.len() > 12 {
            lines.push(Line::from(Span::styled(
                format!("    +{} more", group.calls.len() - 12),
                Style::default()
                    .fg(theme.muted)
                    .add_modifier(Modifier::ITALIC),
            )));
        }
    }
}

#[derive(Debug, Clone)]
struct ActivityHeaderLine {
    line_index: usize,
    key: TranscriptBlockKey,
    left: u16,
    width: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActivityFileKind {
    Created,
    Edited,
    Deleted,
    Changed,
    CreatedDirectory,
}

fn activity_group_summary(group: &ActivityGroup<'_>) -> String {
    let file_calls = group
        .calls
        .iter()
        .filter(|call| call.kind() == Some(crate::agent::registry::ToolActivityKind::File));
    let files = file_calls.clone().count();
    let file_active = file_calls.clone().any(|call| call.is_active());
    let command_calls = group
        .calls
        .iter()
        .filter(|call| call.kind() == Some(crate::agent::registry::ToolActivityKind::Command));
    let commands = command_calls.clone().count();
    let command_active = command_calls.clone().any(|call| call.is_active());
    let active = group.calls.iter().any(|call| call.is_active());
    let error = group.calls.iter().any(|call| call.is_error());
    let file_phrase = (files > 0).then(|| {
        if file_active {
            if files == 1 {
                "Editing a file".to_string()
            } else {
                format!("Editing {files} files")
            }
        } else if files == 1 {
            "Edited 1 file".to_string()
        } else {
            format!("Edited {files} files")
        }
    });
    let command_phrase = (commands > 0).then(|| {
        if command_active {
            if commands == 1 {
                "running a command".to_string()
            } else {
                format!("running {commands} commands")
            }
        } else if commands == 1 {
            "ran a command".to_string()
        } else {
            format!("ran {commands} commands")
        }
    });
    let mut summary = match (file_phrase, command_phrase) {
        (Some(files), Some(commands)) => format!("{files}, {commands}"),
        (Some(files), None) => files,
        (None, Some(commands)) => {
            let mut characters = commands.chars();
            characters
                .next()
                .map(|first| first.to_uppercase().collect::<String>() + characters.as_str())
                .unwrap_or_default()
        }
        (None, None) => "Activity".into(),
    };
    if error {
        summary.push_str(" with errors");
    }
    if active {
        summary.push('…');
    }
    summary
}

fn activity_header_style(group: &ActivityGroup<'_>, palette: ThemePalette) -> Style {
    let color = if group.calls.iter().any(|call| call.is_error()) {
        palette.error
    } else if group.calls.iter().any(|call| call.is_active()) {
        palette.warning
    } else {
        palette.accent
    };
    Style::default().fg(color).add_modifier(Modifier::BOLD)
}

fn activity_file_path_from_arguments(arguments: &str) -> Option<std::path::PathBuf> {
    serde_json::from_str::<serde_json::Value>(arguments)
        .ok()?
        .get("path")?
        .as_str()
        .filter(|path| !path.is_empty())
        .map(std::path::PathBuf::from)
}

fn restored_activity_file_kind(call: &ToolCall) -> ActivityFileKind {
    match call.name.as_str() {
        "edit_file" | "hashline_edit" | "apply_patch" => ActivityFileKind::Edited,
        "delete_file" => ActivityFileKind::Deleted,
        "create_directory" => ActivityFileKind::CreatedDirectory,
        "write_file" => {
            let output = call
                .output
                .as_deref()
                .map(crate::terminal_text::sanitize_terminal_text)
                .unwrap_or_default();
            if output.contains("(Created,") {
                ActivityFileKind::Created
            } else if output.contains("(Modified,") {
                ActivityFileKind::Edited
            } else {
                ActivityFileKind::Changed
            }
        }
        _ => ActivityFileKind::Changed,
    }
}

fn activity_file_details(
    state: &AppState,
    call: ActivityCallRef<'_>,
) -> (ActivityFileKind, std::path::PathBuf) {
    match call {
        ActivityCallRef::Complete(call) => {
            if let Some(presentation) = state.file_activity_presentations.get(&call.id) {
                let kind = match presentation.kind {
                    crate::app::FileActivityKind::Created => ActivityFileKind::Created,
                    crate::app::FileActivityKind::Edited => ActivityFileKind::Edited,
                    crate::app::FileActivityKind::Deleted => ActivityFileKind::Deleted,
                    crate::app::FileActivityKind::Changed => ActivityFileKind::Changed,
                };
                return (kind, presentation.path.clone());
            }
            (
                restored_activity_file_kind(call),
                activity_file_path_from_arguments(&call.arguments).unwrap_or_default(),
            )
        }
        ActivityCallRef::Partial(call) => {
            let kind = match call.name.as_deref() {
                Some("edit_file" | "hashline_edit" | "apply_patch") => ActivityFileKind::Edited,
                Some("delete_file") => ActivityFileKind::Deleted,
                Some("create_directory") => ActivityFileKind::CreatedDirectory,
                _ => ActivityFileKind::Changed,
            };
            (
                kind,
                activity_file_path_from_arguments(&call.arguments).unwrap_or_default(),
            )
        }
    }
}

fn activity_display_path(state: &AppState, path: &std::path::Path) -> String {
    let displayed = if path.is_absolute() {
        path.strip_prefix(std::path::Path::new(&state.cwd))
            .ok()
            .filter(|relative| !relative.as_os_str().is_empty())
            .unwrap_or(path)
    } else {
        path
    };
    let text = displayed.to_string_lossy();
    let text = if text.is_empty() {
        "unknown path"
    } else {
        &text
    };
    crate::terminal_text::sanitize_terminal_text(text)
}

fn activity_file_verb(kind: ActivityFileKind, active: bool, error: bool) -> &'static str {
    match (error, active, kind) {
        (true, _, ActivityFileKind::Created) => "Failed to create",
        (true, _, ActivityFileKind::Edited) => "Failed to edit",
        (true, _, ActivityFileKind::Deleted) => "Failed to delete",
        (true, _, ActivityFileKind::CreatedDirectory) => "Failed to create directory",
        (true, _, ActivityFileKind::Changed) => "Failed to change",
        (false, true, ActivityFileKind::Created) => "Creating",
        (false, true, ActivityFileKind::Edited) => "Editing",
        (false, true, ActivityFileKind::Deleted) => "Deleting",
        (false, true, ActivityFileKind::CreatedDirectory) => "Creating directory",
        (false, true, ActivityFileKind::Changed) => "Changing",
        (false, false, ActivityFileKind::Created) => "Created",
        (false, false, ActivityFileKind::Edited) => "Edited",
        (false, false, ActivityFileKind::Deleted) => "Deleted",
        (false, false, ActivityFileKind::CreatedDirectory) => "Created directory",
        (false, false, ActivityFileKind::Changed) => "Changed",
    }
}

fn push_activity_file_rows(
    lines: &mut Vec<Line<'static>>,
    state: &AppState,
    call: ActivityCallRef<'_>,
    width: u16,
    theme: &ThemePalette,
) {
    let (kind, path) = activity_file_details(state, call);
    let verb = activity_file_verb(kind, call.is_active(), call.is_error());
    let path = activity_display_path(state, &path);
    let prefix = format!("    ✎ {verb} ");
    let prefix_width = unicode_width::UnicodeWidthStr::width(prefix.as_str());
    let available = usize::from(width).saturating_sub(prefix_width);
    if available == 0 {
        lines.push(Line::from(Span::styled(
            crate::tui::selection::truncate_cells(&format!("{prefix}{path}"), usize::from(width)),
            Style::default().fg(theme.muted),
        )));
        return;
    }
    for (index, fragment) in crate::tui::output_layout::wrap_cells(&path, available)
        .into_iter()
        .enumerate()
    {
        lines.push(Line::from(vec![
            Span::styled(
                if index == 0 {
                    prefix.clone()
                } else {
                    " ".repeat(prefix_width)
                },
                Style::default().fg(theme.muted),
            ),
            Span::styled(
                fragment,
                Style::default()
                    .fg(theme.link)
                    .add_modifier(Modifier::UNDERLINED),
            ),
        ]));
    }
}

fn activity_command_text(arguments: &str) -> String {
    let command = serde_json::from_str::<serde_json::Value>(arguments)
        .ok()
        .and_then(|value| value.get("command")?.as_str().map(str::to_string))
        .filter(|command| !command.is_empty())
        .unwrap_or_else(|| arguments.to_string());
    crate::terminal_text::sanitize_terminal_text(&command)
}

fn push_activity_command_rows(
    lines: &mut Vec<Line<'static>>,
    call: ActivityCallRef<'_>,
    width: u16,
    theme: &ThemePalette,
    activity_note: Option<&str>,
) {
    let (arguments, active, error) = match call {
        ActivityCallRef::Complete(call) => (
            &call.arguments,
            matches!(call.status, ToolStatus::Pending | ToolStatus::Running),
            call.status == ToolStatus::Error,
        ),
        ActivityCallRef::Partial(call) => (&call.arguments, true, false),
    };
    let mut label = if error {
        "Command failed".to_string()
    } else if active {
        "Running command…".to_string()
    } else {
        "Ran command".to_string()
    };
    if let Some(note) = activity_note {
        label.push_str(" · ");
        label.push_str(note);
    }
    lines.push(Line::from(Span::styled(
        crate::tui::selection::truncate_cells(&format!("    ▣ {label}"), usize::from(width)),
        Style::default().fg(theme.muted),
    )));
    let command = activity_command_text(arguments);
    let indent = "      ";
    let available = usize::from(width).saturating_sub(indent.len()).max(1);
    for fragment in crate::tui::output_layout::wrap_cells(&command, available) {
        lines.push(Line::from(vec![
            Span::raw(indent),
            Span::styled(fragment, Style::default().fg(theme.muted)),
        ]));
    }
}

fn render_activity_group(
    lines: &mut Vec<Line<'static>>,
    headers: &mut Vec<ActivityHeaderLine>,
    state: &AppState,
    group: &ActivityGroup<'_>,
    width: u16,
    expanded: bool,
) {
    let style_theme = palette(state);
    let style = activity_header_style(group, style_theme);
    let icon = if group.calls.iter().any(|call| call.is_error()) {
        if state.screen_reader {
            "failed"
        } else {
            "✗"
        }
    } else if group.calls.iter().any(|call| call.is_active()) {
        if state.screen_reader {
            "running"
        } else {
            working_mark(state.reduced_motion)
        }
    } else if group
        .calls
        .iter()
        .any(|call| call.kind() == Some(crate::agent::registry::ToolActivityKind::File))
    {
        "✎"
    } else {
        "▣"
    };
    let chevron = if expanded { '▾' } else { '▸' };
    let fixed = unicode_width::UnicodeWidthStr::width(format!("  [ {icon}  {chevron} ]").as_str());
    let mut summary_text = activity_group_summary(group);
    if let Some(note) = activity_group_output_note(state, group) {
        summary_text.push_str(" · ");
        summary_text.push_str(&note);
    }
    let summary = crate::tui::selection::truncate_cells(
        &summary_text,
        usize::from(width).saturating_sub(fixed),
    );
    let header = format!("[ {icon} {summary} {chevron} ]");
    let header_width =
        unicode_width::UnicodeWidthStr::width(header.as_str()).min(usize::from(u16::MAX)) as u16;
    headers.push(ActivityHeaderLine {
        line_index: lines.len(),
        key: group.key.clone(),
        left: 2,
        width: header_width,
    });
    lines.push(Line::from(vec![
        Span::raw("  "),
        Span::styled(header, style),
    ]));
    if !expanded {
        for call in &group.calls {
            push_activity_lock_wait(lines, state, *call);
        }
        return;
    }
    for call in &group.calls {
        match call.kind() {
            Some(crate::agent::registry::ToolActivityKind::File) => {
                push_activity_file_rows(lines, state, *call, width, &style_theme);
            }
            Some(crate::agent::registry::ToolActivityKind::Command) => {
                let note = activity_call_output_note(state, *call);
                push_activity_command_rows(lines, *call, width, &style_theme, note.as_deref());
            }
            None => continue,
        }
        push_activity_lock_wait(lines, state, *call);
        if let ActivityCallRef::Complete(call) = call {
            if let Some(output) = call.output.as_deref() {
                render_tool_output(
                    lines,
                    &call.name,
                    output,
                    width,
                    true,
                    state.command_presentations.get(&call.id),
                    &palette(state),
                );
            }
        }
    }
}

fn render_partial_tool_call(
    lines: &mut Vec<Line<'static>>,
    call: &PartialToolCall,
    theme: &ThemePalette,
    screen_reader: bool,
    reduced_motion: bool,
) {
    let Some(name) = call.name.as_deref() else {
        return;
    };
    let mark = if screen_reader {
        "running"
    } else {
        working_mark(reduced_motion)
    };
    lines.push(Line::from(vec![
        Span::raw("  "),
        Span::styled(format!("{mark} "), Style::default().fg(theme.state_working)),
        Span::styled(
            crate::terminal_text::sanitize_terminal_text(tool_display_name(name)),
            Style::default().fg(theme.muted),
        ),
        Span::styled(
            format!(
                " {}",
                truncate(&tool_display_arguments(name, &call.arguments), 60,)
            ),
            Style::default().fg(theme.muted),
        ),
    ]));
}

fn tool_display_name(name: &str) -> &str {
    if name == "browser_exec" {
        "browser"
    } else {
        name
    }
}

fn tool_display_arguments(name: &str, arguments: &str) -> String {
    if name == "browser_exec" {
        if let Some(label) = crate::browser_exec::step_label_from_arguments(arguments) {
            return crate::terminal_text::sanitize_terminal_text(&label);
        }
    }
    if name == "browser_vault" {
        return crate::terminal_text::sanitize_terminal_text(
            &arguments.replace("password", "secret"),
        );
    }
    crate::terminal_text::sanitize_terminal_text(&crate::outbound_redaction::display_text(
        arguments,
    ))
}

fn tool_output_is_denial(output: &str) -> bool {
    let lower = output.to_ascii_lowercase();
    lower.contains("denied by user") || lower.contains("tool denied")
}

fn tool_screen_reader_word(status: &ToolStatus, output: Option<&str>) -> &'static str {
    match status {
        ToolStatus::Pending => "pending",
        ToolStatus::Running => "running",
        ToolStatus::Done => "accepted",
        ToolStatus::Error => {
            if output.is_some_and(tool_output_is_denial) {
                "denied"
            } else {
                "failed"
            }
        }
    }
}

fn screen_reader_line(state: &AppState, selected: bool, text: &str, word: &str) -> String {
    if !state.screen_reader {
        return text.to_string();
    }
    let body = if selected {
        crate::ui_settings::screen_reader_selection(text)
    } else {
        text.to_string()
    };
    format!("{body} · {word}")
}

fn approval_choice_word(action: crate::app::ApprovalAction) -> &'static str {
    if action.is_allow() {
        "accepted"
    } else {
        "denied"
    }
}

const STILL_WORKING: char = '●';

#[derive(Clone, Copy)]
struct MotionClock {
    now: chrono::DateTime<chrono::Utc>,
    reduced_motion: bool,
}

fn motion_clock(state: &AppState) -> MotionClock {
    MotionClock {
        now: state.agent_activity_now,
        reduced_motion: state.reduced_motion,
    }
}

fn working_mark(reduced_motion: bool) -> &'static str {
    if reduced_motion {
        "●"
    } else {
        "⟳"
    }
}

fn running_spinner_glyph(now: chrono::DateTime<chrono::Utc>, reduced_motion: bool) -> char {
    if reduced_motion {
        STILL_WORKING
    } else {
        const FRAMES: [char; 4] = ['⠋', '⠙', '⠹', '⠸'];
        let index = ((now.timestamp_subsec_millis() / 180) % FRAMES.len() as u32) as usize;
        FRAMES[index]
    }
}

fn tool_elapsed_label(call: &ToolCall, now: chrono::DateTime<chrono::Utc>) -> Option<String> {
    if call.status != ToolStatus::Running {
        return None;
    }
    let started = call.started_at?;
    let seconds = (now - started).num_seconds().max(0) as u64;
    Some(format_agent_elapsed(seconds))
}

struct ToolCallPaint<'a> {
    area_width: u16,
    expanded: bool,
    semantic: Option<&'a crate::command_output::SemanticPresentation>,
    theme: &'a ThemePalette,
    clock: MotionClock,
    screen_reader: bool,
    cwd: &'a str,
    activity_note: Option<String>,
}

fn push_activity_lock_wait(
    lines: &mut Vec<Line<'static>>,
    state: &AppState,
    call: ActivityCallRef<'_>,
) {
    let ActivityCallRef::Complete(complete) = call else {
        return;
    };
    push_tool_lock_wait(lines, complete, state);
}

fn push_tool_lock_wait(lines: &mut Vec<Line<'static>>, call: &ToolCall, state: &AppState) {
    push_lock_wait_status(
        lines,
        call,
        &state.cwd,
        motion_clock(state).now,
        &palette(state),
    );
}

fn running_job_activity_note(state: &AppState, call: &ToolCall) -> Option<String> {
    if call.status != ToolStatus::Running {
        return None;
    }
    let job = if call.name == "await_job" {
        let id = serde_json::from_str::<serde_json::Value>(&call.arguments)
            .ok()?
            .get("job_id")?
            .as_str()?
            .to_owned();
        state.job_list.iter().find(|job| job.id.to_string() == id)?
    } else if call.name == "run_command" {
        let id = state.foreground_job?;
        state.job_list.iter().find(|job| job.id == id)?
    } else {
        return None;
    };
    job.output_activity_note()
}

fn activity_call_output_note(state: &AppState, call: ActivityCallRef<'_>) -> Option<String> {
    match call {
        ActivityCallRef::Complete(call) => running_job_activity_note(state, call),
        ActivityCallRef::Partial(call) => {
            if call.name.as_deref() != Some("run_command") {
                return None;
            }
            let id = state.foreground_job?;
            state
                .job_list
                .iter()
                .find(|job| job.id == id && !job.status.is_terminal())?
                .output_activity_note()
        }
    }
}

fn activity_group_output_note(state: &AppState, group: &ActivityGroup<'_>) -> Option<String> {
    group
        .calls
        .iter()
        .find_map(|call| activity_call_output_note(state, *call))
}

fn render_tool_call(lines: &mut Vec<Line<'static>>, call: &ToolCall, paint: ToolCallPaint<'_>) {
    let ToolCallPaint {
        area_width,
        expanded,
        semantic,
        theme,
        clock,
        screen_reader,
        cwd,
        activity_note,
    } = paint;
    if matches!(
        call.name.as_str(),
        "propose_plan" | "edit_plan" | "configure_agent_graph"
    ) && call.status == ToolStatus::Done
        && !expanded
    {
        let mark = if screen_reader { "accepted" } else { "✓" };
        lines.push(Line::from(Span::styled(
            if call.name == "configure_agent_graph" {
                format!("  {mark} Task graph configured")
            } else {
                format!("  {mark} Plan updated")
            },
            Style::default().fg(theme.accent),
        )));
        return;
    }
    let (icon, style) = if screen_reader {
        let style = match &call.status {
            ToolStatus::Done => Style::default().fg(theme.success),
            ToolStatus::Error => Style::default().fg(theme.error),
            ToolStatus::Running => Style::default().fg(theme.state_working),
            ToolStatus::Pending => Style::default().fg(theme.muted),
        };
        (
            tool_screen_reader_word(&call.status, call.output.as_deref()).to_string(),
            style,
        )
    } else {
        match call.status {
            ToolStatus::Done => ("✓".to_string(), Style::default().fg(theme.success)),
            ToolStatus::Error => ("✗".to_string(), Style::default().fg(theme.error)),
            ToolStatus::Running => (
                running_spinner_glyph(clock.now, clock.reduced_motion).to_string(),
                Style::default().fg(theme.state_working),
            ),
            ToolStatus::Pending => ("⋯".to_string(), Style::default().fg(theme.muted)),
        }
    };
    let mut spans = vec![
        Span::raw("  "),
        Span::styled(format!("{icon} "), style),
        Span::styled(
            crate::terminal_text::sanitize_terminal_text(tool_display_name(&call.name)),
            Style::default()
                .fg(theme.muted)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!(
                " {}",
                truncate(&tool_display_arguments(&call.name, &call.arguments), 60,)
            ),
            Style::default().fg(theme.muted),
        ),
    ];
    if let Some(elapsed) = tool_elapsed_label(call, clock.now) {
        spans.push(Span::styled(
            format!(" · {elapsed}"),
            Style::default().fg(theme.state_working),
        ));
    }
    if let Some(note) = activity_note.as_deref() {
        spans.push(Span::styled(
            format!(" · {note}"),
            Style::default().fg(theme.state_working),
        ));
    }
    lines.push(Line::from(spans));
    push_lock_wait_status(lines, call, cwd, clock.now, theme);
    let Some(output) = &call.output else {
        return;
    };
    render_tool_output(
        lines, &call.name, output, area_width, expanded, semantic, theme,
    );
}

fn push_lock_wait_status(
    lines: &mut Vec<Line<'static>>,
    call: &ToolCall,
    cwd: &str,
    now: chrono::DateTime<chrono::Utc>,
    theme: &ThemePalette,
) {
    if call.status != ToolStatus::Running {
        return;
    }
    let now_ms = now.timestamp_millis();
    for wait in crate::path_lock::live_waits() {
        if crate::path_lock::wait_matches_call(&wait, &call.id, &call.name, &call.arguments) {
            lines.push(Line::from(Span::styled(
                format!(
                    "    {}",
                    crate::path_lock::live_wait_label(&wait, now_ms, cwd)
                ),
                Style::default().fg(theme.state_working),
            )));
        }
    }
}

fn render_identical_spawn_failure_group(
    lines: &mut Vec<Line<'static>>,
    calls: &[ToolCall],
    area_width: u16,
    expanded: bool,
    theme: &ThemePalette,
    screen_reader: bool,
) {
    let Some(first) = calls.first() else {
        return;
    };
    let mark = if screen_reader { "failed" } else { "✗" };
    lines.push(Line::from(vec![
        Span::raw("  "),
        Span::styled(format!("{mark} "), Style::default().fg(theme.error)),
        Span::styled("spawn_agent", Style::default().fg(theme.accent)),
        Span::styled(
            format!(
                " ×{} identical failures{}",
                calls.len(),
                if expanded { "" } else { " · ctrl+o details" }
            ),
            Style::default().fg(theme.muted),
        ),
    ]));
    if expanded {
        for (index, call) in calls.iter().enumerate() {
            lines.push(Line::from(Span::styled(
                format!("    {}. {}", index + 1, spawn_failure_task_summary(call)),
                Style::default().fg(theme.muted),
            )));
        }
    }
    if let Some(output) = first.output.as_deref() {
        render_tool_output(
            lines,
            &first.name,
            output,
            area_width,
            expanded,
            None,
            theme,
        );
    }
}

fn render_tool_output(
    lines: &mut Vec<Line<'static>>,
    tool_name: &str,
    output: &str,
    area_width: u16,
    expanded: bool,
    semantic: Option<&crate::command_output::SemanticPresentation>,
    theme: &ThemePalette,
) {
    let display_output = if expanded {
        semantic
            .map(|presentation| presentation.raw.as_str())
            .filter(|raw| !raw.is_empty())
            .unwrap_or(output)
    } else {
        semantic.map_or(output, |presentation| presentation.collapsed.as_str())
    };
    let display_with_timing = match crate::jobs::timing_comparison_line(output) {
        Some(line) if !display_output.contains(line) => format!("{display_output}\n{line}"),
        _ => display_output.to_string(),
    };
    let safe_output = crate::terminal_text::sanitize_terminal_text(&display_with_timing);
    if tool_name == "send_message" && safe_output.starts_with("[SEND_MESSAGE] ") {
        lines.push(Line::from(Span::styled(
            format!("  … {}", &safe_output[15..]),
            Style::default()
                .fg(theme.muted)
                .add_modifier(Modifier::ITALIC),
        )));
    } else if safe_output.starts_with("@@ ") {
        render_diff_lines_expanded(&safe_output, area_width, lines, theme, expanded);
        lines.push(Line::from(""));
    } else {
        let width = area_width.saturating_sub(8) as usize;
        if width < 2 {
            lines.push(Line::from(Span::styled(
                crate::tui::selection::truncate_cells(
                    &safe_output.replace(['\n', '\t'], " "),
                    area_width as usize,
                ),
                Style::default().fg(theme.muted).add_modifier(Modifier::DIM),
            )));
            return;
        }
        let content_width = width.saturating_sub(2);
        let layout =
            crate::tui::output_layout::layout_tool_output(&safe_output, content_width, expanded);
        let border = "─".repeat(width);

        lines.push(Line::from(Span::styled(
            format!("    ┌{border}┐"),
            Style::default().fg(theme.tool_frame),
        )));
        for row in &layout.rows {
            push_tool_output_card_row(lines, row, content_width, theme);
        }
        if !expanded && layout.omitted_source_lines > 0 {
            push_tool_output_marker(
                lines,
                &format!(
                    "… ({} more source lines) ctrl+o to expand",
                    layout.omitted_source_lines
                ),
                content_width,
                theme,
            );
        } else if expanded && layout.total_source_lines > 20 {
            push_tool_output_marker(
                lines,
                &format!(
                    "({} source lines total) ctrl+o to collapse",
                    layout.total_source_lines
                ),
                content_width,
                theme,
            );
        }
        lines.push(Line::from(Span::styled(
            format!("    └{border}┘"),
            Style::default().fg(theme.tool_frame),
        )));
    }
}

fn push_tool_output_card_row(
    lines: &mut Vec<Line<'static>>,
    row: &crate::tui::output_layout::ToolOutputRow,
    content_width: usize,
    theme: &ThemePalette,
) {
    let used = unicode_width::UnicodeWidthStr::width(row.text.as_str());
    let padding = " ".repeat(content_width.saturating_sub(used));
    let style = match row.kind {
        crate::tui::output_layout::ToolOutputRowKind::Plain
        | crate::tui::output_layout::ToolOutputRowKind::TableRow => {
            Style::default().fg(theme.muted).add_modifier(Modifier::DIM)
        }
        crate::tui::output_layout::ToolOutputRowKind::TableHeader => Style::default()
            .fg(theme.accent)
            .add_modifier(Modifier::BOLD),
        crate::tui::output_layout::ToolOutputRowKind::TableDivider => {
            Style::default().fg(theme.muted)
        }
    };
    lines.push(Line::from(vec![
        Span::styled("    │ ", Style::default().fg(theme.tool_frame)),
        Span::styled(row.text.clone(), style),
        Span::raw(padding),
        Span::styled(" │", Style::default().fg(theme.tool_frame)),
    ]));
}

fn push_tool_output_marker(
    lines: &mut Vec<Line<'static>>,
    marker: &str,
    content_width: usize,
    theme: &ThemePalette,
) {
    let marker = crate::tui::selection::truncate_cells(marker, content_width);
    let padding = " ".repeat(
        content_width.saturating_sub(unicode_width::UnicodeWidthStr::width(marker.as_str())),
    );
    lines.push(Line::from(vec![
        Span::styled("    │ ", Style::default().fg(theme.tool_frame)),
        Span::styled(marker, Style::default().fg(theme.muted)),
        Span::raw(padding),
        Span::styled(" │", Style::default().fg(theme.tool_frame)),
    ]));
}

#[derive(Debug, Clone)]
struct ConversationContent {
    lines: Vec<Line<'static>>,
    activity_headers: Vec<ActivityHeaderLine>,
    user_prompt_cards: Vec<UserPromptCardSpan>,
    links: Vec<crate::markdown::MarkdownLink>,
    omitted_earlier: usize,
    selectable: Vec<crate::tui::transcript::SelectableBlock>,
}

fn remember_block(
    blocks: &mut Vec<crate::tui::transcript::SelectableBlock>,
    lines: &[Line<'static>],
    start: usize,
    kind: crate::tui::transcript::SelectableKind,
    text: &str,
) {
    if start >= lines.len() {
        return;
    }
    let rendered = lines[start..]
        .iter()
        .map(|line| {
            line.spans
                .iter()
                .map(|span| span.content.as_ref())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join(" ");
    let source = if text.trim().is_empty() {
        rendered
    } else {
        text.to_string()
    };
    let collapsed = source.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return;
    }
    blocks.push(crate::tui::transcript::SelectableBlock {
        kind,
        first_line: start,
        text: collapsed,
    });
}

fn highlight_selection(
    state: &AppState,
    lines: &mut [Line<'static>],
    blocks: &[crate::tui::transcript::SelectableBlock],
) {
    if state.composer_focus != crate::app::ComposerFocus::Scrollback {
        return;
    }
    let Some(block) = blocks.get(state.transcript_selection) else {
        return;
    };
    let Some(line) = lines.get_mut(block.first_line) else {
        return;
    };
    let color = palette(state).selection_border;
    for span in &mut line.spans {
        span.style = span.style.fg(color).add_modifier(Modifier::BOLD);
    }
    if state.screen_reader {
        line.spans.insert(
            0,
            Span::raw(crate::ui_settings::SCREEN_READER_SELECTION_OPEN),
        );
        line.spans
            .push(Span::raw(crate::ui_settings::SCREEN_READER_SELECTION_CLOSE));
    }
}

pub(super) fn transcript_message_window(
    message_count: usize,
    viewport_rows: u16,
    bottom_offset: u16,
    last_user: Option<usize>,
) -> std::ops::Range<usize> {
    const ESTIMATE: usize = 2;
    if message_count == 0 || viewport_rows == 0 {
        return 0..message_count;
    }
    let total_rows = message_count.saturating_mul(ESTIMATE);
    let view = usize::from(viewport_rows.max(1));
    if message_count < 24 || total_rows <= view.saturating_add(ESTIMATE.saturating_mul(4)) {
        return 0..message_count;
    }
    let offset = usize::from(bottom_offset).min(total_rows);
    let bottom = total_rows.saturating_sub(offset);
    let top = bottom.saturating_sub(view);
    let mut start = top / ESTIMATE;
    let mut end = (bottom / ESTIMATE).saturating_add(3).min(message_count);
    if end <= start {
        end = start.saturating_add(1).min(message_count);
    }
    if let Some(user) = last_user {
        if user < start {
            start = user;
        }
        if user >= end {
            end = user.saturating_add(1).min(message_count);
        }
    }
    let tail = message_count - 1;
    if tail < start {
        start = tail;
    }
    if tail >= end {
        end = message_count;
    }
    start..end
}

pub(crate) fn pinned_prompt_text(
    state: &AppState,
    width: u16,
    viewport_top: u32,
    viewport_rows: Option<u16>,
) -> Option<(i32, String)> {
    state
        .transcript_cache
        .pinned_prompt_text(state, width, viewport_top, viewport_rows)
}

fn conversation_content(
    state: &AppState,
    width: u16,
    include_transient: bool,
    group_activity: bool,
    message_window: Option<std::ops::Range<usize>>,
) -> ConversationContent {
    let _memo = transcript_cache::bind_memo_if_needed(&state.transcript_cache);
    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut blocks = Vec::new();
    let mut activity_headers = Vec::new();
    let mut user_prompt_cards = Vec::new();
    let mut links = Vec::new();
    let exploration_groups = exploration_groups(state);
    let activity_groups = if group_activity {
        activity_groups(state)
    } else {
        Vec::new()
    };
    let mut activity_starts = std::collections::HashMap::new();
    for group in &activity_groups {
        if let Some(id) = group.calls.first().and_then(|call| call.id()) {
            activity_starts.entry(id).or_insert(group);
        }
    }
    let activity_members: std::collections::HashSet<_> = activity_groups
        .iter()
        .flat_map(|group| group.calls.iter().filter_map(|call| call.id()))
        .collect();
    let mut exploration_starts = std::collections::HashMap::new();
    for group in &exploration_groups {
        if let Some(id) = group.calls.first().and_then(|call| call.id()) {
            exploration_starts.entry(id).or_insert(group);
        }
    }
    let exploration_members: std::collections::HashSet<_> = exploration_groups
        .iter()
        .flat_map(|group| group.calls.iter().filter_map(|call| call.id()))
        .collect();
    let mut annotations = std::collections::HashMap::new();
    for annotation in &state.transcript_annotations {
        annotations
            .entry(annotation.message_timestamp)
            .or_insert(annotation);
    }
    let mut last_turn_message = std::collections::HashMap::new();
    for (index, message) in state.messages.iter().enumerate() {
        if let Some(annotation) = annotations.get(&message.timestamp) {
            last_turn_message.insert(annotation.turn_id, index);
        }
    }
    let compacted_turn_ids = compacted_subagent_turn_ids(state, &last_turn_message);
    let compaction_summary_index = compaction_summary_message_index(state, &annotations);
    let mut compacted_results_drawn = compacted_turn_ids.is_empty();

    let history_start = state
        .session_history
        .as_ref()
        .map_or(0, |history| history.start_index);
    if let Some(history) = state.session_history.as_ref().filter(|_| include_transient) {
        let label = if history.busy {
            format!(
                "* Loading older history · {} of {} messages loaded",
                state.messages.len(),
                history.total_messages
            )
        } else if history.is_complete() {
            format!("* Full saved history · {} messages", history.total_messages)
        } else {
            format!(
                "* Recent history · {} of {} messages loaded · PageUp loads older",
                state.messages.len(),
                history.total_messages
            )
        };
        lines.push(Line::from(Span::styled(
            label,
            Style::default()
                .fg(if history.error.is_some() {
                    palette(state).error
                } else {
                    palette(state).muted
                })
                .add_modifier(Modifier::ITALIC),
        )));
        if let Some(error) = &history.error {
            lines.push(Line::from(Span::styled(
                format!(
                    "* Older history unavailable: {}",
                    crate::terminal_text::sanitize_terminal_text(error)
                ),
                Style::default().fg(palette(state).error),
            )));
        }
        lines.push(Line::from(""));
    }

    if !compacted_results_drawn
        && !compaction_summary_index.is_some_and(|index| {
            message_window
                .as_ref()
                .map(|window| window.contains(&index))
                .unwrap_or(true)
        })
    {
        render_compacted_subagent_results(&mut lines, state, &compacted_turn_ids, width);
        compacted_results_drawn = true;
    }

    let window = message_window.clone().unwrap_or(0..state.messages.len());
    let mut announced_gap = window.start == 0;
    for (local_idx, msg) in state.messages.iter().enumerate() {
        if !window.contains(&local_idx) {
            continue;
        }
        if !announced_gap {
            lines.push(Line::from(Span::styled(
                format!("* {} earlier messages", window.start),
                Style::default()
                    .fg(palette(state).muted)
                    .add_modifier(Modifier::ITALIC),
            )));
            announced_gap = true;
        }
        let msg_idx = history_start.saturating_add(local_idx);
        if state
            .context_checkpoint
            .as_ref()
            .is_some_and(|checkpoint| checkpoint.through_message_count == msg_idx)
        {
            render_checkpoint_marker(&mut lines, msg_idx, &palette(state));
        }
        if let Some(provenance) = state
            .fallback_provenance
            .iter()
            .find(|entry| entry.user_message_index.saturating_add(1) == msg_idx)
        {
            render_fallback_marker(&mut lines, provenance, &palette(state));
        }
        if state.show_transcript_timestamps && matches!(msg.role, Role::User | Role::Assistant) {
            lines.push(Line::from(Span::styled(
                format!("[{} UTC]", msg.timestamp.format("%Y-%m-%d %H:%M:%S")),
                Style::default().fg(palette(state).muted),
            )));
        }
        match msg.role {
            Role::User => {
                let start = lines.len();
                let span = render_user_prompt_card(
                    &mut lines,
                    &msg.content,
                    width,
                    palette(state),
                    msg_idx,
                    state.user_prompt_scroll.get(&msg_idx).copied().unwrap_or(0),
                );
                if span.height > 0 {
                    user_prompt_cards.push(span);
                }
                remember_block(
                    &mut blocks,
                    &lines,
                    start,
                    crate::tui::transcript::SelectableKind::User(msg_idx),
                    &msg.content,
                );
                links.extend(crate::diagnostic_location::transcript_links(
                    &msg.content,
                    &state.workspace,
                ));
            }
            Role::Assistant => {
                let annotation = annotations.get(&msg.timestamp).copied();
                if let Some(thinking) = msg.thinking.as_deref() {
                    let start = lines.len();
                    let duration_ms =
                        annotation.and_then(|annotation| annotation.reasoning_duration_ms);
                    let expanded = state.show_thinking
                        || state.expanded_blocks.contains(
                            &crate::app::TranscriptBlockKey::Thinking {
                                message_index: msg_idx,
                            },
                        );
                    transcript_cache::with_markdown_hint(
                        transcript_cache::MarkdownCacheHint::message(
                            msg.timestamp.timestamp_millis(),
                            transcript_cache::MARKDOWN_ROLE_ASSISTANT,
                            transcript_cache::MARKDOWN_KIND_THINKING,
                            !expanded,
                        ),
                        || {
                            render_reasoning_block(
                                &mut lines,
                                thinking,
                                expanded,
                                duration_ms,
                                width,
                                palette(state),
                            );
                        },
                    );
                    remember_block(
                        &mut blocks,
                        &lines,
                        start,
                        crate::tui::transcript::SelectableKind::Thinking(msg_idx),
                        thinking,
                    );
                }
                if !msg.content.is_empty() {
                    let start = lines.len();
                    let rendered = transcript_cache::with_markdown_hint(
                        transcript_cache::MarkdownCacheHint::message(
                            msg.timestamp.timestamp_millis(),
                            transcript_cache::MARKDOWN_ROLE_ASSISTANT,
                            transcript_cache::MARKDOWN_KIND_BODY,
                            false,
                        ),
                        || {
                            render_safe_markdown_document(
                                &crate::outbound_redaction::display_text(&msg.content),
                                width.saturating_sub(2),
                                state.show_line_numbers,
                                palette(state),
                                !state.screen_reader,
                                state.max_prose_width,
                            )
                        },
                    );
                    links.extend(rendered.links);
                    links.extend(crate::diagnostic_location::transcript_links(
                        &msg.content,
                        &state.workspace,
                    ));
                    lines.extend(rendered.lines);
                    remember_block(
                        &mut blocks,
                        &lines,
                        start,
                        crate::tui::transcript::SelectableKind::Assistant(msg_idx),
                        &msg.content,
                    );
                }
                if let Some(ref tcs) = msg.tool_calls {
                    let mut index = 0;
                    while index < tcs.len() {
                        if let Some(group) = identical_spawn_failure_run(tcs, index) {
                            let start = lines.len();
                            let id = group[0].id.clone();
                            let expanded = TranscriptBlockKey::tool_calls(&group[0].id)
                                .is_some_and(|key| state.expanded_blocks.contains(&key));
                            render_identical_spawn_failure_group(
                                &mut lines,
                                group,
                                width,
                                expanded,
                                &palette(state),
                                state.screen_reader,
                            );
                            remember_block(
                                &mut blocks,
                                &lines,
                                start,
                                crate::tui::transcript::SelectableKind::ToolRun(id),
                                "",
                            );
                            index += group.len();
                            continue;
                        }
                        let tc = &tcs[index];
                        let start = lines.len();
                        if let Some(group) = activity_starts.get(tc.id.as_str()) {
                            let expanded = state.expanded_blocks.contains(&group.key);
                            render_activity_group(
                                &mut lines,
                                &mut activity_headers,
                                state,
                                group,
                                width,
                                expanded,
                            );
                            remember_block(
                                &mut blocks,
                                &lines,
                                start,
                                crate::tui::transcript::SelectableKind::ToolRun(tc.id.clone()),
                                "",
                            );
                        } else if activity_members.contains(tc.id.as_str()) {
                            // Rendered by the group's first call.
                        } else if is_exploration_tool(&tc.name) {
                            if let Some(group) = exploration_starts.get(tc.id.as_str()) {
                                let expanded = state.expanded_blocks.contains(&group.key);
                                render_exploration_group(&mut lines, group, width, expanded, state);
                                remember_block(
                                    &mut blocks,
                                    &lines,
                                    start,
                                    crate::tui::transcript::SelectableKind::ToolRun(tc.id.clone()),
                                    "",
                                );
                            } else if !exploration_members.contains(tc.id.as_str()) {
                                render_tool_call(
                                    &mut lines,
                                    tc,
                                    ToolCallPaint {
                                        area_width: width,
                                        expanded: false,
                                        semantic: None,
                                        theme: &palette(state),
                                        clock: motion_clock(state),
                                        screen_reader: state.screen_reader,
                                        cwd: &state.cwd,
                                        activity_note: running_job_activity_note(state, tc),
                                    },
                                );
                                remember_block(
                                    &mut blocks,
                                    &lines,
                                    start,
                                    crate::tui::transcript::SelectableKind::ToolRun(tc.id.clone()),
                                    "",
                                );
                            }
                        } else {
                            let expanded = ordinary_tool_block_key(tc)
                                .is_some_and(|key| state.expanded_blocks.contains(&key));
                            render_tool_call(
                                &mut lines,
                                tc,
                                ToolCallPaint {
                                    area_width: width,
                                    expanded,
                                    semantic: state.command_presentations.get(&tc.id),
                                    theme: &palette(state),
                                    clock: motion_clock(state),
                                    screen_reader: state.screen_reader,
                                    cwd: &state.cwd,
                                    activity_note: running_job_activity_note(state, tc),
                                },
                            );
                            remember_block(
                                &mut blocks,
                                &lines,
                                start,
                                crate::tui::transcript::SelectableKind::ToolRun(tc.id.clone()),
                                "",
                            );
                        }
                        index += 1;
                    }
                    for call in tcs {
                        if let Some(output) = call.output.as_deref() {
                            links.extend(crate::diagnostic_location::transcript_links(
                                output,
                                &state.workspace,
                            ));
                        }
                    }
                }
                if let Some(annotation) = annotation {
                    let later_same_turn = last_turn_message
                        .get(&annotation.turn_id)
                        .is_some_and(|index| *index > local_idx);
                    let streaming_same_turn = state.streaming.is_some()
                        && state.active_agent_turn_id == Some(annotation.turn_id);
                    if !later_same_turn && !streaming_same_turn {
                        if state.show_assistant_footers {
                            render_turn_footer(&mut lines, annotation, &palette(state));
                        }
                        render_agent_activity_group(&mut lines, state, annotation.turn_id, width);
                    }
                }
                lines.push(Line::from(""));
                if !compacted_results_drawn && compaction_summary_index == Some(local_idx) {
                    render_compacted_subagent_results(
                        &mut lines,
                        state,
                        &compacted_turn_ids,
                        width,
                    );
                    compacted_results_drawn = true;
                }
            }
            _ => {}
        }
    }
    if state
        .context_checkpoint
        .as_ref()
        .is_some_and(|checkpoint| checkpoint.through_message_count == state.messages.len())
    {
        render_checkpoint_marker(&mut lines, state.messages.len(), &palette(state));
    }
    if let Some(provenance) = state
        .fallback_provenance
        .iter()
        .find(|entry| entry.user_message_index.saturating_add(1) == state.messages.len())
    {
        render_fallback_marker(&mut lines, provenance, &palette(state));
    }

    // The streaming reply is the tail of this window and replaces itself on
    // each frame. Earlier messages in the window stay in the layout cache.
    if let Some(ref streaming) = state.streaming {
        if let Some(thinking) = streaming.thinking.as_deref() {
            let start = lines.len();
            let message_index = state.messages.len();
            let duration_ms = streaming.visible_reasoning_duration().map(|duration| {
                u64::try_from(duration.as_millis())
                    .unwrap_or(u64::MAX)
                    .max(1)
            });
            let expanded = state.show_thinking
                || state
                    .expanded_blocks
                    .contains(&crate::app::TranscriptBlockKey::Thinking { message_index });
            transcript_cache::with_markdown_hint(
                transcript_cache::MarkdownCacheHint::streaming(),
                || {
                    render_reasoning_block(
                        &mut lines,
                        thinking,
                        expanded,
                        duration_ms,
                        width,
                        palette(state),
                    );
                },
            );
            remember_block(
                &mut blocks,
                &lines,
                start,
                crate::tui::transcript::SelectableKind::Thinking(message_index),
                thinking,
            );
        }
        if !streaming.content.is_empty() {
            let start = lines.len();
            let rendered = transcript_cache::with_markdown_hint(
                transcript_cache::MarkdownCacheHint::streaming(),
                || {
                    render_safe_markdown_document(
                        &crate::outbound_redaction::display_text(&streaming.content),
                        width.saturating_sub(2),
                        state.show_line_numbers,
                        palette(state),
                        !state.screen_reader,
                        state.max_prose_width,
                    )
                },
            );
            links.extend(rendered.links);
            links.extend(crate::diagnostic_location::transcript_links(
                &streaming.content,
                &state.workspace,
            ));
            let mut rendered = rendered.lines;
            if include_transient {
                let line = rendered.iter_mut().rfind(|line| line.width() > 0);
                if let Some(line) = line {
                    let cursor_style = Style::default().fg(palette(state).muted);
                    let cursor_style = if state.cursor_blink_visible {
                        cursor_style
                    } else {
                        cursor_style.add_modifier(Modifier::HIDDEN)
                    };
                    line.spans.push(Span::styled("▌", cursor_style));
                }
            }
            lines.extend(rendered);
            remember_block(
                &mut blocks,
                &lines,
                start,
                crate::tui::transcript::SelectableKind::Assistant(state.messages.len()),
                &streaming.content,
            );
        } else if streaming.tool_calls.is_empty() {
            lines.push(Line::from(Span::styled(
                if state.screen_reader {
                    "Thinking…".to_string()
                } else {
                    format!("{} Thinking…", working_mark(state.reduced_motion))
                },
                Style::default().fg(palette(state).muted),
            )));
        }
        for ptc in &streaming.tool_calls {
            let id = ptc.id.as_deref().unwrap_or_default();
            if let Some(group) = activity_starts.get(id) {
                let expanded = state.expanded_blocks.contains(&group.key);
                render_activity_group(
                    &mut lines,
                    &mut activity_headers,
                    state,
                    group,
                    width,
                    expanded,
                );
            } else if activity_members.contains(id) {
                // Rendered by the group's first call.
            } else if ptc.name.as_deref().is_some_and(is_exploration_tool) {
                if let Some(group) = exploration_starts.get(id) {
                    let expanded = state.expanded_blocks.contains(&group.key);
                    render_exploration_group(&mut lines, group, width, expanded, state);
                } else if !exploration_members.contains(id) {
                    render_partial_tool_call(
                        &mut lines,
                        ptc,
                        &palette(state),
                        state.screen_reader,
                        state.reduced_motion,
                    );
                }
            } else {
                render_partial_tool_call(
                    &mut lines,
                    ptc,
                    &palette(state),
                    state.screen_reader,
                    state.reduced_motion,
                );
            }
        }
        if let Some(turn_id) = state.active_agent_turn_id {
            render_agent_activity_group(&mut lines, state, turn_id, width);
        }
    }

    append_conversation_controls(&mut lines, state, width, include_transient);
    highlight_selection(state, &mut lines, &blocks);
    ConversationContent {
        lines,
        activity_headers,
        user_prompt_cards,
        links,
        omitted_earlier: message_window.map(|window| window.start).unwrap_or(0),
        selectable: blocks,
    }
}

fn append_private_move_progress(lines: &mut Vec<Line<'static>>, state: &AppState, width: u16) {
    // Live native job progress is rendered outside the transcript layout cache.
    // Long history never delays a second pending update behind a full rebuild.
    {
        for call in state
            .messages
            .iter()
            .flat_map(|m| m.tool_calls.iter().flatten())
            .filter(|c| c.name == "move_files" && c.status == ToolStatus::Running)
        {
            if let Some(progress) = serde_json::from_str::<serde_json::Value>(&call.arguments)
                .ok()
                .and_then(|v| v.get("selection")?.as_str().map(str::to_owned))
                .and_then(|id| crate::privacy::tasks::progress(&id))
            {
                let text = format!(
                    "Moving files: {}/{} · {} skipped · {} errors · {} remaining",
                    progress.moved,
                    progress.total,
                    progress.skipped,
                    progress.errors,
                    progress.remaining
                );
                for fragment in crate::tui::output_layout::wrap_cells(
                    &text,
                    usize::from(width).saturating_sub(2).max(1),
                ) {
                    lines.push(Line::from(Span::styled(
                        format!("  {fragment}"),
                        Style::default().fg(palette(state).state_working),
                    )));
                }
            }
        }
    }
}

fn append_conversation_controls(
    lines: &mut Vec<Line<'static>>,
    state: &AppState,
    width: u16,
    include_transient: bool,
) {
    if include_transient
        && state.task_graph_manager.is_none()
        && state.plan_proposal.is_some()
        && !state.turn_lifecycle.is_active()
        && state.streaming.is_none()
    {
        render_plan_card(lines, state, width);
    }

    if include_transient && state.task_graph_manager.is_none() && state.plan_proposal.is_none() {
        render_running_plan_author(lines, state, width);
        render_live_task_map(lines, state, width);
    }
}

fn approval_typing_line(state: &AppState) -> Line<'static> {
    Line::from(Span::styled(
        "  Typing stays in the composer. Clear the draft to use y, n, a, and e.",
        Style::default().fg(palette(state).muted),
    ))
}

fn approval_decision_line(state: &AppState, shortcuts: Vec<Span<'static>>) -> Line<'static> {
    if crate::tui::input::composer_keeps_keys_during_approval(state) {
        approval_typing_line(state)
    } else {
        Line::from(shortcuts)
    }
}

/// The parked-child approval card: same restricted row shape as the privilege
/// card, raised so a single keypress can resolve a subagent waiting on
/// approval. The main approval queue keeps priority when both are pending.
fn child_approval_card_lines(state: &AppState, width: u16, budget: usize) -> Vec<Line<'static>> {
    let Some(request) = state.child_approval_card.current() else {
        return Vec::new();
    };
    let theme = palette(state);
    let name = crate::terminal_text::sanitize_terminal_text(&request.label);
    let title = if state.screen_reader {
        Line::from(Span::styled(
            screen_reader_line(
                state,
                false,
                &format!("  Approve subagent — {name}"),
                "pending",
            ),
            Style::default().fg(theme.approval_pending),
        ))
    } else if let Some(color) =
        active_child_color(&theme, Some(request.agent_id), Some(request.label.as_str()))
    {
        Line::from(vec![
            Span::styled(
                "  Approve subagent — ".to_string(),
                Style::default().fg(theme.approval_pending),
            ),
            Span::styled(name, Style::default().fg(color)),
        ])
    } else {
        Line::from(Span::styled(
            format!("  Approve subagent — {name}"),
            Style::default().fg(theme.approval_pending),
        ))
    };
    let mut body = vec![
        title,
        Line::from(Span::styled(
            fit_approval_row(
                "    ",
                &crate::terminal_text::sanitize_terminal_text(&request.message),
                width,
            ),
            Style::default().fg(theme.text),
        )),
    ];
    let rows = crate::app::child_approval_rows();
    let selected = state.child_approval_card.selected_index();
    for (index, action) in rows.iter().enumerate() {
        let marker = if index == selected { "▸ " } else { "  " };
        let row = screen_reader_line(
            state,
            index == selected,
            &format!(
                "{marker}{}  {}  [{}]",
                index + 1,
                action.label(),
                action.key()
            ),
            approval_choice_word(*action),
        );
        let foreground = if index == selected {
            if action.is_allow() {
                theme.approval_accept
            } else {
                theme.approval_deny
            }
        } else {
            theme.muted
        };
        body.push(Line::from(Span::styled(
            fit_approval_row("    ", &row, width),
            Style::default().fg(foreground),
        )));
    }
    body.push(Line::from(Span::styled(
        fit_approval_row(
            "",
            "    Enter confirm · ↑↓ select · 1-2 quick pick · Esc deny",
            width,
        ),
        Style::default().fg(theme.muted),
    )));
    while body.len() > budget && body.len() > 1 {
        body.remove(0);
    }
    body
}

fn approval_card_lines(state: &AppState, width: u16, budget: usize) -> Vec<Line<'static>> {
    approval_card_paint(state, width, budget).0
}

pub(crate) fn approval_command_fully_visible(state: &AppState, width: u16, budget: usize) -> bool {
    approval_card_paint(state, width, budget).1
}

fn approval_line_text(line: &Line<'_>) -> String {
    line.spans
        .iter()
        .map(|span| span.content.as_ref())
        .collect()
}

fn run_command_preview_row_count(
    pa: &crate::app::PendingApproval,
    argument_lines: &[Line<'static>],
) -> usize {
    if pa.tool_name != "run_command" {
        return 0;
    }
    let Ok(arguments) = serde_json::from_str::<serde_json::Value>(&pa.tool_args) else {
        return 0;
    };
    if crate::formatting::trusted_preview(&pa.tool_name, &arguments).is_some() {
        return 0;
    }
    if arguments
        .get("command")
        .and_then(serde_json::Value::as_str)
        .is_none()
    {
        return 0;
    }
    let has_cwd = arguments
        .get("cwd")
        .and_then(serde_json::Value::as_str)
        .is_some();
    argument_lines.len().saturating_sub(usize::from(has_cwd))
}

fn approval_card_paint(state: &AppState, width: u16, budget: usize) -> (Vec<Line<'static>>, bool) {
    let Some(pa) = state.approval_queue.current() else {
        return (Vec::new(), true);
    };
    let mut lines = Vec::new();
    let mut command_fully_visible = true;
    let (resolved, total) = if state.manual_resolutions.is_active() {
        state.manual_resolutions.progress()
    } else {
        state.approval_queue.progress()
    };
    let n = resolved + 1; // current item is 1-indexed
    let title = screen_reader_line(
        state,
        false,
        &if let Some(label) = crate::checkpoint::card_kind_label(&pa.tool_id) {
            format!("  Checkpoint {label} [{n}/{total}] — {}", pa.tool_name)
        } else {
            format!(
                "  Approve {} [{n}/{total}] — {}",
                if pa.tool_name == "run_command" {
                    "command"
                } else {
                    "tool"
                },
                pa.tool_name
            )
        },
        "pending",
    );
    lines.push(Line::from(vec![Span::styled(
        title,
        Style::default().fg(palette(state).approval_pending),
    )]));
    if let Some(privilege) = state.manual_resolutions.current_privilege() {
        lines.push(Line::from(format!(
            "    Program: {}",
            serde_json::to_string(&privilege.invocation.program.to_string_lossy())
                .unwrap_or_else(|_| "\"[invalid]\"".into())
        )));
        for (index, argument) in privilege.invocation.display_arguments() {
            lines.push(Line::from(format!(
                "    argv[{index}]: {}",
                serde_json::to_string(argument).unwrap_or_else(|_| "\"[invalid]\"".into())
            )));
        }
        lines.push(Line::from(format!(
            "    cwd: {}",
            serde_json::to_string(&privilege.invocation.cwd.to_string_lossy())
                .unwrap_or_else(|_| "\"[invalid]\"".into())
        )));
        lines.push(Line::from(format!(
            "    Filesystem authority: {} · Network: {}",
            privilege.invocation.filesystem_authority_summary(),
            privilege.invocation.network_enforcement_summary()
        )));
        lines.push(Line::from(format!(
            "    Invocation digest: {}",
            privilege.invocation.digest()
        )));
        lines.push(approval_decision_line(
            state,
            vec![
                Span::styled(
                    screen_reader_line(state, false, "  [y] authorize once  ", "accepted"),
                    Style::default().fg(palette(state).approval_accept),
                ),
                Span::styled(
                    screen_reader_line(state, false, "[n/Esc] deny", "denied"),
                    Style::default().fg(palette(state).approval_deny),
                ),
            ],
        ));
    } else if let Some(preview) = &pa.email_preview {
        for (label, values) in [
            ("Account", vec![preview.account_id.clone()]),
            ("To", preview.to.clone()),
            ("Cc", preview.cc.clone()),
            ("Bcc", preview.bcc.clone()),
        ] {
            lines.push(Line::from(format!(
                "    {label}: {}",
                if values.is_empty() {
                    "(none)".into()
                } else {
                    values.join(", ")
                }
            )));
        }
        lines.push(Line::from(format!("    Subject: {}", preview.subject)));
        lines.push(Line::from(format!(
            "    Body: {} bytes · sha256 {}",
            preview.body_bytes, preview.body_sha256
        )));
        lines.push(Line::from(format!(
            "    Draft sha256: {} · {} attachment(s)",
            preview.draft_sha256,
            preview.attachments.len()
        )));
        lines.push(approval_decision_line(
            state,
            vec![
                Span::styled(
                    screen_reader_line(state, false, "  [y] send exactly once  ", "accepted"),
                    Style::default().fg(palette(state).approval_accept),
                ),
                Span::styled(
                    screen_reader_line(state, false, "[n/Esc] deny", "denied"),
                    Style::default().fg(palette(state).approval_deny),
                ),
            ],
        ));
    } else if let Some(editor) = state.approval_queue.command_editor() {
        lines.extend(inline_command_editor_lines(editor, width, &palette(state)));
    } else {
        let (reason, current_run_scope) = approval_reason_and_scope(pa);
        let theme = palette(state);
        let mut body = vec![Line::from(vec![
            Span::styled("    Reason: ", Style::default().fg(theme.muted)),
            Span::styled(reason, Style::default().fg(theme.approval_pending)),
        ])];
        let preview_budget = if state.approval_queue.preview_expanded() {
            usize::MAX
        } else {
            3
        };
        let argument_lines = approval_argument_lines(pa, &theme, width, preview_budget);
        let command_preview_rows = run_command_preview_row_count(pa, &argument_lines);
        let truncated = argument_lines
            .iter()
            .any(|line| approval_line_text(line).contains("more rows (v to expand)"));
        body.extend(argument_lines);
        body.extend(approval_row_lines(state, width, current_run_scope));
        let mut removed = 0usize;
        while lines.len() + body.len() > budget && !body.is_empty() {
            body.remove(0);
            removed = removed.saturating_add(1);
        }
        let command_rows_removed = removed.saturating_sub(1).min(command_preview_rows);
        if command_preview_rows > 0
            && !crate::checkpoint::card_is_held(&pa.tool_id)
            && (truncated || command_rows_removed > 0)
        {
            command_fully_visible = false;
        }
        lines.extend(body);
    }
    (lines, command_fully_visible)
}

/// The selectable answer rows, plus a hint that only names keys that work.
fn approval_row_lines(state: &AppState, width: u16, scope: &str) -> Vec<Line<'static>> {
    let rows = crate::app::approval_rows(state);
    if rows.is_empty() {
        return Vec::new();
    }
    let selected = state.approval_queue.selected_index(&rows);
    let theme = palette(state);
    let mut lines: Vec<Line<'static>> = rows
        .iter()
        .enumerate()
        .map(|(index, action)| {
            let marker = if index == selected { "▸ " } else { "  " };
            let label = if *action == crate::app::ApprovalAction::GrantExactRun {
                format!("grant {scope}")
            } else {
                action.label().to_string()
            };
            let row = screen_reader_line(
                state,
                index == selected,
                &format!("{marker}{}  {label}  [{}]", index + 1, action.key()),
                approval_choice_word(*action),
            );
            let foreground = if index == selected {
                if action.is_allow() {
                    theme.approval_accept
                } else {
                    theme.approval_deny
                }
            } else {
                theme.muted
            };
            Line::from(Span::styled(
                fit_approval_row("    ", &row, width),
                Style::default().fg(foreground),
            ))
        })
        .collect();
    let action = rows
        .get(selected)
        .copied()
        .unwrap_or(crate::app::ApprovalAction::RunOnce);
    let hint = if crate::tui::input::composer_keeps_keys_during_approval(state) {
        format!(
            "    Enter confirm “{}” · typing stays in the composer · Esc clears the draft",
            action.label()
        )
    } else {
        format!(
            "    Enter confirm · ↑↓ select · 1-{} quick pick · Esc deny · v more",
            rows.len()
        )
    };
    lines.push(Line::from(Span::styled(
        fit_approval_row("", &hint, width),
        Style::default().fg(theme.muted),
    )));
    if state
        .approval_queue
        .yolo_confirm_pending(std::time::Instant::now())
    {
        lines.push(Line::from(Span::styled(
            fit_approval_row("    ", crate::app::YOLO_CONFIRM_PROMPT, width),
            Style::default().fg(theme.approval_pending),
        )));
    }
    lines
}

pub(crate) fn transcript_search_lines(state: &AppState) -> Vec<String> {
    transcript_search_lines_at(state, state.viewport_width)
}

pub(crate) fn transcript_search_lines_at(state: &AppState, width: u16) -> Vec<String> {
    conversation_content(state, width.max(1), true, true, None)
        .lines
        .into_iter()
        .map(|line| {
            line.spans
                .into_iter()
                .map(|span| span.content.into_owned())
                .collect()
        })
        .collect()
}

pub(super) fn note_transcript_search(state: &AppState, rows: &[(String, u32)], viewport_rows: u16) {
    let Some(search) = state.transcript_search.as_ref() else {
        return;
    };
    if search.scroll_epoch == state.transcript_scroll.applied_search_epoch() {
        return;
    }
    let current = search.current;
    let query = search.query.clone();
    state
        .transcript_scroll
        .set_applied_search_epoch(search.scroll_epoch);
    let lines = rows
        .iter()
        .map(|(text, _)| text.as_str())
        .collect::<Vec<_>>();
    let matches = crate::tui::transcript::find_transcript_matches(&lines, &query);
    let current = if matches.is_empty() {
        0
    } else {
        current % matches.len()
    };
    state
        .transcript_scroll
        .set_search_matches(matches.len(), current);
    if let Some(hit) = matches.get(current) {
        let visual = rows
            .get(usize::try_from(hit.line).unwrap_or(usize::MAX))
            .map(|(_, visual)| *visual)
            .unwrap_or(hit.line);
        state
            .transcript_scroll
            .reveal_visual_row(visual, viewport_rows);
    }
}

fn render_transcript_search_bar(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    let Some(search) = state.transcript_search.as_ref() else {
        return;
    };
    if area.height == 0 || area.width == 0 {
        return;
    }
    let theme = palette(state);
    let tally = if search.query.trim().is_empty() {
        "type a query".to_string()
    } else if state.transcript_scroll.search_match_count() == 0 {
        "no matches".to_string()
    } else {
        format!(
            "{}/{}",
            state.transcript_scroll.search_match_current() + 1,
            state.transcript_scroll.search_match_count()
        )
    };
    let hint = if search.navigating {
        "n/Enter next · N/Shift+Enter previous · Esc close"
    } else {
        "Enter next · Shift+Enter previous · Esc close"
    };
    let query = crate::terminal_text::sanitize_terminal_text(&search.query);
    let label = format!(" search {query}  {tally}  {hint}");
    let text = crate::tui::selection::truncate_cells(&label, usize::from(area.width));
    frame.render_widget(
        Paragraph::new(Span::styled(
            text,
            painted(theme.text, theme.title_hint_background),
        )),
        area,
    );
}

fn paint_transcript_search(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    let Some(search) = state.transcript_search.as_ref() else {
        return;
    };
    let needle = crate::tui::transcript::folded_chars(search.query.trim());
    if needle.is_empty() || area.is_empty() {
        return;
    }
    let theme = palette(state);
    let style = Style::default()
        .fg(theme.search_match_text)
        .bg(theme.search_match_bg);
    let buffer = frame.buffer_mut();
    for y in area.top()..area.bottom() {
        let mut row = Vec::new();
        for x in area.left()..area.right() {
            let symbol = buffer[(x, y)].symbol();
            if symbol.is_empty() {
                continue;
            }
            row.push((x, symbol.to_string()));
        }
        let mut folded = Vec::new();
        for (cell_index, (_, symbol)) in row.iter().enumerate() {
            for ch in symbol.chars().flat_map(char::to_lowercase) {
                folded.push((cell_index, ch));
            }
        }
        let mut offset = 0;
        while offset + needle.len() <= folded.len() {
            let matched = folded[offset..offset + needle.len()]
                .iter()
                .zip(needle.iter())
                .all(|((_, hay), needle)| hay == needle);
            if matched {
                let start = folded[offset].0;
                let end = folded[offset + needle.len() - 1].0;
                for (x, _) in row.iter().take(end + 1).skip(start) {
                    buffer[(*x, y)].set_style(style);
                }
                offset += needle.len();
            } else {
                offset += 1;
            }
        }
    }
}

pub(crate) fn privacy_safe_transcript_text(state: &AppState, width: u16) -> String {
    let mut output = conversation_content(state, width.max(1), false, false, None)
        .lines
        .into_iter()
        .map(|line| {
            line.spans
                .into_iter()
                .map(|span| span.content.into_owned())
                .collect::<String>()
                .trim_end()
                .to_string()
        })
        .collect::<Vec<_>>();
    while output.last().is_some_and(String::is_empty) {
        output.pop();
    }
    output.join("\n")
}

fn has_modal_overlay(state: &AppState) -> bool {
    state.plan_workflow_graph.is_some()
        || state.model_picker_open
        || state.config_hub.is_some()
        || state.sandbox_hub.is_some()
        || state.context_limit_editor.is_some()
        || state.provider_manager.is_some()
        || state.provider_discovery.is_some()
        || state.provider_editor.is_some()
        || state.model_prompt_cache_editor.is_some()
        || state.provider_auth.is_some()
        || state.slash_palette_open
        || state.session_picker_open
        || state.session_portability.is_some()
        || state.session_retention.is_some()
        || state.timeline_open
        || state.queue_view_open
        || state.pager_open
        || state.usage_modal.is_some()
        || state.file_picker_open
        || state.composer_ui.path_completion.open
        || state.change_review.open
        || state.change_walkthrough.is_some()
        || state.terminal_manager.is_some()
        || state.theme_manager.is_some()
        || state.copy_picker.is_some()
        || state.notification_picker.is_some()
        || state.command_output_picker.is_some()
        || state.output_full_confirmation.is_some()
        || state.scratch_delete_confirmation.is_some()
        || state.route_preset_picker.is_some()
        || state.reasoning_picker.is_some()
        || state.route_preset_overwrite.is_some()
        || state.statusline_manager.is_some()
        || state.jobs_view_open
        || state.btw.is_some()
        || state.voice.is_some()
        || state.history_search.is_some()
        || state.prompt_stash.is_some()
        || state.hook_manager.is_some()
        || state.permission_manager.is_some()
        || state.memory_manager.is_some()
        || state.keymap_hub.is_some()
        || state.task_graph_manager.is_some()
        || state.multi_run_manager.is_some()
        || state.loop_guard_interaction.is_some()
        || state.workspace_trust_prompt
        || state.project_init.is_some()
        || state.interaction.is_some()
        || state.personality_editor.is_some()
        || state.privacy_editor.is_some()
        || state.support_bundle_confirmation.is_some()
        || state.setup_import_confirmation.is_some()
        || state.setup_import_request.is_some()
        || state.worktree_setup_confirmation.is_some()
        || state.trace_delete_confirmation.is_some()
        || state.learning_review_interaction
        || state.turn_lifecycle.is_active()
        || state.manual_resolutions.is_active()
}

fn session_transcript_is_empty(state: &AppState) -> bool {
    if state.streaming.is_some()
        || state.approval_queue.current().is_some()
        || state.plan_proposal.is_some()
        || state.plan_workflow_graph.is_some()
        || !state.live_agent_activity.is_empty()
    {
        return false;
    }
    state.messages.iter().all(|message| {
        message.content.trim().is_empty()
            && message
                .tool_calls
                .as_ref()
                .is_none_or(|calls| calls.is_empty())
    })
}

fn paint_empty_session_guidance(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    if area.height < 6 || area.width < 24 {
        return;
    }
    let theme = palette(state);
    let muted = Style::default().fg(theme.muted);
    let strong = Style::default().fg(theme.strong);
    let lines = vec![
        Line::from(""),
        Line::from(Span::styled("  Try one of these, or ask anything:", strong)),
        Line::from(""),
        Line::from(Span::styled(
            "    · Fix the failing tests in this repo",
            muted,
        )),
        Line::from(Span::styled(
            "    · Explain how the approval flow works",
            muted,
        )),
        Line::from(Span::styled(
            "    · Summarize what changed in this workspace",
            muted,
        )),
        Line::from(""),
        Line::from(Span::styled(
            "  / shows commands · /help for help · /keymap for keys",
            muted,
        )),
    ]
    .into_iter()
    .map(|line| apply_transcript_fallback_line(line, theme))
    .collect::<Vec<_>>();
    let paragraph = Paragraph::new(lines)
        .style(transcript_fallback_style(theme))
        .wrap(Wrap { trim: false });
    frame.render_widget(paragraph, area);
}

fn render_conversation(
    frame: &mut ratatui::Frame,
    area: Rect,
    state: &AppState,
    focused: bool,
) -> u16 {
    let scroll = state.transcript_cache.render(frame, area, state, focused);
    if session_transcript_is_empty(state) && !has_modal_overlay(state) {
        paint_empty_session_guidance(frame, area, state);
    }
    paint_pinned_prompt(frame, area, state, scroll);
    scroll
}

fn paint_pinned_prompt(
    frame: &mut ratatui::Frame,
    area: Rect,
    state: &AppState,
    viewport_top: u16,
) {
    if area.is_empty() {
        return;
    }
    let Some((offset, text)) = pinned_prompt_text(
        state,
        area.width,
        u32::from(viewport_top),
        Some(area.height),
    ) else {
        return;
    };
    if text.trim().is_empty() {
        return;
    }
    let theme = palette(state);
    let style = painted(theme.text, theme.title_hint_background);
    let origin = i32::from(area.y) + offset;
    let rows: Vec<&str> = text.split('\n').collect();
    for (index, line) in rows.iter().enumerate() {
        let y = origin + i32::try_from(index).unwrap_or(i32::MAX);
        if y < i32::from(area.top()) || y >= i32::from(area.bottom()) {
            continue;
        }
        let y = u16::try_from(y).unwrap_or(area.bottom());
        let mut x = area.left();
        for ch in line.chars() {
            if x >= area.right() {
                break;
            }
            let cell = &mut frame.buffer_mut()[(x, y)];
            cell.set_symbol(&ch.to_string());
            cell.set_style(style);
            x = x.saturating_add(1);
        }
        while x < area.right() {
            let cell = &mut frame.buffer_mut()[(x, y)];
            cell.set_symbol(" ");
            cell.set_style(style);
            x = x.saturating_add(1);
        }
    }
}

pub(super) fn apply_hyperlinks(
    buffer: &mut ratatui::buffer::Buffer,
    area: Rect,
    links: &[crate::markdown::MarkdownLink],
    workspace: &crate::workspace::WorkspaceContext,
) {
    if area.is_empty() || links.is_empty() {
        return;
    }
    let mut destinations = std::collections::HashMap::new();
    for link in links {
        destinations
            .entry(link.label.as_str())
            .and_modify(|destination: &mut Option<&str>| {
                if *destination != Some(link.destination.as_str()) {
                    *destination = None;
                }
            })
            .or_insert(Some(link.destination.as_str()));
    }
    let mut positions = std::collections::HashMap::<String, Vec<(u16, u16)>>::new();
    for row in area.top()..area.bottom() {
        for column in area.left()..area.right() {
            positions
                .entry(buffer[(column, row)].symbol().to_string())
                .or_default()
                .push((column, row));
        }
    }
    for link in links {
        if destinations.get(link.label.as_str()) == Some(&None) {
            continue;
        }
        let Some(destination) =
            crate::terminal_awareness::safe_link_destination(&link.destination, workspace)
        else {
            continue;
        };
        let Some(matched) =
            crate::tui::link_hints::match_label_cells(buffer, area, &positions, &link.label)
        else {
            continue;
        };
        for position in matched {
            let symbol = buffer[position].symbol().to_string();
            buffer[position]
                .set_symbol(&crate::terminal_awareness::osc8_cell(&symbol, &destination));
        }
    }
}

fn inline_command_editor_lines(
    editor: &crate::approval_amend::CommandEditor,
    width: u16,
    theme: &ThemePalette,
) -> Vec<Line<'static>> {
    use unicode_segmentation::UnicodeSegmentation;
    use unicode_width::UnicodeWidthStr;

    let content_width = usize::from(width.saturating_sub(4).max(1));
    let mut rows = vec![Vec::<Span<'static>>::new()];
    let mut column: usize = 0;
    let mut cursor_row = 0;
    for (offset, grapheme) in editor.text.grapheme_indices(true) {
        let cursor = offset == editor.cursor;
        if grapheme == "\n" {
            if cursor {
                rows.last_mut().unwrap().push(Span::styled(
                    " ",
                    Style::default().fg(theme.surface).bg(theme.text),
                ));
                cursor_row = rows.len() - 1;
            }
            rows.push(Vec::new());
            column = 0;
            continue;
        }
        let safe = crate::terminal_text::sanitize_terminal_text(grapheme);
        let safe = if safe == "\t" {
            "    ".to_string()
        } else {
            safe
        };
        let cells = safe.width().max(1);
        if column > 0 && column.saturating_add(cells) > content_width {
            rows.push(Vec::new());
            column = 0;
        }
        let style = if cursor {
            cursor_row = rows.len() - 1;
            Style::default().fg(theme.surface).bg(theme.text)
        } else {
            Style::default().fg(theme.text)
        };
        rows.last_mut().unwrap().push(Span::styled(safe, style));
        column = column.saturating_add(cells);
    }
    if editor.cursor == editor.text.len() {
        if column >= content_width {
            rows.push(Vec::new());
        }
        cursor_row = rows.len() - 1;
        rows.last_mut().unwrap().push(Span::styled(
            " ",
            Style::default().fg(theme.surface).bg(theme.text),
        ));
    }
    let first = cursor_row
        .saturating_sub(6)
        .min(rows.len().saturating_sub(8));
    let end = first.saturating_add(8).min(rows.len());
    let total_rows = rows.len();
    let mut lines = vec![Line::from(Span::styled(
        "    Editing command · approval required after save",
        Style::default().fg(theme.warning),
    ))];
    if first > 0 {
        lines.push(Line::from(Span::styled(
            "    … earlier lines",
            Style::default().fg(theme.muted),
        )));
    }
    for row in rows.into_iter().skip(first).take(end - first) {
        let mut spans = vec![Span::raw("    ")];
        spans.extend(row);
        lines.push(Line::from(spans));
    }
    if end < total_rows {
        lines.push(Line::from("    … later lines"));
    }
    lines.push(Line::from(Span::styled(
        if editor.saving {
            "    Checking command… · Esc cancel"
        } else {
            "    Ctrl+S save · Enter newline · Esc cancel"
        },
        Style::default().fg(theme.muted),
    )));
    if let Some(error) = &editor.error {
        lines.push(Line::from(Span::styled(
            format!(
                "    {}",
                crate::terminal_text::sanitize_terminal_text(error)
            ),
            Style::default().fg(theme.error),
        )));
    }
    lines
}

fn outside_rm_path(command: &str) -> Option<String> {
    for segment in crate::parity_backend::split_command_segments(command) {
        let words = crate::parity_backend::shell_words(&segment);
        if words.first().map(String::as_str) != Some("rm") {
            continue;
        }
        if let Some(path) = words
            .iter()
            .skip(1)
            .find(|word| !word.starts_with('-') && word.starts_with('/'))
        {
            return Some(path.clone());
        }
    }
    None
}

fn approval_reason_and_scope(pa: &crate::app::PendingApproval) -> (String, &'static str) {
    if pa.tool_name == "run_command" {
        let command = serde_json::from_str::<serde_json::Value>(&pa.tool_args)
            .ok()
            .and_then(|arguments| arguments["command"].as_str().map(str::to_string));
        if let Some(path) = command.as_deref().and_then(outside_rm_path) {
            return (
                format!("rm outside the workspace: {path}"),
                "this exact command for this run",
            );
        }
        let compound = command.as_ref().is_some_and(|command| {
            command
                .chars()
                .any(|character| matches!(character, ';' | '|' | '&' | '$' | '`'))
        });
        return if compound && pa.network_requested {
            (
                "compound shell syntax · network requested".into(),
                "this exact command for this run",
            )
        } else if compound {
            (
                "compound shell syntax".into(),
                "this exact command for this run",
            )
        } else if pa.network_requested {
            (
                "local process · network requested".into(),
                "this exact command for this run",
            )
        } else {
            (
                "local process execution".into(),
                "this exact command for this run",
            )
        };
    }
    if pa.network_requested {
        return (
            "network-capable tool execution".into(),
            "this tool call for this run",
        );
    }
    if matches!(
        pa.tool_name.as_str(),
        "write_file"
            | "edit_file"
            | "search_replace"
            | "hashline_edit"
            | "apply_patch"
            | "delete_file"
            | "create_directory"
    ) {
        if let Ok(arguments) = serde_json::from_str::<serde_json::Value>(&pa.tool_args) {
            if let Some(reason) = crate::precise_edit::approval_reason(&pa.tool_name, &arguments) {
                return (reason, "this file for this run");
            }
        }
        return ("workspace write".into(), "this file for this run");
    }
    if pa.tool_name == "activate_skill" {
        return (
            "instructions change".into(),
            "this exact activation for this run",
        );
    }
    (
        "tool requires consent".into(),
        "this exact invocation for this run",
    )
}

fn fit_approval_row(prefix: &str, body: &str, width: u16) -> String {
    let room = usize::from(width).saturating_sub(2);
    let row = format!("{prefix}{body}");
    crate::tui::selection::truncate_cells(&row, room)
}

fn approval_argument_lines(
    pa: &crate::app::PendingApproval,
    theme: &ThemePalette,
    width: u16,
    budget: usize,
) -> Vec<Line<'static>> {
    if budget == 0 {
        return Vec::new();
    }
    let parsed = serde_json::from_str::<serde_json::Value>(&pa.tool_args).ok();
    let previewed = parsed
        .as_ref()
        .map(|arguments| crate::outbound_redaction::approval_preview(&pa.tool_name, arguments));
    if let Some(Err(error)) = previewed.as_ref() {
        return vec![Line::from(fit_approval_row(
            "    ",
            &format!("blocked: {error}"),
            width,
        ))];
    }
    let restored = previewed
        .as_ref()
        .and_then(|result| result.as_ref().ok())
        .is_some_and(|(_, restored)| *restored);
    let arguments = previewed
        .and_then(|result| result.ok())
        .map(|(arguments, _)| arguments)
        .or(parsed);
    let mut lines = Vec::new();
    if restored {
        lines.push(Line::from(Span::styled(
            fit_approval_row("    ", "restored for local approval", width),
            Style::default().fg(theme.approval_pending),
        )));
    }
    if let Some(preview) = file_edit_card_preview(&pa.tool_name, arguments.as_ref()) {
        lines.extend(approval_diff_lines(&preview, theme, width, budget));
        return lines;
    }
    if pa.tool_name == "run_command" {
        let command = arguments
            .as_ref()
            .and_then(|arguments| arguments["command"].as_str());
        if let Some(command) = command {
            let safe = crate::approval_display::command_preview(command).replace('\n', " ");
            let wrapped = crate::tui::output_layout::wrap_cells(
                &format!("    Command: {safe}"),
                usize::from(width).saturating_sub(2).max(1),
            );
            let mut rendered: Vec<Line<'static>> = Vec::new();
            let total = wrapped.len();
            let show = budget.saturating_sub(usize::from(total > budget));
            for row in wrapped.into_iter().take(show) {
                rendered.push(Line::from(Span::styled(
                    row,
                    Style::default().fg(theme.muted),
                )));
            }
            if total > show {
                rendered.push(Line::from(Span::styled(
                    format!(
                        "    … {} more rows (v to expand)",
                        total.saturating_sub(show)
                    ),
                    Style::default().fg(theme.muted),
                )));
            }
            if let Some(cwd) = arguments
                .as_ref()
                .and_then(|arguments| arguments["cwd"].as_str())
            {
                let cwd = crate::approval_display::command_preview(cwd).replace('\n', " ");
                rendered.push(Line::from(Span::styled(
                    fit_approval_row("    cwd: ", &cwd, width),
                    Style::default().fg(theme.muted),
                )));
            }
            lines.extend(rendered);
            return lines;
        }
    }

    if let Some(preview) = approval_diff_preview(&pa.tool_name, arguments.as_ref()) {
        lines.extend(approval_diff_lines(&preview, theme, width, budget));
        return lines;
    }

    let shown = arguments
        .as_ref()
        .map(ToString::to_string)
        .unwrap_or_else(|| pa.tool_args.clone());
    lines.extend(
        crate::terminal_text::sanitize_terminal_text(&shown)
            .split('\n')
            .take(budget.min(2))
            .map(|line| {
                Line::from(Span::styled(
                    fit_approval_row("    ", line, width),
                    Style::default().fg(theme.muted),
                ))
            }),
    );
    lines
}

fn file_edit_card_preview(
    tool_name: &str,
    arguments: Option<&serde_json::Value>,
) -> Option<Vec<String>> {
    let arguments = arguments?;
    if !crate::precise_edit::is_file_edit_tool(tool_name) {
        return None;
    }
    if crate::formatting::trusted_preview(tool_name, arguments).is_none() {
        if let Some(preview) = approval_diff_preview(tool_name, Some(arguments)) {
            return Some(preview);
        }
    }
    let (path, before, after) = crate::precise_edit::card_contents(tool_name, arguments)?;
    let mut lines = vec![format!(
        "@@ {} @@",
        crate::terminal_text::sanitize_terminal_text(&path)
    )];
    push_diff_side(&mut lines, '-', &before);
    push_diff_side(&mut lines, '+', &after);
    Some(lines)
}

fn approval_diff_preview(
    tool_name: &str,
    arguments: Option<&serde_json::Value>,
) -> Option<Vec<String>> {
    let arguments = arguments?;
    match tool_name {
        "edit_file" | "search_replace" => edit_pair_preview(arguments),
        "apply_patch" => patch_preview(arguments),
        _ => None,
    }
}

fn argument_str<'a>(arguments: &'a serde_json::Value, key: &str) -> Option<&'a str> {
    arguments.get(key).and_then(serde_json::Value::as_str)
}

fn sanitized_argument(arguments: &serde_json::Value, key: &str) -> String {
    argument_str(arguments, key)
        .map(crate::terminal_text::sanitize_terminal_text)
        .unwrap_or_default()
}

fn edit_pair_preview(arguments: &serde_json::Value) -> Option<Vec<String>> {
    if arguments.get("old_string").is_none() && arguments.get("new_string").is_none() {
        return None;
    }
    let old = sanitized_argument(arguments, "old_string");
    let new = sanitized_argument(arguments, "new_string");
    let mut lines = Vec::new();
    if let Some(path) = argument_str(arguments, "path")
        .or_else(|| argument_str(arguments, "file_path"))
        .filter(|path| !path.is_empty())
    {
        lines.push(format!(
            "@@ {} @@",
            crate::terminal_text::sanitize_terminal_text(path)
        ));
    }
    push_diff_side(&mut lines, '-', &old);
    push_diff_side(&mut lines, '+', &new);
    let changed = lines
        .iter()
        .any(|line| line.starts_with('+') || line.starts_with('-'));
    changed.then_some(lines)
}

fn patch_preview(arguments: &serde_json::Value) -> Option<Vec<String>> {
    let patch = argument_str(arguments, "patch")?;
    if patch.is_empty() {
        return None;
    }
    let patch = crate::terminal_text::sanitize_terminal_text(patch);
    let mut lines: Vec<String> = patch.lines().map(str::to_string).collect();
    if lines.is_empty() {
        return None;
    }
    if let Some(path) = argument_str(arguments, "path").filter(|path| !path.is_empty()) {
        let header = lines.first().map(String::as_str).unwrap_or("");
        if !header.starts_with("@@")
            && !header.starts_with("diff ")
            && !header.starts_with("---")
            && !header.starts_with("+++")
        {
            lines.insert(
                0,
                format!(
                    "@@ {} @@",
                    crate::terminal_text::sanitize_terminal_text(path)
                ),
            );
        }
    }
    Some(lines)
}

fn push_diff_side(lines: &mut Vec<String>, marker: char, text: &str) {
    if text.is_empty() {
        return;
    }
    for line in text.lines() {
        lines.push(format!("{marker}{line}"));
    }
}

fn approval_diff_lines(
    preview: &[String],
    theme: &ThemePalette,
    width: u16,
    budget: usize,
) -> Vec<Line<'static>> {
    if budget == 0 || preview.is_empty() {
        return Vec::new();
    }
    let room = usize::from(width).saturating_sub(2);
    let indent = "    ";
    let content_max = room.saturating_sub(indent.chars().count());
    let source: Vec<&str> = preview.iter().map(String::as_str).collect();
    let painted = paint_inline_diff(&source, content_max, theme);
    let truncated = painted.len() > budget;
    let body_budget = if truncated {
        budget.saturating_sub(1)
    } else {
        budget
    };
    let mut lines = Vec::new();
    for line in painted.into_iter().take(body_budget) {
        let style = line
            .spans
            .first()
            .map(|span| span.style)
            .unwrap_or_default();
        let mut spans = vec![Span::styled(indent, style)];
        spans.extend(line.spans);
        lines.push(Line::from(spans));
    }
    if truncated {
        lines.push(Line::from(Span::styled(
            fit_approval_row("    ", "… more (v to expand)", width),
            Style::default().fg(theme.muted),
        )));
    }
    lines
}

#[derive(Clone)]
struct ActivityDisplayRow {
    id: crate::agent::subagent::AgentId,
    status: crate::agent::subagent::AgentStatus,
    task: String,
    role: Option<String>,
    provider: Option<String>,
    model: Option<String>,
    phase: crate::agent::subagent::AgentExecutionPhase,
    created_at: Option<chrono::DateTime<chrono::Utc>>,
    current_action: Option<String>,
    summary: Option<String>,
    updated_at: chrono::DateTime<chrono::Utc>,
    events: Vec<crate::agent::subagent::AgentEvent>,
    recent_output: String,
    live: bool,
}

fn compacted_subagent_turn_ids(
    state: &AppState,
    last_turn_message: &std::collections::HashMap<uuid::Uuid, usize>,
) -> Vec<uuid::Uuid> {
    let mut seen = std::collections::HashSet::new();
    let mut turn_ids = Vec::new();
    for summary in &state.transcript_agent_summaries {
        if last_turn_message.contains_key(&summary.turn_id) {
            continue;
        }
        if state.streaming.is_some() && state.active_agent_turn_id == Some(summary.turn_id) {
            continue;
        }
        if seen.insert(summary.turn_id) {
            turn_ids.push(summary.turn_id);
        }
    }
    turn_ids
}

fn compaction_summary_message_index(
    state: &AppState,
    annotations: &std::collections::HashMap<
        chrono::DateTime<chrono::Utc>,
        &crate::app::TranscriptMessageAnnotation,
    >,
) -> Option<usize> {
    let message = state.messages.first()?;
    (message.role == Role::Assistant && !annotations.contains_key(&message.timestamp)).then_some(0)
}

fn render_compacted_subagent_results(
    lines: &mut Vec<Line<'static>>,
    state: &AppState,
    turn_ids: &[uuid::Uuid],
    width: u16,
) {
    if turn_ids.is_empty() {
        return;
    }
    let theme = palette(state);
    lines.push(Line::from(Span::styled(
        "  Subagent results from compacted turns",
        Style::default()
            .fg(theme.muted)
            .add_modifier(Modifier::BOLD),
    )));
    for turn_id in turn_ids {
        render_agent_activity_group(lines, state, *turn_id, width);
    }
}

#[derive(Clone)]
struct CachedActivityRow {
    key: u64,
    source: Option<std::sync::Arc<crate::agent::subagent::AgentActivitySnapshot>>,
    row: std::sync::Arc<ActivityDisplayRow>,
}

thread_local! {
    static ACTIVITY_ROW_CACHE: std::cell::RefCell<
        std::collections::HashMap<crate::agent::subagent::AgentId, CachedActivityRow>,
    > = std::cell::RefCell::new(std::collections::HashMap::new());
    #[cfg(test)]
    static ACTIVITY_ROW_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn summary_activity_row_key(summary: &crate::app::TranscriptAgentSummary) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    summary.updated_at.timestamp_nanos_opt().hash(&mut hasher);
    std::mem::discriminant(&summary.status).hash(&mut hasher);
    summary.task.hash(&mut hasher);
    summary.role.hash(&mut hasher);
    summary.provider.hash(&mut hasher);
    summary.model.hash(&mut hasher);
    summary.summary.hash(&mut hasher);
    hasher.finish()
}

fn cached_live_activity_row(
    agent: &std::sync::Arc<crate::agent::subagent::AgentActivitySnapshot>,
    build: impl FnOnce() -> ActivityDisplayRow,
) -> std::sync::Arc<ActivityDisplayRow> {
    ACTIVITY_ROW_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some(cached) = cache.get(&agent.id) {
            if cached
                .source
                .as_ref()
                .is_some_and(|source| std::sync::Arc::ptr_eq(source, agent))
            {
                return std::sync::Arc::clone(&cached.row);
            }
        }
        #[cfg(test)]
        ACTIVITY_ROW_BUILDS.with(|count| count.set(count.get().saturating_add(1)));
        let row = std::sync::Arc::new(build());
        cache.insert(
            agent.id,
            CachedActivityRow {
                key: 0,
                source: Some(std::sync::Arc::clone(agent)),
                row: std::sync::Arc::clone(&row),
            },
        );
        row
    })
}

fn cached_activity_row(
    id: crate::agent::subagent::AgentId,
    key: u64,
    build: impl FnOnce() -> ActivityDisplayRow,
) -> std::sync::Arc<ActivityDisplayRow> {
    ACTIVITY_ROW_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some(cached) = cache.get(&id) {
            if cached.source.is_none() && cached.key == key {
                return std::sync::Arc::clone(&cached.row);
            }
        }
        #[cfg(test)]
        ACTIVITY_ROW_BUILDS.with(|count| count.set(count.get().saturating_add(1)));
        let row = std::sync::Arc::new(build());
        cache.insert(
            id,
            CachedActivityRow {
                key,
                source: None,
                row: std::sync::Arc::clone(&row),
            },
        );
        row
    })
}

#[cfg(test)]
pub(crate) fn reset_activity_row_builds() {
    ACTIVITY_ROW_BUILDS.with(|count| count.set(0));
}

#[cfg(test)]
pub(crate) fn clear_activity_row_cache() {
    ACTIVITY_ROW_CACHE.with(|cache| cache.borrow_mut().clear());
    reset_activity_row_builds();
}

#[cfg(test)]
pub(crate) fn activity_row_builds() -> usize {
    ACTIVITY_ROW_BUILDS.with(|count| count.get())
}

#[cfg(test)]
pub(crate) fn time_agent_activity_rows(
    state: &AppState,
    turn_id: uuid::Uuid,
) -> std::time::Duration {
    let started = std::time::Instant::now();
    let rows = agent_activity_rows(state, turn_id);
    let elapsed = started.elapsed();
    std::hint::black_box(rows.len());
    elapsed
}

fn agent_activity_rows(
    state: &AppState,
    turn_id: uuid::Uuid,
) -> Vec<std::sync::Arc<ActivityDisplayRow>> {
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
        .map(|agent| {
            cached_live_activity_row(agent, || ActivityDisplayRow {
                id: agent.id,
                status: agent.status.clone(),
                task: crate::proactive_delegation::visible_task(&agent.task).to_string(),
                role: agent.role.clone(),
                provider: agent.provider.clone(),
                model: agent.model.clone(),
                phase: agent.phase,
                created_at: Some(agent.created_at),
                current_action: agent.current_action.clone(),
                summary: agent.result_summary.clone(),
                updated_at: agent.updated_at,
                events: agent.events.clone(),
                recent_output: agent.recent_output.clone(),
                live: true,
            })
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
            .map(|summary| {
                cached_activity_row(summary.agent_id, summary_activity_row_key(summary), || {
                    ActivityDisplayRow {
                        id: summary.agent_id,
                        status: summary.status.clone(),
                        task: crate::proactive_delegation::visible_task(&summary.task).to_string(),
                        role: summary.role.clone(),
                        provider: summary.provider.clone(),
                        model: summary.model.clone(),
                        phase: crate::agent::subagent::AgentExecutionPhase::Finished,
                        created_at: summary.created_at,
                        current_action: None,
                        summary: Some(summary.summary.clone()),
                        updated_at: summary.updated_at,
                        events: Vec::new(),
                        recent_output: String::new(),
                        live: false,
                    }
                })
            }),
    );
    rows.sort_by_key(|row| (row.created_at.unwrap_or(row.updated_at), row.id.0));
    rows
}

fn agent_status_label(status: &crate::agent::subagent::AgentStatus) -> &'static str {
    use crate::agent::subagent::AgentStatus;
    match status {
        AgentStatus::Queued => "Queued",
        AgentStatus::Running => "Running",
        AgentStatus::WaitingApproval => "Waiting for approval",
        AgentStatus::Completed => "Completed",
        AgentStatus::Failed => "Failed",
        AgentStatus::Cancelled => "Cancelled",
        AgentStatus::TimedOut => "Timed out",
        AgentStatus::Interrupted => "Interrupted",
    }
}

fn agent_status_color(status: &crate::agent::subagent::AgentStatus, theme: &ThemePalette) -> Color {
    use crate::agent::subagent::AgentStatus;
    match status {
        AgentStatus::Completed => theme.state_completed,
        AgentStatus::Failed | AgentStatus::TimedOut => theme.state_failed,
        AgentStatus::WaitingApproval => theme.state_needs_input,
        AgentStatus::Cancelled | AgentStatus::Interrupted => theme.state_idle,
        AgentStatus::Queued | AgentStatus::Running => theme.state_working,
    }
}

#[derive(Clone, Copy)]
struct AgentWorkerIcon {
    glyph: &'static str,
    color: Color,
}

const AGENT_WORKER_ICONS: [AgentWorkerIcon; 6] = [
    AgentWorkerIcon {
        glyph: "✳",
        color: Color::Rgb(232, 185, 69),
    },
    AgentWorkerIcon {
        glyph: "◆",
        color: Color::Rgb(173, 127, 255),
    },
    AgentWorkerIcon {
        glyph: "✿",
        color: Color::Rgb(244, 107, 147),
    },
    AgentWorkerIcon {
        glyph: "⬢",
        color: Color::Rgb(86, 190, 208),
    },
    AgentWorkerIcon {
        glyph: "❖",
        color: Color::Rgb(118, 199, 127),
    },
    AgentWorkerIcon {
        glyph: "✦",
        color: Color::Rgb(239, 146, 74),
    },
];

fn agent_worker_icon(id: crate::agent::subagent::AgentId) -> AgentWorkerIcon {
    let slot = usize::from(id.0.as_bytes()[0]) % AGENT_WORKER_ICONS.len();
    AGENT_WORKER_ICONS[slot]
}

fn format_agent_elapsed(seconds: u64) -> String {
    if seconds >= 3_600 {
        format!("{}h{:02}m", seconds / 3_600, seconds % 3_600 / 60)
    } else if seconds >= 60 {
        format!("{}m{:02}s", seconds / 60, seconds % 60)
    } else {
        format!("{seconds}s")
    }
}

fn render_agent_activity_group<'a>(
    lines: &mut Vec<Line<'a>>,
    state: &AppState,
    turn_id: uuid::Uuid,
    width: u16,
) {
    let rows = agent_activity_rows(state, turn_id);
    if rows.is_empty() {
        return;
    }
    let focus = state
        .agent_activity_focus
        .as_ref()
        .filter(|focus| focus.turn_id == turn_id);
    let theme = palette(state);
    lines.push(Line::from(""));
    lines.push(Line::from(vec![
        Span::styled(
            "  ▾ Subagents ",
            Style::default()
                .fg(theme.muted)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(rows.len().to_string(), Style::default().fg(theme.muted)),
    ]));
    for row in &rows {
        let selected = focus.and_then(|focus| focus.selected_agent) == Some(row.id);
        let icon = agent_worker_icon(row.id);
        let identity = active_child_color(&theme, Some(row.id), row.role.as_deref());
        let icon_color = identity.unwrap_or(icon.color);
        let role_color = identity.unwrap_or(theme.accent);
        let marker = if selected { "›" } else { " " };
        let role = crate::tui::selection::truncate_cells(
            &crate::terminal_text::sanitize_terminal_text(row.role.as_deref().unwrap_or("Agent")),
            16,
        );
        let phase = if row.status.terminal() {
            agent_status_label(&row.status).to_string()
        } else if row.phase == crate::agent::subagent::AgentExecutionPhase::Tool {
            row.current_action.as_deref().map_or_else(
                || "Running tool".to_string(),
                |action| {
                    format!(
                        "Running {}",
                        crate::terminal_text::sanitize_terminal_text(action)
                    )
                },
            )
        } else {
            row.phase.label().to_string()
        };
        let elapsed = row
            .created_at
            .map(|started| {
                let end = if row.status.terminal() {
                    row.updated_at
                } else {
                    state.agent_activity_now
                };
                let seconds = end.signed_duration_since(started).num_seconds().max(0) as u64;
                format_agent_elapsed(seconds)
            })
            .unwrap_or_default();
        let model = activity_route_label(row.provider.as_deref(), row.model.as_deref());
        let model_budget = (width as usize / 3)
            .saturating_sub(elapsed.len() + 1)
            .min(if width < 80 { 10 } else { usize::MAX });
        let model = crate::tui::selection::truncate_cells(&model, model_budget);
        let right = [model, elapsed]
            .into_iter()
            .filter(|value| !value.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        let left_width = 4 + unicode_width::UnicodeWidthStr::width(role.as_str()) + 1;
        let right_width = unicode_width::UnicodeWidthStr::width(right.as_str());
        let middle_width = (width as usize).saturating_sub(left_width + right_width + 2);
        let phase_budget = middle_width
            .saturating_sub(3)
            .saturating_sub(if row.task.is_empty() { 0 } else { 8 });
        let phase = crate::tui::selection::truncate_cells(&phase, phase_budget);
        let phase_width = unicode_width::UnicodeWidthStr::width(phase.as_str());
        let task = crate::tui::selection::truncate_cells(
            &crate::terminal_text::sanitize_terminal_text(&row.task),
            middle_width.saturating_sub(phase_width + 3),
        );
        let task = if task.is_empty() {
            String::new()
        } else {
            format!("{task} · ")
        };
        let middle_used = unicode_width::UnicodeWidthStr::width(task.as_str()) + phase_width;
        let padding =
            " ".repeat((width as usize).saturating_sub(left_width + middle_used + right_width + 1));
        lines.push(Line::from(vec![
            Span::styled(format!(" {marker}"), Style::default().fg(theme.accent)),
            Span::styled(icon.glyph, Style::default().fg(icon_color)),
            Span::styled(
                format!(" {role} "),
                Style::default().fg(role_color).add_modifier(if selected {
                    Modifier::BOLD
                } else {
                    Modifier::empty()
                }),
            ),
            Span::styled(task, Style::default().fg(theme.text)),
            Span::styled(
                phase,
                Style::default().fg(agent_status_color(&row.status, &theme)),
            ),
            Span::raw(padding),
            Span::styled(right, Style::default().fg(theme.muted)),
        ]));
        if row.status.terminal() {
            if let Some(summary) = row.summary.as_deref() {
                let summary = crate::tui::selection::truncate_cells(
                    &crate::terminal_text::sanitize_terminal_text(summary),
                    width.saturating_sub(8) as usize,
                );
                lines.push(Line::from(vec![
                    Span::styled(
                        "      ↳ ",
                        Style::default().fg(identity.unwrap_or(theme.muted)),
                    ),
                    Span::styled(summary, Style::default().fg(theme.muted)),
                ]));
            }
        }
    }
    if let Some(focus) = focus {
        if focus.detail_open {
            if let Some(row) = focus
                .selected_agent
                .and_then(|id| rows.iter().find(|row| row.id == id))
            {
                render_agent_activity_detail(lines, row.as_ref(), focus, width, theme);
            }
        }
        lines.push(Line::from(Span::styled(
            if width < 80 {
                "  ↑/↓ select · Enter · m · y/n · c · X subtree · Esc"
            } else {
                "  ↑/↓ select · Enter details · m message · y/n approval · c cancel · X subtree · Esc close"
            },
            Style::default().fg(theme.muted),
        )));
    } else {
        lines.push(Line::from(Span::styled(
            format!(
                "  {} view agents",
                state
                    .keymap
                    .primary_binding(crate::keymap::KeyAction::FocusAgentActivity)
            ),
            Style::default().fg(theme.muted),
        )));
    }
}

fn render_agent_activity_detail<'a>(
    lines: &mut Vec<Line<'a>>,
    row: &ActivityDisplayRow,
    focus: &crate::app::AgentActivityFocusState,
    width: u16,
    theme: ThemePalette,
) {
    let body_width = width.saturating_sub(10) as usize;
    let id = row.id.to_string();
    let short = id[..8].to_string();
    let id_color =
        active_child_color(&theme, Some(row.id), row.role.as_deref()).unwrap_or(theme.text);
    lines.push(Line::from(vec![
        Span::styled(
            format!("      status: {} · id: ", agent_status_label(&row.status)),
            Style::default().fg(theme.text),
        ),
        Span::styled(short, Style::default().fg(id_color)),
    ]));
    let route = activity_route_label(row.provider.as_deref(), row.model.as_deref());
    if !route.is_empty() {
        lines.push(Line::from(Span::styled(
            format!(
                "      route: {}",
                crate::tui::selection::truncate_cells(&route, body_width)
            ),
            Style::default().fg(theme.text),
        )));
    }
    let mut detail = row
        .events
        .iter()
        .map(|event| format!("{}  {}", event.at.format("%H:%M:%S"), event.message))
        .collect::<Vec<_>>();
    if detail.is_empty() {
        detail.extend(row.recent_output.lines().map(str::to_string));
    }
    let visible = 8_usize;
    let max_scroll = detail.len().saturating_sub(visible);
    let scroll = usize::from(focus.detail_scroll).min(max_scroll);
    let start = max_scroll.saturating_sub(scroll);
    for line in detail.iter().skip(start).take(visible) {
        lines.push(Line::from(Span::styled(
            format!(
                "      │ {}",
                truncate(
                    &crate::terminal_text::sanitize_terminal_text(line),
                    body_width
                )
            ),
            Style::default().fg(theme.muted),
        )));
    }
    if let Some(draft) = focus.message_draft.as_deref() {
        lines.push(Line::from(vec![
            Span::styled("      message> ", Style::default().fg(theme.accent)),
            Span::styled(
                truncate(
                    &crate::terminal_text::sanitize_terminal_text(draft),
                    body_width,
                ),
                Style::default().fg(theme.text),
            ),
        ]));
    }
    if focus.cancel_confirmation {
        lines.push(Line::from(vec![
            Span::styled(
                if focus.cancel_confirm_selected {
                    "      [Cancel]  "
                } else {
                    "      > Cancel  "
                },
                Style::default().fg(theme.text),
            ),
            Span::styled(
                if focus.cancel_subtree {
                    if focus.cancel_confirm_selected {
                        "> Stop subtree"
                    } else {
                        "[Stop subtree]"
                    }
                } else if focus.cancel_confirm_selected {
                    "> Confirm cancellation"
                } else {
                    "[Confirm cancellation]"
                },
                Style::default().fg(theme.error),
            ),
        ]));
    }
    if !row.live {
        lines.push(Line::from(Span::styled(
            "      saved terminal summary · controls unavailable",
            Style::default().fg(theme.muted),
        )));
    }
}

fn render_checkpoint_marker<'a>(
    lines: &mut Vec<Line<'a>>,
    covered_messages: usize,
    theme: &ThemePalette,
) {
    lines.push(Line::from(Span::styled(
        format!("* Context checkpoint · {covered_messages} messages · /context to inspect"),
        Style::default()
            .fg(theme.muted)
            .add_modifier(Modifier::ITALIC),
    )));
    lines.push(Line::from(""));
}

fn render_fallback_marker<'a>(
    lines: &mut Vec<Line<'a>>,
    provenance: &crate::fallback::TurnProviderProvenance,
    theme: &ThemePalette,
) {
    let primary = crate::terminal_text::sanitize_terminal_text(&format!(
        "{}/{}",
        provenance.primary_provider, provenance.primary_model
    ));
    let fallback = crate::terminal_text::sanitize_terminal_text(&format!(
        "{}/{}",
        provenance.provider, provenance.model
    ));
    let mut line = format!(
        "* Provider fallback · {primary} → {fallback} · {}",
        provenance.cause
    );
    if !provenance.detail.is_empty() {
        line.push_str(" · ");
        line.push_str(&crate::terminal_text::sanitize_terminal_text(
            &provenance.detail,
        ));
    }
    lines.push(Line::from(Span::styled(
        line,
        Style::default()
            .fg(theme.warning)
            .add_modifier(Modifier::ITALIC),
    )));
    lines.push(Line::from(""));
}

fn has_active_background(state: &AppState) -> bool {
    state
        .job_list
        .iter()
        .any(|job| job.background && !job.status.is_terminal())
        || state
            .watch_list
            .iter()
            .any(|watcher| !watcher.event.state.is_terminal())
        || state
            .delegation_list
            .iter()
            .any(|delegation| !delegation.status.is_terminal())
}

pub(crate) fn awaited_managed_job(state: &AppState) -> Option<&crate::jobs::JobInfo> {
    let calls = state.messages.last()?.tool_calls.as_ref()?;
    let awaited = |job: &&crate::jobs::JobInfo| {
        !job.status.is_terminal()
            && calls.iter().any(|call| {
                call.name == "await_job"
                    && call.status == crate::app::ToolStatus::Running
                    && call.output.is_none()
                    && serde_json::from_str::<serde_json::Value>(&call.arguments)
                        .ok()
                        .and_then(|args| {
                            args.get("job_id")
                                .and_then(|value| value.as_str())
                                .map(str::to_owned)
                        })
                        .is_some_and(|id| id == job.id.to_string())
            })
    };
    if let Some(crate::app::BackgroundActivityRef::Job(id)) = state.latest_background_activity {
        if let Some(job) = state
            .job_list
            .iter()
            .filter(awaited)
            .find(|job| job.id == id)
        {
            return Some(job);
        }
    }
    calls
        .iter()
        .filter(|call| {
            call.name == "await_job"
                && call.status == crate::app::ToolStatus::Running
                && call.output.is_none()
        })
        .find_map(|call| {
            let args: serde_json::Value = serde_json::from_str(&call.arguments).ok()?;
            let id = args.get("job_id")?.as_str()?;
            state
                .job_list
                .iter()
                .find(|job| !job.status.is_terminal() && job.id.to_string() == id)
        })
}

fn awaited_job_preview(job: &crate::jobs::JobInfo) -> Vec<String> {
    let activity = job
        .output_activity_note()
        .map(|note| format!(" · {note}"))
        .unwrap_or_default();
    let mut lines = vec![format!(
        " ◉ {} · {} · {:.0}s{activity} · /jobs",
        job.command,
        job.status.label(),
        job.elapsed.as_secs_f64()
    )];
    for (label, output) in [("stdout", &job.stdout), ("stderr", &job.stderr)] {
        let tail = output
            .split(['\n', '\r'])
            .filter(|line| !line.trim().is_empty())
            .rev()
            .take(2)
            .collect::<Vec<_>>();
        for line in tail.into_iter().rev() {
            lines.push(format!(
                "   {label}: {}",
                crate::changes::sanitize_terminal_text(line)
            ));
        }
    }
    if lines.len() == 1 {
        lines.push("   No output yet".into());
    }
    lines
}

fn live_child_agents(state: &AppState) -> Vec<&crate::agent::subagent::AgentActivitySnapshot> {
    state
        .live_agent_activity
        .iter()
        .filter(|agent| !agent.status.terminal())
        .map(std::sync::Arc::as_ref)
        .collect()
}

fn background_activity_rows(state: &AppState, available: u16) -> u16 {
    let children = live_child_agents(state).len() as u16;
    let job_rows = if let Some(job) = awaited_managed_job(state) {
        (awaited_job_preview(job).len() as u16).min(5)
    } else {
        u16::from(has_active_background(state))
    };
    let child_rows = children.min(available);
    child_rows.saturating_add(job_rows.min(available.saturating_sub(child_rows)))
}

fn active_background_count(state: &AppState) -> usize {
    state
        .job_list
        .iter()
        .filter(|job| job.background && !job.status.is_terminal())
        .count()
        + state
            .watch_list
            .iter()
            .filter(|watcher| !watcher.event.state.is_terminal())
            .count()
        + state
            .delegation_list
            .iter()
            .filter(|delegation| !delegation.status.is_terminal())
            .count()
}

fn render_background_activity(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    if area.height == 0 || area.width == 0 {
        return;
    }
    let children = live_child_agents(state);
    let child_rows = (children.len() as u16).min(area.height);
    if child_rows > 0 {
        let theme = palette(state);
        let lines = children
            .iter()
            .take(child_rows as usize)
            .map(|agent| live_child_dock_rendered(state, agent, &theme, area.width))
            .collect::<Vec<_>>();
        frame.render_widget(
            Paragraph::new(lines).style(Style::default().fg(theme.text)),
            Rect {
                height: child_rows,
                ..area
            },
        );
    }
    let rest = Rect {
        y: area.y.saturating_add(child_rows),
        height: area.height.saturating_sub(child_rows),
        ..area
    };
    if rest.height == 0 {
        return;
    }
    let area = rest;
    if let Some(job) = awaited_managed_job(state) {
        let lines = awaited_job_preview(job)
            .into_iter()
            .take(area.height as usize)
            .map(|line| {
                Line::from(crate::tui::selection::truncate_cells(
                    &crate::changes::sanitize_terminal_text(&line),
                    area.width as usize,
                ))
            })
            .collect::<Vec<_>>();
        frame.render_widget(
            Paragraph::new(lines).style(Style::default().fg(palette(state).muted)),
            area,
        );
        return;
    }
    let count = active_background_count(state);
    if count == 0 {
        return;
    }
    let selected = match state.latest_background_activity {
        Some(crate::app::BackgroundActivityRef::Job(id)) => state
            .job_list
            .iter()
            .find(|job| job.id == id && job.background && !job.status.is_terminal())
            .map(|job| {
                let recent = job
                    .stdout
                    .lines()
                    .last()
                    .or_else(|| job.stderr.lines().last())
                    .map(crate::changes::sanitize_terminal_text)
                    .filter(|line| !line.is_empty())
                    .map_or_else(String::new, |line| format!(" · {line}"));
                format!(
                    "managed job · {} · {:.0}s{}{recent}",
                    job.status.label(),
                    job.elapsed.as_secs_f64(),
                    job.output_activity_note()
                        .map(|note| format!(" · {note}"))
                        .unwrap_or_default()
                )
            }),
        Some(crate::app::BackgroundActivityRef::Watch(id)) => state
            .watch_list
            .iter()
            .find(|watcher| watcher.watch_id == id && !watcher.event.state.is_terminal())
            .map(watcher_activity_label),
        None => None,
    }
    .or_else(|| {
        state
            .watch_list
            .iter()
            .find(|watcher| !watcher.event.state.is_terminal())
            .map(watcher_activity_label)
    })
    .or_else(|| {
        state
            .delegation_list
            .iter()
            .find(|delegation| !delegation.status.is_terminal())
            .map(|delegation| {
                format!(
                    "codex-team delegation · {:?} · {}",
                    delegation.status,
                    delegation.action_categories.join("+")
                )
            })
    })
    .or_else(|| {
        state
            .job_list
            .iter()
            .find(|job| job.background && !job.status.is_terminal())
            .map(|job| {
                format!(
                    "managed job · {} · {:.0}s{}",
                    job.status.label(),
                    job.elapsed.as_secs_f64(),
                    job.output_activity_note()
                        .map(|note| format!(" · {note}"))
                        .unwrap_or_default()
                )
            })
    })
    .unwrap_or_else(|| "background activity".to_string());
    let suffix = format!(" · {count} active · /jobs");
    let suffix_width = unicode_width::UnicodeWidthStr::width(suffix.as_str());
    let prefix = crate::tui::selection::truncate_cells(
        &format!(" ◉ {selected}"),
        (area.width as usize).saturating_sub(suffix_width),
    );
    let line = format!("{prefix}{suffix}");
    frame.render_widget(
        Paragraph::new(crate::changes::sanitize_terminal_text(&line))
            .style(Style::default().fg(palette(state).muted)),
        area,
    );
}

fn live_child_dock_rendered(
    state: &AppState,
    agent: &crate::agent::subagent::AgentActivitySnapshot,
    theme: &ThemePalette,
    width: u16,
) -> Line<'static> {
    let full = live_child_dock_line(state, agent);
    let shown = crate::tui::selection::truncate_cells(&full, usize::from(width));
    let Some(color) = active_child_color(theme, Some(agent.id), agent.role.as_deref()) else {
        return Line::from(shown);
    };
    let selected = state
        .agent_activity_focus
        .as_ref()
        .and_then(|focus| focus.selected_agent)
        == Some(agent.id);
    let marker = if selected { "›" } else { " " };
    let label = format!(" {marker}{}", dock_task_label(agent));
    let label_cells = unicode_width::UnicodeWidthStr::width(label.as_str());
    let (head, tail) = split_cells_owned(&shown, label_cells);
    let mut spans = vec![Span::styled(head, Style::default().fg(color))];
    if !tail.is_empty() {
        spans.push(Span::styled(tail, Style::default().fg(theme.text)));
    }
    Line::from(spans)
}

fn live_child_dock_line(
    state: &AppState,
    agent: &crate::agent::subagent::AgentActivitySnapshot,
) -> String {
    let seconds = state
        .agent_activity_now
        .signed_duration_since(agent.created_at)
        .num_seconds()
        .max(0) as u64;
    let activity = agent
        .current_action
        .as_deref()
        .filter(|action| !action.trim().is_empty())
        .unwrap_or_else(|| agent.phase.label());
    let selected = state
        .agent_activity_focus
        .as_ref()
        .and_then(|focus| focus.selected_agent)
        == Some(agent.id);
    let marker = if selected { "›" } else { " " };
    let task = dock_task_label(agent);
    let activity = crate::terminal_text::sanitize_terminal_text(activity);
    let route = activity_route_label(agent.provider.as_deref(), agent.model.as_deref());
    let route = if route.is_empty() {
        String::new()
    } else {
        format!(" · {route}")
    };
    format!(
        " {marker}{task} · {} · {activity}{route}",
        format_agent_elapsed(seconds)
    )
}

fn activity_route_label(provider: Option<&str>, model: Option<&str>) -> String {
    let provider = provider
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(crate::terminal_text::sanitize_terminal_text);
    let model = model
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(crate::terminal_text::sanitize_terminal_text);
    match (provider, model) {
        (Some(provider), Some(model)) => format!("{provider}/{model}"),
        (None, Some(model)) => model,
        (Some(provider), None) => provider,
        (None, None) => String::new(),
    }
}

fn dock_task_label(agent: &crate::agent::subagent::AgentActivitySnapshot) -> String {
    let raw = agent.task.trim();
    let short = !raw.contains('\n') && raw.chars().count() <= 48;
    let label = if short && !raw.is_empty() {
        raw
    } else {
        agent
            .role
            .as_deref()
            .filter(|role| !role.trim().is_empty())
            .unwrap_or("Planning")
    };
    crate::terminal_text::sanitize_terminal_text(label)
}

fn watcher_activity_label(watcher: &ca_watch::WatchSnapshotV1) -> String {
    let elapsed = watcher
        .event
        .observed_at
        .signed_duration_since(watcher.started_at)
        .num_seconds()
        .max(0);
    format!(
        "{} · {} PID {} · {} · {elapsed}s · {}",
        watcher.request.label,
        watcher.request.host.display_name(),
        watcher.request.pid,
        watcher.event.state,
        watcher.event.summary,
    )
}

fn render_input(frame: &mut ratatui::Frame, area: Rect, state: &AppState, focused: bool) {
    let palette = palette(state);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(ratatui::widgets::BorderType::Rounded)
        .border_style(Style::default().fg(palette.border));
    frame.render_widget(block, area);

    let mut inner = Rect {
        x: area.x + 1,
        y: area.y + 1,
        width: area.width.saturating_sub(2),
        height: area.height.saturating_sub(2),
    };

    let previews: Vec<_> = state.input_queue.items().take(3).collect();
    let mut queue_hits = Vec::new();
    for (index, pending) in previews.iter().enumerate() {
        let marker = if state.input_queue.editing_id == Some(pending.id) {
            "Editing queued draft"
        } else if state.restored_queue_ids.contains(&pending.id) {
            "On hold"
        } else {
            "Queued"
        };
        let row_y = inner.y + index as u16;
        let show_chips =
            state.input_queue.editing_id.is_none() && index == state.input_queue.selected_index;
        let placed = if show_chips {
            queue_chip_placements(inner.width as usize)
        } else {
            Vec::new()
        };
        let text_budget = placed.first().map_or(inner.width as usize, |(_, _, cell)| {
            (*cell).saturating_sub(1)
        });
        let full = format!("{marker} · {}", pending.text.replace('\n', " "));
        let left = if text_budget == 0 {
            String::new()
        } else {
            truncate(&full, text_budget)
        };
        let prefix = format!("{marker} · ");
        let mut spans = if let Some(rest) = left.strip_prefix(&prefix) {
            vec![
                Span::styled(prefix, Style::default().fg(palette.accent)),
                Span::styled(rest.to_string(), Style::default().fg(palette.muted)),
            ]
        } else if left.is_empty() {
            Vec::new()
        } else {
            vec![Span::styled(
                left.clone(),
                Style::default().fg(palette.accent),
            )]
        };
        if let Some((_, _, first_cell)) = placed.first() {
            let text_cells = unicode_width::UnicodeWidthStr::width(left.as_str());
            let gap = first_cell.saturating_sub(text_cells);
            if gap > 0 {
                spans.push(Span::raw(" ".repeat(gap)));
            }
            for (chip_index, (action, label, cell)) in placed.iter().enumerate() {
                if chip_index > 0 {
                    spans.push(Span::raw(" "));
                }
                spans.push(Span::styled(
                    (*label).to_string(),
                    Style::default()
                        .fg(palette.accent)
                        .add_modifier(Modifier::BOLD),
                ));
                queue_hits.push(crate::tui::composer::QueueActionHit {
                    id: pending.id,
                    action: *action,
                    x: inner.x.saturating_add(*cell as u16),
                    y: row_y,
                    width: unicode_width::UnicodeWidthStr::width(*label) as u16,
                });
            }
        }
        frame.render_widget(
            Paragraph::new(Line::from(spans)),
            Rect {
                x: inner.x,
                y: row_y,
                width: inner.width,
                height: 1,
            },
        );
    }
    if !state.queue_view_open {
        *state.composer_ui.queue_action_hits.borrow_mut() = queue_hits;
    }
    let overflow = state.input_queue.len().saturating_sub(previews.len());
    let overflow_rows = u16::from(overflow > 0);
    if overflow > 0 {
        frame.render_widget(
            Paragraph::new(Span::styled(
                format!("+{overflow} more in /queue"),
                Style::default().fg(palette.muted),
            )),
            Rect {
                x: inner.x,
                y: inner.y + previews.len() as u16,
                width: inner.width,
                height: 1,
            },
        );
    }
    let preview_rows = previews.len() as u16 + overflow_rows;
    inner.y += preview_rows;
    inner.height = inner.height.saturating_sub(preview_rows);

    if state.show_image_hint_row.get() {
        if let Some(preview) = state.image_chip_preview() {
            frame.render_widget(
                Paragraph::new(Span::styled(
                    crate::tui::selection::truncate_cells(&preview, inner.width as usize),
                    Style::default().fg(palette.muted),
                )),
                Rect {
                    x: inner.x,
                    y: inner.y,
                    width: inner.width,
                    height: 1,
                },
            );
            inner.y += 1;
            inner.height = inner.height.saturating_sub(1);
        }
    }

    let paste_index = state
        .composer_ui
        .active_large_paste_index(state.input_cursor);
    if let Some(index) = paste_index {
        if let Some(payload) = state.composer_ui.large_paste_payload(index) {
            let body_rows = crate::tui::composer::PASTE_PREVIEW_ROWS.min(4) as u16;
            let strip_height = body_rows + 1;
            if inner.height > strip_height {
                let offset = state
                    .composer_ui
                    .paste_preview_scroll
                    .get(&index)
                    .copied()
                    .unwrap_or(0);
                let payload_lines: Vec<&str> = payload.lines().collect();
                let line_count = payload_lines.len().max(1);
                let max_top = line_count.saturating_sub(body_rows as usize);
                let top = offset.min(max_top);
                let end = (top + body_rows as usize).min(line_count);
                let hidden_above = top;
                let hidden_below = line_count.saturating_sub(end);
                let chars = payload.chars().count();
                let mut header = format!("[Pasted Content {chars} chars]");
                if hidden_above > 0 {
                    header.push_str(&format!(" · ↑{hidden_above}"));
                }
                if hidden_below > 0 {
                    header.push_str(&format!(" · ↓{hidden_below} more"));
                }
                frame.render_widget(
                    Paragraph::new(Span::styled(
                        header,
                        Style::default()
                            .fg(palette.accent_foreground)
                            .bg(palette.accent),
                    )),
                    Rect {
                        x: inner.x,
                        y: inner.y,
                        width: inner.width,
                        height: 1,
                    },
                );
                let mut body_lines = Vec::with_capacity(body_rows as usize);
                for line in payload_lines.iter().skip(top).take(end.saturating_sub(top)) {
                    body_lines.push(Line::from(crate::tui::selection::truncate_cells(
                        line,
                        inner.width as usize,
                    )));
                }
                while body_lines.len() < body_rows as usize {
                    body_lines.push(Line::from(""));
                }
                frame.render_widget(
                    Paragraph::new(body_lines).style(Style::default().fg(palette.muted)),
                    Rect {
                        x: inner.x,
                        y: inner.y + 1,
                        width: inner.width,
                        height: body_rows,
                    },
                );
                *state.composer_ui.paste_preview_hit.borrow_mut() =
                    crate::tui::composer::PastePreviewHit {
                        x: inner.x,
                        y: inner.y,
                        width: inner.width,
                        height: strip_height,
                    };
                inner.y += strip_height;
                inner.height = inner.height.saturating_sub(strip_height);
            } else {
                *state.composer_ui.paste_preview_hit.borrow_mut() =
                    crate::tui::composer::PastePreviewHit::default();
            }
        } else {
            *state.composer_ui.paste_preview_hit.borrow_mut() =
                crate::tui::composer::PastePreviewHit::default();
        }
    } else {
        *state.composer_ui.paste_preview_hit.borrow_mut() =
            crate::tui::composer::PastePreviewHit::default();
    }

    if state.input.is_empty() {
        let placeholder = if state.turn_lifecycle.is_active() {
            "Add a follow-up…"
        } else {
            "Ask anything…"
        };
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                composer_prompt(&palette),
                Span::styled(placeholder, Style::default().fg(palette.muted)),
            ])),
            inner,
        );
        *state.composer_ui.hit_map.borrow_mut() = crate::tui::composer::ComposerHitMap {
            text_area: Some((inner.x, inner.y, inner.width, inner.height)),
            rows: Vec::new(),
            empty_placeholder: true,
        };
    } else {
        let layout = crate::tui::composer::ComposerLayout::new(
            &state.input,
            state.input_cursor,
            inner.width as usize,
            2,
        );
        let viewport = layout.visible_window(state.composer_ui.viewport_top);
        let mut lines = Vec::with_capacity(viewport.end.saturating_sub(viewport.top));
        let mut hit_rows = Vec::with_capacity(viewport.end.saturating_sub(viewport.top));
        for (visible_index, row_index) in (viewport.top..viewport.end).enumerate() {
            let row = &layout.rows[row_index];
            let mut spans = Vec::new();
            let prefix_width = if visible_index == 0 && viewport.hidden_above > 0 {
                let marker = format!("↑{} ", viewport.hidden_above);
                let width = unicode_width::UnicodeWidthStr::width(marker.as_str()) as u16;
                spans.push(Span::styled(marker, Style::default().fg(palette.muted)));
                width
            } else if row_index == 0 {
                spans.push(composer_prompt(&palette));
                2
            } else {
                spans.push(Span::raw("  "));
                2
            };
            spans.extend(composer_row_spans(state, row.range.clone(), &palette));
            if row_index == layout.rows.len().saturating_sub(1)
                && state.input_cursor == state.input.len()
            {
                if let Some(ref ghost) = state.ghost_text {
                    spans.push(Span::styled(
                        ghost.as_str(),
                        Style::default().fg(palette.muted),
                    ));
                }
            }
            if visible_index + 1 == viewport.end.saturating_sub(viewport.top)
                && viewport.hidden_below > 0
            {
                spans.push(Span::styled(
                    format!(" ↓{}", viewport.hidden_below),
                    Style::default().fg(palette.muted),
                ));
            }
            hit_rows.push(crate::tui::composer::ComposerRowHit {
                y: inner.y.saturating_add(visible_index as u16),
                prefix_width,
                boundaries: row.boundaries.clone(),
            });
            lines.push(Line::from(spans));
        }
        frame.render_widget(Paragraph::new(lines), inner);
        *state.composer_ui.hit_map.borrow_mut() = crate::tui::composer::ComposerHitMap {
            text_area: Some((inner.x, inner.y, inner.width, inner.height)),
            rows: hit_rows,
            empty_placeholder: false,
        };
    }

    if focused && composer_has_focus(state) && state.cursor_blink_visible {
        if let Some(position) = composer_cursor_position(inner, state) {
            render_white_composer_cursor(frame, position);
        }
    }
}

fn render_white_composer_cursor(frame: &mut ratatui::Frame, position: ratatui::layout::Position) {
    frame.buffer_mut()[(position.x, position.y)]
        .set_style(Style::default().fg(Color::Black).bg(Color::White));
}

fn composer_prompt(palette: &ThemePalette) -> Span<'static> {
    Span::styled(
        "› ",
        Style::default()
            .fg(palette.text)
            .add_modifier(Modifier::BOLD),
    )
}

fn composer_row_spans<'a>(
    state: &'a AppState,
    range: std::ops::Range<usize>,
    palette: &ThemePalette,
) -> Vec<Span<'a>> {
    if range.is_empty() {
        return Vec::new();
    }
    let mut spans = Vec::new();
    let mut cursor = range.start;
    for element in state
        .composer_ui
        .atomic_elements
        .iter()
        .filter(|element| element.range.start < range.end && element.range.end > range.start)
    {
        let start = element.range.start.max(range.start);
        let end = element.range.end.min(range.end);
        if cursor < start {
            push_plain_composer_spans(&mut spans, &state.input[cursor..start], palette);
        }
        let style = match element.kind {
            crate::tui::composer::AtomicKind::Folder {
                outside_workspace: true,
            } => Style::default()
                .fg(palette.warning)
                .bg(palette.title_hint_background),
            _ => Style::default()
                .fg(palette.accent_foreground)
                .bg(palette.accent),
        };
        spans.push(Span::styled(&state.input[start..end], style));
        cursor = end;
    }
    if cursor < range.end {
        push_plain_composer_spans(&mut spans, &state.input[cursor..range.end], palette);
    }
    spans
}

fn push_plain_composer_spans<'a>(spans: &mut Vec<Span<'a>>, text: &'a str, palette: &ThemePalette) {
    if text.is_empty() {
        return;
    }
    let plain = Style::default().fg(palette.text);
    let token = Style::default()
        .fg(palette.accent_foreground)
        .bg(palette.accent);
    let mut last = 0;
    for range in composer_token_ranges(text) {
        if range.start > last {
            spans.push(Span::styled(&text[last..range.start], plain));
        }
        if range.end > range.start {
            spans.push(Span::styled(&text[range.start..range.end], token));
        }
        last = range.end;
    }
    if last < text.len() {
        spans.push(Span::styled(&text[last..], plain));
    }
}

fn composer_token_ranges(text: &str) -> Vec<std::ops::Range<usize>> {
    let mut ranges = Vec::new();
    let mut chars = text.char_indices().peekable();
    let mut previous_whitespace = true;
    while let Some((index, character)) = chars.next() {
        if previous_whitespace && character == '/' {
            if let Some((next_index, next)) = chars.peek().copied() {
                if next.is_ascii_alphabetic() {
                    let mut end = next_index + next.len_utf8();
                    chars.next();
                    while let Some((offset, token_char)) = chars.peek().copied() {
                        if token_char.is_ascii_alphanumeric()
                            || token_char == '_'
                            || token_char == '-'
                        {
                            end = offset + token_char.len_utf8();
                            chars.next();
                        } else {
                            break;
                        }
                    }
                    ranges.push(index..end);
                    previous_whitespace = false;
                    continue;
                }
            }
        } else if previous_whitespace && character == '@' {
            let mut end = index + character.len_utf8();
            let mut any = false;
            while let Some((offset, token_char)) = chars.peek().copied() {
                if token_char.is_whitespace() {
                    break;
                }
                any = true;
                end = offset + token_char.len_utf8();
                chars.next();
            }
            if any {
                ranges.push(index..end);
            }
            previous_whitespace = false;
            continue;
        }
        previous_whitespace = character.is_whitespace();
    }
    ranges
}

pub(crate) fn composer_has_focus(state: &AppState) -> bool {
    state.composer_focus == crate::app::ComposerFocus::Composer
        && state.transcript_link_mode.is_none()
        && !suggestion_overlay_open(state)
        && state.provider_auth.is_none()
        && state.theme_manager.is_none()
        && state.scratch_delete_confirmation.is_none()
        && state.statusline_manager.is_none()
        && state.trace_delete_confirmation.is_none()
        && state.project_init.is_none()
        && state.loop_guard_interaction.is_none()
}

fn composer_cursor_position(inner: Rect, state: &AppState) -> Option<ratatui::layout::Position> {
    if inner.is_empty() {
        return None;
    }
    let layout = crate::tui::composer::ComposerLayout::new(
        &state.input,
        state.input_cursor,
        inner.width as usize,
        2,
    );
    let viewport = layout.visible_window(state.composer_ui.viewport_top);
    if layout.cursor_row < viewport.top || layout.cursor_row >= viewport.end {
        return None;
    }
    let column = 2_usize.saturating_add(layout.cursor_column);
    if column >= inner.width as usize {
        return None;
    }
    Some(ratatui::layout::Position::new(
        inner.x.saturating_add(column as u16),
        inner
            .y
            .saturating_add(layout.cursor_row.saturating_sub(viewport.top) as u16),
    ))
}

fn status_is_error(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    if lower.contains("could not") {
        return true;
    }
    lower
        .split(|character: char| !character.is_ascii_alphanumeric())
        .any(|word| {
            matches!(
                word,
                "error" | "errors" | "failed" | "unable" | "denied" | "invalid"
            )
        })
}

fn status_notice_source(state: &AppState) -> Option<&str> {
    if state.turn_lifecycle.phase == crate::activity::ActivityPhase::Paused {
        return None;
    }
    state
        .turn_recovery
        .notice
        .as_deref()
        .filter(|_| !state.turn_lifecycle.is_active())
        .or(state.status_message.as_deref())
        .filter(|message| !message.starts_with("Paused") && !message.contains("Press Esc"))
}

fn notice_toast(state: &AppState) -> Option<crate::app::UiToast> {
    if let Some(toast) = state.toast.as_ref().filter(|toast| toast.is_visible()) {
        return Some(toast.clone());
    }
    let message = crate::terminal_text::sanitize_terminal_text(status_notice_source(state)?);
    if message.is_empty() {
        return None;
    }
    if status_is_error(&message) {
        return Some(crate::app::UiToast {
            message,
            kind: crate::app::ToastKind::Error,
            expires_at: std::time::Instant::now() + std::time::Duration::from_secs(86_400),
        });
    }
    let hash = {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        message.hash(&mut hasher);
        hasher.finish()
    };
    let now = std::time::Instant::now();
    let started = match state.status_notice_at.get() {
        Some((seen, at)) if seen == hash => at,
        _ => {
            state.status_notice_at.set(Some((hash, now)));
            now
        }
    };
    let expires_at = started + std::time::Duration::from_millis(1_600);
    (now < expires_at).then_some(crate::app::UiToast {
        message,
        kind: crate::app::ToastKind::Success,
        expires_at,
    })
}

fn format_status_token_count(total: u64) -> String {
    if total >= 1_000_000_000 {
        format!("{:.1}B tokens", total as f64 / 1_000_000_000.0)
    } else if total >= 1_000_000 {
        format!("{:.1}M tokens", total as f64 / 1_000_000.0)
    } else if total >= 1_000 {
        format!("{:.1}k tokens", total as f32 / 1_000.0)
    } else {
        format!("{total} tokens")
    }
}

fn statusline_field_value(
    state: &AppState,
    field: &crate::ui_settings::StatusField,
    include_hints: bool,
) -> Option<StatuslineText> {
    let muted = StatuslineTone::Muted;
    let (value, tone) = match field {
        crate::ui_settings::StatusField::Messages => (!state.messages.is_empty())
            .then(|| format!("{} messages", state.messages.len()))
            .map(|text| (text, muted)),
        crate::ui_settings::StatusField::Tokens => {
            let total = state.token_count.0.saturating_add(state.token_count.1);
            if total == 0 {
                None
            } else {
                Some((format_status_token_count(u64::from(total)), muted))
            }
        }
        crate::ui_settings::StatusField::ContextPercent => {
            let percent = crate::tui::dashboard::context_window_percent(
                state.current_context_tokens,
                state.current_context_window_tokens,
            )?;
            Some((format!("{percent}% context"), context_percent_tone(percent)))
        }
        crate::ui_settings::StatusField::Model => state
            .current_model
            .as_ref()
            .map(|model| (format!("model {}", model.display_name), muted)),
        crate::ui_settings::StatusField::Profile => {
            Some((format!("profile {}", state.active_profile.label()), muted))
        }
        crate::ui_settings::StatusField::Mode => Some((
            format!("mode {}", state.mode.status_label(&state.approval)),
            muted,
        )),
        crate::ui_settings::StatusField::Workspace => std::path::Path::new(&state.cwd)
            .file_name()
            .map(|name| (format!("workspace {}", name.to_string_lossy()), muted)),
        crate::ui_settings::StatusField::GitBranch => state
            .attached_worktree
            .as_ref()
            .map(|record| record.branch.clone())
            .or_else(|| state.status_git_branch.clone())
            .map(|branch| (format!("branch {branch}"), muted)),
        crate::ui_settings::StatusField::GenerationSpeed => state
            .latest_generation_speed_tenths
            .map(|tenths| (format!("{}.{:01} tok/s", tenths / 10, tenths % 10), muted)),
        crate::ui_settings::StatusField::SittingCost => {
            Some((state.sitting_cost.compact_label(), muted))
        }
        crate::ui_settings::StatusField::Custom => state
            .status_command
            .output
            .clone()
            .map(|text| (text, muted)),
        crate::ui_settings::StatusField::SendHint if include_hints => {
            Some(("Enter send".into(), muted))
        }
        crate::ui_settings::StatusField::HistoryHint if include_hints => {
            Some(("↑↓ history".into(), muted))
        }
        crate::ui_settings::StatusField::CommandsHint if include_hints => {
            Some(("/ commands".into(), muted))
        }
        crate::ui_settings::StatusField::SendHint
        | crate::ui_settings::StatusField::HistoryHint
        | crate::ui_settings::StatusField::CommandsHint => None,
    }?;
    let value = crate::terminal_text::sanitize_terminal_text(&value);
    (!value.is_empty()).then_some(StatuslineText { text: value, tone })
}

fn suggestion_overlay_open(state: &AppState) -> bool {
    state.model_picker_open
        || state.config_hub.is_some()
        || state.sandbox_hub.is_some()
        || state.context_limit_editor.is_some()
        || state.model_prompt_cache_editor.is_some()
        || state.provider_manager.is_some()
        || state.provider_discovery.is_some()
        || state.provider_editor.is_some()
        || state.session_picker_open
        || state.session_portability.is_some()
        || state.session_retention.is_some()
        || state.timeline_open
        || state.queue_view_open
        || state.pager_open
        || state.dashboard.open
        || state.usage_modal.is_some()
        || state.change_review.open
        || state.change_walkthrough.is_some()
        || state.terminal_manager.is_some()
        || state.copy_picker.is_some()
        || state.notification_picker.is_some()
        || state.command_output_picker.is_some()
        || state.output_full_confirmation.is_some()
        || state.reasoning_picker.is_some()
        || state.route_preset_picker.is_some()
        || state.route_preset_overwrite.is_some()
        || state.jobs_view_open
        || state.btw.is_some()
        || state.voice.is_some()
        || state.history_search.is_some()
        || state.prompt_stash.is_some()
        || state.hook_manager.is_some()
        || state.permission_manager.is_some()
        || state.memory_manager.is_some()
        || state.personality_editor.is_some()
        || state.privacy_editor.is_some()
        || state.multi_run_manager.is_some()
        || state.task_graph_manager.is_some()
        || state.plan_workflow_graph.is_some()
        || state.keymap_hub.is_some()
        || state.workflow_preview.is_some()
        || state.workflow_clear_confirmation.is_some()
        || state.worktree_cleanup_confirmation.is_some()
        || state.worktree_setup_confirmation.is_some()
        || state.support_bundle_confirmation.is_some()
        || state.setup_import_confirmation.is_some()
        || (state.interaction.is_some() && !state.interaction_parked)
        || state.workspace_trust_prompt
        || state.transcript_link_mode.is_some()
}

fn transcript_activity_clicks_blocked(state: &AppState) -> bool {
    suggestion_overlay_open(state)
        || state.provider_auth.is_some()
        || state.slash_palette_open
        || state.file_picker_open
        || state.composer_ui.path_completion.open
        || state.theme_manager.is_some()
        || state.scratch_delete_confirmation.is_some()
        || state.statusline_manager.is_some()
        || state.trace_delete_confirmation.is_some()
        || state.project_init.is_some()
        || state.loop_guard_interaction.is_some()
}

fn render_user_prompt_card<'a>(
    lines: &mut Vec<Line<'a>>,
    content: &str,
    width: u16,
    theme: ThemePalette,
    message_index: usize,
    scroll_offset: usize,
) -> UserPromptCardSpan {
    if width == 0 {
        return UserPromptCardSpan::default();
    }
    let style = painted(theme.text, theme.title_hint_background);
    let (body, sent_images) = split_sent_image_record(content);
    let safe = crate::terminal_text::sanitize_terminal_text(body).replace('\t', "    ");
    let layout = crate::tui::composer::ComposerLayout::new(
        &safe,
        safe.len(),
        width.saturating_sub(4) as usize,
        0,
    );
    let total_rows = layout.rows.len();
    let window = crate::tui::composer::USER_PROMPT_CARD_ROWS.max(1);
    let max_top = total_rows.saturating_sub(window);
    let top = scroll_offset.min(max_top);
    let end = (top + window).min(total_rows);
    let hidden_above = top;
    let hidden_below = total_rows.saturating_sub(end);
    let first_line = lines.len();
    lines.push(Line::from("").style(style));
    for (visible_index, row_index) in (top..end).enumerate() {
        let row = &layout.rows[row_index];
        let row_text = &safe[row.range.clone()];
        let mut prefix = if row_index == 0 { " › " } else { "   " }.to_string();
        if visible_index == 0 && hidden_above > 0 {
            prefix = format!(" ↑{hidden_above} ");
        }
        let body_width = usize::from(width.saturating_sub(4)).saturating_sub(
            unicode_width::UnicodeWidthStr::width(prefix.as_str()).saturating_sub(3),
        );
        let mut text = crate::tui::selection::truncate_cells(row_text, body_width.max(1));
        if visible_index + 1 == end.saturating_sub(top) && hidden_below > 0 {
            let marker = format!(" ↓{hidden_below} more ");
            let marker_width = unicode_width::UnicodeWidthStr::width(marker.as_str());
            if marker_width < body_width {
                let keep = body_width - marker_width;
                text = crate::tui::selection::truncate_cells(row_text, keep.max(1));
                text.push_str(&marker);
            } else {
                text = marker;
            }
        }
        let mut spans = vec![Span::styled(prefix, style.add_modifier(Modifier::BOLD))];
        spans.extend(image_placeholder_spans(&text, sent_images, theme, style));
        lines.push(Line::from(spans).style(style));
    }
    lines.push(Line::from("").style(style));
    UserPromptCardSpan {
        message_index,
        first_line,
        height: lines.len().saturating_sub(first_line),
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct UserPromptCardSpan {
    pub(crate) message_index: usize,
    pub(crate) first_line: usize,
    pub(crate) height: usize,
}

pub(crate) fn split_sent_image_record(content: &str) -> (&str, Option<u32>) {
    let marker = "\n\n[sent-images:";
    let Some(start) = content.rfind(marker) else {
        return (content, None);
    };
    let rest = &content[start + marker.len()..];
    let Some(end) = rest.find(']') else {
        return (content, None);
    };
    if !rest[end + 1..].trim().is_empty() {
        return (content, None);
    }
    let count = rest[..end].parse::<u32>().ok();
    (&content[..start], count)
}

fn image_placeholder_spans(
    text: &str,
    sent: Option<u32>,
    theme: ThemePalette,
    base: Style,
) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    let mut cursor = 0usize;
    while let Some(relative) = text[cursor..].find("[Image #") {
        let start = cursor + relative;
        let after = start + "[Image #".len();
        let Some(end_rel) = text[after..].find(']') else {
            break;
        };
        let end = after + end_rel + 1;
        let number = text[after..after + end_rel].parse::<u32>().ok();
        if cursor < start {
            spans.push(Span::styled(text[cursor..start].to_string(), base));
        }
        let chip_style = match (sent, number) {
            (Some(sent), Some(number)) if number >= 1 && number <= sent => {
                base.fg(theme.accent).add_modifier(Modifier::BOLD)
            }
            (Some(_), Some(_)) => base.fg(theme.muted).add_modifier(Modifier::CROSSED_OUT),
            _ => base,
        };
        spans.push(Span::styled(text[start..end].to_string(), chip_style));
        cursor = end;
    }
    if cursor < text.len() {
        spans.push(Span::styled(text[cursor..].to_string(), base));
    }
    spans
}

fn render_reasoning_block<'a>(
    lines: &mut Vec<Line<'a>>,
    thinking: &str,
    expanded: bool,
    duration_ms: Option<u64>,
    width: u16,
    theme: ThemePalette,
) {
    let safe = crate::terminal_text::sanitize_terminal_text(thinking);
    let duration = duration_ms.map_or_else(String::new, |millis| {
        format!(" for {:.1}s", millis as f64 / 1_000.0)
    });
    lines.push(Line::from(Span::styled(
        format!("{} Thought{duration}", if expanded { "▾" } else { "◆" }),
        Style::default()
            .fg(theme.muted)
            .add_modifier(Modifier::BOLD),
    )));
    if expanded {
        for line in render_safe_markdown(&safe, width.saturating_sub(2), false, theme, true) {
            lines.push(Line::from(
                line.spans
                    .into_iter()
                    .map(|span| {
                        Span::styled(span.content.into_owned(), Style::default().fg(theme.muted))
                    })
                    .collect::<Vec<_>>(),
            ));
        }
    }
}

fn render_turn_footer<'a>(
    lines: &mut Vec<Line<'a>>,
    annotation: &crate::app::TranscriptMessageAnnotation,
    theme: &ThemePalette,
) {
    if annotation.terminal_outcome.is_none() {
        return;
    }
    let mut parts = Vec::new();
    match (annotation.provider.as_deref(), annotation.model.as_deref()) {
        (Some(provider), Some(model)) => parts.push(format!(
            "{}/{}",
            crate::terminal_text::sanitize_terminal_text(provider),
            crate::terminal_text::sanitize_terminal_text(model)
        )),
        (Some(provider), None) => {
            parts.push(crate::terminal_text::sanitize_terminal_text(provider));
        }
        (None, Some(model)) => {
            parts.push(crate::terminal_text::sanitize_terminal_text(model));
        }
        (None, None) => {}
    }
    if let Some(duration_ms) = annotation.total_turn_duration_ms {
        parts.push(format_turn_duration(duration_ms));
    }
    match annotation.terminal_outcome {
        Some(crate::app::TranscriptTurnOutcome::Cancelled) => parts.push("interrupted".into()),
        Some(crate::app::TranscriptTurnOutcome::Failed) => parts.push("failed".into()),
        Some(crate::app::TranscriptTurnOutcome::Completed) | None => {}
    }
    if parts.is_empty() {
        return;
    }
    lines.push(Line::from(Span::styled(
        parts.join(" · "),
        Style::default().fg(theme.muted),
    )));
}

pub(crate) fn format_turn_duration(duration_ms: u64) -> String {
    if duration_ms < 1_000 {
        format!("{duration_ms}ms")
    } else if duration_ms < 60_000 {
        format!(
            "{}.{:01}s",
            duration_ms / 1_000,
            (duration_ms % 1_000) / 100
        )
    } else {
        let seconds = duration_ms / 1_000;
        format!("{}m {:02}s", seconds / 60, seconds % 60)
    }
}

fn render_safe_markdown(
    input: &str,
    width: u16,
    line_numbers: bool,
    theme: ThemePalette,
    syntax_highlighting: bool,
) -> Vec<Line<'static>> {
    render_safe_markdown_document(input, width, line_numbers, theme, syntax_highlighting, None)
        .lines
}

fn render_safe_markdown_document(
    input: &str,
    width: u16,
    line_numbers: bool,
    theme: ThemePalette,
    syntax_highlighting: bool,
    prose_width: Option<u16>,
) -> crate::markdown::MarkdownDocument {
    if let Some(cached) = transcript_cache::memo_document(
        input,
        width,
        line_numbers,
        syntax_highlighting,
        theme,
        prose_width,
    ) {
        return cached;
    }
    let safe = crate::terminal_text::sanitize_terminal_text(input);
    let mut palette = markdown_palette(theme);
    palette.syntax_highlighting = syntax_highlighting;
    let rendered = markdown::render_markdown_document_with_palette(
        &safe,
        width,
        line_numbers,
        palette,
        prose_width,
    );
    let document = crate::markdown::MarkdownDocument {
        lines: rendered
            .lines
            .into_iter()
            .map(|line| {
                Line::from(
                    line.spans
                        .into_iter()
                        .map(|span| Span::styled(span.content.into_owned(), span.style))
                        .collect::<Vec<_>>(),
                )
            })
            .collect(),
        links: rendered.links,
    };
    transcript_cache::memo_insert(
        input,
        width,
        line_numbers,
        syntax_highlighting,
        theme,
        prose_width,
        &document,
    );
    document
}

fn render_workspace_trust_prompt(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    let ws_path = state
        .workspace
        .roots()
        .iter()
        .find(|r| r.primary)
        .map(|r| r.path.to_string_lossy().to_string())
        .unwrap_or_else(|| "unknown".into());
    let lines = vec![
        Line::from(""),
        Line::from(Span::styled(
            "  Trust this workspace?",
            Style::default().add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
        Line::from(format!("  {ws_path}")),
        Line::from(""),
        Line::from("  Until trusted, tools that can read or write this directory stay blocked."),
        Line::from(""),
        Line::from(vec![
            Span::styled("  y", Style::default().add_modifier(Modifier::BOLD)),
            Span::raw("  Trust this workspace (saved to config trusted_workspaces)"),
        ]),
        Line::from(vec![
            Span::styled("  n", Style::default().add_modifier(Modifier::BOLD)),
            Span::raw("  Exit without trusting"),
        ]),
        Line::from(""),
        Line::from("  Headless recovery: --trust is process-only fresh-workspace authority"),
        Line::from("  (does not save trusted_workspaces; cannot combine with --continue/resume)."),
    ];
    let block = Block::default()
        .title(" Workspace Trust ")
        .borders(Borders::ALL)
        .style(Style::default().bg(palette(state).surface));
    let popup = centered_rect(72, 16, area);
    frame.render_widget(Clear, popup);
    let paragraph = Paragraph::new(Text::from(lines))
        .block(block)
        .wrap(Wrap { trim: false });
    frame.render_widget(paragraph, popup);
}

fn render_config_hub(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    let Some(hub) = state.config_hub.as_ref() else {
        return;
    };
    let sheet = area.inner(ratatui::layout::Margin {
        horizontal: 1,
        vertical: 1,
    });
    if sheet.width < 8 || sheet.height < 6 {
        return;
    }
    let theme = palette(state);
    frame.render_widget(Clear, sheet);
    frame.render_widget(
        Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(theme.border)),
        sheet,
    );
    let inner = sheet.inner(ratatui::layout::Margin {
        horizontal: 1,
        vertical: 1,
    });
    let mut hits = Vec::new();
    render_settings_title(frame, inner, theme);
    hits.push((inner.y, crate::app::ConfigHubHit::Close));
    let search = if hub.filter.is_empty() {
        if hub.search_focused {
            "/".to_string()
        } else {
            "/ to search".to_string()
        }
    } else {
        hub.filter.clone()
    };
    frame.render_widget(
        Paragraph::new(Span::styled(
            format!(" {search}"),
            Style::default().fg(if hub.search_focused {
                theme.text
            } else {
                theme.muted
            }),
        )),
        Rect {
            x: inner.x,
            y: inner.y + 1,
            width: inner.width,
            height: 1,
        },
    );
    let body = Rect {
        x: inner.x,
        y: inner.y + 3,
        width: inner.width,
        height: inner.height.saturating_sub(5),
    };
    let footer = Rect {
        x: inner.x,
        y: inner.bottom().saturating_sub(2),
        width: inner.width,
        height: 2,
    };
    match &hub.page {
        crate::app::ConfigHubPage::List => {
            render_settings_list(frame, body, state, hub, theme, &mut hits)
        }
        crate::app::ConfigHubPage::Choices(page) => {
            render_settings_choices(frame, body, hub, page, theme, &mut hits)
        }
        crate::app::ConfigHubPage::Personality(page) => {
            render_personality_settings(frame, body, page, theme)
        }
    }
    let hint = settings_footer(hub);
    frame.render_widget(
        Paragraph::new(Span::styled(
            "Tip · / searches settings",
            Style::default()
                .fg(theme.muted)
                .add_modifier(Modifier::ITALIC),
        )),
        Rect {
            x: footer.x,
            y: footer.y,
            width: footer.width,
            height: 1,
        },
    );
    frame.render_widget(
        Paragraph::new(Span::styled(
            crate::tui::selection::truncate_cells(&hint, footer.width as usize),
            Style::default().fg(theme.muted),
        )),
        Rect {
            x: footer.x,
            y: footer.y + 1,
            width: footer.width,
            height: 1,
        },
    );
    *hub.hits.borrow_mut() = hits;
}

fn render_settings_title(frame: &mut ratatui::Frame, inner: Rect, theme: ThemePalette) {
    let title = "Settings";
    let close = "[x]";
    let gap = (inner.width as usize)
        .saturating_sub(title.len())
        .saturating_sub(close.len());
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(
                title,
                Style::default()
                    .fg(theme.strong)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw(" ".repeat(gap)),
            Span::styled(close, Style::default().fg(theme.muted)),
        ])),
        Rect {
            x: inner.x,
            y: inner.y,
            width: inner.width,
            height: 1,
        },
    );
}

fn settings_footer(hub: &crate::app::ConfigHubState) -> String {
    match &hub.page {
        crate::app::ConfigHubPage::Choices(_) => {
            "↑↓/j/k nav  Enter select  double-click select  Esc back  F2/Esc close".into()
        }
        crate::app::ConfigHubPage::Personality(page) => {
            if page.editing {
                "Type  Enter newline  Esc stop editing  then Save".into()
            } else {
                "↑↓/j/k nav  Enter edit or open  Esc back".into()
            }
        }
        crate::app::ConfigHubPage::List => {
            let visible = hub.visible_items();
            let item = visible.get(hub.selected_idx).copied();
            let mut parts = vec!["↑↓/j/k nav".to_string(), "g/G top/btm".into()];
            if item.is_some_and(|item| item.choices.is_some()) {
                parts.push("Space toggle".into());
            }
            parts.push("Enter open".into());
            if item.is_some_and(|item| item.opens_screen) {
                parts.push("→ expand".into());
            }
            parts.push("/ search".into());
            if item.is_some_and(|item| item.reset.is_some()) {
                parts.push("d reset".into());
            }
            parts.push("F2/Esc close".into());
            parts.join("  ")
        }
    }
}

fn render_personality_settings(
    frame: &mut ratatui::Frame,
    area: Rect,
    page: &crate::app::PersonalitySettingsPage,
    theme: ThemePalette,
) {
    let labels = ["Personality", "Pre-prompt", "Guided questions", "Save"];
    let mut lines = Vec::new();
    for (index, label) in labels.iter().enumerate() {
        let marker = if page.selected == index { "▸ " } else { "  " };
        lines.push(Line::from(Span::styled(
            format!("{marker}{label}"),
            Style::default().fg(if page.selected == index {
                theme.accent
            } else {
                theme.text
            }),
        )));
    }
    lines.push(Line::raw(""));
    let body = if page.selected == 0 {
        page.personality.as_str()
    } else if page.selected == 1 {
        page.pre_prompt.as_str()
    } else if page.selected == 2 {
        "Open the question walkthrough."
    } else {
        "Write both fields to personality.md."
    };
    lines.push(Line::from(Span::styled(
        body,
        Style::default().fg(theme.muted),
    )));
    if let Some(error) = &page.error {
        lines.push(Line::from(Span::styled(
            error.clone(),
            Style::default().fg(theme.error),
        )));
    }
    if let Some(notice) = &page.notice {
        lines.push(Line::from(Span::styled(
            notice.clone(),
            Style::default().fg(theme.success),
        )));
    }
    frame.render_widget(
        Paragraph::new(Text::from(lines)).wrap(Wrap { trim: false }),
        area,
    );
}

/// Move `scroll` only far enough to keep `focus_start..focus_end` inside the viewport.
/// A focus taller than the viewport stays pinned to its first line.
pub(crate) fn reveal_settings_window(
    scroll: usize,
    focus_start: usize,
    focus_end: usize,
    height: usize,
    total: usize,
) -> usize {
    if height == 0 || total == 0 {
        return 0;
    }
    let max_scroll = total.saturating_sub(height);
    let focus_start = focus_start.min(total - 1);
    let focus_end = focus_end.max(focus_start + 1).min(total);
    if focus_end.saturating_sub(focus_start) > height {
        return focus_start.min(max_scroll);
    }
    let mut scroll = scroll.min(max_scroll);
    if focus_start < scroll {
        scroll = focus_start;
    } else if focus_end > scroll + height {
        scroll = focus_end.saturating_sub(height);
    }
    scroll.min(max_scroll)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SettingsMark {
    Gap,
    Header,
    Item(usize),
    Detail,
}

fn settings_focus(marks: &[SettingsMark], selected: usize) -> (usize, usize) {
    let Some(row) = marks
        .iter()
        .position(|mark| matches!(mark, SettingsMark::Item(index) if *index == selected))
    else {
        return (0, 1);
    };
    let start = if row > 0 && matches!(marks[row - 1], SettingsMark::Header) {
        row - 1
    } else {
        row
    };
    let end = if matches!(marks.get(row + 1), Some(SettingsMark::Detail)) {
        row + 2
    } else {
        row + 1
    };
    (start, end)
}

fn settings_list_lines(
    hub: &crate::app::ConfigHubState,
    theme: ThemePalette,
    width: usize,
    show_descriptions: bool,
) -> Vec<(SettingsMark, Line<'static>)> {
    let visible = hub.visible_items();
    let selected = hub.selected_idx.min(visible.len().saturating_sub(1));
    let mut lines = Vec::new();
    if visible.is_empty() {
        lines.push((
            SettingsMark::Detail,
            Line::from(Span::styled(
                "No matching settings",
                Style::default().fg(theme.muted),
            )),
        ));
        return lines;
    }
    let note_column = show_descriptions
        .then(|| settings_note_column(&visible, width))
        .flatten();
    let mut last_section = None;
    for (index, item) in visible.iter().enumerate() {
        if hub.filter.is_empty() && last_section != Some(item.section) {
            last_section = Some(item.section);
            if !lines.is_empty() {
                lines.push((SettingsMark::Gap, Line::from("")));
            }
            let title = item.section.title();
            let rule = "─".repeat(width.saturating_sub(title.len()).saturating_sub(1));
            lines.push((
                SettingsMark::Header,
                Line::from(vec![
                    Span::styled(
                        title.to_string(),
                        Style::default()
                            .fg(theme.muted)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(format!(" {rule}"), Style::default().fg(theme.border)),
                ]),
            ));
        }
        let chosen = index == selected;
        let value = crate::terminal_text::sanitize_terminal_text(&item.value);
        let chevron = if item.opens_screen { " ›" } else { "" };
        let label = format!(
            "▶ {}",
            crate::terminal_text::sanitize_terminal_text(&item.label)
        );
        let right = format!("{value}{chevron}");
        let column =
            note_column.unwrap_or_else(|| unicode_width::UnicodeWidthStr::width(label.as_str()));
        let row = settings_note_line(
            &label,
            &item.description,
            &right,
            width,
            show_descriptions.then_some(column),
            chosen,
            theme,
        );
        lines.push((SettingsMark::Item(index), row));
    }
    lines
}

fn settings_note_column(visible: &[&crate::app::ConfigHubItem], width: usize) -> Option<usize> {
    let label_width = |item: &crate::app::ConfigHubItem| {
        let label = format!(
            "▶ {}",
            crate::terminal_text::sanitize_terminal_text(&item.label)
        );
        unicode_width::UnicodeWidthStr::width(label.as_str())
    };
    let right_width = |item: &crate::app::ConfigHubItem| {
        let value = crate::terminal_text::sanitize_terminal_text(&item.value);
        let chevron = if item.opens_screen { " ›" } else { "" };
        let right = format!("{value}{chevron}");
        unicode_width::UnicodeWidthStr::width(right.as_str())
    };
    let widest_label = visible.iter().copied().map(label_width).max()?;
    let widest_right = visible.iter().copied().map(right_width).max().unwrap_or(0);
    let tail = widest_right.saturating_add(11);
    (width > tail && widest_label.saturating_add(tail) <= width).then_some(widest_label)
}

fn settings_note_line(
    label: &str,
    description: &str,
    right: &str,
    width: usize,
    column: Option<usize>,
    chosen: bool,
    theme: ThemePalette,
) -> Line<'static> {
    let row_bg = if chosen {
        theme.title_hint_background
    } else {
        Color::Reset
    };
    let left_style = Style::default().fg(theme.text).bg(row_bg);
    let right_style = Style::default()
        .fg(if chosen { theme.text } else { theme.muted })
        .bg(row_bg);
    let Some(column) = column else {
        return settings_value_line(label, right, width, left_style, right_style);
    };
    let description = crate::terminal_text::sanitize_terminal_text(description);
    let description = description.split_whitespace().collect::<Vec<_>>().join(" ");
    let label_width = unicode_width::UnicodeWidthStr::width(label);
    let right_width = unicode_width::UnicodeWidthStr::width(right);
    let column = column.max(label_width).min(width);
    let room = width
        .saturating_sub(column)
        .saturating_sub(2)
        .saturating_sub(1)
        .saturating_sub(right_width);
    if description.is_empty() || room < 8 {
        return settings_value_line(label, right, width, left_style, right_style);
    }
    let note = crate::tui::selection::truncate_cells(&description, room);
    let note_width = unicode_width::UnicodeWidthStr::width(note.as_str());
    let pad = column.saturating_sub(label_width);
    let flex = width
        .saturating_sub(column)
        .saturating_sub(2)
        .saturating_sub(note_width)
        .saturating_sub(right_width);
    let note_style = Style::default()
        .fg(if chosen { theme.text } else { theme.muted })
        .bg(row_bg)
        .add_modifier(Modifier::ITALIC);
    Line::from(vec![
        Span::styled(label.to_string(), left_style),
        Span::styled(" ".repeat(pad.saturating_add(2)), left_style),
        Span::styled(note, note_style),
        Span::styled(" ".repeat(flex), left_style),
        Span::styled(right.to_string(), right_style),
    ])
}

fn remember_settings_rows(hub: &crate::app::ConfigHubState, marks: &[SettingsMark], height: u16) {
    let mut rows = Vec::new();
    for (line, mark) in marks.iter().enumerate() {
        if matches!(mark, SettingsMark::Item(index) if *index == rows.len()) {
            rows.push(line);
        }
    }
    *hub.row_lines.borrow_mut() = rows;
    hub.viewport_rows.set(height);
}

fn paint_settings_scrollbar(
    frame: &mut ratatui::Frame,
    area: Rect,
    scroll: usize,
    total: usize,
    theme: ThemePalette,
) {
    let height = usize::from(area.height);
    if height == 0 || area.width == 0 || total <= height {
        return;
    }
    let thumb = (height.saturating_mul(height) / total).clamp(1, height);
    let max_scroll = total - height;
    let travel = height - thumb;
    let start = scroll
        .saturating_mul(travel)
        .checked_div(max_scroll)
        .unwrap_or(0);
    let x = area.right().saturating_sub(1);
    for row in 0..height {
        let on_thumb = row >= start && row < start + thumb;
        frame.render_widget(
            Paragraph::new(Span::styled(
                if on_thumb { "┃" } else { "│" },
                Style::default().fg(if on_thumb {
                    theme.scrollbar_fg
                } else {
                    theme.muted
                }),
            )),
            Rect {
                x,
                y: area.y + row as u16,
                width: 1,
                height: 1,
            },
        );
    }
}

fn render_settings_list(
    frame: &mut ratatui::Frame,
    area: Rect,
    state: &AppState,
    hub: &crate::app::ConfigHubState,
    theme: ThemePalette,
    hits: &mut Vec<(u16, crate::app::ConfigHubHit)>,
) {
    let height = usize::from(area.height);
    if height == 0 {
        return;
    }
    let mut width = usize::from(area.width);
    let mut lines = settings_list_lines(hub, theme, width, state.show_setting_descriptions);
    let overflow = lines.len() > height && area.width > 1;
    if overflow {
        width = width.saturating_sub(1);
        lines = settings_list_lines(hub, theme, width, state.show_setting_descriptions);
    }
    let marks: Vec<SettingsMark> = lines.iter().map(|(mark, _)| *mark).collect();
    let selected = hub
        .selected_idx
        .min(hub.visible_items().len().saturating_sub(1));
    let (focus_start, focus_end) = settings_focus(&marks, selected);
    let scroll = reveal_settings_window(
        hub.scroll.get(),
        focus_start,
        focus_end,
        height,
        lines.len(),
    );
    hub.scroll.set(scroll);
    remember_settings_rows(hub, &marks, area.height);
    for (offset, (mark, line)) in lines.iter().skip(scroll).take(height).enumerate() {
        let y = area.y + offset as u16;
        if let SettingsMark::Item(index) = mark {
            hits.push((y, crate::app::ConfigHubHit::Item(*index)));
        }
        frame.render_widget(
            Paragraph::new(line.clone()),
            Rect {
                x: area.x,
                y,
                width: width as u16,
                height: 1,
            },
        );
    }
    if overflow {
        paint_settings_scrollbar(frame, area, scroll, lines.len(), theme);
    }
}

fn settings_value_line<'a>(
    left: &str,
    right: &str,
    width: usize,
    left_style: Style,
    right_style: Style,
) -> Line<'a> {
    let left_width = unicode_width::UnicodeWidthStr::width(left);
    let right_width = unicode_width::UnicodeWidthStr::width(right);
    let gap = width.saturating_sub(left_width).saturating_sub(right_width);
    let left = crate::tui::selection::truncate_cells(left, width.saturating_sub(right_width));
    Line::from(vec![
        Span::styled(left, left_style),
        Span::styled(" ".repeat(gap), left_style),
        Span::styled(right.to_string(), right_style),
    ])
}

fn render_settings_choices(
    frame: &mut ratatui::Frame,
    area: Rect,
    hub: &crate::app::ConfigHubState,
    page: &crate::app::ConfigHubChoicePage,
    theme: ThemePalette,
    hits: &mut Vec<(u16, crate::app::ConfigHubHit)>,
) {
    let mut y = area.y;
    let bottom = area.bottom();
    if y >= bottom {
        return;
    }
    frame.render_widget(
        Paragraph::new(Span::styled(
            crate::tui::selection::truncate_cells(
                &format!("Settings › {}", page.title),
                area.width as usize,
            ),
            Style::default().fg(theme.muted),
        )),
        Rect {
            x: area.x,
            y,
            width: area.width,
            height: 1,
        },
    );
    y += 1;
    if y < bottom && !page.detail.is_empty() {
        frame.render_widget(
            Paragraph::new(Span::styled(
                crate::tui::selection::truncate_cells(&page.detail, area.width as usize),
                Style::default()
                    .fg(theme.muted)
                    .add_modifier(Modifier::ITALIC),
            )),
            Rect {
                x: area.x,
                y,
                width: area.width,
                height: 1,
            },
        );
        y += 2;
    }
    let selected = page.selected_idx.min(page.choices.len().saturating_sub(1));
    let preview: Vec<&str> = page
        .choices
        .get(selected)
        .and_then(|choice| choice.preview.as_deref())
        .map(|preview| preview.lines().collect())
        .unwrap_or_default();
    let room = usize::from(bottom.saturating_sub(y));
    let inline_extra = if preview.is_empty() {
        0
    } else {
        preview.len() + 1
    };
    *hub.row_lines.borrow_mut() = (0..page.choices.len()).collect();
    let fits = page.choices.len().saturating_add(inline_extra) <= room;
    if fits || room == 0 {
        hub.choice_scroll.set(0);
        hub.viewport_rows.set(u16::try_from(room).unwrap_or(0));
        paint_choice_rows(
            frame,
            Rect {
                x: area.x,
                y,
                width: area.width,
                height: bottom.saturating_sub(y),
            },
            0,
            page,
            selected,
            theme,
            hits,
        );
        if let Some(text) = page
            .choices
            .get(selected)
            .and_then(|choice| choice.preview.as_deref())
        {
            let preview_y = y
                .saturating_add(u16::try_from(page.choices.len()).unwrap_or(0))
                .saturating_add(1);
            for (row, line) in (preview_y..bottom).zip(text.lines()) {
                paint_choice_preview(frame, area.x, row, area.width, line, theme);
            }
        }
        return;
    }
    let preview_limit = if room < 3 {
        0
    } else {
        preview.len().min((room / 3).clamp(1, 4))
    };
    let preview_block = if preview_limit == 0 {
        0
    } else {
        preview_limit + 1
    };
    let list_height = room.saturating_sub(preview_block);
    let overflow = page.choices.len() > list_height && area.width > 1;
    let row_width = if overflow {
        area.width.saturating_sub(1)
    } else {
        area.width
    };
    let scroll = reveal_settings_window(
        hub.choice_scroll.get(),
        selected,
        selected.saturating_add(1),
        list_height,
        page.choices.len(),
    );
    hub.choice_scroll.set(scroll);
    hub.viewport_rows
        .set(u16::try_from(list_height).unwrap_or(0));
    let list_bottom = y.saturating_add(u16::try_from(list_height).unwrap_or(0));
    paint_choice_rows(
        frame,
        Rect {
            x: area.x,
            y,
            width: row_width,
            height: list_bottom.min(bottom).saturating_sub(y),
        },
        scroll,
        page,
        selected,
        theme,
        hits,
    );
    if overflow {
        paint_settings_scrollbar(
            frame,
            Rect {
                x: area.x,
                y,
                width: area.width,
                height: u16::try_from(list_height).unwrap_or(0),
            },
            scroll,
            page.choices.len(),
            theme,
        );
    }
    for (preview_y, line) in
        (list_bottom.saturating_add(1)..bottom).zip(preview.iter().take(preview_limit))
    {
        paint_choice_preview(frame, area.x, preview_y, area.width, line, theme);
    }
}

fn paint_choice_rows(
    frame: &mut ratatui::Frame,
    area: Rect,
    scroll: usize,
    page: &crate::app::ConfigHubChoicePage,
    selected: usize,
    theme: ThemePalette,
    hits: &mut Vec<(u16, crate::app::ConfigHubHit)>,
) {
    for (y, (index, choice)) in
        (area.y..area.bottom()).zip(page.choices.iter().enumerate().skip(scroll))
    {
        let mark = if index == selected { "●" } else { "○" };
        let chosen = index == selected;
        frame.render_widget(
            Paragraph::new(Span::styled(
                crate::tui::selection::truncate_cells(
                    &format!("{mark} {}  {}", choice.label, choice.description),
                    usize::from(area.width),
                ),
                if chosen {
                    Style::default()
                        .fg(theme.text)
                        .bg(theme.title_hint_background)
                } else {
                    Style::default().fg(theme.text)
                },
            )),
            Rect {
                x: area.x,
                y,
                width: area.width,
                height: 1,
            },
        );
        hits.push((y, crate::app::ConfigHubHit::Choice(index)));
    }
}

fn paint_choice_preview(
    frame: &mut ratatui::Frame,
    x: u16,
    y: u16,
    width: u16,
    line: &str,
    theme: ThemePalette,
) {
    frame.render_widget(
        Paragraph::new(Span::styled(
            crate::tui::selection::truncate_cells(line, usize::from(width)),
            Style::default().fg(theme.muted),
        )),
        Rect {
            x,
            y,
            width,
            height: 1,
        },
    );
}

fn render_sandbox_hub(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    let Some(hub) = state.sandbox_hub.as_ref() else {
        return;
    };
    let pw = 82.min(area.width.saturating_sub(4));
    let ph = 24.min(area.height.saturating_sub(2));
    let pa = centered_rect(pw, ph, area);
    let theme = palette(state);
    let mut items = vec![
        ListItem::new(Span::styled(
            " Sandbox",
            Style::default()
                .fg(theme.strong)
                .add_modifier(Modifier::BOLD),
        )),
        ListItem::new(""),
        ListItem::new(format!("  Saved for next launch  {}", hub.saved_mode)),
        ListItem::new(format!("  Effective this run     {}", hub.effective_mode)),
        ListItem::new(format!(
            "  macOS backend          {}",
            if hub.backend_available {
                "ready"
            } else {
                "unavailable"
            }
        )),
        ListItem::new(format!(
            "  Network enforcement    {}",
            sandbox_network_summary(hub.effective_mode)
        )),
        ListItem::new(format!(
            "  Writable roots         {}",
            hub.writable_roots.len()
        )),
    ];
    for root in hub.writable_roots.iter().take(3) {
        items.push(ListItem::new(format!(
            "    {}",
            crate::terminal_text::sanitize_terminal_text(root)
        )));
    }
    if hub.writable_roots.len() > 3 {
        items.push(ListItem::new(format!(
            "    … {} more",
            hub.writable_roots.len() - 3
        )));
    }
    if hub.writable_roots.is_empty() {
        items.push(ListItem::new(Span::styled(
            "    none",
            Style::default().fg(theme.warning),
        )));
    }
    items.push(ListItem::new(""));

    if let Some(confirmation) = hub.confirmation {
        items.push(ListItem::new(Span::styled(
            format!("  Use {} on the next launch?", confirmation.target),
            Style::default()
                .fg(theme.warning)
                .add_modifier(Modifier::BOLD),
        )));
        items.push(ListItem::new(format!(
            "  {}",
            sandbox_mode_description(confirmation.target)
        )));
        items.push(ListItem::new(format!(
            "  This run stays {} until ca restarts.",
            hub.effective_mode
        )));
        items.push(ListItem::new(""));
        let cancel_style = if confirmation.confirm_selected {
            Style::default().fg(theme.text)
        } else {
            Style::default()
                .fg(theme.accent_foreground)
                .bg(theme.accent)
        };
        let save_style = if confirmation.confirm_selected {
            Style::default()
                .fg(theme.accent_foreground)
                .bg(theme.warning)
        } else {
            Style::default().fg(theme.text)
        };
        items.push(ListItem::new(Line::from(vec![
            Span::styled("  Cancel  ", cancel_style),
            Span::raw("   "),
            Span::styled("  Save for next launch  ", save_style),
        ])));
        items.push(ListItem::new(""));
        items.push(ListItem::new(crate::tui::overlay::footer_hint(
            "←→ choose · Enter confirm · Esc cancel",
            theme.muted,
        )));
    } else {
        for (index, mode) in crate::app::SandboxHubState::MODES.iter().enumerate() {
            let selected = index == hub.selected_idx;
            let mut markers = Vec::new();
            if *mode == hub.saved_mode {
                markers.push("saved");
            }
            if *mode == hub.effective_mode {
                markers.push("active");
            }
            let marker = if markers.is_empty() {
                String::new()
            } else {
                format!(" [{}]", markers.join(", "))
            };
            let line = format!(
                "{}{}{} — {}",
                if selected { "▸ " } else { "  " },
                mode,
                marker,
                sandbox_mode_description(*mode)
            );
            let style = if selected {
                Style::default()
                    .fg(theme.accent_foreground)
                    .bg(theme.accent)
            } else {
                Style::default().fg(theme.text)
            };
            items.push(ListItem::new(Span::styled(
                pad_right(&line, pw.saturating_sub(2) as usize),
                style,
            )));
        }
        items.push(ListItem::new(""));
        if let Some(error) = &hub.error {
            items.push(ListItem::new(Span::styled(
                format!(
                    "Error: {}",
                    crate::terminal_text::sanitize_terminal_text(error)
                ),
                Style::default().fg(theme.error),
            )));
        } else if let Some(notice) = &hub.notice {
            items.push(ListItem::new(Span::styled(
                crate::terminal_text::sanitize_terminal_text(notice),
                Style::default().fg(if hub.busy {
                    theme.warning
                } else {
                    theme.success
                }),
            )));
        }
        let footer = if hub.busy {
            "Saving…"
        } else if hub.writes_enabled {
            "Enter choose · Esc close · ↑↓ navigate"
        } else {
            "View only in bare mode · Esc close · ↑↓ navigate"
        };
        items.push(ListItem::new(crate::tui::overlay::footer_hint(
            footer,
            theme.muted,
        )));
    }

    frame.render_widget(Clear, pa);
    frame.render_widget(
        List::new(items).block(crate::tui::overlay::plain_block(theme.accent)),
        pa,
    );
}

fn sandbox_network_summary(mode: crate::sandbox::SandboxMode) -> &'static str {
    match mode {
        crate::sandbox::SandboxMode::Required => "OS-enforced when granted",
        crate::sandbox::SandboxMode::PolicyOnly => "policy only; not OS-enforced",
        crate::sandbox::SandboxMode::Off => "none; direct processes",
    }
}

fn sandbox_mode_description(mode: crate::sandbox::SandboxMode) -> &'static str {
    match mode {
        crate::sandbox::SandboxMode::Required => "OS process isolation",
        crate::sandbox::SandboxMode::PolicyOnly => "approval policy; no OS sandbox",
        crate::sandbox::SandboxMode::Off => "no process sandbox",
    }
}

fn render_context_limit_editor(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    let Some(editor) = state.context_limit_editor.as_ref() else {
        return;
    };
    let pw = 76.min(area.width.saturating_sub(4));
    let ph = 20.min(area.height.saturating_sub(2));
    let pa = centered_rect(pw, ph, area);
    let theme = palette(state);
    let target = crate::terminal_text::sanitize_terminal_text(&format!(
        "{}/{}",
        editor.provider, editor.model
    ));
    let storage = if editor.editing_profile {
        "model profile"
    } else {
        "exact model context"
    };
    let configured_window = editor.window_input.parse::<u64>().ok();
    let configured_threshold = editor.threshold_input.parse::<u64>().ok();
    let effective_window = configured_window.or(editor.fallback_window);
    let explicit_threshold = configured_threshold.or(editor.fallback_threshold);
    let effective_threshold =
        explicit_threshold.or_else(|| effective_window.map(|window| window.saturating_mul(4) / 5));
    let mut items = vec![
        ListItem::new(Span::styled(
            " Context limits",
            Style::default()
                .fg(theme.strong)
                .add_modifier(Modifier::BOLD),
        )),
        ListItem::new(""),
        ListItem::new(format!("  Model    {target}")),
        ListItem::new(format!("  Stored   {storage}")),
        ListItem::new(""),
    ];

    for (field, label, input, fallback) in [
        (
            crate::app::ContextLimitField::Window,
            "Context window      ",
            &editor.window_input,
            editor.fallback_window,
        ),
        (
            crate::app::ContextLimitField::Threshold,
            "Checkpoint threshold",
            &editor.threshold_input,
            editor.fallback_threshold,
        ),
    ] {
        let selected = editor.field == field;
        let value = if input.is_empty() {
            "<inherit>".into()
        } else {
            input.clone()
        };
        let inheritance = if input.is_empty() {
            fallback.map_or_else(
                || {
                    if field == crate::app::ContextLimitField::Threshold {
                        "automatic 80%".into()
                    } else {
                        "unknown".into()
                    }
                },
                |value| format!("inherits {value}"),
            )
        } else {
            "configured here".into()
        };
        let line = if pw < 70 {
            format!(
                "{}{}  {}  [{}]",
                if selected { "▸ " } else { "  " },
                if field == crate::app::ContextLimitField::Window {
                    "Window    "
                } else {
                    "Checkpoint"
                },
                value,
                match inheritance.as_str() {
                    "configured here" => "set",
                    "automatic 80%" => "80% default",
                    "unknown" => "unknown",
                    inherited => inherited,
                }
            )
        } else {
            format!(
                "{}{}  {:<14}  {}",
                if selected { "▸ " } else { "  " },
                label,
                value,
                inheritance
            )
        };
        let style = if selected {
            Style::default()
                .fg(theme.accent_foreground)
                .bg(theme.accent)
        } else {
            Style::default().fg(theme.text)
        };
        items.push(ListItem::new(Span::styled(
            pad_right(&line, pw.saturating_sub(2) as usize),
            style,
        )));
    }

    items.push(ListItem::new(""));
    items.push(ListItem::new(format!(
        "  Effective window      {}",
        effective_window.map_or_else(|| "unknown".into(), |value| value.to_string())
    )));
    items.push(ListItem::new(format!(
        "  Effective checkpoint  {}{}",
        effective_threshold.map_or_else(|| "unknown".into(), |value| value.to_string()),
        if configured_threshold.is_none() && editor.fallback_threshold.is_none() {
            " (automatic 80%)"
        } else {
            ""
        }
    )));
    items.push(ListItem::new(Span::styled(
        "  Empty values inherit independently.",
        Style::default().fg(theme.muted),
    )));
    if let Some(error) = &editor.error {
        let safe_error = crate::terminal_text::sanitize_terminal_text(error);
        if pw < 70 {
            items.push(ListItem::new(Span::styled(
                "Error:",
                Style::default().fg(theme.error),
            )));
            items.push(ListItem::new(Span::styled(
                format!("  {safe_error}"),
                Style::default().fg(theme.error),
            )));
        } else {
            items.push(ListItem::new(Span::styled(
                format!("Error: {safe_error}"),
                Style::default().fg(theme.error),
            )));
        }
    }
    let footer = if editor.saving {
        "Saving…"
    } else if editor.writes_enabled {
        if pw < 70 {
            "Enter save · Esc cancel · Tab/↑↓ field"
        } else {
            "Enter save · Esc cancel · Tab/↑↓ field · empty inherits"
        }
    } else {
        "View only in bare mode · Esc close · Tab/↑↓ field"
    };
    items.push(ListItem::new(""));
    items.push(ListItem::new(Span::styled(
        footer,
        Style::default().fg(theme.muted),
    )));

    frame.render_widget(Clear, pa);
    frame.render_widget(
        List::new(items).block(crate::tui::overlay::plain_block(theme.accent)),
        pa,
    );
}

fn render_model_prompt_cache_editor(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    let Some(editor) = state.model_prompt_cache_editor.as_ref() else {
        return;
    };
    let pw = 78.min(area.width.saturating_sub(4));
    let ph = 22.min(area.height.saturating_sub(2));
    let pa = centered_rect(pw, ph, area);
    let theme = palette(state);
    let target = crate::terminal_text::sanitize_terminal_text(&format!(
        "{}/{}",
        editor.provider, editor.model
    ));
    let request = match editor.request_format {
        None => "Undeclared",
        Some(crate::config::PromptCacheRequestFormat::ProviderManaged) => "Provider managed",
        Some(crate::config::PromptCacheRequestFormat::OpenAiResponsesExplicit) => {
            "Responses explicit"
        }
    };
    let usage = match editor.usage_format {
        None => "Undeclared",
        Some(crate::config::PromptCacheUsageFormat::Auto) => "Automatic detection",
        Some(crate::config::PromptCacheUsageFormat::OpenAiDetails) => "OpenAI token details",
        Some(crate::config::PromptCacheUsageFormat::HitMiss) => "Hit/miss totals",
        Some(crate::config::PromptCacheUsageFormat::ReadWrite) => "Read/write totals",
    };
    let policy = editor.policy_override.map_or_else(
        || {
            editor.effective_policy().map_or_else(
                || "Inherit (unavailable)".to_string(),
                |policy| format!("Inherit ({})", prompt_cache_policy_label(policy)),
            )
        },
        |policy| prompt_cache_policy_label(policy).to_string(),
    );
    let contract_source = match editor.contract_source {
        crate::provider_contract::PromptCacheContractSource::FirstParty => "built in",
        crate::provider_contract::PromptCacheContractSource::ModelConfig => "exact model",
        crate::provider_contract::PromptCacheContractSource::Unspecified => "undeclared",
    };
    let policy_source = match editor.policy_source {
        crate::provider_contract::PromptCachePolicySource::ModelConfig => "exact model",
        crate::provider_contract::PromptCachePolicySource::LegacyProvider => "legacy provider",
        crate::provider_contract::PromptCachePolicySource::ContractDefault => "contract default",
        crate::provider_contract::PromptCachePolicySource::Unspecified => "undeclared",
    };
    let field = |label: &str, value: &str, selected: bool, locked: bool| -> ListItem<'static> {
        let marker = if selected { "▸" } else { " " };
        let suffix = if locked { "  [built in]" } else { "" };
        let line = format!("{marker} {label:<18}{value}{suffix}");
        ListItem::new(Span::styled(
            line,
            if selected {
                Style::default()
                    .fg(theme.accent_foreground)
                    .bg(theme.accent)
            } else if locked {
                Style::default().fg(theme.muted)
            } else {
                Style::default().fg(theme.text)
            },
        ))
    };
    let contract_id = crate::terminal_text::sanitize_terminal_text(&editor.contract_id);
    let mut items = vec![
        ListItem::new(Span::styled(
            " Prompt cache",
            Style::default()
                .fg(theme.strong)
                .add_modifier(Modifier::BOLD),
        )),
        ListItem::new(""),
    ];
    if pw < 70 {
        let value_width = pw.saturating_sub(14) as usize;
        items.extend([
            ListItem::new(format!(
                "  Model     {}",
                truncate_middle_chars(&target, value_width)
            )),
            ListItem::new(format!("  Protocol  {}", editor.protocol.label())),
            ListItem::new(format!("  Contract  {contract_source}")),
            ListItem::new(format!(
                "  ID        {}",
                truncate_middle_chars(&contract_id, value_width)
            )),
        ]);
    } else {
        items.extend([
            ListItem::new(format!("  Model             {target}")),
            ListItem::new(format!("  Protocol          {}", editor.protocol.label())),
            ListItem::new(format!(
                "  Contract          {contract_id} ({contract_source})"
            )),
        ]);
    }
    items.extend([
        ListItem::new(""),
        field(
            "Request format",
            request,
            editor.field == crate::app::ModelPromptCacheField::RequestFormat,
            editor.formats_locked,
        ),
        field(
            "Usage format",
            usage,
            editor.field == crate::app::ModelPromptCacheField::UsageFormat,
            editor.formats_locked,
        ),
        field(
            "Policy",
            &policy,
            editor.field == crate::app::ModelPromptCacheField::Policy,
            false,
        ),
        ListItem::new(format!("  Effective source  {policy_source}")),
        ListItem::new(""),
    ]);
    if let Some(error) = &editor.error {
        items.push(ListItem::new(Span::styled(
            format!("  {}", crate::terminal_text::sanitize_terminal_text(error)),
            Style::default().fg(theme.error),
        )));
    } else if editor.formats_locked {
        items.push(ListItem::new(Span::styled(
            if pw < 70 {
                "  First-party formats are fixed."
            } else {
                "  First-party request and usage formats are fixed for this exact route."
            },
            Style::default().fg(theme.muted),
        )));
    } else {
        items.push(ListItem::new(Span::styled(
            if pw < 70 {
                "  Use only documented provider formats."
            } else {
                "  Select custom formats only when documented by the provider."
            },
            Style::default().fg(theme.muted),
        )));
    }
    items.push(ListItem::new(""));
    let footer_style = Style::default().fg(theme.muted);
    if editor.saving {
        items.push(ListItem::new(Span::styled("Saving…", footer_style)));
    } else if editor.writes_enabled && pw < 70 {
        items.push(ListItem::new(Span::styled(
            "Tab/↑↓ field · ←/→ choose",
            footer_style,
        )));
        items.push(ListItem::new(Span::styled(
            "Backspace inherit · Enter save · Esc",
            footer_style,
        )));
    } else {
        let footer = if editor.writes_enabled {
            "Tab/↑↓ field · ←/→ choose · Backspace inherit · Enter save · Esc"
        } else {
            "View only in bare mode · Esc close"
        };
        items.push(ListItem::new(Span::styled(footer, footer_style)));
    }
    frame.render_widget(Clear, pa);
    frame.render_widget(
        List::new(items).block(crate::tui::overlay::plain_block(theme.accent)),
        pa,
    );
}

fn prompt_cache_policy_label(policy: crate::config::PromptCachePolicy) -> &'static str {
    match policy {
        crate::config::PromptCachePolicy::Automatic => "Automatic",
        crate::config::PromptCachePolicy::StablePrefix => "Stable prefix",
        crate::config::PromptCachePolicy::Off => "Off",
    }
}

fn render_model_picker(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    let pw = 70.min(area.width.saturating_sub(4));
    let ph = 20.min(area.height.saturating_sub(4));
    let pa = centered_rect(pw, ph, area);
    let theme = palette(state);

    let visible = crate::tui::input::visible_model_rows(state);

    let mut items: Vec<ListItem> = Vec::new();
    items.push(ListItem::new(Line::from(Span::styled(
        match state.model_picker_target {
            crate::app::ModelPickerTarget::Current => " Switch model",
            crate::app::ModelPickerTarget::Review => " Select review model",
            crate::app::ModelPickerTarget::Delegation => " Select delegated agent",
            crate::app::ModelPickerTarget::MultiRun(_) => " Select candidate route",
            crate::app::ModelPickerTarget::PlanWorkflow => " Select plan agent provider/model",
        },
        Style::default()
            .fg(theme.strong)
            .add_modifier(Modifier::BOLD),
    ))));
    items.push(ListItem::new(""));
    items.push(ListItem::new(Line::from(vec![
        Span::styled("> ", Style::default().fg(theme.accent)),
        Span::styled(
            if state.model_filter.is_empty() {
                "type to filter…"
            } else {
                &state.model_filter
            },
            Style::default().fg(theme.text),
        ),
    ])));
    let catalog_status = state
        .model_catalog_status
        .as_deref()
        .unwrap_or("Configured models");
    items.push(ListItem::new(Span::styled(
        format!(
            "  {}",
            crate::terminal_text::sanitize_terminal_text(catalog_status)
        ),
        Style::default().fg(if state.model_catalog_refreshing {
            theme.warning
        } else {
            theme.muted
        }),
    )));
    let inherit_visible = crate::tui::input::delegation_inherit_visible(state);
    let row_offset = usize::from(inherit_visible);
    let visible_count = visible.len() + row_offset;
    let selected_idx = if visible_count == 0 {
        0
    } else {
        state.selected_model_idx.min(visible_count - 1)
    };
    let selection_status = if inherit_visible && selected_idx == 0 {
        format!("1/{visible_count} · follows the active parent agent")
    } else {
        visible
            .get(selected_idx.saturating_sub(row_offset))
            .map_or_else(
                || "No matches. ⇧A add model · ⇧P add provider".into(),
                |row| {
                    let model = &row.model;
                    let provider_status = if state.model_catalog_refreshing {
                        "refreshing"
                    } else {
                        state
                            .model_catalog_provider_status
                            .get(&model.provider)
                            .map(String::as_str)
                            .unwrap_or("configured only")
                    };
                    format!(
                        "{}/{} · {} · {}{}",
                        selected_idx + 1,
                        visible_count,
                        crate::terminal_text::sanitize_terminal_text(&model.provider),
                        if state.model_is_configured_only(model) {
                            "configured only · "
                        } else {
                            ""
                        },
                        crate::terminal_text::sanitize_terminal_text(provider_status)
                    )
                },
            )
    };
    items.push(ListItem::new(Span::styled(
        format!("  {selection_status}"),
        Style::default().fg(theme.muted),
    )));
    items.push(ListItem::new(""));

    let interior_height = ph.saturating_sub(2) as usize;
    let model_capacity = interior_height
        .saturating_sub(10)
        .saturating_sub(row_offset)
        .max(1);
    let narrow_rows = pw < 64;
    let projected_height = |start: usize, end: usize| {
        let mut height = 0usize;
        let mut section = None;
        for row in visible.iter().take(end.saturating_add(1)).skip(start) {
            if section.as_ref() != Some(&row.section) {
                height = height.saturating_add(1);
                section = Some(row.section.clone());
            }
            height = height.saturating_add(if narrow_rows { 2 } else { 1 });
        }
        height
    };
    let selected_model_idx = selected_idx.saturating_sub(row_offset);
    let mut start = selected_model_idx;
    while start > 0 && projected_height(start - 1, selected_model_idx) <= model_capacity {
        start -= 1;
    }
    let mut rendered = 0usize;
    if inherit_visible {
        let is_selected = selected_idx == 0;
        let style = if is_selected {
            Style::default()
                .fg(theme.accent_foreground)
                .bg(theme.accent)
        } else {
            Style::default().fg(theme.text)
        };
        let prefix = if is_selected { "▸ " } else { "  " };
        let label = format!("{prefix}  Same as current agent");
        let description = "inherits parent";
        let row_width = pw.saturating_sub(2) as usize;
        let row = crate::tui::selection::layout_row(
            &label,
            description,
            row_width.saturating_sub(1),
            narrow_rows,
        );
        if row.stacked {
            items.push(ListItem::new(Span::styled(
                pad_right(&row.label, row_width),
                style,
            )));
            items.push(ListItem::new(Span::styled(
                pad_right(&row.description, row_width),
                style,
            )));
        } else {
            items.push(ListItem::new(Span::styled(
                pad_right(
                    &format!("{}{}{}", row.label, row.gap, row.description),
                    row_width,
                ),
                style,
            )));
        }
    }
    let mut section = None;
    for (vi, row) in visible.iter().enumerate().skip(start) {
        let section_changed = section.as_ref() != Some(&row.section);
        let required = usize::from(section_changed).saturating_add(if narrow_rows { 2 } else { 1 });
        if rendered.saturating_add(required) > model_capacity {
            break;
        }
        if section_changed {
            items.push(ListItem::new(Span::styled(
                format!(
                    "  {}",
                    crate::terminal_text::sanitize_terminal_text(row.section.label())
                ),
                Style::default()
                    .fg(theme.muted)
                    .add_modifier(Modifier::BOLD),
            )));
            rendered = rendered.saturating_add(1);
            section = Some(row.section.clone());
        }
        let m = &row.model;
        let is_sel = vi + row_offset == selected_idx;
        let is_current = state
            .current_model
            .as_ref()
            .is_some_and(|current| current == m);
        let style = if is_sel {
            Style::default()
                .fg(theme.accent_foreground)
                .bg(theme.accent)
        } else {
            Style::default().fg(theme.text)
        };
        let prefix = if is_sel { "▸ " } else { "  " };
        let favorite = if row.favorite { "★ " } else { "  " };
        let label = format!(
            "{}{}{}",
            prefix,
            favorite,
            crate::terminal_text::sanitize_terminal_text(&m.display_name),
        );
        let description = format!(
            "[{}]{}{}",
            crate::terminal_text::sanitize_terminal_text(&m.provider),
            if state.model_is_configured_only(m) {
                "  configured only"
            } else {
                ""
            },
            if is_current { "  current" } else { "" }
        );
        let row_width = pw.saturating_sub(2) as usize;
        let row = crate::tui::selection::layout_row(
            &label,
            &description,
            row_width.saturating_sub(1),
            narrow_rows,
        );
        if row.stacked {
            items.push(ListItem::new(Span::styled(
                pad_right(&row.label, row_width),
                style,
            )));
            items.push(ListItem::new(Span::styled(
                pad_right(&row.description, row_width),
                style,
            )));
            rendered = rendered.saturating_add(2);
        } else {
            let combined = format!("{}{}{}", row.label, row.gap, row.description);
            items.push(ListItem::new(Span::styled(
                pad_right(&combined, row_width),
                style,
            )));
            rendered = rendered.saturating_add(1);
        }
    }

    items.push(ListItem::new(""));
    items.push(ListItem::new(Span::styled(
        if matches!(
            state.model_picker_target,
            crate::app::ModelPickerTarget::Delegation
        ) {
            "Enter save · Esc close · ↑↓ move · PgUp/PgDn page"
        } else {
            "Enter select · Esc close · ↑↓ move · PgUp/PgDn page"
        },
        Style::default().fg(theme.muted),
    )));
    if matches!(
        state.model_picker_target,
        crate::app::ModelPickerTarget::MultiRun(_) | crate::app::ModelPickerTarget::PlanWorkflow
    ) {
        items.push(ListItem::new(Span::styled(
            "Home/End jump · ⇧R refresh · selection only",
            Style::default().fg(theme.muted),
        )));
        items.push(ListItem::new(Span::styled(
            "Edit providers and models through /provider",
            Style::default().fg(theme.muted),
        )));
    } else if matches!(
        state.model_picker_target,
        crate::app::ModelPickerTarget::Delegation
    ) {
        items.push(ListItem::new(Span::styled(
            if pw < 64 {
                "Default inherits current · other providers supported"
            } else {
                "Default inherits the active agent · cross-provider routes supported"
            },
            Style::default().fg(theme.muted),
        )));
        items.push(ListItem::new(Span::styled(
            "⇧R refresh · use /provider to add or edit routes",
            Style::default().fg(theme.muted),
        )));
    } else {
        items.push(ListItem::new(Span::styled(
            "Home/End jump · ⇧A model · ⇧P provider",
            Style::default().fg(theme.muted),
        )));
        items.push(ListItem::new(Span::styled(
            if matches!(
                state.model_picker_target,
                crate::app::ModelPickerTarget::Current
            ) {
                "⇧F favorite · ⇧E edit model/key · ⇧R refresh"
            } else {
                "⇧E edit model/key · ⇧R refresh"
            },
            Style::default().fg(theme.muted),
        )));
    }

    frame.render_widget(Clear, pa);
    let block = crate::tui::overlay::plain_block(theme.accent);
    let list = List::new(items).block(block);
    frame.render_widget(list, pa);
}

fn render_provider_editor(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    use crate::app::ProviderEditorField;

    let Some(editor) = state.provider_editor.as_ref() else {
        return;
    };
    let prompt_cache = editor.mode == crate::app::ProviderEditorMode::EditProvider
        && editor.draft.provider == "openai"
        && editor.draft.base_url.trim_end_matches('/') == crate::pricing::OPENAI_API_BASE_URL;
    let pw = 72.min(area.width.saturating_sub(4));
    let ph = if editor.mode == crate::app::ProviderEditorMode::EditProvider {
        if prompt_cache {
            17
        } else {
            15
        }
    } else {
        18
    }
    .min(area.height.saturating_sub(4));
    let pa = centered_rect(pw, ph, area);
    let theme = palette(state);
    let existing_provider = editor.mode != crate::app::ProviderEditorMode::AddProvider;
    let title = match editor.mode {
        crate::app::ProviderEditorMode::AddProvider if editor.protocol_override.is_some() => {
            format!(
                " Add provider: {} ",
                crate::terminal_text::sanitize_terminal_text(&editor.draft.provider)
            )
        }
        crate::app::ProviderEditorMode::AddProvider => " Add provider ".to_string(),
        crate::app::ProviderEditorMode::EditProvider => format!(
            " Edit provider: {} ",
            crate::terminal_text::sanitize_terminal_text(&editor.draft.provider)
        ),
        crate::app::ProviderEditorMode::AddModel => format!(
            " Add model to {} ",
            crate::terminal_text::sanitize_terminal_text(&editor.draft.provider)
        ),
        crate::app::ProviderEditorMode::EditModel => " Edit model ".to_string(),
    };

    let field_value_width = (pw.saturating_sub(2) as usize).saturating_sub(17).max(1);
    let field = |label: &str, value: &str, selected: bool| {
        let marker = if selected { "›" } else { " " };
        let selected_style = if selected {
            Style::default()
                .fg(theme.accent_foreground)
                .bg(theme.accent)
        } else {
            Style::default().fg(theme.text)
        };
        let mut spans = vec![
            Span::styled(
                format!("{marker} {label:<14}"),
                Style::default().fg(theme.accent),
            ),
            Span::raw(" "),
        ];
        if selected {
            let cursor = floor_render_char_boundary(
                value,
                if label == "API key" {
                    value.len()
                } else {
                    editor.cursor
                },
            );
            let (before, after) = editor_value_window(value, cursor, field_value_width);
            spans.push(Span::styled(before, selected_style));
            spans.push(Span::styled(
                "▌",
                Style::default().fg(theme.text).bg(theme.accent),
            ));
            spans.push(Span::styled(after, selected_style));
        } else {
            spans.push(Span::styled(
                if value.is_empty() {
                    " ".to_string()
                } else {
                    truncate_middle_chars(value, field_value_width)
                },
                selected_style,
            ));
        }
        Line::from(spans)
    };

    let hint = |text: &str| {
        Line::from(Span::styled(
            format!("                  {text}"),
            Style::default().fg(theme.muted),
        ))
    };

    let mut lines = vec![
        Line::from(""),
        field(
            "Provider",
            &editor.draft.provider,
            editor.field == ProviderEditorField::Provider,
        ),
        hint(if existing_provider {
            "Existing provider"
        } else {
            "Use letters, numbers, . _ or -"
        }),
        field(
            "Base URL",
            &editor.draft.base_url,
            editor.field == ProviderEditorField::BaseUrl,
        ),
        hint(if existing_provider {
            "Provider endpoint"
        } else {
            "Required; use http:// or https://"
        }),
        field(
            "API key",
            if editor.api_key.is_empty() {
                ""
            } else {
                "••••••••"
            },
            editor.field == ProviderEditorField::ApiKey,
        ),
        hint(if !editor.api_key.is_empty() {
            "Ready to save in the secure credential store"
        } else if editor.credential_in_keychain {
            "Saved securely; paste to replace"
        } else if editor.credential_configured {
            "Blank keeps the current credential"
        } else {
            "Paste to save in the secure credential store"
        }),
        field(
            "API key env",
            &editor.draft.api_key_env,
            editor.field == ProviderEditorField::ApiKeyEnv,
        ),
        hint(if !editor.draft.api_key_env.is_empty() {
            "Environment variable name"
        } else {
            "Alternative: environment variable"
        }),
    ];
    if let Some(google) = editor
        .draft
        .google
        .as_ref()
        .filter(|settings| settings.mode == crate::google_auth::Mode::Vertex)
    {
        lines.truncate(5);
        lines.push(field(
            "Project ID",
            google.project_id.as_deref().unwrap_or(""),
            editor.field == ProviderEditorField::GoogleProject,
        ));
        lines.push(field(
            "Location",
            google.location.as_deref().unwrap_or(""),
            editor.field == ProviderEditorField::GoogleLocation,
        ));
        lines.push(field(
            "Quota project",
            google.quota_project_id.as_deref().unwrap_or(""),
            editor.field == ProviderEditorField::GoogleQuotaProject,
        ));
        lines.push(hint("Uses Application Default Credentials"));
    }
    if prompt_cache {
        let cache_label = match editor.prompt_cache_mode {
            crate::config::PromptCacheMode::Implicit => "Automatic",
            crate::config::PromptCacheMode::StablePrefix => "Stable prefix",
            crate::config::PromptCacheMode::Off => "Off",
        };
        lines.push(Line::from(vec![
            Span::styled("  Legacy cache    ", Style::default().fg(theme.accent)),
            Span::styled(cache_label, Style::default().fg(theme.muted)),
            Span::styled("  [read only]", Style::default().fg(theme.muted)),
        ]));
        lines.push(hint("Use /cache provider/model"));
    }
    if editor.mode != crate::app::ProviderEditorMode::EditProvider {
        lines.push(field(
            "Model ID",
            &editor.draft.model,
            editor.field == ProviderEditorField::Model,
        ));
        lines.push(hint("Exact ID from the provider"));
    }
    if let Some(protocol) = editor.protocol_override {
        let label = match protocol {
            crate::agent::ProviderProtocol::ChatCompletions => "Chat Completions",
            crate::agent::ProviderProtocol::OpenAiResponses => "OpenAI Responses",
            crate::agent::ProviderProtocol::AnthropicMessages => "Anthropic Messages",
            crate::agent::ProviderProtocol::GoogleGenerateContent => "Google GenerateContent",
        };
        lines.push(field("Protocol", label, false));
    }
    if editor.saving {
        lines.push(Line::from(Span::styled(
            "Saving provider and API key…",
            Style::default().fg(theme.warning),
        )));
    } else if let Some(error) = &editor.error {
        lines.push(Line::from(Span::styled(
            error.as_str(),
            Style::default().fg(theme.error),
        )));
    } else {
        lines.push(Line::from(Span::styled(
            "Key stays masked; config stores only a reference.",
            Style::default().fg(theme.muted),
        )));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "Tab fields · ←→ cursor · Enter save · Esc back",
        Style::default().fg(theme.muted),
    )));
    lines.push(Line::from(Span::styled(
        "Home/End jump · Backspace/Delete edit",
        Style::default().fg(theme.muted),
    )));

    frame.render_widget(Clear, pa);
    let paragraph = Paragraph::new(Text::from(lines))
        .block(crate::tui::overlay::standard_block(title, theme.accent));
    frame.render_widget(paragraph, pa);
}

fn floor_render_char_boundary(value: &str, cursor: usize) -> usize {
    let mut cursor = cursor.min(value.len());
    while !value.is_char_boundary(cursor) {
        cursor -= 1;
    }
    cursor
}

fn truncate_middle_chars(value: &str, max_chars: usize) -> String {
    let count = value.chars().count();
    if count <= max_chars {
        return value.to_string();
    }
    if max_chars <= 1 {
        return "…".into();
    }
    let left = (max_chars - 1) / 2;
    let right = max_chars - 1 - left;
    let beginning: String = value.chars().take(left).collect();
    let ending: String = value
        .chars()
        .rev()
        .take(right)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    format!("{beginning}…{ending}")
}

fn editor_value_window(value: &str, cursor: usize, max_chars: usize) -> (String, String) {
    if max_chars <= 1 {
        return (String::new(), String::new());
    }
    let cursor = floor_render_char_boundary(value, cursor);
    let total = value.chars().count();
    let cursor_chars = value[..cursor].chars().count();
    let mut content_capacity = max_chars - 1;
    let mut start = cursor_chars.saturating_sub(content_capacity / 2);
    start = start.min(total.saturating_sub(content_capacity));
    let mut end = (start + content_capacity).min(total);

    for _ in 0..2 {
        let markers = usize::from(start > 0) + usize::from(end < total);
        content_capacity = max_chars.saturating_sub(1 + markers);
        start = cursor_chars.saturating_sub(content_capacity / 2);
        start = start.min(total.saturating_sub(content_capacity));
        end = (start + content_capacity).min(total);
    }

    let mut before = String::new();
    if start > 0 {
        before.push('…');
    }
    before.extend(value.chars().skip(start).take(cursor_chars - start));

    let mut after: String = value
        .chars()
        .skip(cursor_chars)
        .take(end.saturating_sub(cursor_chars))
        .collect();
    if end < total {
        after.push('…');
    }
    (before, after)
}

fn render_slash_palette(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    let theme = palette(state);
    let palette = palette(state);
    let busy = state.streaming.is_some() || state.approval_queue.is_active();
    let commands = crate::tui::commands::matching_commands(&state.slash_filter, busy);
    let prompt_commands = state.prompt_commands.matching(&state.slash_filter, busy);
    let command_count = commands.len() + prompt_commands.len();
    let narrow = area.width < 80;
    let max_rows = if narrow { 5 } else { 8 };
    let selected = state
        .selected_slash_idx
        .min(command_count.saturating_sub(1));
    let visible =
        crate::tui::selection::ListViewport::default().visible(selected, command_count, max_rows);
    let provisional_pa = composer_popup_rect(area, state, 3, area.width);
    let row_width = provisional_pa.width.saturating_sub(2);
    let mut lines = Vec::new();
    for index in visible.start..visible.end {
        let (name, usage, description) = if let Some(spec) = commands.get(index) {
            (spec.name, spec.usage, spec.description)
        } else {
            let command = prompt_commands[index - commands.len()];
            (
                command.name.as_str(),
                "[arguments]",
                command.description.as_str(),
            )
        };
        let is_selected = index == selected;
        let style = if is_selected {
            Style::default()
                .fg(palette.accent_foreground)
                .bg(palette.accent)
        } else {
            Style::default().fg(theme.text)
        };
        let usage = if usage.is_empty() {
            String::new()
        } else {
            format!(" {usage}")
        };
        let prefix = if is_selected { "▸ " } else { "  " };
        let label = format!("{prefix}/{name}{usage}");
        let row = slash_palette_row(&label, description, row_width as usize, narrow);
        if row.stacked {
            lines.push(Line::from(Span::styled(row.label, style)));
            lines.push(Line::from(Span::styled(
                row.description,
                if is_selected {
                    style
                } else {
                    Style::default().fg(palette.muted)
                },
            )));
        } else {
            lines.push(Line::from(vec![
                Span::styled(row.label, style),
                Span::styled(row.gap, style),
                Span::styled(
                    row.description,
                    if is_selected {
                        style
                    } else {
                        Style::default().fg(palette.muted)
                    },
                ),
            ]));
        }
    }
    if command_count == 0 {
        lines.push(Line::from(Span::styled(
            "  No matching commands · /help browses all",
            Style::default().fg(palette.muted),
        )));
    }
    let paragraph = Paragraph::new(Text::from(lines)).wrap(Wrap { trim: false });
    let content_rows = paragraph.line_count(row_width).max(1);
    let pa = composer_popup_rect(
        area,
        state,
        content_rows.saturating_add(2).min(u16::MAX as usize) as u16,
        area.width,
    );
    frame.render_widget(Clear, pa);
    let block = Block::default()
        .title(format!(
            " Commands {}/{} ",
            if commands.is_empty() { 0 } else { selected + 1 },
            commands.len()
        ))
        .title_bottom(Line::from(Span::styled(
            " ↑↓ select · Tab complete · Enter choose · Esc dismiss ",
            Style::default().fg(palette.muted),
        )))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(palette.accent));
    frame.render_widget(paragraph.block(block), pa);
}

fn slash_palette_row(
    label: &str,
    description: &str,
    width: usize,
    stacked: bool,
) -> crate::tui::selection::SelectionRowLayout {
    let label_cells = unicode_width::UnicodeWidthStr::width(label);
    let description_cells = unicode_width::UnicodeWidthStr::width(description);
    if stacked
        || label_cells
            .saturating_add(1)
            .saturating_add(description_cells)
            > width
    {
        return crate::tui::selection::SelectionRowLayout {
            label: label.to_string(),
            gap: String::new(),
            description: format!("    {description}"),
            stacked: true,
        };
    }

    let maximum_label_column = width.saturating_sub(description_cells.saturating_add(1));
    let label_width = (width / 2)
        .clamp(12, 32)
        .max(label_cells)
        .min(maximum_label_column);
    let gap = " ".repeat(label_width.saturating_sub(label_cells).saturating_add(1));
    crate::tui::selection::SelectionRowLayout {
        label: label.to_string(),
        gap,
        description: description.to_string(),
        stacked: false,
    }
}

fn composer_popup_rect(area: Rect, state: &AppState, desired_height: u16, max_width: u16) -> Rect {
    let composer_layout = crate::tui::composer::ComposerLayout::new(
        &state.input,
        state.input_cursor,
        area.width.saturating_sub(2) as usize,
        2,
    );
    let viewport = composer_layout.visible_window(state.composer_ui.viewport_top);
    let queue_rows = state.input_queue.len().min(3) as u16 + u16::from(state.input_queue.len() > 3);
    let attachment_rows = state.image_composer_hint_rows(area.height);
    let paste_preview_rows = u16::from(
        state
            .composer_ui
            .active_large_paste_index(state.input_cursor)
            .is_some(),
    ) * (crate::tui::composer::PASTE_PREVIEW_ROWS as u16 + 1);
    let input_height = state.input_height.max(
        2 + viewport.end.saturating_sub(viewport.top) as u16
            + queue_rows
            + attachment_rows
            + paste_preview_rows,
    );
    let composer_y = area
        .y
        .saturating_add(area.height)
        .saturating_sub(1)
        .saturating_sub(input_height);
    let height = desired_height.min(composer_y.saturating_sub(area.y).max(3));
    let width = max_width
        .min(area.width.saturating_sub(4))
        .max(20.min(area.width));
    Rect {
        x: area.x.saturating_add(2),
        y: composer_y.saturating_sub(height),
        width,
        height,
    }
}

fn render_session_picker(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    let pw = 120.min(area.width.saturating_sub(4));
    let ph = 28.min(area.height.saturating_sub(4));
    let pa = centered_rect(pw, ph, area);
    let theme = palette(state);
    let inner = Rect {
        x: pa.x.saturating_add(2),
        y: pa.y.saturating_add(1),
        width: pa.width.saturating_sub(4),
        height: pa.height.saturating_sub(2),
    };

    let mut items: Vec<ListItem> = Vec::new();
    let heading = "Sessions";
    let close = "Esc";
    let heading_gap = " ".repeat(
        inner
            .width
            .saturating_sub((heading.len() + close.len()) as u16) as usize,
    );
    items.push(ListItem::new(Line::from(vec![
        Span::styled(
            heading,
            Style::default().fg(theme.text).add_modifier(Modifier::BOLD),
        ),
        Span::raw(heading_gap),
        Span::styled(close, Style::default().fg(theme.muted)),
    ])));
    items.push(ListItem::new(""));
    items.push(ListItem::new(Line::from(vec![
        Span::styled(
            format!(" Recent {} ", state.former_active_session_count()),
            if state.session_picker_view == crate::app::SessionPickerView::Active {
                Style::default()
                    .fg(theme.accent_foreground)
                    .bg(theme.accent)
            } else {
                Style::default().fg(theme.muted)
            },
        ),
        Span::raw("  "),
        Span::styled(
            format!(" Archived {} ", state.session_archive_list.len()),
            if state.session_picker_view == crate::app::SessionPickerView::Archive {
                Style::default()
                    .fg(theme.accent_foreground)
                    .bg(theme.accent)
            } else {
                Style::default().fg(theme.muted)
            },
        ),
        Span::styled("  Tab changes list", Style::default().fg(theme.muted)),
    ])));
    let (search_text, search_style) = if state.session_filter.is_empty() {
        (
            "Type to search names, folders, or IDs".to_string(),
            Style::default().fg(theme.muted),
        )
    } else {
        (
            crate::terminal_text::sanitize_terminal_text(&state.session_filter),
            Style::default().fg(theme.text),
        )
    };
    items.push(ListItem::new(Line::from(vec![
        Span::styled("Search  ", Style::default().fg(theme.muted)),
        Span::styled(search_text, search_style),
    ])));
    items.push(ListItem::new(""));

    let visible = state.session_picker_visible_summaries();
    let visible_count = visible.len();
    let show_name_hint = visible
        .get(state.selected_session_idx)
        .is_some_and(|summary| crate::session::session_title_needs_repair(&summary.title));
    let footer_rows = if state.session_picker_busy {
        1
    } else if inner.width >= 78 {
        2
    } else {
        3
    };
    let available_rows = inner
        .height
        .saturating_sub(6 + footer_rows + u16::from(show_name_hint))
        as usize;
    let capacity = (available_rows / 2).max(1);
    let range = crate::tui::selection::ListViewport::default().visible(
        state.selected_session_idx,
        visible_count,
        capacity,
    );
    let offset = chrono::FixedOffset::east_opt(state.session_time_offset_seconds)
        .unwrap_or_else(|| chrono::FixedOffset::east_opt(0).expect("UTC offset is valid"));
    let today = chrono::Utc::now().with_timezone(&offset).date_naive();
    let mut previous_date = None;
    for (visible_index, summary) in visible
        .iter()
        .enumerate()
        .skip(range.start)
        .take(range.len())
    {
        let local = summary.updated_at.with_timezone(&offset);
        let date = local.date_naive();
        if previous_date != Some(date) {
            let category = if date == today {
                "Today".to_string()
            } else {
                local.format("%a %b %-d %Y").to_string()
            };
            items.push(ListItem::new(Span::styled(
                category,
                Style::default()
                    .fg(theme.heading)
                    .add_modifier(Modifier::BOLD),
            )));
            previous_date = Some(date);
        }
        let is_sel = visible_index == state.selected_session_idx;
        let style = if is_sel {
            Style::default()
                .fg(theme.accent_foreground)
                .bg(theme.accent)
        } else {
            Style::default().fg(theme.text)
        };
        let title = if summary.title.trim().is_empty() {
            "Untitled session".to_string()
        } else {
            crate::terminal_text::sanitize_terminal_text(&summary.title)
        };
        let pinned = if summary.pinned { "★ " } else { "" };
        let label = format!("{pinned}{title}");
        let time = local.format("%-I:%M %p").to_string();
        let row_width = inner.width as usize;
        let title_width = row_width.saturating_sub(time.len().saturating_add(1));
        let label = crate::tui::selection::truncate_cells(&label, title_width);
        let label_width = unicode_width::UnicodeWidthStr::width(label.as_str());
        let gap = " ".repeat(row_width.saturating_sub(label_width + time.len()));
        items.push(ListItem::new(Line::from(vec![
            Span::styled(label, style),
            Span::styled(gap, style),
            Span::styled(time, style),
        ])));
    }

    if visible_count == 0 {
        let message = if state.session_filter.is_empty() {
            match state.session_picker_view {
                crate::app::SessionPickerView::Active => "  No recent sessions",
                crate::app::SessionPickerView::Archive => "  No archived sessions",
            }
        } else {
            "  No matching sessions"
        };
        items.push(ListItem::new(Span::styled(
            message,
            Style::default().fg(theme.muted),
        )));
    }

    items.push(ListItem::new(""));
    if show_name_hint && !state.session_picker_busy {
        items.push(ListItem::new(Span::styled(
            "Prompt-like name · Ctrl+G generate a clear name",
            Style::default().fg(theme.heading),
        )));
    }
    if let Some(error) = &state.session_picker_error {
        items.push(ListItem::new(Span::styled(
            crate::terminal_text::sanitize_terminal_text(error),
            Style::default().fg(theme.error),
        )));
    }
    let footer_style = Style::default().fg(theme.muted);
    if state.session_picker_busy {
        items.push(ListItem::new(Span::styled(
            "Working… · controls locked",
            footer_style,
        )));
    } else {
        if inner.width >= 78 {
            let primary = match state.session_picker_view {
                crate::app::SessionPickerView::Active => {
                    "Enter open  ·  Shift+R rename  ·  Ctrl+G generate name"
                }
                crate::app::SessionPickerView::Archive => {
                    "Shift+U restore  ·  Shift+R rename  ·  Ctrl+G generate name"
                }
            };
            let secondary = match state.session_picker_view {
                crate::app::SessionPickerView::Active => {
                    "Shift+P pin  ·  Shift+A archive  ·  Shift+D purge  ·  Tab archived"
                }
                crate::app::SessionPickerView::Archive => {
                    "Shift+D purge  ·  Tab recent  ·  Up/Down move  ·  Esc close"
                }
            };
            items.push(ListItem::new(Span::styled(primary, footer_style)));
            items.push(ListItem::new(Span::styled(secondary, footer_style)));
        } else {
            let primary = match state.session_picker_view {
                crate::app::SessionPickerView::Active => "Enter open · Shift+R rename",
                crate::app::SessionPickerView::Archive => "Shift+U restore · Shift+R rename",
            };
            let tab = match state.session_picker_view {
                crate::app::SessionPickerView::Active => "archived",
                crate::app::SessionPickerView::Archive => "recent",
            };
            items.push(ListItem::new(Span::styled(primary, footer_style)));
            items.push(ListItem::new(Span::styled(
                format!("Ctrl+G generate name · Tab {tab}"),
                footer_style,
            )));
            items.push(ListItem::new(Span::styled(
                "Shift+D purge · Esc close",
                footer_style,
            )));
        }
    }

    frame.render_widget(Clear, pa);
    frame.render_widget(
        Block::default().style(Style::default().bg(theme.surface)),
        pa,
    );
    frame.render_widget(List::new(items), inner);

    if let Some(confirmation) = &state.session_delete_confirmation {
        render_session_delete_confirmation(frame, area, confirmation, &theme);
    }
    if let Some(confirmation) = &state.session_archive_confirmation {
        render_session_archive_confirmation(frame, area, confirmation, &theme);
    }
    if let Some(rename) = &state.session_rename {
        render_session_rename(frame, area, rename, theme);
    }
}

fn render_session_rename(
    frame: &mut ratatui::Frame,
    area: Rect,
    rename: &crate::app::SessionRenameState,
    theme: ThemePalette,
) {
    let width = 72.min(area.width.saturating_sub(4));
    let height = 9.min(area.height.saturating_sub(4));
    let modal = centered_rect(width, height, area);
    let value_width = width.saturating_sub(6) as usize;
    let safe_title = crate::terminal_text::sanitize_terminal_text(&rename.title);
    let safe_cursor = floor_render_char_boundary(&safe_title, rename.cursor.min(safe_title.len()));
    let (before, after) = editor_value_window(&safe_title, safe_cursor, value_width);
    let mut lines = vec![
        Line::from(Span::styled(
            "Rename Session",
            Style::default().fg(theme.text).add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
        Line::from(vec![
            Span::styled("> ", Style::default().fg(theme.accent)),
            Span::styled(before, Style::default().fg(theme.text)),
            Span::styled(
                "▌",
                Style::default()
                    .fg(theme.accent_foreground)
                    .bg(theme.accent),
            ),
            Span::styled(after, Style::default().fg(theme.text)),
        ]),
        Line::from(""),
    ];
    if let Some(error) = &rename.error {
        lines.push(Line::from(Span::styled(
            crate::terminal_text::sanitize_terminal_text(error),
            Style::default().fg(theme.error),
        )));
    }
    lines.push(Line::from(Span::styled(
        if rename.busy {
            "Saving…"
        } else {
            "Enter save · Esc cancel · ←→ move · Home/End"
        },
        Style::default().fg(theme.muted),
    )));

    frame.render_widget(Clear, modal);
    frame.render_widget(
        Paragraph::new(Text::from(lines)).block(
            crate::tui::overlay::plain_block(theme.accent)
                .style(Style::default().bg(theme.surface)),
        ),
        modal,
    );
}

fn render_session_portability(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    let Some(portability) = &state.session_portability else {
        return;
    };
    let width = 68.min(area.width.saturating_sub(4));
    let height = if portability.import_preview.is_some() {
        13
    } else if portability.error.is_some() {
        11
    } else {
        9
    }
    .min(area.height.saturating_sub(4));
    let modal = centered_rect(width, height, area);
    let theme = palette(state);
    let path_width = width.saturating_sub(6) as usize;
    let safe_path =
        crate::terminal_text::sanitize_terminal_text(&portability.path.to_string_lossy());
    let safe_path = truncate_middle_chars(&safe_path, path_width.max(1));
    let mut lines = Vec::new();

    if portability.awaiting_overwrite {
        lines.push(Line::from(Span::styled(
            "Replace existing export?",
            Style::default()
                .fg(theme.strong)
                .add_modifier(Modifier::BOLD),
        )));
        lines.push(Line::from(""));
        lines.push(Line::from(safe_path));
        lines.push(Line::from("The previous file is replaced atomically."));
        lines.push(Line::from(""));
        let cancel_style = if portability.overwrite_selected {
            Style::default().fg(theme.text)
        } else {
            Style::default()
                .fg(theme.accent_foreground)
                .bg(theme.accent)
        };
        let replace_style = if portability.overwrite_selected {
            Style::default()
                .fg(theme.accent_foreground)
                .bg(theme.warning)
        } else {
            Style::default().fg(theme.text)
        };
        lines.push(Line::from(vec![
            Span::styled(" Cancel ", cancel_style),
            Span::raw("   "),
            Span::styled(" Replace ", replace_style),
        ]));
        lines.push(Line::from(Span::styled(
            "←→ choose · Enter confirm · Esc cancel",
            Style::default().fg(theme.muted),
        )));
    } else if let Some(error) = &portability.error {
        let operation = match portability.operation {
            crate::app::SessionPortabilityOperation::Export { .. } => "Session export failed",
            crate::app::SessionPortabilityOperation::Import => "Session import failed",
            crate::app::SessionPortabilityOperation::ForeignImport { .. } => {
                "Foreign session import failed"
            }
        };
        lines.push(Line::from(Span::styled(
            operation,
            Style::default()
                .fg(theme.error)
                .add_modifier(Modifier::BOLD),
        )));
        lines.push(Line::from(""));
        lines.push(Line::from(safe_path));
        lines.push(Line::from(""));
        let safe_error = crate::terminal_text::sanitize_terminal_text(error);
        lines.push(Line::from(Span::styled(
            truncate(&safe_error, path_width.max(1)),
            Style::default().fg(theme.error),
        )));
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            "Enter or Esc close",
            Style::default().fg(theme.muted),
        )));
    } else if let Some(preview) = &portability.import_preview {
        lines.push(Line::from(Span::styled(
            format!("{} import preview", preview.source.label()),
            Style::default()
                .fg(theme.strong)
                .add_modifier(Modifier::BOLD),
        )));
        lines.push(Line::from(""));
        lines.push(Line::from(format!(
            "Source: {} · {} file{} · {}",
            preview.source_label,
            preview.source_files,
            if preview.source_files == 1 { "" } else { "s" },
            format_import_bytes(preview.source_bytes)
        )));
        lines.push(Line::from(format!(
            "Importable: {} session{} · {} visible message{}",
            preview.sessions,
            if preview.sessions == 1 { "" } else { "s" },
            preview.messages,
            if preview.messages == 1 { "" } else { "s" }
        )));
        lines.push(Line::from(format!(
            "Skipped: {} item{} · errors: {}",
            preview.skipped_items,
            if preview.skipped_items == 1 { "" } else { "s" },
            preview.errors.len()
        )));
        lines.push(Line::from(format!(
            "Destination profile: {}",
            state.active_profile.label()
        )));
        let learning = if portability.import_learning_eligible {
            "on (explicit opt-in)"
        } else {
            "off (default)"
        };
        lines.push(Line::from(format!("Automatic learning: {learning}")));
        if let Some(error) = preview.errors.first() {
            lines.push(Line::from(Span::styled(
                truncate(error, path_width.max(1)),
                Style::default().fg(theme.warning),
            )));
        } else {
            lines.push(Line::from(""));
        }
        lines.push(Line::from(""));
        let cancel_style = if portability.import_selected {
            Style::default().fg(theme.text)
        } else {
            Style::default()
                .fg(theme.accent_foreground)
                .bg(theme.accent)
        };
        let import_style = if portability.import_selected && preview.sessions > 0 {
            Style::default()
                .fg(theme.accent_foreground)
                .bg(theme.warning)
        } else if preview.sessions > 0 {
            Style::default().fg(theme.text)
        } else {
            Style::default().fg(theme.muted)
        };
        lines.push(Line::from(vec![
            Span::styled(" Cancel ", cancel_style),
            Span::raw("   "),
            Span::styled(" Import ", import_style),
        ]));
        lines.push(Line::from(Span::styled(
            "←→ choose · L learning · Enter confirm · Esc cancel",
            Style::default().fg(theme.muted),
        )));
    } else {
        let (title, detail) = match portability.operation {
            crate::app::SessionPortabilityOperation::Export { format, .. } => (
                "Exporting session…",
                match format {
                    crate::session_portability::ExportFormat::Markdown => "Bounded Markdown",
                    crate::session_portability::ExportFormat::Json => "Portable JSON",
                },
            ),
            crate::app::SessionPortabilityOperation::Import => {
                ("Importing session…", "Validating inert portable history")
            }
            crate::app::SessionPortabilityOperation::ForeignImport { source, commit, .. } => (
                if commit {
                    "Importing foreign sessions…"
                } else {
                    "Inspecting foreign history…"
                },
                source.label(),
            ),
        };
        lines.push(Line::from(Span::styled(
            title,
            Style::default()
                .fg(theme.strong)
                .add_modifier(Modifier::BOLD),
        )));
        lines.push(Line::from(""));
        lines.push(Line::from(safe_path));
        lines.push(Line::from(detail));
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            "Controls locked while the file is checked",
            Style::default().fg(theme.muted),
        )));
    }

    frame.render_widget(Clear, modal);
    frame.render_widget(
        Paragraph::new(Text::from(lines)).block(crate::tui::overlay::standard_block(
            " Session portability ",
            theme.accent,
        )),
        modal,
    );
}

fn format_import_bytes(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MiB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.1} KiB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

fn render_session_retention(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    let Some(retention) = &state.session_retention else {
        return;
    };
    let width = 72.min(area.width.saturating_sub(4));
    let height = 22.min(area.height.saturating_sub(4));
    let modal = centered_rect(width, height, area);
    let theme = palette(state);
    let inner_width = width.saturating_sub(4) as usize;
    let mut lines = vec![Line::from(Span::styled(
        "Saved session retention",
        Style::default()
            .fg(theme.strong)
            .add_modifier(Modifier::BOLD),
    ))];

    match retention.mode {
        crate::app::SessionRetentionMode::Overview => {
            lines.push(Line::from(""));
            lines.push(Line::from(vec![
                Span::styled("Age rule       ", Style::default().fg(theme.muted)),
                Span::raw(retention.settings.days.map_or_else(
                    || "disabled".into(),
                    |days| format!("delete older than {days} days"),
                )),
            ]));
            lines.push(Line::from(vec![
                Span::styled("Count rule     ", Style::default().fg(theme.muted)),
                Span::raw(retention.settings.count.map_or_else(
                    || "disabled".into(),
                    |count| format!("keep newest {count} eligible sessions"),
                )),
            ]));
            lines.push(Line::from(""));
            lines.push(Line::from(format!(
                "Active {} · Archived {} (always excluded)",
                retention.active_count, retention.archived_count
            )));
            lines.push(Line::from(Span::styled(
                "Current and pinned sessions are always protected.",
                Style::default().fg(theme.muted),
            )));
            if !retention.settings.enabled() {
                lines.push(Line::from(Span::styled(
                    "Retention is disabled. Nothing runs automatically.",
                    Style::default().fg(theme.warning),
                )));
            }
            lines.push(Line::from(""));
            let footer = if !retention.writes_enabled {
                "View only in bare mode · Esc close"
            } else if !retention.sessions_enabled {
                "Shift+E edit for future runs · Esc close"
            } else {
                "Enter preview · Shift+E edit · Esc close"
            };
            lines.push(Line::from(Span::styled(
                footer,
                Style::default().fg(theme.muted),
            )));
        }
        crate::app::SessionRetentionMode::Edit => {
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                "Blank disables a rule. Saving never deletes sessions.",
                Style::default().fg(theme.muted),
            )));
            lines.push(Line::from(""));
            for (field, label, value, suffix) in [
                (
                    crate::app::SessionRetentionField::Days,
                    "Delete older than",
                    retention.days_input.as_str(),
                    "days",
                ),
                (
                    crate::app::SessionRetentionField::Count,
                    "Keep newest",
                    retention.count_input.as_str(),
                    "eligible sessions",
                ),
            ] {
                let selected = retention.field == field;
                let display = if value.is_empty() { "disabled" } else { value };
                let content = format!(" {label:<18} {display:<10} {suffix}");
                lines.push(Line::from(Span::styled(
                    pad_right(&content, inner_width),
                    if selected {
                        Style::default()
                            .fg(theme.accent_foreground)
                            .bg(theme.accent)
                    } else {
                        Style::default().fg(theme.text)
                    },
                )));
            }
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                "Tab/↑↓ field · Enter save · Esc cancel",
                Style::default().fg(theme.muted),
            )));
        }
        crate::app::SessionRetentionMode::Preview => {
            let preview = retention.preview.as_ref();
            let candidate_count = preview.map_or(0, |preview| preview.candidates.len());
            lines.push(Line::from(""));
            lines.push(Line::from(format!(
                "Exact preview · {candidate_count} permanent deletion{}",
                if candidate_count == 1 { "" } else { "s" }
            )));
            if let Some(preview) = preview {
                lines.push(Line::from(format!(
                    "Protected: current {} · pinned {} · archived {}",
                    preview.protected_current, preview.protected_pinned, retention.archived_count
                )));
                lines.push(Line::from(""));
                if preview.candidates.is_empty() {
                    lines.push(Line::from(Span::styled(
                        "No active sessions match these rules.",
                        Style::default().fg(theme.muted),
                    )));
                } else {
                    let visible_rows = 8usize;
                    let start = retention
                        .preview_selected_idx
                        .saturating_sub(visible_rows.saturating_sub(1));
                    for (index, candidate) in preview
                        .candidates
                        .iter()
                        .enumerate()
                        .skip(start)
                        .take(visible_rows)
                    {
                        let selected = index == retention.preview_selected_idx;
                        let reason = match candidate.reason {
                            crate::session_retention::RetentionReason::Age => "age",
                            crate::session_retention::RetentionReason::Count => "count",
                            crate::session_retention::RetentionReason::Both => "age+count",
                        };
                        let title = if candidate.title.is_empty() {
                            "Untitled session".into()
                        } else {
                            crate::terminal_text::sanitize_terminal_text(&candidate.title)
                        };
                        let row = format!(
                            "{} {} · {} · {reason}",
                            if selected { "▸" } else { " " },
                            truncate_middle_chars(&title, inner_width.saturating_sub(25).max(8)),
                            candidate.updated_at.format("%Y-%m-%d")
                        );
                        lines.push(Line::from(Span::styled(
                            pad_right(&row, inner_width),
                            if selected {
                                Style::default()
                                    .fg(theme.accent_foreground)
                                    .bg(theme.accent)
                            } else {
                                Style::default().fg(theme.text)
                            },
                        )));
                    }
                }
            }
            lines.push(Line::from(""));
            let cancel_style = if !retention.delete_selected {
                Style::default()
                    .fg(theme.accent_foreground)
                    .bg(theme.accent)
            } else {
                Style::default().fg(theme.text)
            };
            let delete_style = if retention.delete_selected && candidate_count > 0 {
                Style::default()
                    .fg(theme.accent_foreground)
                    .bg(theme.approval_deny)
            } else {
                Style::default().fg(theme.muted)
            };
            lines.push(Line::from(vec![
                Span::styled(" Cancel ", cancel_style),
                Span::raw("   "),
                Span::styled(" Delete permanently ", delete_style),
            ]));
            lines.push(Line::from(Span::styled(
                "←→ choose · Enter confirm · Esc cancel · ↑↓ inspect",
                Style::default().fg(theme.muted),
            )));
        }
    }

    if let Some(busy) = retention.busy {
        let label = match busy {
            crate::app::SessionRetentionBusy::Loading => "Loading saved sessions…",
            crate::app::SessionRetentionBusy::Saving => "Saving retention settings…",
            crate::app::SessionRetentionBusy::Deleting => "Deleting confirmed sessions…",
        };
        lines.push(Line::from(Span::styled(
            format!("{label} · controls locked"),
            Style::default().fg(theme.warning),
        )));
    }
    if let Some(notice) = &retention.notice {
        lines.push(Line::from(Span::styled(
            truncate_middle_chars(
                &crate::terminal_text::sanitize_terminal_text(notice),
                inner_width,
            ),
            Style::default().fg(theme.success),
        )));
    }
    if let Some(error) = &retention.error {
        lines.push(Line::from(Span::styled(
            truncate_middle_chars(
                &crate::terminal_text::sanitize_terminal_text(error),
                inner_width,
            ),
            Style::default().fg(theme.error),
        )));
    }

    frame.render_widget(Clear, modal);
    frame.render_widget(
        Paragraph::new(lines).block(crate::tui::overlay::plain_block(theme.accent)),
        modal,
    );
}

fn render_session_archive_confirmation(
    frame: &mut ratatui::Frame,
    area: Rect,
    confirmation: &crate::app::SessionArchiveConfirmation,
    theme: &ThemePalette,
) {
    let width = 58.min(area.width.saturating_sub(4));
    let height =
        if confirmation.error.is_some() { 12 } else { 10 }.min(area.height.saturating_sub(4));
    let modal = centered_rect(width, height, area);
    let safe_title =
        crate::terminal_text::sanitize_terminal_text(if confirmation.title.is_empty() {
            "Untitled session"
        } else {
            &confirmation.title
        });
    let mut lines = vec![
        Line::from(Span::styled(
            "Archive saved session?",
            Style::default()
                .fg(theme.strong)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
        Line::from(format!(
            "{safe_title} · {}",
            &confirmation.session_id.to_string()[..8]
        )),
        Line::from("This moves exactly this session into the archive."),
        Line::from("Branches stay active; you can restore this session later."),
        Line::from(""),
    ];
    if let Some(error) = &confirmation.error {
        lines.push(Line::from(Span::styled(
            crate::terminal_text::sanitize_terminal_text(error),
            Style::default().fg(theme.error),
        )));
        lines.push(Line::from(""));
    }
    let (cancel_style, archive_style) = if confirmation.busy {
        (
            Style::default().fg(theme.muted),
            Style::default().fg(theme.muted),
        )
    } else if confirmation.archive_selected {
        (
            Style::default().fg(theme.text),
            Style::default()
                .fg(theme.accent_foreground)
                .bg(theme.warning),
        )
    } else {
        (
            Style::default()
                .fg(theme.accent_foreground)
                .bg(theme.accent),
            Style::default().fg(theme.text),
        )
    };
    lines.push(Line::from(vec![
        Span::styled(" Cancel ", cancel_style),
        Span::raw("   "),
        Span::styled(
            if confirmation.busy {
                " Archiving… "
            } else {
                " Archive "
            },
            archive_style,
        ),
    ]));
    lines.push(Line::from(Span::styled(
        if confirmation.busy {
            "Please wait"
        } else {
            "←/→ choose · Enter confirm · Esc cancel"
        },
        Style::default().fg(theme.muted),
    )));

    frame.render_widget(Clear, modal);
    frame.render_widget(
        Paragraph::new(lines)
            .block(crate::tui::overlay::plain_block(theme.warning))
            .wrap(Wrap { trim: false }),
        modal,
    );
}

fn render_session_delete_confirmation(
    frame: &mut ratatui::Frame,
    area: Rect,
    confirmation: &crate::app::SessionDeleteConfirmation,
    theme: &ThemePalette,
) {
    let width = 58.min(area.width.saturating_sub(4));
    let height =
        if confirmation.error.is_some() { 12 } else { 10 }.min(area.height.saturating_sub(4));
    let modal = centered_rect(width, height, area);
    let safe_title =
        crate::terminal_text::sanitize_terminal_text(if confirmation.title.is_empty() {
            "Untitled session"
        } else {
            &confirmation.title
        });
    let mut lines = vec![
        Line::from(Span::styled(
            if confirmation.archived {
                "Purge archived session?"
            } else {
                "Purge saved session?"
            },
            Style::default()
                .fg(theme.strong)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
        Line::from(format!(
            "{safe_title} · {}",
            &confirmation.session_id.to_string()[..8]
        )),
        Line::from(if confirmation.archived {
            "This permanently removes exactly this archived session."
        } else {
            "This permanently removes exactly this saved session."
        }),
        Line::from("Branches and their history are not deleted."),
        Line::from(""),
    ];
    if let Some(error) = &confirmation.error {
        lines.push(Line::from(Span::styled(
            crate::terminal_text::sanitize_terminal_text(error),
            Style::default().fg(theme.error),
        )));
        lines.push(Line::from(""));
    }
    let (cancel_style, delete_style) = if confirmation.busy {
        (
            Style::default().fg(theme.muted),
            Style::default().fg(theme.muted),
        )
    } else if confirmation.delete_selected {
        (
            Style::default().fg(theme.text),
            Style::default()
                .fg(theme.accent_foreground)
                .bg(theme.approval_deny),
        )
    } else {
        (
            Style::default()
                .fg(theme.accent_foreground)
                .bg(theme.accent),
            Style::default().fg(theme.text),
        )
    };
    lines.push(Line::from(vec![
        Span::styled(" Cancel ", cancel_style),
        Span::raw("   "),
        Span::styled(
            if confirmation.busy {
                " Purging… "
            } else {
                " Purge "
            },
            delete_style,
        ),
    ]));
    lines.push(Line::from(Span::styled(
        if confirmation.busy {
            "Please wait"
        } else {
            "←/→ choose · Enter confirm · Esc cancel"
        },
        Style::default().fg(theme.muted),
    )));

    frame.render_widget(Clear, modal);
    frame.render_widget(
        Paragraph::new(lines)
            .block(crate::tui::overlay::plain_block(theme.error))
            .wrap(Wrap { trim: false }),
        modal,
    );
}

fn render_timeline(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    let pw = 72.min(area.width.saturating_sub(4));
    let ph = 20.min(area.height.saturating_sub(4));
    let pa = centered_rect(pw, ph, area);
    let theme = palette(state);
    let title = if state.timeline_mode == crate::app::TimelineMode::Rewind {
        " Rewind by creating a branch"
    } else {
        " Conversation timeline"
    };
    let mut items = vec![
        ListItem::new(Span::styled(
            title,
            Style::default()
                .fg(theme.strong)
                .add_modifier(Modifier::BOLD),
        )),
        ListItem::new(Span::styled(
            " Source history will not be changed",
            Style::default().fg(theme.muted),
        )),
        ListItem::new(""),
    ];
    for (index, entry) in state.timeline_entries.iter().enumerate() {
        let selected = index == state.selected_timeline_idx;
        let style = if selected {
            Style::default()
                .fg(theme.accent_foreground)
                .bg(theme.accent)
        } else {
            Style::default().fg(theme.text)
        };
        let prefix = if selected { "▸" } else { " " };
        items.push(ListItem::new(Span::styled(
            format!(
                " {prefix} Turn {} · {} · {}",
                entry.turn_index,
                entry.completed_at.format("%Y-%m-%d %H:%M"),
                entry.title
            ),
            style,
        )));
    }
    if state.timeline_entries.is_empty() {
        items.push(ListItem::new(Span::styled(
            "  No completed turns",
            Style::default().fg(theme.muted),
        )));
    }
    items.push(ListItem::new(""));
    items.push(ListItem::new(Span::styled(
        "Enter branch here · Esc close · ↑↓ navigate",
        Style::default().fg(theme.muted),
    )));
    frame.render_widget(Clear, pa);
    let block = crate::tui::overlay::plain_block(theme.accent);
    frame.render_widget(List::new(items).block(block), pa);
}

pub(crate) fn queue_action_labels(
    row_width: usize,
) -> Vec<(&'static str, crate::tui::composer::QueueRowAction)> {
    use crate::tui::composer::QueueRowAction;
    const SEND: &str = "[Send now]";
    const EDIT: &str = "[edit]";
    const CANCEL: &str = "[cancel]";
    let send_w = unicode_width::UnicodeWidthStr::width(SEND);
    let edit_w = unicode_width::UnicodeWidthStr::width(EDIT);
    let cancel_w = unicode_width::UnicodeWidthStr::width(CANCEL);
    if row_width >= send_w + 1 + edit_w + 1 + cancel_w {
        vec![
            (SEND, QueueRowAction::SendNow),
            (EDIT, QueueRowAction::Edit),
            (CANCEL, QueueRowAction::Cancel),
        ]
    } else if row_width >= send_w + 1 + cancel_w {
        vec![
            (SEND, QueueRowAction::SendNow),
            (CANCEL, QueueRowAction::Cancel),
        ]
    } else if row_width >= send_w {
        vec![(SEND, QueueRowAction::SendNow)]
    } else {
        Vec::new()
    }
}

fn queue_chip_placements(
    row_width: usize,
) -> Vec<(crate::tui::composer::QueueRowAction, &'static str, usize)> {
    let labels = queue_action_labels(row_width);
    let mut chips_width = 0usize;
    for (index, (label, _)) in labels.iter().enumerate() {
        if index > 0 {
            chips_width += 1;
        }
        chips_width += unicode_width::UnicodeWidthStr::width(*label);
    }
    let mut cell = row_width.saturating_sub(chips_width);
    let mut placed = Vec::with_capacity(labels.len());
    for (index, (label, action)) in labels.into_iter().enumerate() {
        if index > 0 {
            cell += 1;
        }
        placed.push((action, label, cell));
        cell += unicode_width::UnicodeWidthStr::width(label);
    }
    placed
}

pub(crate) fn queue_action_at(
    state: &AppState,
    column: u16,
    row: u16,
) -> Option<crate::tui::composer::QueueActionHit> {
    if !queue_chips_accept_clicks(state) {
        return None;
    }
    state
        .composer_ui
        .queue_action_hits
        .borrow()
        .iter()
        .copied()
        .find(|hit| hit.contains(column, row))
}

fn queue_chips_accept_clicks(state: &AppState) -> bool {
    if state.dashboard.open
        || state.privacy_editor.is_some()
        || state.personality_editor.is_some()
        || overlay_after_queue_view(state)
    {
        return false;
    }
    if state.queue_view_open {
        return true;
    }
    !crate::any_overlay_open(state)
        && state.config_hub.is_none()
        && state.session_portability.is_none()
        && state.session_retention.is_none()
        && state.model_prompt_cache_editor.is_none()
        && state.provider_auth.is_none()
        && composer_has_focus(state)
}

fn overlay_after_queue_view(state: &AppState) -> bool {
    state.pager_open
        || state.usage_modal.is_some()
        || state.file_picker_open
        || state.composer_ui.path_completion.open
        || state.change_review.open
        || state.change_walkthrough.is_some()
        || state.terminal_manager.is_some()
        || state.theme_manager.is_some()
        || state.copy_picker.is_some()
        || state.notification_picker.is_some()
        || state.command_output_picker.is_some()
        || state.output_full_confirmation.is_some()
        || state.scratch_delete_confirmation.is_some()
        || state.route_preset_picker.is_some()
        || state.reasoning_picker.is_some()
        || state.route_preset_overwrite.is_some()
        || state.statusline_manager.is_some()
        || state.jobs_view_open
        || state.btw.is_some()
        || state.voice.is_some()
        || state.history_search.is_some()
        || state.prompt_stash.is_some()
        || state.hook_manager.is_some()
        || state.permission_manager.is_some()
        || state.memory_manager.is_some()
        || state.multi_run_manager.is_some()
        || state.task_graph_manager.is_some()
        || state.keymap_hub.is_some()
        || state.workflow_preview.is_some()
        || state.workflow_clear_confirmation.is_some()
        || state.worktree_cleanup_confirmation.is_some()
        || state.worktree_setup_confirmation.is_some()
        || state.support_bundle_confirmation.is_some()
        || state.setup_import_confirmation.is_some()
        || state.interaction.is_some()
        || state.workspace_trust_prompt
        || state.trace_delete_confirmation.is_some()
        || state.project_init.is_some()
        || state.loop_guard_interaction.is_some()
}

fn render_queue_view(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    let theme = palette(state);
    let pw = area.width;
    let pa = area;
    let mut items = vec![
        ListItem::new(Span::styled(
            " Queued messages",
            Style::default()
                .fg(theme.strong)
                .add_modifier(Modifier::BOLD),
        )),
        ListItem::new(""),
    ];
    let row_width = pw.saturating_sub(2) as usize;
    let mut queue_hits = Vec::new();
    let content_y = pa.y.saturating_add(1);
    let content_bottom = pa.y.saturating_add(pa.height).saturating_sub(1);
    for (index, pending) in state.input_queue.items().enumerate() {
        let selected = index == state.input_queue.selected_index;
        let style = if selected {
            Style::default()
                .fg(theme.accent_foreground)
                .bg(theme.accent)
        } else {
            Style::default().fg(theme.text)
        };
        let prefix = if selected { "▸" } else { " " };
        let marker = if state.restored_queue_ids.contains(&pending.id) {
            "On hold"
        } else {
            "Queued"
        };
        let show_chips = state.input_queue.editing_id.is_none() && selected;
        let placed = if show_chips {
            queue_chip_placements(row_width)
        } else {
            Vec::new()
        };
        let text_budget = placed
            .first()
            .map_or(row_width, |(_, _, cell)| (*cell).saturating_sub(1));
        let left = truncate(
            &format!(" {prefix} {marker} · {}", pending.text.replace('\n', " ")),
            text_budget,
        );
        let line = if placed.is_empty() {
            pad_right(&left, row_width)
        } else {
            let mut line = left;
            let text_cells = unicode_width::UnicodeWidthStr::width(line.as_str());
            if let Some((_, _, first_cell)) = placed.first() {
                line.push_str(&" ".repeat(first_cell.saturating_sub(text_cells)));
            }
            for (chip_index, (_, label, _)) in placed.iter().enumerate() {
                if chip_index > 0 {
                    line.push(' ');
                }
                line.push_str(label);
            }
            line
        };
        let row_y = content_y.saturating_add(2 + index as u16);
        if show_chips && row_y < content_bottom {
            for (action, label, cell) in &placed {
                queue_hits.push(crate::tui::composer::QueueActionHit {
                    id: pending.id,
                    action: *action,
                    x: pa.x.saturating_add(1 + *cell as u16),
                    y: row_y,
                    width: unicode_width::UnicodeWidthStr::width(*label) as u16,
                });
            }
        }
        items.push(ListItem::new(Span::styled(line, style)));
    }
    *state.composer_ui.queue_action_hits.borrow_mut() = queue_hits;
    if state.input_queue.is_empty() {
        items.push(ListItem::new(Span::styled(
            "  Queue is empty",
            Style::default().fg(theme.muted),
        )));
    }
    items.push(ListItem::new(""));
    let wide_hint =
        "s/Ctrl+S send now · Enter/e edit · Delete/d cancel · Shift+↑↓ reorder · Esc close";
    let hint = if unicode_width::UnicodeWidthStr::width(wide_hint) + 2 <= pw as usize {
        wide_hint
    } else {
        "s send · Enter edit · Del cancel · Esc"
    };
    items.push(ListItem::new(Span::styled(
        hint,
        Style::default().fg(theme.muted),
    )));
    frame.render_widget(Clear, pa);
    let block = crate::tui::overlay::plain_block(theme.accent);
    frame.render_widget(List::new(items).block(block), pa);
}

fn centered_rect(w: u16, h: u16, r: Rect) -> Rect {
    let v = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length((r.height.saturating_sub(h)) / 2),
            Constraint::Length(h),
            Constraint::Length((r.height.saturating_sub(h)) / 2),
        ])
        .split(r);
    Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Length((r.width.saturating_sub(w)) / 2),
            Constraint::Length(w),
            Constraint::Length((r.width.saturating_sub(w)) / 2),
        ])
        .split(v[1])[1]
}

fn interaction_card_lines(state: &AppState, _width: u16) -> Vec<Line<'static>> {
    let Some(interaction) = state.interaction.as_ref() else {
        return Vec::new();
    };
    let theme = palette(state);
    let learned_recipe = state.learned_recipe_review.is_some();
    let self_improve = state.self_improve_review.is_some();
    let learning_review = state.learning_review_interaction;
    let accent = if learned_recipe || self_improve || learning_review {
        theme.plan
    } else {
        theme.warning
    };
    let selected_accent = if learned_recipe || self_improve || learning_review {
        theme.plan
    } else {
        theme.accent
    };
    let mut lines = Vec::new();
    if let Some((index, total)) = interaction.progress.filter(|(_, total)| *total > 1) {
        lines.push(Line::from(Span::styled(
            format!("Question {} of {total}", index + 1),
            Style::default().fg(theme.muted),
        )));
    }
    if let Some(header) = interaction.header.clone() {
        lines.push(Line::from(Span::styled(
            header,
            Style::default().fg(accent).add_modifier(Modifier::BOLD),
        )));
    }
    lines.push(Line::from(Span::styled(
        interaction.request.question.clone(),
        Style::default().fg(accent).add_modifier(Modifier::BOLD),
    )));
    if let Some(description) = interaction.request.description.clone() {
        lines.push(Line::from(Span::styled(
            description,
            Style::default().fg(theme.muted),
        )));
    }
    if interaction.visible_count() > 0 && !interaction.other_editing() {
        lines.push(Line::from(""));
        for (index, choice) in interaction.request.choices.iter().enumerate() {
            let selected = index == interaction.selected_index;
            let checked =
                if interaction.request.mode == crate::interaction::InteractionMode::MultiSelect {
                    if interaction.is_selected(index) {
                        "[x]"
                    } else {
                        "[ ]"
                    }
                } else if selected {
                    "(•)"
                } else {
                    "( )"
                };
            let style = if selected {
                Style::default().fg(selected_accent)
            } else {
                Style::default().fg(theme.muted)
            };
            lines.push(Line::from(Span::styled(
                format!("  {} {}. {}", checked, index + 1, choice.label),
                style,
            )));
            if let Some(description) = choice.description.as_deref() {
                lines.push(Line::from(Span::styled(
                    format!("      {description}"),
                    Style::default().fg(theme.muted),
                )));
            }
        }
        if interaction.request.allow_other {
            let index = interaction.request.choices.len();
            let selected = index == interaction.selected_index;
            lines.push(Line::from(Span::styled(
                format!(
                    "  {} {}. {}",
                    if selected { "(•)" } else { "( )" },
                    index + 1,
                    interaction.custom_label
                ),
                if selected {
                    Style::default().fg(selected_accent)
                } else {
                    Style::default().fg(theme.muted)
                },
            )));
        }
    }

    if interaction.visible_count() == 0 || interaction.other_editing() {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            if interaction.request.mode == crate::interaction::InteractionMode::Masked {
                "  Secret:"
            } else if interaction.other_editing() && interaction.custom_label == "Other" {
                "  Other:"
            } else if interaction.other_editing() {
                "  Your answer:"
            } else {
                "  Answer:"
            },
            Style::default().fg(theme.accent),
        )));
        lines.push(Line::from(Span::styled(
            format!("  {}", interaction.draft_display()),
            Style::default().fg(theme.text),
        )));
    }

    lines.push(Line::from(""));
    let hint = if interaction.request.mode == crate::interaction::InteractionMode::Confirmation
        && !interaction.other_editing()
    {
        "y yes · n no · Enter submit · Esc cancel"
    } else if interaction.request.mode == crate::interaction::InteractionMode::MultiSelect
        && !interaction.other_editing()
    {
        "↑/↓ move · Space toggle · Enter submit · Esc cancel"
    } else if interaction.visible_count() > 0 && !interaction.other_editing() {
        "↑/↓ or 1-9 choose · Enter submit · Esc cancel"
    } else {
        "Enter submit · Esc cancel"
    };
    let hint = if interaction.progress.is_some_and(|(_, total)| total > 1) {
        let editing = interaction.other_editing()
            || matches!(
                interaction.request.mode,
                crate::interaction::InteractionMode::FreeText
                    | crate::interaction::InteractionMode::Masked
            );
        if editing {
            format!("{hint} · Alt+←/→ questions")
        } else {
            format!("{hint} · ←/→ questions")
        }
    } else {
        hint.to_string()
    };
    lines.push(Line::from(Span::styled(
        hint,
        Style::default().fg(theme.muted),
    )));
    lines
}

fn watched_group(state: &AppState) -> Option<&crate::agent::group::AgentGroupWire> {
    state
        .agent_groups
        .iter()
        .filter(|group| !group.entries.is_empty())
        .max_by_key(|group| {
            let last = group
                .entries
                .last()
                .map(|entry| (entry.at, entry.seq))
                .unwrap_or((group.created_at, 0));
            (last, group.created_at)
        })
}

fn group_kind_letter(kind: crate::agent::group::GroupEntryKind) -> char {
    match kind {
        crate::agent::group::GroupEntryKind::Message => 'M',
        crate::agent::group::GroupEntryKind::Claim => 'C',
        crate::agent::group::GroupEntryKind::Finding => 'F',
        crate::agent::group::GroupEntryKind::Decision => 'D',
    }
}

fn group_feed_title(group: &crate::agent::group::AgentGroupWire) -> String {
    let mut title = format!(" Group feed · {} ", group.label);
    if group.dropped_oldest > 0 {
        title.push_str(&format!("(+{} trimmed) ", group.dropped_oldest));
    }
    if group.integrity_mismatch {
        title.push_str("(integrity mismatch) ");
    }
    title
}

fn push_labeled_rows(
    lines: &mut Vec<Line<'static>>,
    text: &str,
    width: usize,
    label_cells: usize,
    label_color: Option<Color>,
    body_color: Color,
) {
    let mut remaining = label_cells;
    for row in crate::tui::output_layout::wrap_cells(text, width) {
        let Some(color) = label_color else {
            lines.push(Line::from(Span::styled(
                row,
                Style::default().fg(body_color),
            )));
            continue;
        };
        if remaining == 0 {
            lines.push(Line::from(Span::styled(
                row,
                Style::default().fg(body_color),
            )));
            continue;
        }
        let row_cells = unicode_width::UnicodeWidthStr::width(row.as_str());
        if row_cells <= remaining {
            remaining = remaining.saturating_sub(row_cells);
            lines.push(Line::from(Span::styled(row, Style::default().fg(color))));
            continue;
        }
        let (head, tail) = split_cells_owned(&row, remaining);
        remaining = 0;
        let mut spans = vec![Span::styled(head, Style::default().fg(color))];
        if !tail.is_empty() {
            spans.push(Span::styled(tail, Style::default().fg(body_color)));
        }
        lines.push(Line::from(spans));
    }
}

fn group_feed_card_lines(state: &AppState, width: u16, budget: usize) -> Vec<Line<'static>> {
    let Some(group) = watched_group(state) else {
        return Vec::new();
    };
    if budget == 0 {
        return Vec::new();
    }
    let theme = palette(state);
    let inner = usize::from(width.saturating_sub(2)).max(1);
    let mut lines = Vec::new();
    for entry in &group.entries {
        let role = entry
            .author
            .role
            .as_deref()
            .filter(|role| !role.is_empty())
            .unwrap_or("-");
        let role: String = role.chars().take(16).collect();
        let author = entry
            .author
            .agent_id
            .map(|id| id.0.to_string())
            .unwrap_or_else(|| "host".into());
        let author: String = author.chars().take(8).collect();
        let mut prefix = format!(
            "{}  {}  {role} {author}",
            entry.at.format("%H:%M:%S"),
            group_kind_letter(entry.kind)
        );
        if let Some(audience) = entry.audience {
            let id: String = audience.0.to_string().chars().take(8).collect();
            prefix.push_str(" → ");
            prefix.push_str(&id);
        }
        prefix.push_str("  ");
        let label_cells = unicode_width::UnicodeWidthStr::width(prefix.as_str());
        let text = format!("{prefix}{}", entry.body);
        let color = active_child_color(&theme, entry.author.agent_id, entry.author.role.as_deref());
        push_labeled_rows(&mut lines, &text, inner, label_cells, color, theme.text);
    }
    if lines.len() > budget {
        lines.drain(0..lines.len() - budget);
    }
    lines
}

fn group_feed_card_height(state: &AppState, width: u16) -> u16 {
    let count = group_feed_card_lines(state, width, 8).len();
    if count == 0 {
        0
    } else {
        (count as u16).saturating_add(2).clamp(3, 10)
    }
}

fn turn_receipt_card_lines(state: &AppState, width: u16) -> Vec<Line<'static>> {
    if state.turn_lifecycle.is_active() {
        return Vec::new();
    }
    let Some(receipt) = state.turn_receipt.as_ref() else {
        return Vec::new();
    };
    let view = crate::turn_receipt::view(&state.messages, receipt);
    if !view.visible() {
        return Vec::new();
    }
    let theme = palette(state);
    let inner = usize::from(width.saturating_sub(2)).max(1);
    let mut lines = Vec::new();
    for text in view.lines() {
        for row in crate::tui::output_layout::wrap_cells(&text, inner) {
            lines.push(Line::from(Span::styled(
                row,
                Style::default().fg(theme.text),
            )));
            if lines.len() == 6 {
                return lines;
            }
        }
    }
    lines
}

fn turn_receipt_card_height(state: &AppState, width: u16) -> u16 {
    let count = turn_receipt_card_lines(state, width).len();
    if count == 0 {
        0
    } else {
        (count as u16).saturating_add(2).clamp(3, 8)
    }
}

fn render_turn_receipt_card(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    if area.height == 0 || area.width == 0 {
        return;
    }
    let lines = turn_receipt_card_lines(state, area.width);
    if lines.is_empty() {
        return;
    }
    let theme = palette(state);
    frame.render_widget(
        Paragraph::new(lines)
            .block(
                Block::default()
                    .title(" Turn receipt ")
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(theme.border)),
            )
            .wrap(Wrap { trim: false })
            .style(painted(theme.text, theme.surface)),
        area,
    );
}

fn render_group_feed_card(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    if area.height == 0 || area.width == 0 {
        return;
    }
    let Some(group) = watched_group(state) else {
        return;
    };
    let lines = group_feed_card_lines(
        state,
        area.width,
        usize::from(area.height.saturating_sub(2)),
    );
    if lines.is_empty() {
        return;
    }
    let theme = palette(state);
    frame.render_widget(
        Paragraph::new(lines)
            .block(
                Block::default()
                    .title(group_feed_title(group))
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(theme.plan)),
            )
            .wrap(Wrap { trim: false })
            .style(painted(theme.text, theme.surface)),
        area,
    );
}

fn pin_card_lines(state: &AppState, width: u16, budget: usize) -> Vec<Line<'static>> {
    if state.interaction.is_some() {
        interaction_card_lines(state, width)
    } else {
        let lines = approval_card_lines(state, width, budget);
        if lines.is_empty() {
            child_approval_card_lines(state, width, budget)
        } else {
            lines
        }
    }
}

fn pin_card_height(state: &AppState, width: u16) -> u16 {
    let roomy = state
        .interaction
        .as_ref()
        .is_some_and(|interaction| interaction.progress.is_some())
        || state.approval_queue.current().is_some();
    let max: u16 = if roomy { 18 } else { 8 };
    let count = pin_card_lines(state, width, usize::from(max.saturating_sub(2))).len();
    if count == 0 {
        0
    } else {
        (count as u16).saturating_add(2).clamp(3, max)
    }
}

fn pin_card_title(state: &AppState) -> &'static str {
    if state.learned_recipe_review.is_some() {
        " Learned Rust Recipe "
    } else if state.self_improve_review.is_some() {
        " Autonomous Learning "
    } else if state.learning_review_interaction {
        " Learning Review "
    } else if state.interaction.is_some() {
        " Input required "
    } else {
        " Approval "
    }
}

fn render_browser_card(
    frame: &mut ratatui::Frame,
    area: Rect,
    state: &AppState,
    card: &crate::browser::BrowserCard,
) {
    if area.height == 0 || area.width == 0 || !card.visible() {
        return;
    }
    let theme = palette(state);
    let kind = match card.attachment {
        crate::browser::BrowserAttachment::LocalProfile => "local Chrome",
        crate::browser::BrowserAttachment::Configured => "loopback CDP",
        crate::browser::BrowserAttachment::Ephemeral => "ephemeral Chromium",
        crate::browser::BrowserAttachment::None => "browser",
    };
    let endpoint = if card.endpoint.is_empty() {
        "not attached"
    } else {
        card.endpoint.as_str()
    };
    let control = if card.paused {
        "waiting for user to release browser · /browser release"
    } else {
        "model · /browser take"
    };
    let page = match (card.page_title.is_empty(), card.page_url.is_empty()) {
        (false, false) => format!("{} · {}", card.page_title, card.page_url),
        (false, true) => card.page_title.clone(),
        (true, false) => card.page_url.clone(),
        (true, true) => "page unavailable".to_string(),
    };
    let shot = if let Some(shot) = &card.screenshot {
        format!(
            "shot {}×{} · {} bytes · {}",
            shot.width, shot.height, shot.bytes, shot.preview
        )
    } else {
        "no screenshot".to_string()
    };
    let width = usize::from(area.width.saturating_sub(2));
    let control_style = Style::default().fg(if card.paused {
        theme.warning
    } else {
        theme.muted
    });
    let lines = vec![
        Line::from(Span::styled(
            truncate(&format!("{kind} · {endpoint}"), width),
            Style::default().fg(theme.text),
        )),
        Line::from(Span::styled(truncate(control, width), control_style)),
        Line::from(Span::styled(
            truncate(&page, width),
            Style::default().fg(theme.muted),
        )),
        Line::from(Span::styled(
            truncate(&shot, width),
            Style::default().fg(theme.muted),
        )),
    ];
    let accent = if card.paused {
        theme.warning
    } else {
        theme.accent
    };
    frame.render_widget(
        Paragraph::new(lines)
            .block(
                Block::default()
                    .title(" Browser ")
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(accent)),
            )
            .style(painted(theme.text, theme.surface)),
        area,
    );
}

fn render_pin_card(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    if area.height == 0 || area.width == 0 {
        return;
    }
    let lines = pin_card_lines(
        state,
        area.width,
        usize::from(area.height.saturating_sub(2)),
    );
    if lines.is_empty() {
        return;
    }
    let theme = palette(state);
    let accent = if state.learned_recipe_review.is_some()
        || state.self_improve_review.is_some()
        || state.learning_review_interaction
    {
        theme.plan
    } else if state.interaction.is_some() {
        theme.warning
    } else {
        theme.approval_pending
    };
    frame.render_widget(
        Paragraph::new(lines)
            .block(
                Block::default()
                    .title(pin_card_title(state))
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(accent)),
            )
            .wrap(Wrap { trim: false })
            .style(painted(theme.text, theme.surface)),
        area,
    );
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let truncated: String = s.chars().take(max.saturating_sub(1)).collect();
        format!("{}…", truncated)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DiffLineKind {
    FileHeader,
    Insert,
    Delete,
    Hunk,
    Other,
}

fn diff_line_kind(line: &str) -> DiffLineKind {
    if line.starts_with("+++") || line.starts_with("---") {
        DiffLineKind::FileHeader
    } else if line.starts_with('+') {
        DiffLineKind::Insert
    } else if line.starts_with('-') {
        DiffLineKind::Delete
    } else if line.starts_with("@@") {
        DiffLineKind::Hunk
    } else {
        DiffLineKind::Other
    }
}

fn diff_body(line: &str) -> &str {
    match diff_line_kind(line) {
        DiffLineKind::Insert | DiffLineKind::Delete => line.get(1..).unwrap_or(""),
        _ => line,
    }
}

fn wash_color(color: Color) -> Option<Color> {
    (color != Color::Reset).then_some(color)
}

fn with_wash(style: Style, wash: Option<Color>) -> Style {
    match wash {
        Some(color) => style.bg(color),
        None => style,
    }
}

fn channel_luma(red: u8, green: u8, blue: u8) -> u16 {
    u16::from(red) * 30 + u16::from(green) * 59 + u16::from(blue) * 11
}

fn brighter_diff_wash(color: Color) -> Option<Color> {
    let Color::Rgb(red, green, blue) = color else {
        return None;
    };
    let lighten = channel_luma(red, green, blue) < 12_800;
    let shift = |channel: u8| -> u8 {
        if lighten {
            channel.saturating_add(((255 - u16::from(channel)) / 2) as u8)
        } else {
            channel.saturating_sub(channel / 4)
        }
    };
    let next = Color::Rgb(shift(red), shift(green), shift(blue));
    (next != color).then_some(next)
}

fn diff_line_style(kind: DiffLineKind, theme: &ThemePalette) -> Style {
    match kind {
        DiffLineKind::FileHeader => Style::default()
            .fg(theme.diff_file_header_fg)
            .add_modifier(Modifier::BOLD),
        DiffLineKind::Insert => with_wash(
            Style::default().fg(theme.diff_insert_fg),
            wash_color(theme.diff_insert_bg),
        ),
        DiffLineKind::Delete => with_wash(
            Style::default().fg(theme.diff_delete_fg),
            wash_color(theme.diff_delete_bg),
        ),
        DiffLineKind::Hunk => Style::default().fg(theme.diff_hunk_fg),
        DiffLineKind::Other => Style::default().fg(theme.text),
    }
}

fn diff_word_style(kind: DiffLineKind, theme: &ThemePalette) -> Style {
    let line = diff_line_style(kind, theme);
    let wash = match kind {
        DiffLineKind::Insert => wash_color(theme.diff_insert_bg),
        DiffLineKind::Delete => wash_color(theme.diff_delete_bg),
        _ => None,
    };
    match wash.and_then(brighter_diff_wash) {
        Some(color) => line.bg(color).add_modifier(Modifier::BOLD),
        None => line,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TokenClass {
    Word,
    Space,
    Mark,
}

fn token_class(ch: char) -> TokenClass {
    if ch.is_whitespace() {
        TokenClass::Space
    } else if ch.is_alphanumeric() || ch == '_' {
        TokenClass::Word
    } else {
        TokenClass::Mark
    }
}

struct DiffToken<'a> {
    text: &'a str,
    start: usize,
    end: usize,
}

fn diff_tokens(text: &str) -> Vec<DiffToken<'_>> {
    let mut tokens = Vec::new();
    let mut chars = text.char_indices().peekable();
    while let Some((start, ch)) = chars.next() {
        let class = token_class(ch);
        let mut end = start + ch.len_utf8();
        while let Some(&(next, next_ch)) = chars.peek() {
            if token_class(next_ch) != class {
                break;
            }
            end = next + next_ch.len_utf8();
            chars.next();
        }
        tokens.push(DiffToken {
            text: &text[start..end],
            start,
            end,
        });
    }
    tokens
}

fn unchanged_token_mask(left: &[DiffToken<'_>], right: &[DiffToken<'_>]) -> Vec<bool> {
    let row = right.len() + 1;
    let mut scores = vec![0u16; (left.len() + 1) * row];
    let at = |i: usize, j: usize| i * row + j;
    for i in 1..=left.len() {
        for j in 1..=right.len() {
            scores[at(i, j)] = if left[i - 1].text == right[j - 1].text {
                scores[at(i - 1, j - 1)].saturating_add(1)
            } else {
                scores[at(i - 1, j)].max(scores[at(i, j - 1)])
            };
        }
    }
    let mut keep = vec![false; left.len()];
    let mut i = left.len();
    let mut j = right.len();
    while i > 0 && j > 0 {
        if left[i - 1].text == right[j - 1].text
            && scores[at(i, j)] == scores[at(i - 1, j - 1)].saturating_add(1)
        {
            keep[i - 1] = true;
            i -= 1;
            j -= 1;
        } else if scores[at(i - 1, j)] >= scores[at(i, j - 1)] {
            i -= 1;
        } else {
            j -= 1;
        }
    }
    keep
}

fn changed_ranges(text: &str, other: &str) -> Vec<(usize, usize)> {
    let left = diff_tokens(text);
    let right = diff_tokens(other);
    if left.is_empty() || left.len() > 256 || right.len() > 256 {
        return Vec::new();
    }
    let keep = unchanged_token_mask(&left, &right);
    if keep.iter().all(|flag| *flag) {
        return Vec::new();
    }
    let mut ranges = Vec::new();
    let mut current: Option<(usize, usize)> = None;
    for (token, unchanged) in left.iter().zip(keep) {
        if unchanged {
            if let Some(range) = current.take() {
                ranges.push(range);
            }
        } else if let Some((_, end)) = current.as_mut() {
            *end = token.end;
        } else {
            current = Some((token.start, token.end));
        }
    }
    if let Some(range) = current {
        ranges.push(range);
    }
    ranges
}

fn word_ranges_for_line(line: &str, other: &str) -> Vec<(usize, usize)> {
    let prefix = line.len().saturating_sub(diff_body(line).len());
    changed_ranges(diff_body(line), diff_body(other))
        .into_iter()
        .map(|(start, end)| (start + prefix, end + prefix))
        .filter(|(start, end)| *start < *end && *end <= line.len())
        .collect()
}

fn shared_word_count(left: &str, right: &str) -> u32 {
    let left_tokens = diff_tokens(left);
    let right_tokens = diff_tokens(right);
    if left_tokens.len() > 256 || right_tokens.len() > 256 {
        return 0;
    }
    let mut counts = std::collections::HashMap::<&str, u32>::new();
    for token in &left_tokens {
        if token.text.chars().all(char::is_whitespace) {
            continue;
        }
        *counts.entry(token.text).or_default() += 1;
    }
    let mut shared = 0u32;
    for token in &right_tokens {
        if token.text.chars().all(char::is_whitespace) {
            continue;
        }
        if let Some(count) = counts.get_mut(token.text) {
            if *count > 0 {
                *count -= 1;
                shared += 1;
            }
        }
    }
    shared
}

fn pair_modified_lines(lines: &[&str]) -> Vec<Option<usize>> {
    let mut pairs = vec![None; lines.len()];
    let mut index = 0;
    while index < lines.len() {
        if diff_line_kind(lines[index]) != DiffLineKind::Delete {
            index += 1;
            continue;
        }
        let delete_start = index;
        while index < lines.len() && diff_line_kind(lines[index]) == DiffLineKind::Delete {
            index += 1;
        }
        let insert_start = index;
        while index < lines.len() && diff_line_kind(lines[index]) == DiffLineKind::Insert {
            index += 1;
        }
        align_modified_group(&mut pairs, lines, delete_start, insert_start, index);
    }
    pairs
}

fn align_modified_group(
    pairs: &mut [Option<usize>],
    lines: &[&str],
    delete_start: usize,
    insert_start: usize,
    insert_end: usize,
) {
    let deletes = insert_start - delete_start;
    let inserts = insert_end - insert_start;
    if deletes == 0 || inserts == 0 {
        return;
    }
    if deletes == inserts {
        for offset in 0..deletes {
            let left = delete_start + offset;
            let right = insert_start + offset;
            pairs[left] = Some(right);
            pairs[right] = Some(left);
        }
        return;
    }
    if deletes > 48 || inserts > 48 {
        return;
    }
    let mut score = vec![0u32; deletes * inserts];
    for delete in 0..deletes {
        for insert in 0..inserts {
            score[delete * inserts + insert] = shared_word_count(
                diff_body(lines[delete_start + delete]),
                diff_body(lines[insert_start + insert]),
            );
        }
    }
    let row = inserts + 1;
    let mut best = vec![0u32; (deletes + 1) * row];
    let mut choice = vec![0u8; (deletes + 1) * row];
    let at = |delete: usize, insert: usize| delete * row + insert;
    for delete in 1..=deletes {
        choice[at(delete, 0)] = 1;
    }
    for insert in 1..=inserts {
        choice[at(0, insert)] = 2;
    }
    for delete in 1..=deletes {
        for insert in 1..=inserts {
            let paired = score[(delete - 1) * inserts + (insert - 1)];
            let pair_total = if paired > 0 {
                best[at(delete - 1, insert - 1)].saturating_add(paired)
            } else {
                0
            };
            let skip_delete = best[at(delete - 1, insert)];
            let skip_insert = best[at(delete, insert - 1)];
            if paired > 0 && pair_total >= skip_delete && pair_total >= skip_insert {
                best[at(delete, insert)] = pair_total;
                choice[at(delete, insert)] = 3;
            } else if skip_delete >= skip_insert {
                best[at(delete, insert)] = skip_delete;
                choice[at(delete, insert)] = 1;
            } else {
                best[at(delete, insert)] = skip_insert;
                choice[at(delete, insert)] = 2;
            }
        }
    }
    let mut delete = deletes;
    let mut insert = inserts;
    while delete > 0 || insert > 0 {
        match choice[at(delete, insert)] {
            3 => {
                let left = delete_start + delete - 1;
                let right = insert_start + insert - 1;
                pairs[left] = Some(right);
                pairs[right] = Some(left);
                delete -= 1;
                insert -= 1;
            }
            1 => delete -= 1,
            _ => {
                if insert == 0 {
                    break;
                }
                insert -= 1;
            }
        }
    }
}

fn styled_diff_spans(
    line: &str,
    kind: DiffLineKind,
    ranges: &[(usize, usize)],
    theme: &ThemePalette,
) -> Vec<Span<'static>> {
    let base = diff_line_style(kind, theme);
    if ranges.is_empty() {
        return vec![Span::styled(line.to_string(), base)];
    }
    let word = diff_word_style(kind, theme);
    let mut spans = Vec::new();
    let mut cursor = 0;
    for &(start, end) in ranges {
        if start > cursor {
            spans.push(Span::styled(line[cursor..start].to_string(), base));
        }
        if end > start {
            spans.push(Span::styled(line[start..end].to_string(), word));
        }
        cursor = end;
    }
    if cursor < line.len() {
        spans.push(Span::styled(line[cursor..].to_string(), base));
    }
    spans
}

fn truncate_diff_line(spans: Vec<Span<'static>>, max_chars: usize) -> Line<'static> {
    let total: usize = spans.iter().map(|span| span.content.chars().count()).sum();
    if total <= max_chars {
        return Line::from(spans);
    }
    let mut remaining = max_chars.saturating_sub(1);
    let mut kept = Vec::new();
    for span in spans {
        if remaining == 0 {
            break;
        }
        let count = span.content.chars().count();
        if count <= remaining {
            remaining -= count;
            kept.push(span);
        } else {
            let text: String = span.content.chars().take(remaining).collect();
            kept.push(Span::styled(text, span.style));
            remaining = 0;
        }
    }
    let style = kept.last().map(|span| span.style).unwrap_or_default();
    kept.push(Span::styled("…", style));
    Line::from(kept)
}

fn paint_inline_diff(
    source: &[&str],
    max_chars: usize,
    theme: &ThemePalette,
) -> Vec<Line<'static>> {
    let pairs = pair_modified_lines(source);
    source
        .iter()
        .enumerate()
        .map(|(index, line)| {
            let kind = diff_line_kind(line);
            let line_style = diff_line_style(kind, theme);
            let word_style = diff_word_style(kind, theme);
            let ranges = if word_style != line_style {
                pairs
                    .get(index)
                    .copied()
                    .flatten()
                    .map(|other| word_ranges_for_line(line, source[other]))
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            truncate_diff_line(styled_diff_spans(line, kind, &ranges, theme), max_chars)
        })
        .collect()
}

fn render_diff_lines_expanded(
    output: &str,
    width: u16,
    lines: &mut Vec<Line>,
    theme: &ThemePalette,
    expanded: bool,
) {
    let max = width.saturating_sub(4) as usize;
    // Collapsed diffs preview the hunks; expanded diffs use a higher cap distinct
    // from the normal tool-output source-line budget.
    let take = if expanded { 200 } else { 30 };
    let source: Vec<&str> = output.lines().take(take).collect();
    lines.extend(paint_inline_diff(&source, max, theme));
    let count = output.lines().count();
    if count > take {
        lines.push(Line::from(Span::styled(
            format!(
                "… ({} more diff lines · ctrl+o {})",
                count - take,
                if expanded { "collapse" } else { "expand" }
            ),
            Style::default().fg(theme.muted),
        )));
    } else if expanded && count > 30 {
        lines.push(Line::from(Span::styled(
            format!("({count} diff lines total · ctrl+o collapse)"),
            Style::default().fg(theme.muted),
        )));
    }
}

fn pad_right(s: &str, width: usize) -> String {
    let len = s.chars().count();
    if len >= width {
        s.chars().take(width).collect()
    } else {
        let mut out = s.to_string();
        out.push_str(&" ".repeat(width - len));
        out
    }
}

fn wrap_plan_text(text: &str, width: usize) -> Vec<String> {
    let mut rows = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        let used = unicode_width::UnicodeWidthStr::width(line.as_str());
        let word_width = unicode_width::UnicodeWidthStr::width(word);
        if !line.is_empty() && used + 1 + word_width > width {
            rows.push(std::mem::take(&mut line));
        }
        if word_width > width {
            let mut pieces = crate::tui::output_layout::wrap_cells(word, width);
            line = pieces.pop().unwrap_or_default();
            rows.extend(pieces);
        } else {
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(word);
        }
    }
    if !line.is_empty() || rows.is_empty() {
        rows.push(line);
    }
    rows
}

fn provider_alias_tokens(text: &str) -> Vec<&str> {
    let _ = text;
    Vec::new()
}

fn task_progress(row: &crate::agent::subagent::AgentActivitySnapshot) -> Option<&str> {
    row.events.iter().rev().find_map(|event| {
        event
            .message
            .strip_prefix(crate::agent::subagent::TASK_PROGRESS_PREFIX)
    })
}

fn task_identity_color(index: usize) -> Color {
    AGENT_WORKER_ICONS[index % AGENT_WORKER_ICONS.len()].color
}

fn task_dependency_labels(
    plan: &crate::work::PlanArtifact,
    task: &crate::work::PlanTask,
) -> String {
    task.agent
        .as_ref()
        .map(|agent| {
            agent
                .depends_on
                .iter()
                .filter_map(|id| {
                    plan.tasks
                        .iter()
                        .position(|candidate| candidate.id == *id)
                        .map(|index| format!("#{}", index + 1))
                })
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default()
}

fn render_running_plan_author(lines: &mut Vec<Line<'static>>, state: &AppState, width: u16) {
    let work = state
        .work_state
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    if work.plan.is_some() {
        return;
    }
    let Some(workflow) = work.plan_workflow.as_ref() else {
        return;
    };
    if workflow.status != crate::plan_workflow::WorkflowStatus::Running {
        return;
    }
    let Some(stage) = workflow.steps.get(workflow.cursor) else {
        return;
    };
    if stage.status != crate::plan_workflow::WorkflowStageStatus::Running {
        return;
    }
    let live = stage
        .agent_id
        .and_then(|id| state.live_agent_activity.iter().find(|row| row.id.0 == id));
    let live = live.or_else(|| {
        state
            .live_agent_activity
            .iter()
            .find(|row| !row.status.terminal())
    });
    let tool = live
        .and_then(|row| {
            row.current_action
                .as_deref()
                .filter(|action| !action.trim().is_empty())
                .or(Some(row.phase.label()))
        })
        .unwrap_or_else(|| stage.role.label());
    let text = format!("  Planning with {} · {tool}", stage.route.model);
    for part in wrap_plan_text(
        &crate::terminal_text::sanitize_terminal_text(&text),
        usize::from(width.saturating_sub(2).max(1)),
    ) {
        lines.push(Line::from(Span::styled(
            part,
            Style::default().fg(palette(state).accent),
        )));
    }
    let preview = live.and_then(|row| {
        row.events.iter().rev().find_map(|event| {
            event
                .message
                .strip_prefix(crate::agent::subagent::TASK_PROGRESS_PREFIX)
        })
    });
    if let Some(preview) = preview.map(str::trim).filter(|preview| !preview.is_empty()) {
        let preview = crate::terminal_text::sanitize_terminal_text(preview);
        let preview = preview.lines().next().unwrap_or("");
        for part in wrap_plan_text(preview, usize::from(width.saturating_sub(2).max(1))) {
            lines.push(Line::from(Span::styled(
                format!("  {part}"),
                Style::default().fg(palette(state).muted),
            )));
        }
    }
}

fn render_live_task_map(lines: &mut Vec<Line<'static>>, state: &AppState, width: u16) {
    let work = state.work_state.lock().unwrap_or_else(|p| p.into_inner());
    if !work.automatic_task_map {
        return;
    }
    let Some(plan) = work.plan.as_ref() else {
        return;
    };
    let done = plan
        .tasks
        .iter()
        .filter(|task| task.agent_runtime.state == crate::agent_graph::AgentTaskState::Completed)
        .count();
    lines.push(Line::from(Span::styled(
        format!(
            "  Tasks {done}/{} · {:?} · Ctrl+X T {} · /tasks",
            plan.tasks.len(),
            work.agent_graph.status,
            if state.task_map_collapsed {
                "expand"
            } else {
                "collapse"
            }
        ),
        Style::default().fg(palette(state).accent),
    )));
    if state.task_map_collapsed {
        return;
    }
    // Keep the currently running branches visible even with a large map.
    let mut visible = plan.tasks.iter().enumerate().collect::<Vec<_>>();
    visible.sort_by_key(|(index, task)| {
        (
            task.agent_runtime.state != crate::agent_graph::AgentTaskState::Running,
            *index,
        )
    });
    for (index, task) in visible.iter().take(4) {
        let color = task_identity_color(*index);
        let dependencies = task_dependency_labels(plan, task);
        let status = task
            .agent_runtime
            .attempts
            .last()
            .and_then(|attempt| attempt.agent_id)
            .and_then(|id| state.live_agent_activity.iter().find(|row| row.id.0 == id));
        let phase = if task.agent_runtime.state == crate::agent_graph::AgentTaskState::Running {
            status
                .map(|row| {
                    if row.status == crate::agent::subagent::AgentStatus::Completed {
                        "Verifying".to_owned()
                    } else {
                        agent_status_label(&row.status).to_owned()
                    }
                })
                .unwrap_or_else(|| "Running".into())
        } else {
            format!("{:?}", task.agent_runtime.state)
        };
        let label = format!(
            "  #{} {} · {}{}",
            index + 1,
            task.title,
            phase,
            if dependencies.is_empty() {
                String::new()
            } else {
                format!(" ← {dependencies}")
            }
        );
        for line in wrap_plan_text(
            &crate::terminal_text::sanitize_terminal_text(&label),
            usize::from(width.saturating_sub(2).max(1)),
        ) {
            lines.push(Line::from(Span::styled(line, Style::default().fg(color))));
        }
        let attempt = task.agent_runtime.attempts.last();
        let restored_summary = attempt
            .filter(|attempt| attempt.status.terminal())
            .and_then(|attempt| attempt.summary.as_deref())
            .and_then(|summary| summary.lines().find(|line| !line.trim().is_empty()));
        let output = restored_summary.or_else(|| {
            task.agent_runtime
                .failure
                .as_deref()
                .or_else(|| {
                    status
                        .and_then(|row| task_progress(row))
                        .and_then(|progress| {
                            progress.lines().rev().find(|line| !line.trim().is_empty())
                        })
                })
                .or_else(|| {
                    status.and_then(|row| {
                        row.recent_output
                            .lines()
                            .rev()
                            .find(|line| !line.trim().is_empty())
                            .or(row.current_action.as_deref())
                    })
                })
                .or_else(|| attempt.and_then(|attempt| attempt.summary.as_deref()))
        });
        if let Some(output) = output {
            lines.push(Line::from(Span::styled(
                format!(
                    "     {}",
                    crate::tui::selection::truncate_cells(
                        &crate::terminal_text::sanitize_terminal_text(output),
                        usize::from(width.saturating_sub(7))
                    )
                ),
                Style::default().fg(color),
            )));
        }
        if !state.provider_pane.frame_open() {
            let aliases = attempt
                .and_then(|attempt| attempt.provider_summary.as_deref())
                .map(provider_alias_tokens)
                .unwrap_or_default();
            for (index, alias) in aliases.iter().enumerate() {
                let label = if index == 0 {
                    format!("Provider listing: {alias}")
                } else {
                    (*alias).to_string()
                };
                lines.push(Line::from(Span::styled(
                    format!(
                        "     {}",
                        crate::tui::selection::truncate_cells(
                            &label,
                            usize::from(width.saturating_sub(7).max(1))
                        )
                    ),
                    Style::default()
                        .fg(palette(state).muted)
                        .add_modifier(Modifier::UNDERLINED),
                )));
            }
        }
    }
    if plan.tasks.len() > 4 {
        lines.push(Line::from(format!(
            "  +{} tasks · /tasks to inspect",
            plan.tasks.len() - 4
        )));
    }
}

fn render_plan_card(lines: &mut Vec<Line<'static>>, state: &AppState, width: u16) {
    let work = state
        .work_state
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let Some(plan) = work.plan.as_ref() else {
        return;
    };
    let inner = usize::from(width.saturating_sub(6).max(1));
    let color = palette(state).plan;
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        format!("  ╭{}╮", "─".repeat(inner + 2)),
        Style::default().fg(color),
    )));
    let mut row = |text: &str, style: Style| {
        let safe = crate::terminal_text::sanitize_terminal_text(text);
        for part in wrap_plan_text(&safe, inner) {
            let padding = " "
                .repeat(inner.saturating_sub(unicode_width::UnicodeWidthStr::width(part.as_str())));
            lines.push(Line::from(vec![
                Span::styled("  │ ", Style::default().fg(color)),
                Span::styled(part, style),
                Span::raw(padding),
                Span::styled(" │", Style::default().fg(color)),
            ]));
        }
    };
    row(
        &format!("Plan · {}", plan.display_status()),
        Style::default().fg(color),
    );
    row(&plan.title, Style::default().add_modifier(Modifier::BOLD));
    if let Some(summary) = plan.body.as_deref().and_then(|body| {
        body.lines()
            .map(str::trim)
            .find(|line| !line.is_empty() && !line.starts_with('#'))
    }) {
        row(summary, Style::default());
    }
    row("", Style::default());
    if work.automatic_task_map {
        if let Some(budget) = &work.agent_graph.budget_limits {
            row(
                &format!(
                    "Budget: {} provider requests · {} total tokens · {}",
                    budget.max_physical_requests,
                    budget.max_total_tokens,
                    budget
                        .max_cost_usd
                        .as_ref()
                        .map(|cost| format!("USD {cost}"))
                        .unwrap_or_else(|| "unpriced route allowed".into())
                ),
                Style::default().fg(color),
            );
        }
    }
    for (index, task) in plan.tasks.iter().enumerate() {
        let status = match task.status {
            crate::work::TaskStatus::Pending => "",
            crate::work::TaskStatus::InProgress => " [in progress]",
            crate::work::TaskStatus::Completed => " [done]",
            crate::work::TaskStatus::Blocked => " [blocked]",
        };
        row(
            &format!(
                "{}. {}{}{}",
                index + 1,
                task.title,
                status,
                if work.automatic_task_map && !task_dependency_labels(plan, task).is_empty() {
                    format!(" ← {}", task_dependency_labels(plan, task))
                } else {
                    String::new()
                }
            ),
            if work.automatic_task_map {
                Style::default().fg(task_identity_color(index))
            } else {
                Style::default()
            },
        );
    }
    row("", Style::default());
    if state.plan_proposal.is_some() {
        row(
            if work.automatic_task_map {
                "Enter Approve and start · Ctrl+O View plan · /tasks"
            } else {
                "Enter Execute · Ctrl+O View plan · /plan graph"
            },
            Style::default().fg(color),
        );
        row(
            "Type to Revise · Esc Dismiss · /plan send",
            Style::default().fg(color),
        );
    } else {
        row("/plan show to review this plan", Style::default().fg(color));
    }
    lines.push(Line::from(Span::styled(
        format!("  ╰{}╯", "─".repeat(inner + 2)),
        Style::default().fg(color),
    )));
    lines.push(Line::from(""));
}

fn render_plan_reader(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    frame.render_widget(Clear, area);
    let theme = palette(state);
    let block = crate::tui::overlay::standard_block(" Plan ", theme.plan);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let content_area = Rect {
        height: inner.height.saturating_sub(3),
        ..inner
    };
    let rendered = render_safe_markdown_document(
        &state.pager_content,
        content_area.width.max(1),
        false,
        palette(state),
        !state.screen_reader,
        None,
    );
    let paragraph = Paragraph::new(rendered.lines).wrap(Wrap { trim: false });
    let total = paragraph.line_count(content_area.width.max(1));
    let maximum = total
        .saturating_sub(usize::from(content_area.height))
        .min(usize::from(u16::MAX)) as u16;
    state.plan_reader_max_scroll.set(maximum);
    let scroll = state.pager_scroll.min(maximum);
    frame.render_widget(paragraph.scroll((scroll, 0)), content_area);
    let hint_area = Rect::new(
        inner.x,
        content_area.bottom(),
        inner.width,
        inner.height.saturating_sub(content_area.height),
    );
    let actions = if crate::plan::selected_review(state).is_err() {
        "Plan changed. Close and use /plan show to refresh."
    } else {
        "Enter Execute · R Revise · S Send · N comment selection · Esc close · C copy all"
    };
    frame.render_widget(
        Paragraph::new(vec![
            Line::from(Span::styled(
                actions,
                Style::default().fg(palette(state).plan),
            )),
            Line::from(format!(
                "↑/↓ scroll · PgUp/PgDn page · {}/{}",
                scroll.saturating_add(1),
                maximum.saturating_add(1)
            )),
        ])
        .wrap(Wrap { trim: false }),
        hint_area,
    );
    state.pager_selection.capture_selectable_frame_at(
        frame.buffer_mut(),
        content_area,
        u32::from(scroll),
    );
    state.pager_selection.render_selection(frame.buffer_mut());
}

fn render_pager(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    let theme = palette(state);
    if state.plan_reader.is_some() {
        render_plan_reader(frame, area, state);
        return;
    }
    let ph = area.height;
    let pa = area;

    frame.render_widget(Clear, pa);
    let block = crate::tui::overlay::plain_block(theme.accent);

    let scroll = state.pager_scroll as usize;
    let inner_width = pa.width.saturating_sub(2);
    let document_top = Paragraph::new(Text::from(
        state
            .pager_content
            .lines()
            .take(scroll)
            .map(|line| Line::from(line.to_string()))
            .collect::<Vec<_>>(),
    ))
    .wrap(Wrap { trim: false })
    .line_count(inner_width)
    .min(u32::MAX as usize) as u32;
    let visible_height = ph.saturating_sub(3) as usize;
    let total = state.pager_content.lines().count();
    let lines: Vec<Line> = state
        .pager_content
        .lines()
        .skip(scroll)
        .take(visible_height)
        .map(|line| context_grid_pager_line(line).unwrap_or_else(|| Line::from(line.to_string())))
        .collect();
    let content_rows = Paragraph::new(Text::from(lines.clone()))
        .wrap(Wrap { trim: false })
        .line_count(pa.width.saturating_sub(2))
        .min(u16::MAX as usize) as u16;

    let escape = if state.mcp_task_active {
        "Esc cancel"
    } else {
        "q/Esc close"
    };
    let actions = if state.learning_review_pager_open {
        if state.learning_review_busy {
            Some("working · C copy all")
        } else if state.learning_review_view.as_ref().is_some_and(|view| {
            view.kind == crate::codex_learning::TuiLearningViewKind::Proposal
                && view.proposal.is_some()
        }) {
            Some("y apply · n leave pending · C copy all")
        } else {
            Some("Enter actions · R refresh · C copy all")
        }
    } else {
        None
    };
    let hint = if let Some(actions) = actions {
        format!(
            " {actions} · j/k ↓↑ · g/G top/bottom · space/f page · {escape} | {}/{}",
            (scroll + 1).min(total),
            total
        )
    } else {
        format!(
            " j/k ↓↑ · g/G top/bottom · space/f page · {escape} | {}/{}",
            (scroll + 1).min(total),
            total
        )
    };
    let mut all = lines;
    all.push(Line::from(""));
    all.push(Line::from(Span::styled(
        hint,
        Style::default().fg(theme.muted),
    )));

    frame.render_widget(
        Paragraph::new(Text::from(all))
            .block(block)
            .wrap(Wrap { trim: false }),
        pa,
    );
    let selectable = Rect::new(
        pa.x.saturating_add(1),
        pa.y.saturating_add(1),
        pa.width.saturating_sub(2),
        content_rows.min(pa.height.saturating_sub(2)),
    );
    state
        .pager_selection
        .capture_selectable_frame_at(frame.buffer_mut(), selectable, document_top);
    state.pager_selection.render_selection(frame.buffer_mut());
}

fn context_grid_pager_line(line: &str) -> Option<Line<'static>> {
    let glyphs = line.strip_prefix('│')?.strip_suffix('│')?;
    if glyphs.chars().count() != crate::context::CONTEXT_GRID_WIDTH
        || !glyphs
            .chars()
            .all(|glyph| crate::context::CONTEXT_GRID_GLYPHS.contains(&glyph) || glyph == '·')
    {
        return None;
    }
    let mut spans = Vec::with_capacity(crate::context::CONTEXT_GRID_WIDTH + 2);
    spans.push(Span::styled("│", Style::default().fg(Color::Gray)));
    spans.extend(
        glyphs
            .chars()
            .map(|glyph| Span::styled(glyph.to_string(), context_grid_style(glyph))),
    );
    spans.push(Span::styled("│", Style::default().fg(Color::Gray)));
    Some(Line::from(spans))
}

pub(crate) fn context_grid_style(glyph: char) -> Style {
    let color = match glyph {
        'I' => Color::Cyan,
        'S' => Color::Magenta,
        'B' => Color::Yellow,
        'M' => Color::Green,
        'K' => Color::LightBlue,
        'C' => Color::White,
        'A' => Color::LightRed,
        _ => Color::DarkGray,
    };
    Style::default().fg(color)
}

fn render_file_picker(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    let theme = palette(state);
    let palette = palette(state);
    let narrow = area.width < 80;
    let max_entries = if narrow { 5 } else { 8 };
    let status = match state.file_picker_phase {
        crate::attachments::PickerPhase::Indexing => Some("Indexing workspace files…".to_string()),
        crate::attachments::PickerPhase::Matching => Some("Ranking matches…".to_string()),
        crate::attachments::PickerPhase::Failed => state
            .file_picker_error
            .clone()
            .or_else(|| Some("Attachment search failed".into())),
        crate::attachments::PickerPhase::Idle | crate::attachments::PickerPhase::Ready => None,
    };
    let selected = state
        .selected_file_idx
        .min(state.file_picker_entries.len().saturating_sub(1));
    let visible = crate::tui::selection::ListViewport::default().visible(
        selected,
        state.file_picker_entries.len(),
        max_entries,
    );
    let entry_height = if narrow { 2 } else { 1 };
    let content_height = visible.len() * entry_height + usize::from(status.is_some());
    let pa = composer_popup_rect(area, state, (content_height.max(1) + 2) as u16, 72);
    let mut lines = Vec::new();
    if let Some(status) = status {
        lines.push(Line::from(Span::styled(
            format!("  {status}"),
            Style::default().fg(palette.warning),
        )));
    }
    for (index, entry) in state
        .file_picker_entries
        .iter()
        .enumerate()
        .skip(visible.start)
        .take(visible.len())
    {
        let is_sel = index == selected;
        let style = if is_sel {
            Style::default()
                .fg(palette.accent_foreground)
                .bg(palette.accent)
        } else {
            Style::default().fg(theme.text)
        };
        let prefix = if is_sel { "▸ " } else { "  " };
        lines.push(Line::from(Span::styled(
            crate::tui::selection::truncate_cells(
                &format!("{}{}", prefix, entry.display()),
                pa.width.saturating_sub(2) as usize,
            ),
            style,
        )));
        if narrow {
            let description = match entry {
                crate::attachments::PickerEntry::File(file) if file.read_only => {
                    "    workspace file · read-only root"
                }
                crate::attachments::PickerEntry::File(_) => "    workspace file",
                crate::attachments::PickerEntry::Mcp(_) => "    MCP resource",
            };
            lines.push(Line::from(Span::styled(
                description,
                if is_sel {
                    style
                } else {
                    Style::default().fg(palette.muted)
                },
            )));
        }
    }
    if state.file_picker_entries.is_empty()
        && matches!(
            state.file_picker_phase,
            crate::attachments::PickerPhase::Ready
        )
    {
        lines.push(Line::from(Span::styled(
            "  No attachment matches",
            Style::default().fg(palette.muted),
        )));
    }
    if let Some(error) = state
        .file_picker_error
        .as_deref()
        .filter(|_| state.file_picker_phase != crate::attachments::PickerPhase::Failed)
    {
        lines.push(Line::from(Span::styled(
            format!("  {error}"),
            Style::default().fg(palette.error),
        )));
    }
    let cap = if state.file_picker_truncated {
        " · index capped"
    } else {
        ""
    };
    frame.render_widget(Clear, pa);
    let block = Block::default()
        .title(format!(
            " Attachments {}/{} · {} indexed{cap} ",
            if state.file_picker_entries.is_empty() {
                0
            } else {
                selected + 1
            },
            state.file_picker_matches,
            state.file_picker_discovered,
        ))
        .title_bottom(Line::from(Span::styled(
            " ↑↓ select · Enter/Tab attach · Esc dismiss ",
            Style::default().fg(palette.muted),
        )))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(palette.accent));
    frame.render_widget(Paragraph::new(lines).block(block), pa);
}

fn render_path_completion(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    let theme = palette(state);
    let palette = palette(state);
    let completion = &state.composer_ui.path_completion;
    let narrow = area.width < 80;
    let maximum = if narrow { 5 } else { 8 };
    let selected = completion
        .selected
        .min(completion.entries.len().saturating_sub(1));
    let visible = crate::tui::selection::ListViewport::default().visible(
        selected,
        completion.entries.len(),
        maximum,
    );
    let status_rows = usize::from(completion.loading || completion.error.is_some());
    let entry_height = if narrow { 2 } else { 1 };
    let entry_rows = if completion.entries.is_empty() {
        1
    } else {
        visible.len() * entry_height
    };
    let pa = composer_popup_rect(area, state, (entry_rows + status_rows + 2) as u16, 72);
    let mut lines = Vec::new();
    if completion.loading {
        lines.push(Line::from(Span::styled(
            "  Listing parent directory…",
            Style::default().fg(palette.warning),
        )));
    } else if let Some(error) = &completion.error {
        lines.push(Line::from(Span::styled(
            crate::tui::selection::truncate_cells(error, pa.width.saturating_sub(2) as usize),
            Style::default().fg(palette.error),
        )));
    }
    for (index, entry) in completion
        .entries
        .iter()
        .enumerate()
        .skip(visible.start)
        .take(visible.len())
    {
        let active = index == selected;
        let style = if active {
            Style::default()
                .fg(palette.accent_foreground)
                .bg(palette.accent)
        } else {
            Style::default().fg(theme.text)
        };
        let kind = if entry.is_dir { "folder" } else { "file" };
        let prefix = if active { "▸ " } else { "  " };
        let row = crate::tui::selection::layout_row(
            &format!("{prefix}{}", entry.display),
            kind,
            pa.width.saturating_sub(2) as usize,
            narrow,
        );
        if row.stacked {
            lines.push(Line::from(Span::styled(row.label, style)));
            lines.push(Line::from(Span::styled(
                row.description,
                if active {
                    style
                } else {
                    Style::default().fg(palette.muted)
                },
            )));
        } else {
            lines.push(Line::from(vec![
                Span::styled(row.label, style),
                Span::styled(row.gap, style),
                Span::styled(
                    row.description,
                    if active {
                        style
                    } else {
                        Style::default().fg(palette.muted)
                    },
                ),
            ]));
        }
    }
    if !completion.loading && completion.error.is_none() && completion.entries.is_empty() {
        lines.push(Line::from(Span::styled(
            "  No path matches",
            Style::default().fg(palette.muted),
        )));
    }
    frame.render_widget(Clear, pa);
    let block = Block::default()
        .title(format!(
            " Paths {}/{} ",
            if completion.entries.is_empty() {
                0
            } else {
                selected + 1
            },
            completion.entries.len()
        ))
        .title_bottom(Line::from(Span::styled(
            " ↑↓ select · Enter/Tab complete · Esc dismiss ",
            Style::default().fg(palette.muted),
        )))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(palette.accent));
    frame.render_widget(Paragraph::new(lines).block(block), pa);
}

fn diff_text_style(theme: &ThemePalette, line: &str) -> Style {
    if line.starts_with("+++") || line.starts_with("---") {
        Style::default()
            .fg(theme.accent)
            .add_modifier(Modifier::BOLD)
    } else if line.starts_with('+') {
        Style::default().fg(theme.success)
    } else if line.starts_with('-') {
        Style::default().fg(theme.error)
    } else if line.starts_with("@@") {
        Style::default().fg(theme.accent)
    } else if line == "Staged changes" || line == "Unstaged changes" {
        Style::default()
            .fg(theme.warning)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(theme.text)
    }
}

fn review_kind_style(
    theme: &ThemePalette,
    kind: crate::changes::ReviewDiffKind,
    line: &str,
    current: bool,
) -> Style {
    use crate::changes::ReviewDiffKind;
    let mut style = match kind {
        ReviewDiffKind::Hunk => Style::default().fg(theme.accent),
        ReviewDiffKind::Delete => Style::default().fg(theme.error),
        ReviewDiffKind::Insert => Style::default().fg(theme.success),
        ReviewDiffKind::Meta
            if line.starts_with("+++") || line.starts_with("---") || line.starts_with("diff ") =>
        {
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD)
        }
        ReviewDiffKind::Meta if line == "Staged changes" || line == "Unstaged changes" => {
            Style::default()
                .fg(theme.warning)
                .add_modifier(Modifier::BOLD)
        }
        ReviewDiffKind::Meta | ReviewDiffKind::Context | ReviewDiffKind::Empty => {
            Style::default().fg(theme.text)
        }
    };
    if current {
        style = style.add_modifier(Modifier::BOLD);
    }
    style
}

fn fit_display_width(text: &str, width: usize) -> String {
    use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};
    if width == 0 {
        return String::new();
    }
    let current = UnicodeWidthStr::width(text);
    if current <= width {
        let mut out = text.to_string();
        out.extend(std::iter::repeat_n(' ', width - current));
        return out;
    }
    let mut out = String::new();
    let mut used = 0usize;
    let limit = width.saturating_sub(1);
    for character in text.chars() {
        let character_width = UnicodeWidthChar::width(character).unwrap_or(0);
        if used + character_width > limit {
            break;
        }
        out.push(character);
        used += character_width;
    }
    out.push('…');
    let painted = UnicodeWidthStr::width(out.as_str());
    if painted < width {
        out.extend(std::iter::repeat_n(' ', width - painted));
    }
    out
}

fn inspect_diff_title(state: &AppState) -> String {
    let review = &state.change_review;
    let visible = review.visible_indices();
    let position = if visible.is_empty() {
        String::new()
    } else {
        let slot = visible
            .iter()
            .position(|index| *index == review.selected_index)
            .unwrap_or(0);
        format!(" · {}/{}", slot + 1, visible.len())
    };
    let path = review.diff_path.as_deref().unwrap_or("tracked file");
    let reviewed = match review
        .diff_path
        .as_deref()
        .map(|path| review.file_review_mark(path))
        .unwrap_or(crate::changes::FileReviewMark::None)
    {
        crate::changes::FileReviewMark::All => " · reviewed",
        crate::changes::FileReviewMark::Some => " · partial",
        crate::changes::FileReviewMark::None => "",
    };
    let integrity = state
        .automatic_review
        .integrity_report()
        .badge()
        .map(|badge| format!(" · {badge}"))
        .unwrap_or_default();
    format!(" Working tree changes{position} · {path}{reviewed}{integrity} ")
}

fn inspect_diff_hint(hunk_index: usize, hunk_count: usize) -> String {
    if hunk_count == 0 {
        "n/p files · m reviewed · R hunk · ↑↓ cursor · Esc close".to_string()
    } else {
        let current = hunk_index.min(hunk_count - 1) + 1;
        format!(
            "hunk {current}/{hunk_count} · [ ] hunks · R hunk · n/p files · m reviewed · Esc close"
        )
    }
}

fn inspect_comment_hint(comment_count: usize) -> String {
    format!("c comment · v select · i list · S send {comment_count} comments")
}

fn current_hunk_index(offsets: &[u16], hunk_index: usize) -> usize {
    if offsets.is_empty() {
        0
    } else {
        hunk_index.min(offsets.len() - 1)
    }
}

fn inspect_hunk_header_text(
    state: &AppState,
    row: &crate::changes::ReviewDiffRow,
    current: bool,
) -> String {
    let mut shown = if current {
        format!("▸ {}", row.left)
    } else {
        row.left.clone()
    };
    if !row.hunk_header {
        return shown;
    }
    let Some(path) = state.change_review.diff_path.as_deref() else {
        return shown;
    };
    let Some(hunk) = row.hunk else {
        return shown;
    };
    let reviewed = if state.change_review.hunk_keys.contains_key(path) {
        state.change_review.hunk_is_reviewed(path, hunk)
    } else {
        crate::changes::review_hunk_keys(&state.change_review.diff_content)
            .get(hunk)
            .is_some_and(|key| state.change_review.hunk_key_is_reviewed(path, key))
    };
    if reviewed {
        shown.push_str(" · reviewed");
    }
    shown
}

fn inspect_row_gutter(cursor: bool, commented: bool) -> &'static str {
    match (cursor, commented) {
        (true, true) => ">*",
        (true, false) => "> ",
        (false, true) => "* ",
        (false, false) => "  ",
    }
}

fn inspect_row_style(style: Style, cursor: bool, selected: bool, theme: &ThemePalette) -> Style {
    if cursor {
        style
            .fg(theme.accent_foreground)
            .bg(theme.accent)
            .add_modifier(Modifier::BOLD)
    } else if selected {
        style.bg(theme.paste_bg).add_modifier(Modifier::BOLD)
    } else {
        style
    }
}

fn render_review_comment_list(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    let theme = palette(state);
    if state.change_review.comments.is_empty() {
        frame.render_widget(
            Paragraph::new("No pending review comments").style(Style::default().fg(theme.muted)),
            area,
        );
        return;
    }
    let available = area.height as usize;
    let selected = state
        .change_review
        .comment_list_index
        .min(state.change_review.comments.len() - 1);
    let first = selected.saturating_sub(available.saturating_sub(1));
    let items = state
        .change_review
        .comments
        .iter()
        .enumerate()
        .skip(first)
        .take(available)
        .map(|(index, comment)| {
            let line = crate::changes::review_comment_list_line(comment);
            let style = if index == selected {
                Style::default()
                    .fg(theme.accent_foreground)
                    .bg(theme.accent)
            } else {
                Style::default().fg(theme.text)
            };
            ListItem::new(Line::from(Span::styled(line, style)))
        })
        .collect::<Vec<_>>();
    frame.render_widget(List::new(items), area);
}

fn render_inspect_diff(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    let theme = palette(state);
    let split = state
        .diff_view
        .split(state.change_review.review_columns.get());
    let offsets = crate::changes::hunk_scroll_offsets(&state.change_review.diff_content, split);
    let hunk_index = current_hunk_index(&offsets, state.change_review.hunk_index);
    let rows = crate::changes::review_diff_rows(&state.change_review.diff_content, split);
    let cursor = state.change_review.cursor.min(rows.len().saturating_sub(1));
    let editor_height = if state.change_review.comment_editor.is_some() {
        4.min(area.height.saturating_sub(1))
    } else {
        0
    };
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(1), Constraint::Length(editor_height)])
        .split(area);
    let body = chunks[0];
    state.change_review.review_body_height.set(body.height);
    let gutter_width = 2usize;
    let lines = if split {
        let width = usize::from(body.width).saturating_sub(gutter_width);
        let left_width = width.saturating_sub(1) / 2;
        let right_width = width.saturating_sub(1 + left_width);
        rows.iter()
            .enumerate()
            .map(|(index, row)| {
                let current = row.hunk_header && row.hunk == Some(hunk_index);
                let on_cursor = index == cursor;
                let selected = state.change_review.row_is_selected(index);
                let commented = state.change_review.row_has_comment(true, index);
                let gutter = inspect_row_gutter(on_cursor, commented);
                let gutter_style = inspect_row_style(
                    Style::default().fg(theme.muted),
                    on_cursor,
                    selected,
                    &theme,
                );
                if let Some(right) = &row.right {
                    let left_style = inspect_row_style(
                        review_kind_style(&theme, row.left_kind, &row.left, current),
                        on_cursor,
                        selected,
                        &theme,
                    );
                    let right_style = inspect_row_style(
                        review_kind_style(&theme, row.right_kind, right, current),
                        on_cursor,
                        selected,
                        &theme,
                    );
                    Line::from(vec![
                        Span::styled(gutter, gutter_style),
                        Span::styled(fit_display_width(&row.left, left_width), left_style),
                        Span::styled("│", Style::default().fg(theme.muted)),
                        Span::styled(fit_display_width(right, right_width), right_style),
                    ])
                } else {
                    let style = inspect_row_style(
                        review_kind_style(&theme, row.left_kind, &row.left, current),
                        on_cursor,
                        selected,
                        &theme,
                    );
                    let shown = inspect_hunk_header_text(state, row, current);
                    Line::from(vec![
                        Span::styled(gutter, gutter_style),
                        Span::styled(shown, style),
                    ])
                }
            })
            .collect::<Vec<_>>()
    } else {
        rows.iter()
            .enumerate()
            .map(|(index, row)| {
                let current = row.hunk_header && row.hunk == Some(hunk_index);
                let on_cursor = index == cursor;
                let selected = state.change_review.row_is_selected(index);
                let commented = state.change_review.row_has_comment(false, index);
                let shown = inspect_hunk_header_text(state, row, current);
                let style = inspect_row_style(
                    diff_text_style(&theme, &row.left),
                    on_cursor,
                    selected,
                    &theme,
                );
                Line::from(vec![
                    Span::styled(
                        inspect_row_gutter(on_cursor, commented),
                        inspect_row_style(
                            Style::default().fg(theme.muted),
                            on_cursor,
                            selected,
                            &theme,
                        ),
                    ),
                    Span::styled(shown, style),
                ])
            })
            .collect::<Vec<_>>()
    };
    frame.render_widget(
        Paragraph::new(Text::from(lines))
            .scroll((state.change_review.scroll, 0))
            .wrap(Wrap { trim: false }),
        body,
    );
    if let Some(editor) = &state.change_review.comment_editor {
        if editor_height > 0 {
            let cursor = editor.cursor.min(editor.text.len());
            let (before, after) = editor.text.split_at(cursor);
            let mut spans = vec![Span::raw(crate::terminal_text::sanitize_terminal_text(
                before,
            ))];
            if let Some(character) = after.chars().next() {
                spans.push(Span::styled(
                    character.to_string(),
                    Style::default()
                        .fg(theme.accent_foreground)
                        .bg(theme.accent),
                ));
                spans.push(Span::raw(crate::terminal_text::sanitize_terminal_text(
                    &after[character.len_utf8()..],
                )));
            } else {
                spans.push(Span::styled(
                    " ",
                    Style::default()
                        .fg(theme.accent_foreground)
                        .bg(theme.accent),
                ));
            }
            let block = crate::tui::overlay::standard_block(
                " Comment · Enter save · Esc cancel ",
                theme.accent,
            );
            frame.render_widget(
                Paragraph::new(Line::from(spans))
                    .block(block)
                    .wrap(Wrap { trim: false }),
                chunks[1],
            );
        }
    }
}

fn render_change_review(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    let theme = palette(state);
    use crate::changes::{ChangeReviewPurpose, ChangeViewMode, GitReviewOperation};

    if area.width > 0 {
        state.change_review.review_columns.set(area.width);
    }
    frame.render_widget(Clear, area);
    let title_prefix = match state.change_review.purpose {
        ChangeReviewPurpose::Inspect => "Working tree changes",
        ChangeReviewPurpose::Commit => "Commit changes",
    };
    let integrity = state
        .automatic_review
        .integrity_report()
        .badge()
        .map(|badge| format!(" · {badge}"))
        .unwrap_or_default();
    let title = match state.change_review.mode {
        ChangeViewMode::List => format!(" {title_prefix}{integrity} "),
        ChangeViewMode::Comments => format!(
            " Pending review comments · {} ",
            state.change_review.comments.len()
        ),
        ChangeViewMode::Diff if !state.change_review.is_commit() => inspect_diff_title(state),
        ChangeViewMode::Diff => format!(
            " {title_prefix} · {} ",
            state
                .change_review
                .diff_path
                .as_deref()
                .unwrap_or("tracked file")
        ),
        ChangeViewMode::Subject => " Commit subject ".to_string(),
        ChangeViewMode::Confirm => " Confirm commit ".to_string(),
    };
    let block = crate::tui::overlay::standard_block(title, theme.accent);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.height == 0 || inner.width == 0 {
        return;
    }

    let wrapped_height = |text: &str| {
        let width = usize::from(inner.width.max(1));
        text.lines()
            .map(|line| line.chars().count().max(1).div_ceil(width))
            .sum::<usize>() as u16
    };
    let mut header_height = u16::from(state.change_review.is_commit());
    if let Some(error) = &state.change_review.error {
        let safe = crate::terminal_text::sanitize_terminal_text(error);
        header_height = header_height.saturating_add(wrapped_height(&format!("Error: {safe}")));
    } else if let Some(notice) = &state.change_review.notice {
        let safe = crate::terminal_text::sanitize_terminal_text(notice);
        header_height = header_height.saturating_add(wrapped_height(&safe));
    }
    let footer_height = match state.change_review.mode {
        ChangeViewMode::Diff if !state.change_review.is_commit() => 3,
        ChangeViewMode::Comments => 2,
        ChangeViewMode::Confirm | ChangeViewMode::List | ChangeViewMode::Diff => 2,
        ChangeViewMode::Subject => 1,
    };
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(header_height),
            Constraint::Min(1),
            Constraint::Length(footer_height),
        ])
        .split(inner);

    if header_height > 0 {
        let mut header = Vec::new();
        if state.change_review.is_commit() {
            header.push(Line::from(match &state.change_review.repository {
                Some(repository) => format!(
                    "Branch: {} · HEAD: {}",
                    repository.branch,
                    repository
                        .head
                        .as_deref()
                        .map(|head| &head[..head.len().min(12)])
                        .unwrap_or("unborn")
                ),
                None => "Resolving repository state…".into(),
            }));
        }
        if let Some(error) = &state.change_review.error {
            header.push(Line::from(Span::styled(
                format!(
                    "Error: {}",
                    crate::terminal_text::sanitize_terminal_text(error)
                ),
                Style::default().fg(theme.error),
            )));
        } else if let Some(notice) = &state.change_review.notice {
            header.push(Line::from(Span::styled(
                crate::terminal_text::sanitize_terminal_text(notice),
                Style::default().fg(theme.success),
            )));
        }
        frame.render_widget(Paragraph::new(header).wrap(Wrap { trim: false }), chunks[0]);
    }

    if state.change_review.loading {
        let label = match state.change_review.operation {
            Some(GitReviewOperation::Staging) => "Staging selected file…",
            Some(GitReviewOperation::Unstaging) => "Unstaging selected file…",
            Some(GitReviewOperation::Preparing) => "Capturing staged commit snapshot…",
            Some(GitReviewOperation::Committing) => "Creating and verifying commit…",
            Some(GitReviewOperation::Loading) | None => "Loading working tree changes…",
        };
        frame.render_widget(
            Paragraph::new(label).style(Style::default().fg(theme.muted)),
            chunks[1],
        );
    } else if state.change_review.error.is_some()
        && state.change_review.repository.is_none()
        && state.change_review.files.is_empty()
    {
        frame.render_widget(
            Paragraph::new("The commit workflow is unavailable until this Git state is resolved.")
                .style(Style::default().fg(theme.error))
                .wrap(Wrap { trim: false }),
            chunks[1],
        );
    } else {
        match state.change_review.mode {
            ChangeViewMode::List => {
                let visible = state.change_review.visible_indices();
                if state.change_review.files.is_empty() {
                    frame.render_widget(
                        Paragraph::new("No working tree changes")
                            .style(Style::default().fg(theme.muted)),
                        chunks[1],
                    );
                } else if visible.is_empty() {
                    frame.render_widget(
                        Paragraph::new("No visible changes")
                            .style(Style::default().fg(theme.muted)),
                        chunks[1],
                    );
                } else {
                    let available = chunks[1].height as usize;
                    let selected = state.change_review.selected_index;
                    let slot = visible
                        .iter()
                        .position(|index| *index == selected)
                        .unwrap_or(0);
                    let first = slot.saturating_sub(available.saturating_sub(1));
                    let items = visible
                        .iter()
                        .skip(first)
                        .take(available)
                        .map(|index| {
                            let file = &state.change_review.files[*index];
                            let path = match &file.old_path {
                                Some(_) => format!(
                                    "{} → {}",
                                    file.display_old_path().unwrap_or_default(),
                                    file.display_path()
                                ),
                                None => file.display_path(),
                            };
                            let counts = match (file.additions, file.deletions) {
                                (Some(additions), Some(deletions)) => {
                                    format!("  +{additions} -{deletions}")
                                }
                                _ if file.is_tracked() => "  binary".into(),
                                _ => String::new(),
                            };
                            let reviewed = if state.change_review.is_commit() {
                                String::new()
                            } else {
                                format!(
                                    "{} ",
                                    state
                                        .change_review
                                        .file_review_mark(&file.display_path())
                                        .marker()
                                )
                            };
                            let line = format!(
                                " {reviewed}{}  {:<17} {}{}",
                                file.marker(),
                                file.location_label(),
                                path,
                                counts
                            );
                            let style = if *index == selected {
                                Style::default()
                                    .fg(theme.accent_foreground)
                                    .bg(theme.accent)
                            } else {
                                Style::default().fg(theme.text)
                            };
                            ListItem::new(Line::from(Span::styled(line, style)))
                        })
                        .collect::<Vec<_>>();
                    frame.render_widget(List::new(items), chunks[1]);
                }
            }
            ChangeViewMode::Comments => {
                render_review_comment_list(frame, chunks[1], state);
            }
            ChangeViewMode::Diff if !state.change_review.is_commit() => {
                render_inspect_diff(frame, chunks[1], state);
            }
            ChangeViewMode::Diff => {
                let lines = state
                    .change_review
                    .diff_content
                    .lines()
                    .map(|line| {
                        Line::from(Span::styled(
                            line.to_string(),
                            diff_text_style(&theme, line),
                        ))
                    })
                    .collect::<Vec<_>>();
                frame.render_widget(
                    Paragraph::new(Text::from(lines))
                        .scroll((state.change_review.scroll, 0))
                        .wrap(Wrap { trim: false }),
                    chunks[1],
                );
            }
            ChangeViewMode::Subject => {
                let cursor = state
                    .change_review
                    .subject_cursor
                    .min(state.change_review.subject.len());
                let (before, after) = state.change_review.subject.split_at(cursor);
                let mut spans = vec![Span::raw(before.to_string())];
                if let Some(character) = after.chars().next() {
                    spans.push(Span::styled(
                        character.to_string(),
                        Style::default()
                            .fg(theme.accent_foreground)
                            .bg(theme.accent),
                    ));
                    spans.push(Span::raw(after[character.len_utf8()..].to_string()));
                } else {
                    spans.push(Span::styled(
                        " ",
                        Style::default()
                            .fg(theme.accent_foreground)
                            .bg(theme.accent),
                    ));
                }
                let lines = vec![
                    Line::from("Enter one commit subject (maximum 256 characters):"),
                    Line::from(""),
                    Line::from(spans),
                ];
                frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), chunks[1]);
            }
            ChangeViewMode::Confirm => {
                let mut lines = Vec::new();
                if let Some(snapshot) = &state.change_review.commit_snapshot {
                    lines.push(Line::from(format!("Branch: {}", snapshot.branch)));
                    lines.push(Line::from(format!(
                        "Parent: {}",
                        snapshot
                            .head
                            .as_deref()
                            .map(|head| &head[..head.len().min(12)])
                            .unwrap_or("initial commit")
                    )));
                    lines.push(Line::from(format!(
                        "Index tree: {}",
                        &snapshot.index_tree[..snapshot.index_tree.len().min(12)]
                    )));
                    lines.push(Line::from(format!(
                        "Subject: {}",
                        state.change_review.subject
                    )));
                    lines.push(Line::from(""));
                    lines.push(Line::from(format!(
                        "Staged files ({})",
                        snapshot.files.len()
                    )));
                    let mut total_additions = 0u64;
                    let mut total_deletions = 0u64;
                    let mut binary = 0usize;
                    for file in &snapshot.files {
                        let counts = match (file.additions, file.deletions) {
                            (Some(additions), Some(deletions)) => {
                                total_additions = total_additions.saturating_add(additions);
                                total_deletions = total_deletions.saturating_add(deletions);
                                format!("+{additions} -{deletions}")
                            }
                            _ => {
                                binary += 1;
                                "binary".into()
                            }
                        };
                        lines.push(Line::from(format!(
                            " {}  {}  {counts}",
                            match file.kind {
                                crate::changes::ChangeKind::Modified => "M",
                                crate::changes::ChangeKind::Added => "A",
                                crate::changes::ChangeKind::Deleted => "D",
                                crate::changes::ChangeKind::Renamed => "R",
                                crate::changes::ChangeKind::Untracked => "?",
                            },
                            file.display_path()
                        )));
                    }
                    lines.push(Line::from(""));
                    lines.push(Line::from(format!(
                        "Totals: +{total_additions} -{total_deletions}{}",
                        if binary == 0 {
                            String::new()
                        } else {
                            format!(" · {binary} binary")
                        }
                    )));
                }
                frame.render_widget(
                    Paragraph::new(lines)
                        .scroll((state.change_review.confirm_scroll, 0))
                        .wrap(Wrap { trim: false }),
                    chunks[1],
                );
            }
        }
    }

    let inspect_hint = if state.change_review.mode == ChangeViewMode::Diff
        && !state.change_review.is_commit()
    {
        let split = state
            .diff_view
            .split(state.change_review.review_columns.get());
        let offsets = crate::changes::hunk_scroll_offsets(&state.change_review.diff_content, split);
        let index = current_hunk_index(&offsets, state.change_review.hunk_index);
        Some(inspect_diff_hint(index, offsets.len()))
    } else {
        None
    };
    let hint = match state.change_review.mode {
        ChangeViewMode::List if state.change_review.is_commit() => {
            "↑↓ select · Enter diff · s stage · u unstage · c commit · r refresh · Esc close"
        }
        ChangeViewMode::List => "↑↓ · Enter diff · n/p files · m reviewed · Esc close",
        ChangeViewMode::Comments => "↑↓ select · x remove · D discard · S send · Esc back",
        ChangeViewMode::Diff if state.change_review.is_commit() => {
            "↑↓/Pg scroll · s stage · u unstage · c commit · Esc list"
        }
        ChangeViewMode::Diff => inspect_hint.as_deref().unwrap_or(""),
        ChangeViewMode::Subject => "Enter review commit · Esc return to file list",
        ChangeViewMode::Confirm => "←/→ choose · ↑↓/Pg scroll · Enter select · Esc edit subject",
    };
    if state.change_review.operation.is_some() {
        frame.render_widget(
            Paragraph::new("Ctrl+C cancel operation · controls locked")
                .style(Style::default().fg(theme.muted)),
            chunks[2],
        );
    } else if state.change_review.mode == ChangeViewMode::Confirm {
        let cancel_style = if state.change_review.commit_selected {
            Style::default().fg(theme.muted)
        } else {
            Style::default()
                .fg(theme.accent_foreground)
                .bg(theme.accent)
        };
        let commit_style = if state.change_review.commit_selected {
            Style::default()
                .fg(theme.accent_foreground)
                .bg(theme.success)
        } else {
            Style::default().fg(theme.muted)
        };
        frame.render_widget(
            Paragraph::new(vec![
                Line::from(vec![
                    Span::styled(" Cancel ", cancel_style),
                    Span::raw("  "),
                    Span::styled(" Commit ", commit_style),
                ]),
                Line::from(Span::styled(hint, Style::default().fg(theme.muted))),
            ]),
            chunks[2],
        );
    } else {
        let mut lines = vec![Line::from(Span::styled(
            hint,
            Style::default().fg(theme.muted),
        ))];
        if state.change_review.mode == ChangeViewMode::Diff && !state.change_review.is_commit() {
            lines.push(Line::from(Span::styled(
                inspect_comment_hint(state.change_review.comments.len()),
                Style::default().fg(theme.muted),
            )));
        }
        if matches!(
            state.change_review.mode,
            ChangeViewMode::List | ChangeViewMode::Diff
        ) {
            lines.push(Line::from(Span::styled(
                state.change_review.filter_hint(),
                Style::default().fg(theme.muted),
            )));
        }
        frame.render_widget(Paragraph::new(lines), chunks[2]);
    }
}

fn render_change_walkthrough(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    let theme = palette(state);
    let Some(walkthrough) = state.change_walkthrough.as_ref() else {
        return;
    };
    use crate::change_walkthrough::ChangeWalkthroughStatus;

    frame.render_widget(Clear, area);
    let block = crate::tui::overlay::standard_block(" Guided changes walkthrough ", theme.accent);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.height == 0 || inner.width == 0 {
        return;
    }
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(1), Constraint::Length(1)])
        .split(inner);

    let status = match walkthrough.status {
        ChangeWalkthroughStatus::Capturing => "Capturing complete bounded Git snapshot…",
        ChangeWalkthroughStatus::Generating => "Generating ordered explanation…",
        ChangeWalkthroughStatus::Complete => "Fresh · source still matches the explanation",
        ChangeWalkthroughStatus::Refused => "Not generated · incomplete input",
        ChangeWalkthroughStatus::Failed => "Walkthrough failed",
        ChangeWalkthroughStatus::Stale => "STALE · source changed after this explanation",
    };
    let status_style = match walkthrough.status {
        ChangeWalkthroughStatus::Complete => Style::default().fg(theme.success),
        ChangeWalkthroughStatus::Stale
        | ChangeWalkthroughStatus::Refused
        | ChangeWalkthroughStatus::Failed => Style::default().fg(theme.warning),
        _ => Style::default().fg(theme.accent),
    };
    let target = crate::change_walkthrough::target_label(&walkthrough.target);
    let mut lines = vec![
        Line::from(Span::styled(
            status,
            status_style.add_modifier(Modifier::BOLD),
        )),
        Line::from(format!(
            "Target: {target} · Route: {}/{}",
            walkthrough.provider, walkthrough.model
        )),
    ];
    if let Some(hash) = &walkthrough.source_hash {
        let short = hash.get(..12).unwrap_or(hash);
        lines.push(Line::from(format!(
            "Source: {short} · {} tracked file{}",
            walkthrough.included_files.len(),
            if walkthrough.included_files.len() == 1 {
                ""
            } else {
                "s"
            }
        )));
    }
    lines.push(Line::from(""));

    match walkthrough.status {
        ChangeWalkthroughStatus::Capturing => {
            lines.push(Line::from(
                "Reading Git state without changing the repository.",
            ));
        }
        ChangeWalkthroughStatus::Generating => {
            lines.push(Line::from(
                "The provider receives only this exact snapshot and the reporting schema.",
            ));
        }
        ChangeWalkthroughStatus::Complete | ChangeWalkthroughStatus::Stale => {
            if walkthrough.status == ChangeWalkthroughStatus::Stale {
                lines.push(Line::from(Span::styled(
                    "This explanation is retained for comparison. Press Shift+R to recapture explicitly.",
                    Style::default().fg(theme.warning),
                )));
                lines.push(Line::from(""));
            }
            if let Some(result) = &walkthrough.result {
                lines.push(Line::from(Span::styled(
                    "Summary",
                    Style::default().add_modifier(Modifier::BOLD),
                )));
                lines.extend(
                    result
                        .summary
                        .lines()
                        .map(|line| Line::from(line.to_string())),
                );
                for step in &result.steps {
                    lines.push(Line::from(""));
                    lines.push(Line::from(Span::styled(
                        format!("{}. {}", step.order, step.title),
                        Style::default()
                            .fg(theme.accent)
                            .add_modifier(Modifier::BOLD),
                    )));
                    if !step.files.is_empty() {
                        lines.push(Line::from(format!("Files: {}", step.files.join(", "))));
                    }
                    lines.extend(
                        step.explanation
                            .lines()
                            .map(|line| Line::from(line.to_string())),
                    );
                }
                if !result.notes.is_empty() {
                    lines.push(Line::from(""));
                    lines.push(Line::from(Span::styled(
                        "Notes",
                        Style::default().add_modifier(Modifier::BOLD),
                    )));
                    lines.extend(
                        result
                            .notes
                            .iter()
                            .map(|note| Line::from(format!("- {note}"))),
                    );
                }
            }
        }
        ChangeWalkthroughStatus::Refused => {
            if let Some(refusal) = &walkthrough.refusal {
                lines.push(Line::from(refusal.reason.clone()));
                if !refusal.omitted_files.is_empty() {
                    lines.push(Line::from(""));
                    lines.push(Line::from(Span::styled(
                        "Omitted tracked files",
                        Style::default().add_modifier(Modifier::BOLD),
                    )));
                    lines.extend(
                        refusal
                            .omitted_files
                            .iter()
                            .map(|path| Line::from(format!("- {path}"))),
                    );
                }
                if !refusal.untracked_files.is_empty() {
                    lines.push(Line::from(""));
                    lines.push(Line::from(Span::styled(
                        "Untracked names only; contents were not sent",
                        Style::default().add_modifier(Modifier::BOLD),
                    )));
                    lines.extend(
                        refusal
                            .untracked_files
                            .iter()
                            .map(|path| Line::from(format!("- {path}"))),
                    );
                }
            }
        }
        ChangeWalkthroughStatus::Failed => {
            if let Some(error) = &walkthrough.error {
                lines.push(Line::from(Span::styled(
                    error.clone(),
                    Style::default().fg(theme.error),
                )));
            }
        }
    }
    if let Some(error) = &walkthrough.freshness_error {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            error.clone(),
            Style::default().fg(theme.warning),
        )));
    }

    frame.render_widget(
        Paragraph::new(Text::from(lines))
            .scroll((walkthrough.scroll, 0))
            .wrap(Wrap { trim: false }),
        chunks[0],
    );
    let busy = matches!(
        walkthrough.status,
        ChangeWalkthroughStatus::Capturing | ChangeWalkthroughStatus::Generating
    );
    let hint = if busy {
        "Esc cancel"
    } else {
        "↑↓/PgUp/PgDn scroll · Shift+R recapture · Esc close"
    };
    frame.render_widget(
        Paragraph::new(hint).style(Style::default().fg(theme.muted)),
        chunks[1],
    );
}

fn render_jobs_view(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    let theme = palette(state);
    let activity_count =
        state.job_list.len() + state.watch_list.len() + state.delegation_list.len();
    let selected = state.selected_job_idx.min(activity_count.saturating_sub(1));
    let selected_job = state.job_list.get(selected);
    let selected_watcher = selected
        .checked_sub(state.job_list.len())
        .and_then(|index| state.watch_list.get(index));
    let selected_delegation = selected
        .checked_sub(state.job_list.len() + state.watch_list.len())
        .and_then(|index| state.delegation_list.get(index));
    let title = if state.job_detail_open {
        if let Some(job) = selected_job {
            format!(" Managed shell job · {} ", job.id)
        } else if let Some(watcher) = selected_watcher {
            format!(" PID watcher · {} ", watcher.watch_id)
        } else if let Some(delegation) = selected_delegation {
            format!(" Codex-team delegation · {} ", delegation.job_id)
        } else {
            " Background activity ".to_string()
        }
    } else {
        " Background activity ".to_string()
    };
    frame.render_widget(Clear, area);
    let block = crate::tui::overlay::standard_block(title, theme.accent);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.height == 0 || inner.width == 0 {
        return;
    }
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(1), Constraint::Length(1)])
        .split(inner);

    if state.job_detail_open {
        if let Some(job) = selected_job {
            let mode = if job.background {
                "background"
            } else {
                "foreground"
            };
            let activity = job
                .output_activity_note()
                .map(|note| format!("\nOutput: {note}"))
                .unwrap_or_default();
            let timing = crate::jobs::timing_comparison_for_job(job.id)
                .map(|note| format!("\nTiming: {note}"))
                .unwrap_or_default();
            let output = crate::changes::sanitize_terminal_text(&format!(
                "Command: {}\nDirectory: {}\nMode: {mode}\nStatus: {}\nElapsed: {:.1}s{activity}{timing}\n\nstdout:\n{}\n\nstderr:\n{}",
                job.command,
                job.cwd,
                job.status.label(),
                job.elapsed.as_secs_f64(),
                job.stdout,
                job.stderr,
            ));
            frame.render_widget(
                Paragraph::new(output)
                    .scroll((state.job_scroll, 0))
                    .wrap(Wrap { trim: false }),
                chunks[0],
            );
        } else if let Some(watcher) = selected_watcher {
            let host = match &watcher.request.host {
                ca_watch::HostSpec::Local => "local".to_string(),
                ca_watch::HostSpec::Ssh { destination, port } => port.map_or_else(
                    || format!("ssh {destination}"),
                    |port| format!("ssh {destination}:{port}"),
                ),
            };
            let paths = match &watcher.request.process {
                ca_watch::ProcessSpec::Generic => String::new(),
                ca_watch::ProcessSpec::Copy {
                    log_path,
                    completion_marker,
                } => format!(
                    "\nLog: {}\nCompletion marker: {}",
                    log_path.as_deref().unwrap_or("none"),
                    completion_marker
                ),
            };
            let elapsed = watcher
                .event
                .observed_at
                .signed_duration_since(watcher.started_at)
                .num_seconds()
                .max(0);
            let output = crate::changes::sanitize_terminal_text(&format!(
                "Label: {}\nHost: {host}\nPID: {}\nProcess: {}\nCadence: {}s\nHealth: {}\nElapsed: {elapsed}s\nProgress: {}{paths}\n\nStopping this watcher stops observation only. The target process is unaffected.",
                watcher.request.label,
                watcher.request.pid,
                watcher.request.process.kind_name(),
                watcher.request.interval_secs,
                watcher.event.state,
                watcher.event.summary,
            ));
            frame.render_widget(
                Paragraph::new(output)
                    .scroll((state.job_scroll, 0))
                    .wrap(Wrap { trim: false }),
                chunks[0],
            );
        } else if let Some(delegation) = selected_delegation {
            let output = crate::changes::sanitize_terminal_text(&format!(
                "Job: {}\nServer: {}\nActions: {}\nStatus: {:?}\nRevision: {}\nStarted: {}\nUpdated: {}\nReceipt digest: {}\nShared work: {}\nAttached consumers: {}\nSource receipt: {}\nAvoided execution: {} ms\n\nCancellation detaches this consumer. Shared executor-owned work stops only when its final consumer leaves; codex-team never signals an observed PID.",
                delegation.job_id,
                delegation.server,
                delegation.action_categories.join(", "),
                delegation.status,
                delegation.repository_revision,
                delegation.started_at,
                delegation.updated_at,
                delegation.receipt_digest.as_deref().unwrap_or("pending"),
                delegation.broker_disposition.as_deref().unwrap_or("local"),
                delegation
                    .consumer_count
                    .map(|count| count.to_string())
                    .unwrap_or_else(|| "unknown".to_string()),
                delegation
                    .source_receipt_digest
                    .as_deref()
                    .unwrap_or("pending"),
                delegation.avoided_execution_millis,
            ));
            frame.render_widget(
                Paragraph::new(output)
                    .scroll((state.job_scroll, 0))
                    .wrap(Wrap { trim: false }),
                chunks[0],
            );
        }
    } else if activity_count == 0 {
        frame.render_widget(
            Paragraph::new(
                "No shell jobs, PID watchers, or codex-team delegations in this ca process",
            )
            .style(Style::default().fg(theme.muted)),
            chunks[0],
        );
    } else {
        let available = chunks[0].height as usize;
        let first = selected.saturating_sub(available.saturating_sub(1));
        let mut items = state
            .job_list
            .iter()
            .enumerate()
            .map(|(index, job)| {
                let id = job.id.to_string();
                let short_id = &id[..8.min(id.len())];
                let mode = if job.background { "bg" } else { "fg" };
                let command = crate::changes::sanitize_terminal_text(&job.command);
                let recent = job
                    .stdout
                    .lines()
                    .last()
                    .or_else(|| job.stderr.lines().last())
                    .map(crate::changes::sanitize_terminal_text)
                    .filter(|line| !line.is_empty())
                    .map_or_else(String::new, |line| format!(" · {line}"));
                let activity = job
                    .output_activity_note()
                    .map(|note| format!(" · {note}"))
                    .unwrap_or_default();
                let timing = crate::jobs::timing_comparison_for_job(job.id)
                    .map(|note| format!(" · {note}"))
                    .unwrap_or_default();
                let line = format!(
                    " [job] {short_id}  {mode}  {:<15} {:>7.1}s  {command}{activity}{timing}{recent}",
                    job.status.label(),
                    job.elapsed.as_secs_f64(),
                );
                let style = if index == selected {
                    Style::default()
                        .fg(theme.accent_foreground)
                        .bg(theme.accent)
                } else {
                    Style::default().fg(theme.text)
                };
                ListItem::new(Span::styled(line, style))
            })
            .collect::<Vec<_>>();
        items.extend(
            state
                .watch_list
                .iter()
                .enumerate()
                .map(|(watch_index, watcher)| {
                    let index = state.job_list.len() + watch_index;
                    let id = watcher.watch_id.to_string();
                    let short_id = &id[..8.min(id.len())];
                    let host = watcher.request.host.display_name();
                    let line = format!(
                        " [watch] {short_id}  {:<11}  {host} PID {} · {} · {}s · {}",
                        watcher.event.state,
                        watcher.request.pid,
                        watcher.request.process.kind_name(),
                        watcher.request.interval_secs,
                        watcher.event.summary,
                    );
                    let style = if index == selected {
                        Style::default()
                            .fg(theme.accent_foreground)
                            .bg(theme.accent)
                    } else {
                        Style::default().fg(theme.text)
                    };
                    ListItem::new(Span::styled(line, style))
                }),
        );
        items.extend(state.delegation_list.iter().enumerate().map(
            |(delegation_index, delegation)| {
                let index = state.job_list.len() + state.watch_list.len() + delegation_index;
                let short_id = &delegation.job_id[..8.min(delegation.job_id.len())];
                let line = format!(
                    " [delegate] {short_id}  {:<11?}  {} · {}",
                    delegation.status,
                    delegation.action_categories.join("+"),
                    delegation.updated_at,
                );
                let style = if index == selected {
                    Style::default()
                        .fg(theme.accent_foreground)
                        .bg(theme.accent)
                } else {
                    Style::default().fg(theme.text)
                };
                ListItem::new(Span::styled(line, style))
            },
        ));
        let visible = items
            .into_iter()
            .skip(first)
            .take(available)
            .collect::<Vec<_>>();
        frame.render_widget(List::new(visible), chunks[0]);
    }

    let narrow = chunks[1].width < 72;
    let hint = if state.job_detail_open && selected_delegation.is_some() && narrow {
        "↑↓ scroll · x cancel · r refresh · a/1-5 feedback · Esc list"
    } else if state.job_detail_open && selected_delegation.is_some() {
        "↑↓/PgUp/PgDn scroll · x cancel · r refresh · a accept · 1-5 negative · C correction · Esc list"
    } else if state.job_detail_open && selected_watcher.is_some() && narrow {
        "↑↓ scroll · x stop watching · Esc list"
    } else if state.job_detail_open && selected_watcher.is_some() {
        "↑↓/PgUp/PgDn scroll · x stop watching (target unaffected) · Esc list"
    } else if state.job_detail_open && narrow {
        "↑↓ scroll · i stdin · x cancel · Esc list"
    } else if state.job_detail_open {
        "↑↓/PgUp/PgDn scroll · i write stdin · x cancel · Esc list"
    } else if selected_delegation.is_some() && narrow {
        "Enter open · x cancel · r refresh · a/1-5 feedback · Esc close"
    } else if selected_delegation.is_some() {
        "↑↓ select · Enter open · x cancel · r refresh · a accept · 1-5 negative · C correction · Esc close"
    } else if narrow {
        "Enter open · x cancel/stop · r refresh · Esc close"
    } else {
        "↑↓ select · Enter open · i stdin (jobs) · x cancel/stop watching · r refresh · Esc close"
    };
    frame.render_widget(
        Paragraph::new(hint).style(Style::default().fg(theme.muted)),
        chunks[1],
    );
}

fn render_terminal_manager(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    let Some(manager) = state.terminal_manager.as_ref() else {
        return;
    };
    let width = 88.min(area.width.saturating_sub(2));
    let height = 26.min(area.height.saturating_sub(2));
    let popup = centered_rect(width, height, area);
    let theme = palette(state);
    frame.render_widget(Clear, popup);
    let block = crate::tui::overlay::standard_block(" Durable terminals ", theme.accent);
    let inner = block.inner(popup);
    frame.render_widget(block, popup);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(2),
            Constraint::Min(1),
            Constraint::Length(3),
        ])
        .split(inner);
    let status = if manager.unavailable {
        "tmux unavailable · install tmux and reopen /term".to_string()
    } else {
        format!(
            "{} · {} session{}",
            manager.version.as_deref().unwrap_or("tmux"),
            manager.sessions.len(),
            if manager.sessions.len() == 1 { "" } else { "s" }
        )
    };
    frame.render_widget(
        Paragraph::new(vec![
            Line::from(Span::styled(status, Style::default().fg(theme.muted))),
            Line::from(format!("> {}", manager.filter)),
        ]),
        chunks[0],
    );

    match &manager.mode {
        crate::app::TerminalManagerMode::Create { name, cursor: _ } => {
            let lines = vec![
                Line::from(Span::styled(
                    "Create a detached tmux session",
                    Style::default().fg(theme.accent),
                )),
                Line::from(""),
                Line::from(format!("Name: {name}")),
                Line::from(""),
                Line::from(Span::styled(
                    "The session is user-owned and survives ca shutdown.",
                    Style::default().fg(theme.muted),
                )),
            ];
            frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), chunks[1]);
        }
        crate::app::TerminalManagerMode::List if manager.unavailable => {
            frame.render_widget(
                Paragraph::new(
                    "ca did not start or install anything. Install tmux with your package manager, then press r to refresh.",
                )
                .wrap(Wrap { trim: false }),
                chunks[1],
            );
        }
        crate::app::TerminalManagerMode::List => {
            let filtered = manager.filtered_indices();
            if filtered.is_empty() {
                frame.render_widget(
                    Paragraph::new(if manager.sessions.is_empty() {
                        "No tmux sessions. Press Shift+A to create one."
                    } else {
                        "No terminals match this filter."
                    })
                    .style(Style::default().fg(theme.muted)),
                    chunks[1],
                );
            } else {
                let selected = manager.selected_idx.min(filtered.len().saturating_sub(1));
                let available = chunks[1].height as usize;
                let first = selected.saturating_sub(available.saturating_sub(1));
                let items = filtered
                    .iter()
                    .enumerate()
                    .skip(first)
                    .take(available)
                    .filter_map(|(visible_index, index)| {
                        manager.sessions.get(*index).map(|session| {
                            let attached = if session.attached_clients == 0 {
                                "detached".to_string()
                            } else {
                                format!("{} attached", session.attached_clients)
                            };
                            let line = format!(
                                " {:<28} {:>3} window{} · {}",
                                crate::terminal_text::sanitize_terminal_text(&session.name),
                                session.windows,
                                if session.windows == 1 { " " } else { "s" },
                                attached,
                            );
                            let style = if visible_index == selected {
                                Style::default()
                                    .fg(theme.accent_foreground)
                                    .bg(theme.accent)
                            } else if session.attached_clients > 0 {
                                Style::default().fg(theme.success)
                            } else {
                                Style::default().fg(theme.text)
                            };
                            ListItem::new(Span::styled(line, style))
                        })
                    })
                    .collect::<Vec<_>>();
                frame.render_widget(List::new(items), chunks[1]);
            }
        }
    }

    let mut footer = if manager.busy {
        "Working… controls locked".to_string()
    } else if matches!(manager.mode, crate::app::TerminalManagerMode::Create { .. }) {
        "Enter create · Esc cancel".to_string()
    } else if chunks[2].width < 72 {
        "Enter attach · ⇧A add · ⇧D detach\n⇧K kill · Esc close".to_string()
    } else {
        "Enter attach · Shift+A create · Shift+D detach\nShift+K kill · r refresh · Esc close"
            .to_string()
    };
    if let Some(error) = &manager.error {
        footer.push('\n');
        footer.push_str(&crate::terminal_text::sanitize_terminal_text(error));
    } else if let Some(notice) = &manager.notice {
        footer.push('\n');
        footer.push_str(&crate::terminal_text::sanitize_terminal_text(notice));
    }
    frame.render_widget(
        Paragraph::new(footer).style(Style::default().fg(if manager.error.is_some() {
            theme.error
        } else {
            theme.muted
        })),
        chunks[2],
    );

    if let Some(confirmation) = &manager.kill_confirmation {
        let confirm = centered_rect(64.min(area.width.saturating_sub(2)), 10, area);
        frame.render_widget(Clear, confirm);
        let block = crate::tui::overlay::standard_block(" Kill durable terminal? ", theme.warning);
        let inner = block.inner(confirm);
        frame.render_widget(block, confirm);
        let cancel_style = if confirmation.kill_selected {
            Style::default()
        } else {
            Style::default()
                .fg(theme.accent_foreground)
                .bg(theme.accent)
        };
        let kill_style = if confirmation.kill_selected {
            Style::default()
                .fg(theme.accent_foreground)
                .bg(theme.approval_deny)
        } else {
            Style::default()
        };
        frame.render_widget(
            Paragraph::new(vec![
                Line::from(format!(
                    "Permanently kill tmux session {}?",
                    confirmation.name
                )),
                Line::from("Its processes and windows will be terminated by tmux."),
                Line::from(""),
                Line::from(vec![
                    Span::styled(
                        if confirmation.kill_selected {
                            "  Cancel  "
                        } else {
                            "▶ Cancel  "
                        },
                        cancel_style,
                    ),
                    Span::raw("   "),
                    Span::styled(
                        if confirmation.kill_selected {
                            "▶ Kill  "
                        } else {
                            "  Kill  "
                        },
                        kill_style,
                    ),
                ]),
                Line::from(Span::styled(
                    "Arrow/Tab choose · Enter confirm · Esc cancel",
                    Style::default().fg(theme.muted),
                )),
            ])
            .wrap(Wrap { trim: false }),
            inner,
        );
    }
}

fn render_theme_manager(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    let Some(manager) = state.theme_manager.as_ref() else {
        return;
    };
    let palette = palette(state);
    let width = 64.min(area.width.saturating_sub(2));
    let height = if state.user_themes.themes.is_empty() {
        18.min(area.height.saturating_sub(2))
    } else {
        (18 + state.user_themes.themes.len() as u16)
            .min(24)
            .min(area.height.saturating_sub(2))
    };
    let popup = centered_rect(width, height, area);
    frame.render_widget(Clear, popup);
    let block = crate::tui::overlay::standard_block(" Theme ", palette.accent);
    let inner = block.inner(popup);
    frame.render_widget(block, popup);
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(2),
            Constraint::Min(1),
            Constraint::Length(3),
        ])
        .split(inner);
    frame.render_widget(
        Paragraph::new(vec![
            Line::from(format!("> {}", manager.filter)),
            Line::from(Span::styled(
                "Highlight previews immediately; Enter persists.",
                Style::default().fg(palette.muted),
            )),
        ]),
        chunks[0],
    );
    let themes = manager.filtered_rows(&state.user_themes.themes);
    let file_error = manager
        .selected_row(&state.user_themes.themes)
        .and_then(|row| {
            let crate::ui_settings::ThemeRow::User(id) = row else {
                return None;
            };
            state
                .user_themes
                .themes
                .iter()
                .find(|theme| theme.id == id)
                .and_then(|theme| theme.error.clone())
        });
    if themes.is_empty() {
        frame.render_widget(
            Paragraph::new("No themes match this filter.")
                .style(Style::default().fg(palette.muted)),
            chunks[1],
        );
    } else {
        let selected = manager.selected_idx.min(themes.len().saturating_sub(1));
        let visible = usize::from(chunks[1].height);
        let start = if themes.len() <= visible || visible == 0 {
            0
        } else {
            selected
                .saturating_sub(visible / 2)
                .min(themes.len().saturating_sub(visible))
        };
        let end = (start + visible).min(themes.len());
        let items = themes
            .iter()
            .enumerate()
            .skip(start)
            .take(end.saturating_sub(start))
            .map(|(index, row)| {
                let current = if theme_row_is_current(&manager.saved_theme, row) {
                    "  current"
                } else {
                    ""
                };
                let preview = if index == selected { "  preview" } else { "" };
                let line = match row {
                    crate::ui_settings::ThemeRow::Builtin(theme) => {
                        format!(" {:<12}{current}{preview}", theme.label())
                    }
                    crate::ui_settings::ThemeRow::User(id) => state
                        .user_themes
                        .themes
                        .iter()
                        .find(|theme| &theme.id == id)
                        .map(|theme| user_theme_row_text(theme, current, preview))
                        .unwrap_or_else(|| format!(" {id}{current}{preview}")),
                };
                let style = if index == selected {
                    Style::default()
                        .fg(palette.accent_foreground)
                        .bg(palette.accent)
                } else if theme_row_is_current(&manager.saved_theme, row) {
                    Style::default().fg(palette.success)
                } else {
                    Style::default()
                };
                ListItem::new(Span::styled(line, style))
            })
            .collect::<Vec<_>>();
        frame.render_widget(List::new(items), chunks[1]);
    }
    let mut footer = if manager.busy {
        "Saving… controls locked".to_string()
    } else if state.run_capabilities.config_writes {
        "Enter save · Esc restore · ↑↓ navigate · type to filter".to_string()
    } else {
        "Bare profile · preview only · Esc restore".to_string()
    };
    if let Some(error) = &manager.error {
        footer.push('\n');
        footer.push_str(&crate::terminal_text::sanitize_terminal_text(error));
    } else if let Some(error) = &file_error {
        footer.push('\n');
        footer.push_str(&crate::terminal_text::sanitize_terminal_text(error));
    } else if let Some(notice) = &manager.notice {
        footer.push('\n');
        footer.push_str(&crate::terminal_text::sanitize_terminal_text(notice));
    } else if let Some(warning) = &state.user_themes.warning {
        footer.push('\n');
        footer.push_str(&crate::terminal_text::sanitize_terminal_text(warning));
    }
    frame.render_widget(
        Paragraph::new(footer).style(Style::default().fg(
            if manager.error.is_some() || file_error.is_some() {
                palette.error
            } else {
                palette.muted
            },
        )),
        chunks[2],
    );
}

fn theme_row_is_current(
    saved: &crate::ui_settings::ThemeChoice,
    row: &crate::ui_settings::ThemeRow,
) -> bool {
    match (saved, row) {
        (
            crate::ui_settings::ThemeChoice::Builtin(saved),
            crate::ui_settings::ThemeRow::Builtin(row),
        ) => saved == row,
        (
            crate::ui_settings::ThemeChoice::User { id, .. },
            crate::ui_settings::ThemeRow::User(row),
        ) => id == row,
        _ => false,
    }
}

fn user_theme_row_text(
    theme: &crate::ui_settings::UserThemeFile,
    current: &str,
    preview: &str,
) -> String {
    let detail = if theme.error.is_some() {
        "invalid".to_string()
    } else {
        format!("{} · {}", theme.origin.label(), theme.base.config_value())
    };
    format!(" {} {detail}{current}{preview}", theme_id_cell(&theme.id))
}

fn theme_id_cell(id: &str) -> String {
    let chars: Vec<char> = id.chars().collect();
    if chars.len() <= 12 {
        let mut cell: String = chars.into_iter().collect();
        while cell.chars().count() < 12 {
            cell.push(' ');
        }
        cell
    } else {
        let mut cell: String = chars.into_iter().take(11).collect();
        cell.push('…');
        cell
    }
}

fn render_notification_picker(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    let Some(picker) = state.notification_picker.as_ref() else {
        return;
    };
    let palette = palette(state);
    let width = 54.min(area.width.saturating_sub(2));
    let height = 13.min(area.height.saturating_sub(2));
    let popup = centered_rect(width, height, area);
    frame.render_widget(Clear, popup);
    let block = crate::tui::overlay::standard_block(" Completion notification ", palette.accent);
    let inner = block.inner(popup);
    frame.render_widget(block, popup);
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(2),
            Constraint::Min(3),
            Constraint::Length(3),
        ])
        .split(inner);
    frame.render_widget(
        Paragraph::new("Notify when a top-level turn runs for 30 seconds."),
        chunks[0],
    );
    let items = crate::ui_settings::NotificationStyle::ALL
        .iter()
        .enumerate()
        .map(|(index, style)| {
            let selected = index == picker.selected_idx;
            let saved = if *style == picker.saved {
                "  current"
            } else {
                ""
            };
            let line = format!(
                "{} {:<8}{saved}",
                if selected { "▸" } else { " " },
                style.label()
            );
            let style = if selected {
                Style::default()
                    .fg(palette.accent_foreground)
                    .bg(palette.accent)
            } else if *style == picker.saved {
                Style::default().fg(palette.success)
            } else {
                Style::default()
            };
            ListItem::new(Span::styled(line, style))
        })
        .collect::<Vec<_>>();
    frame.render_widget(List::new(items), chunks[1]);
    let footer = if picker.busy {
        "Saving… controls locked".into()
    } else if let Some(error) = picker.error.as_deref() {
        crate::terminal_text::sanitize_terminal_text(error)
    } else if state.run_capabilities.config_writes {
        "Enter save · Esc cancel · ↑↓ navigate".into()
    } else {
        "Bare profile · persistent changes disabled".into()
    };
    frame.render_widget(
        Paragraph::new(footer)
            .style(Style::default().fg(if picker.error.is_some() {
                palette.error
            } else {
                palette.muted
            }))
            .wrap(Wrap { trim: false }),
        chunks[2],
    );
}

fn render_copy_picker(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    let Some(picker) = state.copy_picker.as_ref() else {
        return;
    };
    let palette = palette(state);
    let width = 88.min(area.width.saturating_sub(2));
    let height = 20.min(area.height.saturating_sub(2));
    let popup = centered_rect(width, height, area);
    frame.render_widget(Clear, popup);
    let title = match picker.level {
        crate::app::CopyPickerLevel::Messages => " Copy message ",
        crate::app::CopyPickerLevel::Parts { .. } => " Copy message part ",
    };
    let block = crate::tui::overlay::standard_block(title, palette.accent);
    let inner = block.inner(popup);
    frame.render_widget(block, popup);
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(2),
            Constraint::Min(3),
            Constraint::Length(2),
        ])
        .split(inner);
    frame.render_widget(
        Paragraph::new(format!("Search: {}", picker.filter))
            .style(Style::default().fg(palette.text)),
        chunks[0],
    );
    let rows = match picker.level {
        crate::app::CopyPickerLevel::Messages => picker
            .filtered_message_indices()
            .into_iter()
            .map(|index| picker.messages[index].summary.clone())
            .collect::<Vec<_>>(),
        crate::app::CopyPickerLevel::Parts { message_index } => picker
            .filtered_part_indices(message_index)
            .into_iter()
            .filter_map(|part_index| {
                picker.messages.get(message_index).and_then(|message| {
                    message.parts.get(part_index).map(|part| {
                        let preview = part
                            .value
                            .lines()
                            .find(|line| !line.trim().is_empty())
                            .unwrap_or("");
                        let preview = crate::terminal_text::sanitize_terminal_text(preview)
                            .chars()
                            .take(64)
                            .collect::<String>();
                        format!("{} · {preview}", part.label)
                    })
                })
            })
            .collect::<Vec<_>>(),
    };
    let items = rows
        .iter()
        .enumerate()
        .map(|(index, row)| {
            let selected = index == picker.selected_idx;
            let line = format!("{} {row}", if selected { "▸" } else { " " });
            ListItem::new(Span::styled(
                line,
                if selected {
                    Style::default()
                        .fg(palette.accent_foreground)
                        .bg(palette.accent)
                } else {
                    Style::default()
                },
            ))
        })
        .collect::<Vec<_>>();
    frame.render_widget(List::new(items), chunks[1]);
    let footer = match picker.level {
        crate::app::CopyPickerLevel::Messages => {
            "Enter inspect parts · Esc close · ↑↓ navigate · type to filter"
        }
        crate::app::CopyPickerLevel::Parts { .. } => {
            "Enter copy exact stored bytes · Esc back · ↑↓ navigate · type to filter"
        }
    };
    frame.render_widget(
        Paragraph::new(footer).style(Style::default().fg(palette.muted)),
        chunks[2],
    );
}

fn render_command_output_picker(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    let Some(picker) = state.command_output_picker.as_ref() else {
        return;
    };
    let palette = palette(state);
    let popup = centered_rect(
        58.min(area.width.saturating_sub(2)),
        12.min(area.height.saturating_sub(2)),
        area,
    );
    frame.render_widget(Clear, popup);
    let block = crate::tui::overlay::standard_block(" Command output ", palette.accent);
    let inner = block.inner(popup);
    frame.render_widget(block, popup);
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(2),
            Constraint::Length(3),
        ])
        .split(inner);
    frame.render_widget(
        Paragraph::new(
            "Semantic summarizes supported Git/Cargo output for display and model continuation.\nCtrl+O always shows the process-local bounded raw output.",
        ),
        chunks[0],
    );
    let items = crate::config::CommandOutputPolicy::ALL
        .iter()
        .enumerate()
        .map(|(index, policy)| {
            let selected = index == picker.selected_idx;
            let current = if *policy == picker.saved {
                "  current"
            } else {
                ""
            };
            ListItem::new(Span::styled(
                format!(
                    "{} {:<10}{current}",
                    if selected { "▸" } else { " " },
                    policy.label()
                ),
                if selected {
                    Style::default()
                        .fg(palette.accent_foreground)
                        .bg(palette.accent)
                } else if *policy == picker.saved {
                    Style::default().fg(palette.success)
                } else {
                    Style::default()
                },
            ))
        })
        .collect::<Vec<_>>();
    frame.render_widget(List::new(items), chunks[1]);
    let footer = if picker.busy {
        "Saving… controls locked".into()
    } else if let Some(error) = picker.error.as_deref() {
        crate::terminal_text::sanitize_terminal_text(error)
    } else if state.run_capabilities.config_writes {
        "Enter save · Esc cancel · ↑↓ navigate".into()
    } else {
        "Bare profile · persistent changes disabled".into()
    };
    frame.render_widget(
        Paragraph::new(footer).style(Style::default().fg(palette.muted)),
        chunks[2],
    );
}

fn render_output_full_confirmation(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    let Some(confirmation) = state.output_full_confirmation.as_ref() else {
        return;
    };
    let palette = palette(state);
    let popup = centered_rect(
        76.min(area.width.saturating_sub(2)),
        14.min(area.height.saturating_sub(2)),
        area,
    );
    frame.render_widget(Clear, popup);
    let block = crate::tui::overlay::standard_block(" Full command output ", palette.warning);
    let inner = block.inner(popup);
    frame.render_widget(block, popup);
    let command = crate::terminal_text::sanitize_terminal_text(&confirmation.rerun.command);
    let cwd = crate::terminal_text::sanitize_terminal_text(&confirmation.rerun.cwd);
    let body = format!(
        "Rerun this exact command in native scrollback?\n\nCommand: {command}\nDirectory: {cwd}\nNetwork: {}\n\n{}   {}",
        if confirmation.rerun.network_requested { "allowed" } else { "disabled" },
        if confirmation.run_selected { "  Cancel  " } else { "[ Cancel ]" },
        if confirmation.run_selected { "[ Run ]" } else { "  Run  " },
    );
    let mut paragraph = Paragraph::new(body).wrap(Wrap { trim: false });
    if confirmation.busy {
        paragraph = paragraph.style(Style::default().fg(palette.muted));
    }
    frame.render_widget(paragraph, inner);
}

fn render_scratch_delete_confirmation(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    let Some(confirmation) = state.scratch_delete_confirmation.as_ref() else {
        return;
    };
    let palette = palette(state);
    let popup = centered_rect(
        62.min(area.width.saturating_sub(2)),
        10.min(area.height.saturating_sub(2)),
        area,
    );
    frame.render_widget(Clear, popup);
    let block = crate::tui::overlay::standard_block(" Delete scratch entry ", palette.warning);
    let inner = block.inner(popup);
    frame.render_widget(block, popup);
    let body = format!(
        "Delete scratch entry {}?\n\n{}   {}{}",
        confirmation.id,
        if confirmation.delete_selected {
            "  Cancel  "
        } else {
            "[ Cancel ]"
        },
        if confirmation.delete_selected {
            "[ Delete ]"
        } else {
            "  Delete  "
        },
        confirmation
            .error
            .as_ref()
            .map_or(String::new(), |error| format!(
                "\n\n{}",
                crate::terminal_text::sanitize_terminal_text(error)
            ))
    );
    frame.render_widget(Paragraph::new(body).wrap(Wrap { trim: false }), inner);
}

fn render_reasoning_picker(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    let Some(picker) = state.reasoning_picker.as_ref() else {
        return;
    };
    let palette = palette(state);
    let width = 54.min(area.width.saturating_sub(2));
    let desired_height = (picker.efforts.len() as u16)
        .saturating_add(7)
        .clamp(10, 16);
    let height = desired_height.min(area.height.saturating_sub(2));
    let popup = centered_rect(width, height, area);
    frame.render_widget(Clear, popup);
    let block = crate::tui::overlay::standard_block(" Reasoning effort ", palette.accent);
    let inner = block.inner(popup);
    frame.render_widget(block, popup);
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(2),
            Constraint::Min(2),
            Constraint::Length(2),
        ])
        .split(inner);
    let model = state.current_model.as_ref().map_or_else(
        || "current model".into(),
        |model| crate::terminal_text::sanitize_terminal_text(&model.display_name),
    );
    frame.render_widget(
        Paragraph::new(format!("Select reasoning for {model}.")),
        chunks[0],
    );
    let items = picker
        .efforts
        .iter()
        .enumerate()
        .map(|(index, effort)| {
            let selected = index == picker.selected_idx;
            let current = if Some(*effort) == state.reasoning_effort {
                "  current"
            } else {
                ""
            };
            let line = format!(
                "{} {:<10}{current}",
                if selected { "▸" } else { " " },
                effort
            );
            let style = if selected {
                Style::default()
                    .fg(palette.accent_foreground)
                    .bg(palette.accent)
            } else if Some(*effort) == state.reasoning_effort {
                Style::default().fg(palette.success)
            } else {
                Style::default()
            };
            ListItem::new(Span::styled(line, style))
        })
        .collect::<Vec<_>>();
    frame.render_widget(List::new(items), chunks[1]);
    frame.render_widget(
        Paragraph::new("Enter select · Esc cancel · ↑↓ navigate")
            .style(Style::default().fg(palette.muted)),
        chunks[2],
    );
}

fn render_route_preset_picker(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    let Some(picker) = state.route_preset_picker.as_ref() else {
        return;
    };
    let palette = palette(state);
    let width = 76.min(area.width.saturating_sub(2));
    let desired_height = (picker.rows.len() as u16).saturating_add(8).clamp(11, 24);
    let height = desired_height.min(area.height.saturating_sub(2));
    let popup = centered_rect(width, height, area);
    frame.render_widget(Clear, popup);
    let block = crate::tui::overlay::standard_block(" Route presets ", palette.accent);
    let inner = block.inner(popup);
    frame.render_widget(block, popup);
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(2),
            Constraint::Min(3),
            Constraint::Length(3),
        ])
        .split(inner);
    frame.render_widget(
        Paragraph::new("Apply provider, model, and reasoning for this process."),
        chunks[0],
    );
    let items = if picker.rows.is_empty() {
        vec![ListItem::new(Span::styled(
            "No route presets configured",
            Style::default().fg(palette.muted),
        ))]
    } else {
        picker
            .rows
            .iter()
            .enumerate()
            .map(|(index, row)| {
                let reasoning = row
                    .preset
                    .reasoning_effort
                    .map_or_else(|| "off".into(), |effort| effort.to_string());
                let line = format!(
                    "{} {}  {}/{} · reasoning {}",
                    if index == picker.selected_idx {
                        "▸"
                    } else {
                        " "
                    },
                    row.name,
                    row.preset.provider,
                    row.preset.model,
                    reasoning
                );
                let style = if index == picker.selected_idx {
                    Style::default()
                        .fg(palette.accent_foreground)
                        .bg(palette.accent)
                } else {
                    Style::default()
                };
                ListItem::new(Span::styled(line, style))
            })
            .collect()
    };
    frame.render_widget(List::new(items), chunks[1]);
    let footer = picker.error.as_deref().map_or_else(
        || "Enter apply · Esc cancel · ↑↓ navigate".into(),
        crate::terminal_text::sanitize_terminal_text,
    );
    frame.render_widget(
        Paragraph::new(footer)
            .style(Style::default().fg(if picker.error.is_some() {
                palette.error
            } else {
                palette.muted
            }))
            .wrap(Wrap { trim: false }),
        chunks[2],
    );
}

fn render_route_preset_overwrite(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    let Some(confirmation) = state.route_preset_overwrite.as_ref() else {
        return;
    };
    let palette = palette(state);
    let width = 70.min(area.width.saturating_sub(2));
    let height = 14.min(area.height.saturating_sub(2));
    let popup = centered_rect(width, height, area);
    frame.render_widget(Clear, popup);
    let block = crate::tui::overlay::standard_block(" Overwrite route preset? ", palette.warning);
    let inner = block.inner(popup);
    frame.render_widget(block, popup);
    let reasoning = confirmation
        .preset
        .reasoning_effort
        .map_or_else(|| "off".into(), |effort| effort.to_string());
    let cancel_style = if confirmation.save_selected {
        Style::default()
    } else {
        Style::default()
            .fg(palette.accent_foreground)
            .bg(palette.accent)
    };
    let save_style = if confirmation.save_selected {
        Style::default()
            .fg(palette.accent_foreground)
            .bg(palette.accent)
    } else {
        Style::default()
    };
    let footer = if confirmation.busy {
        "Saving… controls locked".into()
    } else if let Some(error) = confirmation.error.as_deref() {
        crate::terminal_text::sanitize_terminal_text(error)
    } else {
        "Enter choose · ←→ toggle · Esc cancel".into()
    };
    frame.render_widget(
        Paragraph::new(vec![
            Line::from("Replace the existing named route preset?"),
            Line::from(""),
            Line::from(format!("Name: {}", confirmation.name)),
            Line::from(format!(
                "Route: {}/{}",
                confirmation.preset.provider, confirmation.preset.model
            )),
            Line::from(format!("Reasoning: {reasoning}")),
            Line::from(""),
            Line::from(vec![
                Span::styled(" Cancel ", cancel_style),
                Span::raw("   "),
                Span::styled(" Save ", save_style),
            ]),
            Line::from(""),
            Line::styled(
                footer,
                Style::default().fg(if confirmation.error.is_some() {
                    palette.error
                } else {
                    palette.muted
                }),
            ),
        ])
        .wrap(Wrap { trim: false }),
        inner,
    );
}

fn render_statusline_manager(frame: &mut ratatui::Frame, area: Rect, state: &AppState) {
    let Some(manager) = state.statusline_manager.as_ref() else {
        return;
    };
    let palette = palette(state);
    let width = 78.min(area.width.saturating_sub(2));
    let height = 25.min(area.height.saturating_sub(2));
    let popup = centered_rect(width, height, area);
    frame.render_widget(Clear, popup);
    let block = crate::tui::overlay::standard_block(" Statusline ", palette.accent);
    let inner = block.inner(popup);
    frame.render_widget(block, popup);
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(1),
            Constraint::Length(4),
        ])
        .split(inner);
    let custom = if !manager.custom_configured {
        "not configured"
    } else if manager.custom_enabled {
        "enabled"
    } else {
        "disabled"
    };
    let command_status = if manager.testing || state.status_command.running {
        "testing…".to_string()
    } else if let Some(error) = state.status_command.error.as_deref() {
        crate::terminal_text::sanitize_terminal_text(error)
    } else if let Some(output) = state.status_command.output.as_deref() {
        format!(
            "last: {}",
            truncate(
                &crate::terminal_text::sanitize_terminal_text(output),
                chunks[0].width.saturating_sub(6) as usize,
            )
        )
    } else {
        "not run".into()
    };
    frame.render_widget(
        Paragraph::new(vec![
            Line::from(format!(
                "Custom status: {custom} · refresh {}s",
                manager.refresh_secs
            )),
            Line::from(Span::styled(
                command_status,
                Style::default().fg(palette.muted),
            )),
            Line::from(Span::styled(
                "The configured command text is never shown here.",
                Style::default().fg(palette.muted),
            )),
        ]),
        chunks[0],
    );

    let items = crate::ui_settings::StatusField::ALL
        .iter()
        .enumerate()
        .map(|(index, field)| {
            let position = manager.fields.iter().position(|current| current == field);
            let marker =
                position.map_or_else(|| "off".into(), |position| format!("{:>2}", position + 1));
            let line = format!(" [{marker}] {}", field.label());
            let style = if index == manager.selected_idx {
                Style::default()
                    .fg(palette.accent_foreground)
                    .bg(palette.accent)
            } else if position.is_some() {
                Style::default().fg(palette.success)
            } else {
                Style::default().fg(palette.muted)
            };
            ListItem::new(Span::styled(line, style))
        })
        .collect::<Vec<_>>();
    frame.render_widget(List::new(items), chunks[1]);

    let mut footer = if manager.busy {
        "Saving… controls locked".to_string()
    } else if inner.width < 66 {
        "Space toggle · ⇧↑↓ reorder · e custom\n⇧T test · Enter save · Esc cancel".into()
    } else {
        "Space toggle · Shift+↑/↓ reorder · e enable custom\nShift+T test · Enter save · Esc cancel"
            .into()
    };
    if let Some(error) = &manager.error {
        footer.push('\n');
        footer.push_str(&crate::terminal_text::sanitize_terminal_text(error));
    } else if let Some(notice) = &manager.notice {
        footer.push('\n');
        footer.push_str(&crate::terminal_text::sanitize_terminal_text(notice));
    } else if !state.run_capabilities.config_writes {
        footer.push_str("\nBare profile: preview only; persistent changes disabled");
    }
    frame.render_widget(
        Paragraph::new(footer).style(Style::default().fg(if manager.error.is_some() {
            palette.error
        } else {
            palette.muted
        })),
        chunks[2],
    );
}

#[cfg(test)]
mod folded_transcript_tests {
    use super::*;

    fn call(id: &str, name: &str) -> ToolCall {
        ToolCall {
            observation: None,
            output_source: None,
            id: id.into(),
            name: name.into(),
            arguments: "{}".into(),
            arguments_retrieved_spans: Vec::new(),
            status: crate::app::ToolStatus::Done,
            output: Some("ok".into()),
            started_at: None,
        }
    }

    fn message(role: Role, content: &str, tools: Option<Vec<ToolCall>>) -> crate::app::Message {
        crate::app::Message {
            retrieved_spans: Some(Vec::new()),
            role,
            content: content.into(),
            tool_calls: tools,
            thinking: None,
            response_items: Vec::new(),
            timestamp: chrono::Utc::now(),
        }
    }

    #[test]
    fn renderer_folds_a_tool_run_and_pins_the_user_prompt() {
        let mut state = crate::tui::test_support::test_state();
        state
            .messages
            .push(message(Role::User, "first prompt", None));
        state.messages.push(message(
            Role::Assistant,
            "",
            Some(vec![
                call("read-1", "read_file"),
                call("read-2", "read_file"),
                call("search-1", "grep"),
                call("edit-1", "edit_file"),
            ]),
        ));
        state
            .messages
            .push(message(Role::User, "second prompt", None));
        let folded = privacy_safe_transcript_text(&state, 80);
        assert!(folded.contains("Explored"), "{folded}");
        assert!(folded.contains("edit_file"), "{folded}");
        assert!(!folded.contains("Read file"), "{folded}");
        if let Some(key) = crate::app::TranscriptBlockKey::tool_calls("read-1") {
            state.expanded_blocks.push(key);
        }
        let expanded = privacy_safe_transcript_text(&state, 80);
        assert!(expanded.contains("ok"), "{expanded}");
        let (offset, pinned) = pinned_prompt_text(&state, 80, 0, None).unwrap();
        assert_eq!(offset, 0);
        assert!(pinned.contains("first prompt"), "{pinned}");
        let content = conversation_content(&state, 80, false, false, None);
        let next = content.user_prompt_cards[1].first_line as u32;
        let displaced = pinned_prompt_text(&state, 80, next.saturating_sub(1), None).unwrap();
        assert!(
            displaced.0 < 0,
            "viewport {} should slide the {}-line card, offset {}",
            next.saturating_sub(1),
            content.user_prompt_cards[0].height,
            displaced.0
        );
        assert!(displaced.1.contains("first prompt"), "{}", displaced.1);
        let later = pinned_prompt_text(&state, 80, 10_000, None).unwrap();
        assert!(later.1.contains("second prompt"), "{}", later.1);

        let mut scrolled = crate::tui::test_support::test_state();
        scrolled
            .messages
            .push(message(Role::User, "PIN_FIRST_PROMPT", None));
        scrolled
            .messages
            .push(message(Role::Assistant, &"filler\n".repeat(40), None));
        scrolled
            .messages
            .push(message(Role::User, "PIN_LATER_PROMPT", None));
        scrolled
            .messages
            .push(message(Role::Assistant, &"tail-line\n".repeat(40), None));
        let backend = ratatui::backend::TestBackend::new(60, 8);
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| {
                render_conversation(frame, frame.area(), &scrolled, true);
            })
            .unwrap();
        let buffer = terminal.backend().buffer().clone();
        let top = (0..3)
            .map(|y| {
                (0..buffer.area.width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            top.contains("PIN_LATER_PROMPT"),
            "pinned prompt was not painted:\n{top}"
        );
        assert!(!top.contains("tail-line"), "{top}");
    }
}

#[cfg(test)]
mod orc290_render_tests {
    use super::*;
    #[test]
    fn orc290_approval_shows_final_contents_without_internal_ticket() {
        let approval = crate::app::PendingApproval { tool_name: "write_file".into(), tool_id: "call".into(), tool_args: serde_json::json!({"path":"sample.rs","content":"raw","_ca_edit_token":"private-ticket","_ca_edit_preview":"FORMATTED\n"}).to_string(), network_requested: false, email_preview: None, email_draft_ref: None };
        let lines = approval_argument_lines(&approval, &standalone_palette(), 80, usize::MAX)
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(!lines.contains("final edit contents"));
        assert!(lines.contains("raw"));
        assert!(!lines.contains("FORMATTED"));
        assert!(!lines.contains("private-ticket"));
        assert!(!lines.contains("_ca_edit"));
    }
}

#[cfg(test)]
mod agy295_inline_render_tests {
    use super::*;

    #[test]
    fn agy295_inline_editor_wraps_unicode_and_keeps_cursor_visible() {
        for width in [60, 100] {
            let state = crate::tui::test_support::test_state();
            let approval = crate::app::PendingApproval {
                tool_name: "run_command".into(),
                tool_args: serde_json::json!({"command": format!("printf '{}\\n'\n{}\nprintf tail", "界".repeat(80), "echo row\n".repeat(16))}).to_string(),
                tool_id: "render-amend".into(),
                network_requested: false,
                email_preview: None,
                email_draft_ref: None,
            };
            let mut editor = crate::approval_amend::CommandEditor::new(&approval).unwrap();
            let theme = palette(&state);
            for cursor in [0, editor.text.len()] {
                editor.cursor = cursor;
                let lines = inline_command_editor_lines(&editor, width, &theme);
                assert!(lines.iter().all(|line| line.width() <= usize::from(width)));
                assert!(lines.iter().any(|line| line
                    .spans
                    .iter()
                    .any(|span| span.style.bg == Some(theme.text))));
                assert!(lines.len() <= 12);
                if cursor == editor.text.len() {
                    assert!(lines
                        .iter()
                        .any(|line| line.to_string().contains("printf tail")));
                }
            }
        }
    }
}

#[cfg(test)]
mod syntax_theme_tests {
    use super::*;

    fn fence_color(state: &AppState, source: &str, needle: &str) -> Vec<ratatui::style::Color> {
        render_safe_markdown(source, 80, false, palette(state), true)
            .into_iter()
            .filter(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect::<String>()
                    .contains(needle)
            })
            .flat_map(|line| line.spans)
            .filter(|span| {
                let content = span.content.as_ref();
                !content.is_empty()
                    && !content
                        .chars()
                        .any(|ch| matches!(ch, '│' | '┌' | '└' | '─'))
            })
            .filter_map(|span| span.style.fg)
            .collect()
    }

    #[test]
    fn syntax_highlight_follows_the_palette_override_and_no_color() {
        let _color = ForceColorGuard::new();
        let rust = "```rust\nfn ready() {}\n```\n";
        let diff = "```diff\n-old\n+new\n```\n";
        let mut state = crate::tui::test_support::test_state();
        assert_eq!(palette(&state).syntax_theme, Some("base16-ocean.dark"));
        let default_fn = fence_color(&state, rust, "fn");
        let default_added = fence_color(&state, diff, "+new");

        state.ui_theme = crate::ui_settings::UiTheme::Amber;
        assert_eq!(palette(&state).syntax_theme, Some("base16-mocha.dark"));
        assert_ne!(default_fn, fence_color(&state, rust, "fn"));
        assert_ne!(default_added, fence_color(&state, diff, "+new"));

        state.ui_theme = crate::ui_settings::UiTheme::Mono;
        state.code_theme = Some("InspiredGitHub".into());
        assert_eq!(palette(&state).syntax_theme, None);
        let mono = palette(&state);
        assert_eq!(fence_color(&state, rust, "fn"), vec![mono.text]);
        assert_eq!(fence_color(&state, diff, "+new"), vec![mono.text]);
        assert_eq!(fence_color(&state, diff, "-old"), vec![mono.text]);

        state.ui_theme = crate::ui_settings::UiTheme::Ocean;
        state.code_theme = Some("not-a-theme".into());
        assert_eq!(palette(&state).syntax_theme, Some("base16-ocean.dark"));
        state.code_theme = Some(" InspiredGitHub ".into());
        assert_eq!(palette(&state).syntax_theme, Some("InspiredGitHub"));

        state.code_theme = None;
        state.terminal_appearance = Some(crate::terminal_awareness::TerminalAppearance::Light);
        assert_eq!(
            palette(&state).syntax_theme,
            Some(crate::markdown::LIGHT_AUTO_SYNTAX_THEME)
        );
        assert_ne!(default_fn, fence_color(&state, rust, "fn"));
        state.code_theme = Some("Solarized (light)".into());
        assert_eq!(palette(&state).syntax_theme, Some("Solarized (light)"));

        drop(_color);
        let _no_color = ForceColorGuard::no_color();
        assert_eq!(palette(&state).syntax_theme, None);
        let mono = palette(&state);
        assert_eq!(fence_color(&state, rust, "fn"), vec![mono.text]);
        assert_eq!(fence_color(&state, diff, "+new"), vec![mono.text]);
    }
}

#[cfg(test)]
mod diff_highlight_tests {
    use super::*;

    fn theme_for(theme: crate::ui_settings::UiTheme, no_color: bool) -> ThemePalette {
        let _color = if no_color {
            ForceColorGuard::no_color()
        } else {
            ForceColorGuard::new()
        };
        let mut state = crate::tui::test_support::test_state();
        state.ui_theme = theme;
        palette(&state)
    }

    fn line_text(line: &Line<'_>) -> String {
        line.spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect()
    }

    fn span_with<'a>(line: &'a Line<'a>, needle: &str) -> &'a Span<'a> {
        line.spans
            .iter()
            .find(|span| span.content.contains(needle))
            .unwrap_or_else(|| panic!("missing {needle} in {}", line_text(line)))
    }

    fn paint<'a>(lines: &'a [&'a str], theme: &ThemePalette) -> Vec<Line<'static>> {
        paint_inline_diff(lines, 120, theme)
    }

    #[test]
    fn modified_pair_washes_the_line_and_bolds_the_changed_word() {
        let theme = theme_for(crate::ui_settings::UiTheme::Default, false);
        let lines = paint(
            &[
                "--- a/src/lib.rs",
                "+++ b/src/lib.rs",
                "@@ -1,3 +1,4 @@",
                " context",
                "-let value = old_name;",
                "+let value = new_name;",
                " kept",
                "+only added",
            ],
            &theme,
        );
        let delete = &lines[4];
        let insert = &lines[5];
        let old_word = span_with(delete, "old_name");
        let new_word = span_with(insert, "new_name");
        let kept_word = span_with(delete, "value");
        assert_eq!(kept_word.style.bg, Some(theme.diff_delete_bg));
        assert!(!kept_word.style.add_modifier.contains(Modifier::BOLD));
        assert_eq!(old_word.style.fg, Some(theme.diff_delete_fg));
        assert_ne!(old_word.style.bg, Some(theme.diff_delete_bg));
        assert!(old_word.style.add_modifier.contains(Modifier::BOLD));
        assert_eq!(new_word.style.fg, Some(theme.diff_insert_fg));
        assert_ne!(new_word.style.bg, Some(theme.diff_insert_bg));
        assert!(new_word.style.add_modifier.contains(Modifier::BOLD));
        assert_eq!(span_with(delete, "-").style.bg, Some(theme.diff_delete_bg));
        assert!(!span_with(delete, "-")
            .style
            .add_modifier
            .contains(Modifier::BOLD));
        assert!(span_with(&lines[0], "---").style.bg.is_none());
        assert!(span_with(&lines[2], "@@").style.bg.is_none());
        assert!(span_with(&lines[3], "context").style.bg.is_none());
        assert_eq!(span_with(&lines[6], "kept").style.fg, Some(theme.text));
        let added = span_with(&lines[7], "only");
        assert_eq!(added.style.bg, Some(theme.diff_insert_bg));
        assert!(!added.style.add_modifier.contains(Modifier::BOLD));
        assert_eq!(line_text(delete), "-let value = old_name;");
        assert_eq!(line_text(insert), "+let value = new_name;");
    }

    #[test]
    fn one_word_replacement_highlights_the_body_and_keeps_the_prefix() {
        let theme = theme_for(crate::ui_settings::UiTheme::Default, false);
        let lines = paint(&["-old", "+new"], &theme);
        assert_eq!(
            span_with(&lines[0], "-").style.bg,
            Some(theme.diff_delete_bg)
        );
        assert!(span_with(&lines[0], "old")
            .style
            .add_modifier
            .contains(Modifier::BOLD));
        assert_ne!(
            span_with(&lines[0], "old").style.bg,
            span_with(&lines[0], "-").style.bg
        );
        assert!(span_with(&lines[1], "new")
            .style
            .add_modifier
            .contains(Modifier::BOLD));
    }

    #[test]
    fn unequal_change_groups_pair_only_similar_lines() {
        let theme = theme_for(crate::ui_settings::UiTheme::Ocean, false);
        let lines = paint(
            &[
                "-let value = old_name;",
                "-removed entirely",
                "+let value = new_name;",
            ],
            &theme,
        );
        assert!(span_with(&lines[0], "old_name")
            .style
            .add_modifier
            .contains(Modifier::BOLD));
        assert!(!span_with(&lines[1], "removed")
            .style
            .add_modifier
            .contains(Modifier::BOLD));
        assert_eq!(
            span_with(&lines[1], "removed").style.bg,
            Some(theme.diff_delete_bg)
        );
        assert!(span_with(&lines[2], "new_name")
            .style
            .add_modifier
            .contains(Modifier::BOLD));
    }

    #[test]
    fn identical_pair_keeps_the_line_wash_without_a_word_mark() {
        let theme = theme_for(crate::ui_settings::UiTheme::Amber, false);
        let lines = paint(&["-same line", "+same line"], &theme);
        assert_eq!(lines[0].spans.len(), 1);
        assert_eq!(lines[0].spans[0].style.bg, Some(theme.diff_delete_bg));
        assert!(!lines[0].spans[0]
            .style
            .add_modifier
            .contains(Modifier::BOLD));
        assert_eq!(lines[1].spans[0].style.bg, Some(theme.diff_insert_bg));
    }

    #[test]
    fn mono_and_no_color_keep_prefixes_without_a_wash() {
        for theme in [
            theme_for(crate::ui_settings::UiTheme::Mono, false),
            theme_for(crate::ui_settings::UiTheme::Default, true),
        ] {
            assert_eq!(theme.diff_insert_bg, Color::Reset);
            assert_eq!(theme.diff_delete_bg, Color::Reset);
            let lines = paint(
                &[
                    "-let value = old_name;",
                    "+let value = new_name;",
                    "+only added",
                ],
                &theme,
            );
            for line in &lines {
                assert_eq!(line.spans.len(), 1, "{}", line_text(line));
                assert!(line.spans[0].style.bg.is_none(), "{}", line_text(line));
                assert!(!line.spans[0].style.add_modifier.contains(Modifier::BOLD));
            }
            assert_eq!(line_text(&lines[0]), "-let value = old_name;");
            assert_eq!(lines[0].spans[0].style.fg, Some(Color::LightRed));
            assert_eq!(lines[1].spans[0].style.fg, Some(Color::White));
        }
    }

    #[test]
    fn truncation_keeps_the_existing_character_budget() {
        let theme = theme_for(crate::ui_settings::UiTheme::Default, false);
        let line = format!("+{}", "word ".repeat(40));
        let painted = paint_inline_diff(&[line.as_str()], 20, &theme);
        let text = line_text(&painted[0]);
        assert_eq!(text.chars().count(), 20);
        assert!(text.ends_with('…'));
        assert!(text.starts_with("+word"));
    }

    #[test]
    fn approval_cards_paint_edit_and_patch_diffs() {
        let theme = theme_for(crate::ui_settings::UiTheme::RosePine, false);
        let edit = crate::app::PendingApproval {
            tool_name: "search_replace".into(),
            tool_id: "call".into(),
            tool_args: serde_json::json!({
                "file_path": "src/lib.rs",
                "old_string": "let value = old_name;",
                "new_string": "let value = new_name;"
            })
            .to_string(),
            network_requested: false,
            email_preview: None,
            email_draft_ref: None,
        };
        let lines = approval_argument_lines(&edit, &theme, 80, 8);
        let text = lines.iter().map(line_text).collect::<Vec<_>>().join("\n");
        assert!(text.contains("@@ src/lib.rs @@"), "{text}");
        assert!(text.contains("-let value = old_name;"), "{text}");
        assert!(!text.contains("old_string"), "{text}");
        let delete = lines
            .iter()
            .find(|line| line_text(line).contains("old_name"))
            .unwrap();
        assert!(span_with(delete, "old_name")
            .style
            .add_modifier
            .contains(Modifier::BOLD));
        assert_eq!(
            span_with(delete, "value").style.bg,
            Some(theme.diff_delete_bg)
        );

        let patch = crate::app::PendingApproval {
            tool_name: "apply_patch".into(),
            tool_id: "call".into(),
            tool_args: serde_json::json!({
                "path": "src/lib.rs",
                "patch": "@@ -1 +1 @@\n-beta\n+gamma"
            })
            .to_string(),
            network_requested: false,
            email_preview: None,
            email_draft_ref: None,
        };
        let patch_lines = approval_argument_lines(&patch, &theme, 80, 8);
        let patch_text = patch_lines
            .iter()
            .map(line_text)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(patch_text.contains("-beta"), "{patch_text}");
        assert!(patch_text.contains("+gamma"), "{patch_text}");
        let gamma = patch_lines
            .iter()
            .find(|line| line_text(line).contains("gamma"))
            .unwrap();
        assert!(span_with(gamma, "gamma")
            .style
            .add_modifier
            .contains(Modifier::BOLD));

        let path_only = crate::app::PendingApproval {
            tool_name: "edit_file".into(),
            tool_id: "call".into(),
            tool_args: r#"{"path":"src/bar.rs"}"#.into(),
            network_requested: false,
            email_preview: None,
            email_draft_ref: None,
        };
        let plain = approval_argument_lines(&path_only, &theme, 80, 3);
        let plain_text = plain.iter().map(line_text).collect::<Vec<_>>().join("\n");
        assert!(plain_text.contains("src/bar.rs"), "{plain_text}");
        assert!(!plain_text.contains("@@"), "{plain_text}");
    }
}

#[cfg(test)]
mod catppuccin_palette_tests {
    use super::*;

    const MOCHA: [(u8, u8, u8); 26] = [
        (245, 224, 220),
        (242, 205, 205),
        (245, 194, 231),
        (203, 166, 247),
        (243, 139, 168),
        (235, 160, 172),
        (250, 179, 135),
        (249, 226, 175),
        (166, 227, 161),
        (148, 226, 213),
        (137, 220, 235),
        (116, 199, 236),
        (137, 180, 250),
        (180, 190, 254),
        (205, 214, 244),
        (186, 194, 222),
        (166, 173, 200),
        (147, 153, 178),
        (127, 132, 156),
        (108, 112, 134),
        (88, 91, 112),
        (69, 71, 90),
        (49, 50, 68),
        (30, 30, 46),
        (24, 24, 37),
        (17, 17, 27),
    ];

    const LATTE: [(u8, u8, u8); 26] = [
        (220, 138, 120),
        (221, 120, 120),
        (234, 118, 203),
        (136, 57, 239),
        (210, 15, 57),
        (230, 69, 83),
        (254, 100, 11),
        (223, 142, 29),
        (64, 160, 43),
        (23, 146, 153),
        (4, 165, 229),
        (32, 159, 181),
        (30, 102, 245),
        (114, 135, 253),
        (76, 79, 105),
        (92, 95, 119),
        (108, 111, 133),
        (124, 127, 147),
        (140, 143, 161),
        (156, 160, 176),
        (172, 176, 190),
        (188, 192, 204),
        (204, 208, 218),
        (239, 241, 245),
        (230, 233, 239),
        (220, 224, 232),
    ];

    fn rgb_of(color: Color) -> (u8, u8, u8) {
        match color {
            Color::Rgb(red, green, blue) => (red, green, blue),
            other => panic!("catppuccin slot is not an rgb palette color: {other:?}"),
        }
    }

    fn slots(palette: &ThemePalette) -> [(&'static str, (u8, u8, u8)); 46] {
        [
            ("accent", rgb_of(palette.accent)),
            ("heading", rgb_of(palette.heading)),
            ("heading_text", rgb_of(palette.heading_text)),
            ("link", rgb_of(palette.link)),
            ("plan", rgb_of(palette.plan)),
            ("text", rgb_of(palette.text)),
            ("accent_foreground", rgb_of(palette.accent_foreground)),
            (
                "title_hint_background",
                rgb_of(palette.title_hint_background),
            ),
            ("surface", rgb_of(palette.surface)),
            ("code_background", rgb_of(palette.code_background)),
            ("border", rgb_of(palette.border)),
            ("muted", rgb_of(palette.muted)),
            ("strong", rgb_of(palette.strong)),
            ("warning", rgb_of(palette.warning)),
            ("error", rgb_of(palette.error)),
            ("success", rgb_of(palette.success)),
            ("diff_insert_fg", rgb_of(palette.diff_insert_fg)),
            ("diff_insert_bg", rgb_of(palette.diff_insert_bg)),
            ("diff_delete_fg", rgb_of(palette.diff_delete_fg)),
            ("diff_delete_bg", rgb_of(palette.diff_delete_bg)),
            ("diff_hunk_fg", rgb_of(palette.diff_hunk_fg)),
            ("diff_file_header_fg", rgb_of(palette.diff_file_header_fg)),
            ("paste_fg", rgb_of(palette.paste_fg)),
            ("paste_bg", rgb_of(palette.paste_bg)),
            ("md_h1", rgb_of(palette.md_h1)),
            ("md_h2", rgb_of(palette.md_h2)),
            ("md_h3", rgb_of(palette.md_h3)),
            ("md_h4", rgb_of(palette.md_h4)),
            ("md_h5", rgb_of(palette.md_h5)),
            ("md_h6", rgb_of(palette.md_h6)),
            ("state_needs_input", rgb_of(palette.state_needs_input)),
            ("state_completed", rgb_of(palette.state_completed)),
            ("state_failed", rgb_of(palette.state_failed)),
            ("state_blocked", rgb_of(palette.state_blocked)),
            ("state_idle", rgb_of(palette.state_idle)),
            ("state_working", rgb_of(palette.state_working)),
            ("scrollbar_fg", rgb_of(palette.scrollbar_fg)),
            ("scrollbar_bg", rgb_of(palette.scrollbar_bg)),
            ("selection_border", rgb_of(palette.selection_border)),
            ("hover_border", rgb_of(palette.hover_border)),
            ("approval_pending", rgb_of(palette.approval_pending)),
            ("approval_accept", rgb_of(palette.approval_accept)),
            ("approval_deny", rgb_of(palette.approval_deny)),
            ("banner_fg", rgb_of(palette.banner_fg)),
            ("banner_bg", rgb_of(palette.banner_bg)),
            ("tool_frame", rgb_of(palette.tool_frame)),
        ]
    }

    fn assert_official(name: &str, palette: &ThemePalette, official: &[(u8, u8, u8)]) {
        assert_eq!(official.len(), 26, "{name}");
        for (field, rgb) in slots(palette) {
            assert!(
                official.contains(&rgb),
                "{name} {field} {rgb:?} is outside the official Catppuccin palette"
            );
        }
        assert_ne!(palette.diff_insert_bg, palette.diff_delete_bg, "{name}");
        assert_ne!(palette.diff_insert_fg, palette.diff_insert_bg, "{name}");
        assert_ne!(palette.diff_delete_fg, palette.diff_delete_bg, "{name}");
    }

    #[test]
    fn catppuccin_palettes_use_official_colors() {
        let mocha = catppuccin_mocha_palette();
        let latte = catppuccin_latte_palette();
        assert_official("mocha", &mocha, &MOCHA);
        assert_official("latte", &latte, &LATTE);
        assert_ne!(mocha, latte);
        assert_eq!(mocha.surface, Color::Rgb(30, 30, 46));
        assert_eq!(mocha.accent, Color::Rgb(203, 166, 247));
        assert_eq!(mocha.text, Color::Rgb(205, 214, 244));
        assert_eq!(mocha.diff_insert_fg, Color::Rgb(166, 227, 161));
        assert_eq!(mocha.diff_insert_bg, Color::Rgb(49, 50, 68));
        assert_eq!(mocha.diff_delete_fg, Color::Rgb(243, 139, 168));
        assert_eq!(mocha.diff_delete_bg, Color::Rgb(69, 71, 90));
        assert_eq!(latte.surface, Color::Rgb(239, 241, 245));
        assert_eq!(latte.accent, Color::Rgb(136, 57, 239));
        assert_eq!(latte.text, Color::Rgb(76, 79, 105));
        assert_eq!(latte.diff_insert_fg, Color::Rgb(64, 160, 43));
        assert_eq!(latte.diff_insert_bg, Color::Rgb(204, 208, 218));
        assert_eq!(latte.diff_delete_fg, Color::Rgb(210, 15, 57));
        assert_eq!(latte.diff_delete_bg, Color::Rgb(188, 192, 204));

        let mut mocha_state = crate::tui::test_support::test_state();
        mocha_state.ui_theme = crate::ui_settings::UiTheme::CatppuccinMocha;
        mocha_state.terminal_appearance = None;
        assert_eq!(palette(&mocha_state), mocha);
        let mut latte_state = crate::tui::test_support::test_state();
        latte_state.ui_theme = crate::ui_settings::UiTheme::CatppuccinLatte;
        latte_state.terminal_appearance = None;
        assert_eq!(palette(&latte_state), latte);

        let mut preview = crate::tui::test_support::test_state();
        preview.ui_theme = crate::ui_settings::UiTheme::Default;
        preview.terminal_theme_auto = true;
        preview.terminal_appearance = Some(crate::terminal_awareness::TerminalAppearance::Light);
        preview.theme_manager = Some(crate::app::ThemeManagerState {
            saved_theme: crate::ui_settings::ThemeChoice::Builtin(
                crate::ui_settings::UiTheme::CatppuccinMocha,
            ),
            selected_idx: 0,
            filter: "latte".into(),
            busy: false,
            notice: None,
            error: None,
        });
        assert_eq!(palette(&preview), latte);

        insta::assert_debug_snapshot!("catppuccin_mocha_palette", mocha);
        insta::assert_debug_snapshot!("catppuccin_latte_palette", latte);
    }
}

#[cfg(test)]
mod production_no_color_tests {
    use super::*;

    static PRODUCTION_COLOR_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    struct RestoreNoColor(Option<std::ffi::OsString>);

    impl RestoreNoColor {
        fn capture() -> Self {
            Self(std::env::var_os("NO_COLOR"))
        }
    }

    impl Drop for RestoreNoColor {
        fn drop(&mut self) {
            match self.0.take() {
                Some(value) => std::env::set_var("NO_COLOR", value),
                None => std::env::remove_var("NO_COLOR"),
            }
        }
    }

    #[test]
    fn production_no_color_env_disables_palette_color() {
        let _lock = PRODUCTION_COLOR_ENV_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let _restore = RestoreNoColor::capture();
        let _env = ForceColorGuard::production_env();
        let mut state = crate::tui::test_support::test_state();
        state.ui_theme = crate::ui_settings::UiTheme::CatppuccinMocha;
        state.terminal_appearance = None;

        std::env::remove_var("NO_COLOR");
        assert!(!no_color_from_env());
        let colorful = palette(&state);
        assert_eq!(colorful.surface, Color::Rgb(30, 30, 46));
        assert_eq!(colorful.accent, Color::Rgb(203, 166, 247));

        std::env::set_var("NO_COLOR", "1");
        assert!(no_color_from_env());
        let mono = palette(&state);
        assert_eq!(mono, mono_palette());
        assert_ne!(mono, colorful);
    }
}

#[cfg(test)]
mod pinned_prompt_cache_tests {
    use super::*;

    fn prompt_state() -> AppState {
        let mut state = crate::tui::test_support::test_state();
        let now = chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap();
        state.messages.push(crate::app::Message {
            retrieved_spans: Some(Vec::new()),
            role: Role::User,
            content: "PINNED_PROMPT_CACHE_MARKER".into(),
            tool_calls: None,
            thinking: None,
            timestamp: now,
            response_items: Vec::new(),
        });
        state.messages.push(crate::app::Message {
            retrieved_spans: Some(Vec::new()),
            role: Role::Assistant,
            content: "## Notes\n\n```rust\nfn cached() {}\n```\n".into(),
            tool_calls: None,
            thinking: None,
            timestamp: now + chrono::Duration::seconds(1),
            response_items: Vec::new(),
        });
        state
    }

    #[test]
    fn pinned_prompt_reuses_cached_conversation_content() {
        let state = prompt_state();
        let first = pinned_prompt_text(&state, 80, 10_000, None).expect("prompt");
        assert!(
            first.1.contains("PINNED_PROMPT_CACHE_MARKER"),
            "{}",
            first.1
        );
        let builds = state.transcript_cache.pinned_builds();
        let second = pinned_prompt_text(&state, 80, 10_000, None).expect("prompt");
        assert_eq!(first, second);
        assert_eq!(state.transcript_cache.pinned_builds(), builds);
    }

    #[test]
    fn pinned_prompt_rebuilds_after_transcript_invalidate() {
        let mut state = prompt_state();
        let first = pinned_prompt_text(&state, 80, 10_000, None).expect("prompt");
        let builds = state.transcript_cache.pinned_builds();
        state.messages[0].content = "PINNED_PROMPT_UPDATED_MARKER".into();
        state.transcript_cache.invalidate();
        let updated = pinned_prompt_text(&state, 80, 10_000, None).expect("prompt");
        assert!(
            first.1.contains("PINNED_PROMPT_CACHE_MARKER"),
            "{}",
            first.1
        );
        assert!(
            updated.1.contains("PINNED_PROMPT_UPDATED_MARKER"),
            "{}",
            updated.1
        );
        assert_eq!(state.transcript_cache.pinned_builds(), builds + 1);
    }
}

#[cfg(test)]
mod long_transcript_frame_timing_tests {
    use super::*;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;
    use std::time::Instant;

    fn markdown_body(index: usize) -> String {
        format!(
            "## Step {index}\n\nInspected `src/module_{index}.rs` and compared the helper.\n\n```rust\nfn helper_{index}(value: u32) -> u32 {{\n    value.saturating_add({index})\n}}\n```\n\nSee [docs](https://example.com/step/{index}) for the remaining notes.\n"
        )
    }

    fn tool_call(index: usize) -> ToolCall {
        ToolCall {
            observation: None,
            output_source: None,
            id: format!("call-{index}"),
            name: if index % 3 == 0 {
                "read_file".into()
            } else if index % 3 == 1 {
                "search_files".into()
            } else {
                "run_command".into()
            },
            arguments: if index % 3 == 2 {
                format!(r#"{{"command":"cargo test helper_{index}"}}"#)
            } else {
                format!(r#"{{"path":"src/module_{index}.rs"}}"#)
            },
            arguments_retrieved_spans: Vec::new(),
            status: ToolStatus::Done,
            output: Some(format!(
                "ok {index}\nline two of the tool card\n```text\nresult {index}\n```"
            )),
            started_at: None,
        }
    }

    fn long_transcript_state() -> AppState {
        let mut state = crate::tui::test_support::test_state();
        let now = chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap();
        state.agent_activity_now = now + chrono::Duration::seconds(90);
        let turn_id = uuid::Uuid::from_u128(42);
        for index in 0..80 {
            let stamp = now + chrono::Duration::seconds(index as i64 * 2);
            state.messages.push(crate::app::Message {
                retrieved_spans: Some(Vec::new()),
                role: Role::User,
                content: format!("Please inspect module {index} and keep the notes."),
                tool_calls: None,
                thinking: None,
                timestamp: stamp,
                response_items: Vec::new(),
            });
            state.messages.push(crate::app::Message {
                retrieved_spans: Some(Vec::new()),
                role: Role::Assistant,
                content: markdown_body(index),
                tool_calls: Some(vec![tool_call(index)]),
                thinking: Some(format!("Need to read module {index} before answering.")),
                timestamp: stamp + chrono::Duration::seconds(1),
                response_items: Vec::new(),
            });
            state
                .transcript_annotations
                .push(crate::app::TranscriptMessageAnnotation {
                    message_timestamp: stamp + chrono::Duration::seconds(1),
                    turn_id,
                    reasoning_duration_ms: Some(1_200),
                    provider: Some("fixture".into()),
                    model: Some("fixture-model".into()),
                    total_turn_duration_ms: Some(2_400),
                    terminal_outcome: None,
                });
        }
        state.live_agent_activity = (0..200)
            .map(|index| {
                std::sync::Arc::new(crate::agent::subagent::AgentActivitySnapshot {
                    id: crate::agent::subagent::AgentId(uuid::Uuid::from_u128(index as u128 + 1)),
                    parent_turn: turn_id,
                    parent: None,
                    origin: crate::agent::subagent::AgentRunOrigin::Conversation,
                    purpose: crate::agent::subagent::AgentRunPurpose::Subagent,
                    status: crate::agent::subagent::AgentStatus::Completed,
                    task: format!("inspect helper {index}"),
                    role: Some("Explorer".into()),
                    model: Some("fixture-model".into()),
                    provider: Some("fixture".into()),
                    phase: crate::agent::subagent::AgentExecutionPhase::Finished,
                    current_action: None,
                    created_at: now,
                    updated_at: now + chrono::Duration::seconds(12),
                    result_summary: Some(format!("helper {index} finished")),
                    recent_output: String::new(),
                    events: Vec::new(),
                })
            })
            .collect();
        state
    }

    fn median_us(mut samples: Vec<u128>) -> u128 {
        samples.sort_unstable();
        samples[samples.len() / 2]
    }

    fn time_full_frame(state: &AppState, width: u16, height: u16) -> u128 {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        let started = Instant::now();
        terminal
            .draw(|frame| crate::tui::render::render(frame, state))
            .unwrap();
        started.elapsed().as_micros()
    }

    #[test]
    fn frame_build_with_long_transcript_timing() {
        let state = long_transcript_state();
        let width = 200;
        let height = 60;
        let first = time_full_frame(&state, width, height);
        let mut warm = Vec::new();
        for _ in 0..9 {
            warm.push(time_full_frame(&state, width, height));
        }
        let _ = pinned_prompt_text(&state, width, 400, Some(height));
        let pinned_builds = state.transcript_cache.pinned_builds();
        let pinned_started = Instant::now();
        let pinned = pinned_prompt_text(&state, width, 400, Some(height));
        let pinned_us = pinned_started.elapsed().as_micros();
        assert!(pinned.is_some());
        assert_eq!(state.transcript_cache.pinned_builds(), pinned_builds);
        let frame = crate::tui::test_support::render_to_text(&state, width, height);
        assert!(
            frame.contains("Please inspect module 79"),
            "latest prompt should stay visible:\n{frame}"
        );
        eprintln!(
            "frame_build_long_transcript size=200x60 messages={} activity_rows=200 first_us={} warm_median_us={} pinned_reuse_us={}",
            state.messages.len(),
            first,
            median_us(warm),
            pinned_us
        );
    }
}

#[cfg(test)]
mod transcript_paint_cost_tests {
    use super::*;
    use ratatui::backend::TestBackend;
    use ratatui::buffer::Buffer;
    use ratatui::Terminal;

    fn short_transcript_state() -> AppState {
        let mut state = crate::tui::test_support::test_state();
        state.messages.push(crate::app::Message {
            retrieved_spans: Some(Vec::new()),
            role: crate::app::Role::User,
            content: "paint cost probe".into(),
            tool_calls: None,
            thinking: None,
            timestamp: chrono::DateTime::from_timestamp(0, 0).unwrap(),
            response_items: Vec::new(),
        });
        state.messages.push(crate::app::Message {
            retrieved_spans: Some(Vec::new()),
            role: crate::app::Role::Assistant,
            content: "Short reply for paint timing.".into(),
            tool_calls: None,
            thinking: None,
            timestamp: chrono::DateTime::from_timestamp(1, 0).unwrap(),
            response_items: Vec::new(),
        });
        state
    }

    fn render_conversation_buffer(state: &AppState, width: u16, height: u16) -> Buffer {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| {
                let theme = palette(state);
                frame.render_widget(
                    Block::default().style(painted(theme.text, theme.surface)),
                    frame.area(),
                );
                render_conversation(frame, frame.area(), state, true);
            })
            .unwrap();
        terminal.backend().buffer().clone()
    }

    fn paint_conversation(state: &AppState, width: u16, height: u16) -> std::time::Duration {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| {
                render_conversation(frame, frame.area(), state, true);
            })
            .unwrap();
        let mut elapsed = std::time::Duration::ZERO;
        terminal
            .draw(|frame| {
                let start = std::time::Instant::now();
                render_conversation(frame, frame.area(), state, true);
                elapsed = start.elapsed();
            })
            .unwrap();
        elapsed
    }

    fn median_paint(state: &AppState, width: u16, height: u16) -> std::time::Duration {
        let mut samples = Vec::with_capacity(9);
        for _ in 0..9 {
            samples.push(paint_conversation(state, width, height));
        }
        samples.sort();
        samples[samples.len() / 2]
    }

    fn apply_legacy_transcript_fallback(buffer: &mut Buffer, theme: ThemePalette) {
        for y in buffer.area.top()..buffer.area.bottom() {
            for x in buffer.area.left()..buffer.area.right() {
                let cell = &mut buffer[(x, y)];
                if theme.surface != Color::Reset && cell.bg == Color::Reset {
                    cell.bg = theme.surface;
                }
                if theme.text != Color::Reset && cell.fg == Color::Reset {
                    cell.fg = theme.text;
                }
            }
        }
    }

    fn assert_legacy_fallback_is_noop(state: &AppState) {
        let theme = palette(state);
        let mut buffer = render_conversation_buffer(state, 80, 24);
        let before = buffer.clone();
        apply_legacy_transcript_fallback(&mut buffer, theme);
        assert_eq!(buffer, before);
    }

    #[test]
    fn transcript_theme_fallback_colors_empty_and_plain_cells() {
        let _color = ForceColorGuard::new();
        let state = short_transcript_state();
        let theme = palette(&state);
        let buffer = render_conversation_buffer(&state, 80, 24);
        let mut saw_plain = false;
        let mut saw_surface_empty = false;
        for y in 0..buffer.area.height {
            let row = (0..buffer.area.width)
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>();
            if row.contains("Short reply") {
                saw_plain = true;
            }
            if !row.trim().is_empty() || buffer[(0, y)].bg == theme.title_hint_background {
                continue;
            }
            for x in 0..buffer.area.width {
                let cell = &buffer[(x, y)];
                if theme.surface != Color::Reset {
                    assert_eq!(cell.bg, theme.surface, "empty bg at {x},{y}");
                }
                if theme.text != Color::Reset {
                    assert_eq!(cell.fg, theme.text, "empty fg at {x},{y}");
                }
                saw_surface_empty = true;
            }
        }
        assert!(saw_surface_empty, "expected unused transcript cells");
        assert!(saw_plain, "expected painted transcript text");
        assert_legacy_fallback_is_noop(&state);
    }

    fn assert_blank_row_uses_theme(state: &AppState) {
        let theme = palette(state);
        let buffer = render_conversation_buffer(state, 80, 24);
        let blank = (0..buffer.area.height).find(|y| {
            (0..buffer.area.width).all(|x| buffer[(x, *y)].symbol() == " ")
                && buffer[(0, *y)].bg != theme.title_hint_background
        });
        let y = blank.expect("blank transcript row");
        assert_eq!(buffer[(0, y)].bg, theme.surface);
        assert_eq!(buffer[(0, y)].fg, theme.text);
    }

    #[test]
    fn transcript_theme_fallback_holds_for_light_mono_and_no_color() {
        {
            let _color = ForceColorGuard::new();
            let mut light = short_transcript_state();
            light.terminal_theme_auto = true;
            light.terminal_appearance = Some(crate::terminal_awareness::TerminalAppearance::Light);
            assert_blank_row_uses_theme(&light);
        }
        {
            let _color = ForceColorGuard::new();
            let mut mono = short_transcript_state();
            mono.ui_theme = crate::ui_settings::UiTheme::Mono;
            assert_blank_row_uses_theme(&mono);
        }
        {
            let _no_color = ForceColorGuard::no_color();
            let state = short_transcript_state();
            assert_eq!(palette(&state), mono_palette());
            assert_blank_row_uses_theme(&state);
            assert_legacy_fallback_is_noop(&state);
        }
        {
            let _color = ForceColorGuard::new();
            let mut light = short_transcript_state();
            light.terminal_theme_auto = true;
            light.terminal_appearance = Some(crate::terminal_awareness::TerminalAppearance::Light);
            assert_legacy_fallback_is_noop(&light);
        }
        {
            let _color = ForceColorGuard::new();
            let mut mono = short_transcript_state();
            mono.ui_theme = crate::ui_settings::UiTheme::Mono;
            assert_legacy_fallback_is_noop(&mono);
        }
    }

    #[test]
    fn empty_session_guidance_keeps_theme_fallback_colors() {
        let _color = ForceColorGuard::new();
        let state = crate::tui::test_support::test_state();
        assert!(state.messages.is_empty());
        assert_legacy_fallback_is_noop(&state);
        let theme = palette(&state);
        let buffer = render_conversation_buffer(&state, 80, 24);
        let guidance = (0..buffer.area.height).any(|y| {
            (0..buffer.area.width)
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>()
                .contains("Try one of these")
        });
        assert!(guidance, "expected empty-session guidance");
        let blank = (0..buffer.area.height).find(|y| {
            (0..buffer.area.width).all(|x| buffer[(x, *y)].symbol() == " ")
                && buffer[(0, *y)].bg != theme.title_hint_background
        });
        let y = blank.expect("blank guidance row");
        assert_eq!(buffer[(0, y)].bg, theme.surface);
        assert_eq!(buffer[(0, y)].fg, theme.text);
    }

    #[test]
    fn transcript_paint_timing_at_three_terminal_sizes() {
        let _color = ForceColorGuard::new();
        let state = short_transcript_state();
        let small = median_paint(&state, 80, 24);
        let medium = median_paint(&state, 200, 60);
        let large = median_paint(&state, 400, 120);
        eprintln!("transcript paint median 80x24={small:?} 200x60={medium:?} 400x120={large:?}");
        assert!(small > std::time::Duration::ZERO);
        assert!(medium > std::time::Duration::ZERO);
        assert!(large > std::time::Duration::ZERO);
    }
}
