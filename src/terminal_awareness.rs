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
            url::Url::from_file_path(contained)
                .ok()
                .map(|url| url.to_string())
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
