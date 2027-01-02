use crate::workspace::WorkspaceContext;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

const MAX_LINK_BYTES: usize = 2048;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalAppearance {
    Light,
    Dark,
}

/// How many colors the terminal can show. Truecolor keeps `Color::Rgb`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ColorDepth {
    #[default]
    TrueColor,
    Ansi256,
    Ansi16,
}

/// `[ui] color_depth`. `auto` reads `COLORTERM` and `TERM`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ColorDepthSetting {
    #[default]
    Auto,
    #[serde(alias = "24bit", alias = "24-bit")]
    Truecolor,
    Ansi256,
    Ansi16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuantizedColor {
    Rgb(u8, u8, u8),
    Indexed(u8),
    Ansi(u8),
}

pub fn resolve_color_depth(
    setting: ColorDepthSetting,
    colorterm: Option<&str>,
    term: Option<&str>,
) -> ColorDepth {
    match setting {
        ColorDepthSetting::Auto => color_depth_from_env(colorterm, term),
        ColorDepthSetting::Truecolor => ColorDepth::TrueColor,
        ColorDepthSetting::Ansi256 => ColorDepth::Ansi256,
        ColorDepthSetting::Ansi16 => ColorDepth::Ansi16,
    }
}

pub fn color_depth_from_env(colorterm: Option<&str>, term: Option<&str>) -> ColorDepth {
    if let Some(value) = trimmed(colorterm) {
        if value.eq_ignore_ascii_case("truecolor")
            || value.eq_ignore_ascii_case("24bit")
            || value.eq_ignore_ascii_case("24-bit")
        {
            return ColorDepth::TrueColor;
        }
    }
    let Some(term) = trimmed(term).map(str::to_ascii_lowercase) else {
        return ColorDepth::TrueColor;
    };
    if term.contains("truecolor")
        || term.contains("24bit")
        || term.contains("24-bit")
        || term == "direct"
        || term.ends_with("-direct")
    {
        return ColorDepth::TrueColor;
    }
    if term.contains("256") {
        return ColorDepth::Ansi256;
    }
    ColorDepth::Ansi16
}

fn trimmed(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

const CUBE_STEPS: [u8; 6] = [0, 95, 135, 175, 215, 255];

/// xterm's compiled-in colors 0–15. Slots 0–7 are the normal colors and 8–15
/// the bright colors. The terminal's own palette is what gets drawn; these
/// values only choose the nearest slot.
const ANSI16_RGB: [(u8, u8, u8); 16] = [
    (0x00, 0x00, 0x00),
    (0xcd, 0x00, 0x00),
    (0x00, 0xcd, 0x00),
    (0xcd, 0xcd, 0x00),
    (0x00, 0x00, 0xee),
    (0xcd, 0x00, 0xcd),
    (0x00, 0xcd, 0xcd),
    (0xe5, 0xe5, 0xe5),
    (0x7f, 0x7f, 0x7f),
    (0xff, 0x00, 0x00),
    (0x00, 0xff, 0x00),
    (0xff, 0xff, 0x00),
    (0x5c, 0x5c, 0xff),
    (0xff, 0x00, 0xff),
    (0x00, 0xff, 0xff),
    (0xff, 0xff, 0xff),
];

pub fn quantize_rgb(red: u8, green: u8, blue: u8, depth: ColorDepth) -> QuantizedColor {
    match depth {
        ColorDepth::TrueColor => QuantizedColor::Rgb(red, green, blue),
        ColorDepth::Ansi256 => QuantizedColor::Indexed(nearest_xterm256(red, green, blue)),
        ColorDepth::Ansi16 => QuantizedColor::Ansi(nearest_ansi16(red, green, blue)),
    }
}

pub fn xterm_rgb(index: u8) -> (u8, u8, u8) {
    if index < 16 {
        return ANSI16_RGB[index as usize];
    }
    if index < 232 {
        let cube = index - 16;
        let red = CUBE_STEPS[(cube / 36) as usize];
        let green = CUBE_STEPS[((cube % 36) / 6) as usize];
        let blue = CUBE_STEPS[(cube % 6) as usize];
        return (red, green, blue);
    }
    let level = 8 + 10 * index.saturating_sub(232);
    (level, level, level)
}

pub fn nearest_xterm256(red: u8, green: u8, blue: u8) -> u8 {
    let mut best_index = 16_u8;
    let mut best_distance = u32::MAX;
    for (red_index, &cube_red) in CUBE_STEPS.iter().enumerate() {
        for (green_index, &cube_green) in CUBE_STEPS.iter().enumerate() {
            for (blue_index, &cube_blue) in CUBE_STEPS.iter().enumerate() {
                let index = 16 + 36 * red_index as u8 + 6 * green_index as u8 + blue_index as u8;
                let distance = rgb_distance(red, green, blue, cube_red, cube_green, cube_blue);
                if distance < best_distance {
                    best_distance = distance;
                    best_index = index;
                }
            }
        }
    }
    for step in 0..24_u8 {
        let level = 8 + 10 * step;
        let distance = rgb_distance(red, green, blue, level, level, level);
        if distance < best_distance {
            best_distance = distance;
            best_index = 232 + step;
        }
    }
    best_index
}

pub fn nearest_ansi16(red: u8, green: u8, blue: u8) -> u8 {
    let mut best_index = 0_u8;
    let mut best_distance = u32::MAX;
    for (index, (channel_red, channel_green, channel_blue)) in ANSI16_RGB.iter().enumerate() {
        let distance = rgb_distance(
            red,
            green,
            blue,
            *channel_red,
            *channel_green,
            *channel_blue,
        );
        if distance < best_distance {
            best_distance = distance;
            best_index = index as u8;
        }
    }
    best_index
}

fn rgb_distance(
    red: u8,
    green: u8,
    blue: u8,
    other_red: u8,
    other_green: u8,
    other_blue: u8,
) -> u32 {
    let red = red as i32 - other_red as i32;
    let green = green as i32 - other_green as i32;
    let blue = blue as i32 - other_blue as i32;
    (red * red + green * green + blue * blue) as u32
}

#[cfg(test)]
pub fn parse_osc11_response(response: &[u8]) -> Option<TerminalAppearance> {
    let prefix = b"\x1b]11;";
    let start = response
        .windows(prefix.len())
        .position(|window| window == prefix)?;
    let body = &response[start + prefix.len()..];
    let bel = body.iter().position(|byte| *byte == 0x07);
    let st = body.windows(2).position(|window| window == b"\x1b\\");
    let end = match (bel, st) {
        (Some(left), Some(right)) => left.min(right),
        (Some(end), None) | (None, Some(end)) => end,
        (None, None) => return None,
    };
    let value = std::str::from_utf8(&body[..end]).ok()?.trim();
    let (red, green, blue) = parse_color(value)?;
    let luminance = 0.2126 * red + 0.7152 * green + 0.0722 * blue;
    Some(if luminance < 0.5 {
        TerminalAppearance::Dark
    } else {
        TerminalAppearance::Light
    })
}

#[cfg(test)]
fn parse_color(value: &str) -> Option<(f64, f64, f64)> {
    if let Some(rgb) = value.strip_prefix("rgb:") {
        let parts = rgb.split('/').collect::<Vec<_>>();
        if parts.len() != 3 {
            return None;
        }
        let channel = |part: &str| {
            if part.is_empty()
                || part.len() > 4
                || !part.bytes().all(|byte| byte.is_ascii_hexdigit())
            {
                return None;
            }
            let value = u32::from_str_radix(part, 16).ok()?;
            let maximum = (1_u32 << (part.len() * 4)).saturating_sub(1);
            Some(value as f64 / maximum as f64)
        };
        return Some((channel(parts[0])?, channel(parts[1])?, channel(parts[2])?));
    }
    let hex = value.strip_prefix('#')?;
    let expanded = match hex.len() {
        3 => hex
            .chars()
            .flat_map(|character| [character, character])
            .collect(),
        6 => hex.to_string(),
        _ => return None,
    };
    let channel = |range: std::ops::Range<usize>| {
        u8::from_str_radix(&expanded[range], 16)
            .ok()
            .map(|value| value as f64 / 255.0)
    };
    Some((channel(0..2)?, channel(2..4)?, channel(4..6)?))
}

pub fn probe_terminal_appearance() -> Option<TerminalAppearance> {
    appearance_from_colorfgbg(&std::env::var("COLORFGBG").ok()?)
}

fn appearance_from_colorfgbg(value: &str) -> Option<TerminalAppearance> {
    let parts = value.split(';').collect::<Vec<_>>();
    if !(2..=3).contains(&parts.len()) {
        return None;
    }
    let colors = parts
        .iter()
        .map(|part| part.parse::<u8>().ok())
        .collect::<Option<Vec<_>>>()?;
    match *colors.last()? {
        0..=6 | 8 => Some(TerminalAppearance::Dark),
        7 | 9..=15 => Some(TerminalAppearance::Light),
        _ => None,
    }
}

#[cfg(test)]
mod safe_appearance_tests {
    use super::*;

    #[test]
    fn environment_colors_are_validated_without_terminal_reads() {
        assert_eq!(
            appearance_from_colorfgbg("15;0"),
            Some(TerminalAppearance::Dark)
        );
        assert_eq!(
            appearance_from_colorfgbg("0;15"),
            Some(TerminalAppearance::Light)
        );
        assert_eq!(
            appearance_from_colorfgbg("15;0;7"),
            Some(TerminalAppearance::Light)
        );
        for value in ["", "15", "15;", "15;999", "15;16", "0;1;2;3", "0;7\x1b"] {
            assert_eq!(appearance_from_colorfgbg(value), None, "{value:?}");
        }
    }
}

pub fn safe_terminal_title(value: &str) -> String {
    value
        .chars()
        .filter(|character| !character.is_control())
        .take(80)
        .collect()
}

pub fn title_sequence(value: &str) -> String {
    format!("\x1b]2;{}\x1b\\", safe_terminal_title(value))
}

pub const fn clear_title_sequence() -> &'static str {
    "\x1b]2;\x1b\\"
}

pub fn supports_osc8() -> bool {
    std::env::var("TERM").map_or(true, |term| term != "dumb")
}

pub fn safe_link_destination(raw: &str, workspace: &WorkspaceContext) -> Option<String> {
    if raw.is_empty() || raw.len() > MAX_LINK_BYTES || raw.chars().any(char::is_control) {
        return None;
    }
    let url = url::Url::parse(raw).ok()?;
    match url.scheme() {
        "http" | "https" if url.host_str().is_some() => Some(url.to_string()),
        "mailto" if !url.path().is_empty() => Some(url.to_string()),
        "file" => {
            let relative = raw
                .strip_prefix("file:")
                .filter(|path| !path.starts_with('/') && !path.starts_with("//"));
            let path = relative
                .map(|path| workspace.cwd().join(path))
                .or_else(|| url.to_file_path().ok())?;
            let contained = contained_path(&path)?;
            workspace.root_relative(&contained)?;
            let mut sanitized = url::Url::from_file_path(contained).ok()?;
            if let Some(fragment) = url.fragment() {
                crate::diagnostic_location::parse_location_fragment(fragment)?;
                sanitized.set_fragment(Some(fragment));
            }
            Some(sanitized.to_string())
        }
        _ => None,
    }
}

fn contained_path(path: &Path) -> Option<PathBuf> {
    if path.exists() {
        return path.canonicalize().ok();
    }
    let parent = path.parent()?.canonicalize().ok()?;
    Some(parent.join(path.file_name()?))
}

pub fn osc8_cell(symbol: &str, destination: &str) -> String {
    format!("\x1b]8;;{destination}\x1b\\{symbol}\x1b]8;;\x1b\\")
}

pub const PROGRESS_KEEPALIVE: std::time::Duration = std::time::Duration::from_secs(1);

/// OSC 9;4 state. `Indeterminate` is ConEmu state 3, `Waiting` is state 4, and
/// `Clear` is state 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalProgressState {
    Indeterminate,
    Waiting,
    Clear,
}

/// Terminals that accept OSC 9;4. `waiting` is the paused state at an approval prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Osc94Support {
    indeterminate: bool,
    waiting: bool,
}

impl Osc94Support {
    pub const fn none() -> Self {
        Self {
            indeterminate: false,
            waiting: false,
        }
    }

    pub const fn full() -> Self {
        Self {
            indeterminate: true,
            waiting: true,
        }
    }

    #[cfg(test)]
    pub const fn indeterminate_only() -> Self {
        Self {
            indeterminate: true,
            waiting: false,
        }
    }

    pub const fn reports(self) -> bool {
        self.indeterminate
    }

    pub const fn waiting(self) -> bool {
        self.waiting
    }
}

/// Environment signals used to decide whether OSC 9;4 is safe to emit.
#[derive(Debug, Clone, Copy, Default)]
pub struct ProgressEnvironment<'a> {
    pub term_program: Option<&'a str>,
    pub term_program_version: Option<&'a str>,
    pub windows_terminal: bool,
    pub conemu: bool,
}

pub fn detected_osc94_support() -> Osc94Support {
    let term_program = std::env::var("TERM_PROGRAM").ok();
    let version = std::env::var("TERM_PROGRAM_VERSION").ok();
    let conemu_ansi = std::env::var("ConEmuANSI").ok();
    osc94_support(ProgressEnvironment {
        term_program: term_program.as_deref(),
        term_program_version: version.as_deref(),
        windows_terminal: std::env::var_os("WT_SESSION").is_some(),
        conemu: std::env::var_os("ConEmuPID").is_some()
            || conemu_ansi
                .as_deref()
                .is_some_and(|value| value.eq_ignore_ascii_case("ON")),
    })
}

pub fn osc94_support(terminal: ProgressEnvironment<'_>) -> Osc94Support {
    if terminal.windows_terminal || terminal.conemu {
        return Osc94Support::full();
    }
    let Some(program) = terminal.term_program else {
        return Osc94Support::none();
    };
    let minimum = if program.eq_ignore_ascii_case("ghostty") {
        (1, 2, 0)
    } else if program.eq_ignore_ascii_case("iTerm.app") {
        (3, 6, 6)
    } else {
        return Osc94Support::none();
    };
    match terminal.term_program_version {
        Some(version) if version_at_least(version, minimum) => Osc94Support::full(),
        _ => Osc94Support::none(),
    }
}

fn version_at_least(raw: &str, required: (u64, u64, u64)) -> bool {
    if !raw.bytes().any(|byte| byte.is_ascii_digit()) {
        return false;
    }
    let mut numbers = raw
        .split(|character: char| !character.is_ascii_digit())
        .filter(|part| !part.is_empty())
        .filter_map(|part| part.parse::<u64>().ok());
    let major = numbers.next().unwrap_or(0);
    let minor = numbers.next().unwrap_or(0);
    let patch = numbers.next().unwrap_or(0);
    (major, minor, patch) >= required
}

pub fn osc_progress_state(
    approval: bool,
    turn_active: bool,
    support: Osc94Support,
) -> Option<TerminalProgressState> {
    if !support.reports() {
        return None;
    }
    if approval {
        Some(if support.waiting() {
            TerminalProgressState::Waiting
        } else {
            TerminalProgressState::Indeterminate
        })
    } else if turn_active {
        Some(TerminalProgressState::Indeterminate)
    } else {
        Some(TerminalProgressState::Clear)
    }
}

pub fn progress_refresh_due(
    previous: Option<TerminalProgressState>,
    next: TerminalProgressState,
    elapsed: std::time::Duration,
) -> bool {
    if next == TerminalProgressState::Clear {
        return previous.is_some_and(|prior| prior != TerminalProgressState::Clear);
    }
    previous != Some(next) || elapsed >= PROGRESS_KEEPALIVE
}

/// OSC 9;4 report. `passthrough` wraps it the same way as an OSC 9 notification.
pub fn progress_sequence(state: TerminalProgressState, passthrough: bool) -> String {
    let osc = match state {
        TerminalProgressState::Indeterminate => "\u{1b}]9;4;3;0\u{7}",
        TerminalProgressState::Waiting => "\u{1b}]9;4;4;0\u{7}",
        TerminalProgressState::Clear => "\u{1b}]9;4;0;0\u{7}",
    };
    if passthrough {
        format!("\u{1b}Ptmux;\u{1b}{osc}\u{1b}\\")
    } else {
        osc.to_string()
    }
}

/// Marker placed in the terminal title while progress reporting is enabled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TitleActivity {
    Working,
    Waiting,
    Done,
}

impl TitleActivity {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Working => "working",
            Self::Waiting => "waiting",
            Self::Done => "done",
        }
    }
}

pub fn title_activity(
    approval: bool,
    turn_active: bool,
    turn_finished: bool,
) -> Option<TitleActivity> {
    if approval {
        Some(TitleActivity::Waiting)
    } else if turn_active {
        Some(TitleActivity::Working)
    } else if turn_finished {
        Some(TitleActivity::Done)
    } else {
        None
    }
}

pub fn marked_terminal_title(
    activity: Option<TitleActivity>,
    base: Option<&str>,
) -> Option<String> {
    let marker = activity.map(TitleActivity::as_str);
    let base = base.and_then(sanitized_title_text);
    let text = match (marker, base) {
        (Some(marker), Some(base)) => format!("{marker} · {base}"),
        (Some(marker), None) => format!("ca · {marker}"),
        (None, Some(base)) => base,
        (None, None) => return None,
    };
    sanitized_title_text(&text)
}

fn sanitized_title_text(value: &str) -> Option<String> {
    let safe = safe_terminal_title(value);
    let trimmed = safe.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn osc11_parser_accepts_common_shapes_and_rejects_malformed_input() {
        assert_eq!(
            parse_osc11_response(b"\x1b]11;rgb:0000/0000/0000\x07"),
            Some(TerminalAppearance::Dark)
        );
        assert_eq!(
            parse_osc11_response(b"noise\x1b]11;#ffffff\x1b\\tail"),
            Some(TerminalAppearance::Light)
        );
        assert_eq!(parse_osc11_response(b"\x1b]11;rgb:zz/00/00\x07"), None);
        assert_eq!(parse_osc11_response(b"\x1b]11;#fff"), None);
    }

    #[test]
    fn titles_and_links_reject_terminal_control_and_workspace_escape() {
        assert_eq!(safe_terminal_title("ca\x1b]2;bad\x07"), "ca]2;bad");
        let root = tempfile::tempdir().unwrap();
        let workspace = WorkspaceContext::from_roots(root.path(), &[]).unwrap();
        let file = root.path().join("file.rs");
        std::fs::write(&file, "ok").unwrap();
        let file_url = url::Url::from_file_path(&file).unwrap();
        assert!(safe_link_destination("https://example.test/a", &workspace).is_some());
        assert!(safe_link_destination("javascript:alert(1)", &workspace).is_none());
        assert!(safe_link_destination(file_url.as_ref(), &workspace).is_some());
        assert!(safe_link_destination("file:file.rs", &workspace).is_some());
        assert!(safe_link_destination("file:///etc/passwd", &workspace).is_none());
        assert!(safe_link_destination("https://example.test/\x1b", &workspace).is_none());
        let located = format!("{}#L1C1", file_url);
        assert!(safe_link_destination(&located, &workspace)
            .is_some_and(|destination| destination.contains("#L1C1")));
        let bad_fragment = format!("{}#section", file_url);
        assert!(safe_link_destination(&bad_fragment, &workspace).is_none());
    }

    fn env<'a>(
        program: Option<&'a str>,
        version: Option<&'a str>,
        windows_terminal: bool,
        conemu: bool,
    ) -> ProgressEnvironment<'a> {
        ProgressEnvironment {
            term_program: program,
            term_program_version: version,
            windows_terminal,
            conemu,
        }
    }

    #[test]
    fn progress_sequences_are_indeterminate_waiting_clear_and_tmux_wrapped() {
        assert_eq!(
            progress_sequence(TerminalProgressState::Indeterminate, false),
            "\u{1b}]9;4;3;0\u{7}"
        );
        assert_eq!(
            progress_sequence(TerminalProgressState::Waiting, false),
            "\u{1b}]9;4;4;0\u{7}"
        );
        assert_eq!(
            progress_sequence(TerminalProgressState::Clear, false),
            "\u{1b}]9;4;0;0\u{7}"
        );
        let plain = "\u{1b}]9;4;3;0\u{7}";
        assert_eq!(
            progress_sequence(TerminalProgressState::Indeterminate, true),
            format!("\u{1b}Ptmux;\u{1b}{plain}\u{1b}\\")
        );
        assert_eq!(
            progress_sequence(TerminalProgressState::Waiting, true),
            format!("\u{1b}Ptmux;\u{1b}{}\u{1b}\\", "\u{1b}]9;4;4;0\u{7}")
        );
        assert_eq!(
            progress_sequence(TerminalProgressState::Clear, true),
            format!("\u{1b}Ptmux;\u{1b}{}\u{1b}\\", "\u{1b}]9;4;0;0\u{7}")
        );
    }

    #[test]
    fn progress_support_matches_conemu_windows_terminal_ghostty_and_iterm() {
        let full = Osc94Support::full();
        assert_eq!(osc94_support(env(None, None, true, false)), full);
        assert_eq!(osc94_support(env(None, None, false, true)), full);
        assert_eq!(
            osc94_support(env(Some("ghostty"), Some("1.2.0"), false, false)),
            full
        );
        assert_eq!(
            osc94_support(env(Some("Ghostty"), Some("1.2"), false, false)),
            full
        );
        assert_eq!(
            osc94_support(env(Some("ghostty"), Some("1.3.0-main"), false, false)),
            full
        );
        assert_eq!(
            osc94_support(env(Some("iTerm.app"), Some("3.6.6"), false, false)),
            full
        );
        assert_eq!(
            osc94_support(env(Some("iTerm.app"), Some("3.7.0"), false, false)),
            full
        );
        let none = Osc94Support::none();
        assert_eq!(
            osc94_support(env(Some("ghostty"), Some("1.1.9"), false, false)),
            none
        );
        assert_eq!(
            osc94_support(env(Some("ghostty"), None, false, false)),
            none
        );
        assert_eq!(
            osc94_support(env(Some("iTerm.app"), Some("3.6.5"), false, false)),
            none
        );
        assert_eq!(
            osc94_support(env(Some("iTerm.app"), Some("3.6"), false, false)),
            none
        );
        for program in ["xterm", "tmux", "WezTerm", "vscode", "Apple_Terminal"] {
            assert_eq!(
                osc94_support(env(Some(program), Some("99.0.0"), false, false)),
                none,
                "{program}"
            );
        }
        assert_eq!(osc94_support(env(None, None, false, false)), none);
    }

    #[test]
    fn waiting_progress_is_emitted_only_when_the_terminal_supports_it() {
        let full = Osc94Support::full();
        assert_eq!(
            osc_progress_state(false, true, full),
            Some(TerminalProgressState::Indeterminate)
        );
        assert_eq!(
            osc_progress_state(true, true, full),
            Some(TerminalProgressState::Waiting)
        );
        assert_eq!(
            osc_progress_state(true, false, full),
            Some(TerminalProgressState::Waiting)
        );
        assert_eq!(
            osc_progress_state(false, false, full),
            Some(TerminalProgressState::Clear)
        );
        let indeterminate = Osc94Support::indeterminate_only();
        assert_eq!(
            osc_progress_state(true, true, indeterminate),
            Some(TerminalProgressState::Indeterminate)
        );
        assert_eq!(osc_progress_state(true, true, Osc94Support::none()), None);
        assert_eq!(osc_progress_state(false, true, Osc94Support::none()), None);
    }

    #[test]
    fn progress_refresh_keeps_a_running_report_alive_and_clears_once() {
        let second = std::time::Duration::from_secs(1);
        let almost = std::time::Duration::from_millis(999);
        assert!(!progress_refresh_due(
            None,
            TerminalProgressState::Clear,
            std::time::Duration::ZERO
        ));
        assert!(progress_refresh_due(
            Some(TerminalProgressState::Indeterminate),
            TerminalProgressState::Clear,
            std::time::Duration::ZERO
        ));
        assert!(!progress_refresh_due(
            Some(TerminalProgressState::Clear),
            TerminalProgressState::Clear,
            second
        ));
        assert!(!progress_refresh_due(
            Some(TerminalProgressState::Indeterminate),
            TerminalProgressState::Indeterminate,
            almost
        ));
        assert!(progress_refresh_due(
            Some(TerminalProgressState::Indeterminate),
            TerminalProgressState::Indeterminate,
            second
        ));
        assert!(progress_refresh_due(
            Some(TerminalProgressState::Indeterminate),
            TerminalProgressState::Waiting,
            std::time::Duration::ZERO
        ));
        assert!(progress_refresh_due(
            None,
            TerminalProgressState::Indeterminate,
            std::time::Duration::ZERO
        ));
    }

    #[test]
    fn progress_titles_are_working_waiting_done_through_safe_terminal_title() {
        assert_eq!(
            title_activity(false, true, false),
            Some(TitleActivity::Working)
        );
        assert_eq!(
            title_activity(true, true, false),
            Some(TitleActivity::Waiting)
        );
        assert_eq!(
            title_activity(false, false, true),
            Some(TitleActivity::Done)
        );
        assert_eq!(title_activity(false, false, false), None);
        assert_eq!(
            marked_terminal_title(Some(TitleActivity::Working), None).as_deref(),
            Some("ca · working")
        );
        assert_eq!(
            marked_terminal_title(Some(TitleActivity::Waiting), Some("ca · approval")).as_deref(),
            Some("waiting · ca · approval")
        );
        assert_eq!(
            marked_terminal_title(Some(TitleActivity::Done), Some("ca\u{1b}]2;bad\u{7}"))
                .as_deref(),
            Some("done · ca]2;bad")
        );
        assert_eq!(
            marked_terminal_title(Some(TitleActivity::Working), Some("\u{1b}\u{7}")).as_deref(),
            Some("ca · working")
        );
        assert_eq!(
            marked_terminal_title(None, Some("ca · ready")).as_deref(),
            Some("ca · ready")
        );
        assert_eq!(marked_terminal_title(None, None), None);
        let marked = marked_terminal_title(Some(TitleActivity::Done), None).unwrap();
        assert_eq!(title_sequence(&marked), "\u{1b}]2;ca · done\u{1b}\\");
        assert_eq!(marked, safe_terminal_title(&marked));
    }

    #[test]
    fn color_depth_follows_colorterm_term_and_the_config_override() {
        assert_eq!(
            color_depth_from_env(Some("truecolor"), Some("xterm-256color")),
            ColorDepth::TrueColor
        );
        assert_eq!(
            color_depth_from_env(Some("24bit"), Some("xterm")),
            ColorDepth::TrueColor
        );
        assert_eq!(
            color_depth_from_env(Some(" 24-bit "), Some("linux")),
            ColorDepth::TrueColor
        );
        assert_eq!(
            color_depth_from_env(None, Some("xterm-256color")),
            ColorDepth::Ansi256
        );
        assert_eq!(
            color_depth_from_env(Some("1"), Some("screen-256color")),
            ColorDepth::Ansi256
        );
        assert_eq!(
            color_depth_from_env(None, Some("xterm-direct")),
            ColorDepth::TrueColor
        );
        assert_eq!(
            color_depth_from_env(None, Some("xterm-kitty")),
            ColorDepth::Ansi16
        );
        for term in ["linux", "xterm", "ansi", "dumb", "vt100", "screen"] {
            assert_eq!(
                color_depth_from_env(None, Some(term)),
                ColorDepth::Ansi16,
                "{term}"
            );
        }
        assert_eq!(color_depth_from_env(None, None), ColorDepth::TrueColor);
        assert_eq!(
            color_depth_from_env(Some(""), Some("  ")),
            ColorDepth::TrueColor
        );
        assert_eq!(
            resolve_color_depth(
                ColorDepthSetting::Ansi16,
                Some("truecolor"),
                Some("xterm-256color")
            ),
            ColorDepth::Ansi16
        );
        assert_eq!(
            resolve_color_depth(ColorDepthSetting::Truecolor, None, Some("linux")),
            ColorDepth::TrueColor
        );
        assert_eq!(
            resolve_color_depth(ColorDepthSetting::Ansi256, Some("truecolor"), None),
            ColorDepth::Ansi256
        );
        assert_eq!(
            resolve_color_depth(ColorDepthSetting::Auto, None, Some("xterm-256color")),
            ColorDepth::Ansi256
        );
    }

    #[test]
    fn rgb_quantizes_to_the_xterm_cube_or_the_standard_16() {
        assert_eq!(nearest_xterm256(0, 0, 0), 16);
        assert_eq!(nearest_xterm256(255, 0, 0), 196);
        assert_eq!(nearest_xterm256(255, 255, 255), 231);
        assert_eq!(nearest_xterm256(95, 135, 175), 67);
        assert_eq!(nearest_xterm256(128, 128, 128), 244);
        assert_eq!(nearest_xterm256(17, 17, 17), 233);
        for index in 16..=255 {
            let (red, green, blue) = xterm_rgb(index);
            assert_eq!(
                nearest_xterm256(red, green, blue),
                index,
                "index {index} -> {red},{green},{blue}"
            );
        }
        assert_eq!(nearest_ansi16(0, 0, 0), 0);
        assert_eq!(nearest_ansi16(205, 0, 0), 1);
        assert_eq!(nearest_ansi16(255, 0, 0), 9);
        assert_eq!(nearest_ansi16(255, 255, 255), 15);
        assert_eq!(nearest_ansi16(0xcd, 0xcd, 0x00), 3);
        assert_eq!(nearest_ansi16(100, 140, 255), 12);
        assert_eq!(nearest_ansi16(255, 100, 50), 9);
        assert_eq!(nearest_ansi16(245, 200, 40), 3);
        assert_eq!(nearest_ansi16(0, 75, 180), 4);
        assert_eq!(nearest_ansi16(150, 20, 0), 1);
        assert_eq!(nearest_ansi16(135, 105, 0), 3);
        assert_eq!(
            quantize_rgb(189, 147, 249, ColorDepth::TrueColor),
            QuantizedColor::Rgb(189, 147, 249)
        );
        assert_eq!(
            quantize_rgb(17, 17, 17, ColorDepth::Ansi256),
            QuantizedColor::Indexed(233)
        );
        assert_eq!(
            quantize_rgb(17, 17, 17, ColorDepth::Ansi16),
            QuantizedColor::Ansi(0)
        );
    }
}
