use crate::markdown::MarkdownLink;
use crate::workspace::WorkspaceContext;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MatchedTranscriptLink {
    pub label: String,
    pub destination: String,
    pub cells: Vec<(u16, u16)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HintedTranscriptLink {
    pub hint: String,
    pub label: String,
    pub destination: String,
    pub cells: Vec<(u16, u16)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TranscriptLinkModeState {
    pub typed: String,
    pub selected: Option<usize>,
}

pub(crate) fn hint_label(index: usize) -> String {
    let mut n = index + 1;
    let mut chars = Vec::new();
    while n > 0 {
        n -= 1;
        chars.push((b'a' + (n % 26) as u8) as char);
        n /= 26;
    }
    chars.iter().rev().collect()
}

pub(crate) fn matched_safe_links(
    buffer: &Buffer,
    area: Rect,
    links: &[MarkdownLink],
    workspace: &WorkspaceContext,
) -> Vec<MatchedTranscriptLink> {
    if area.is_empty() || links.is_empty() {
        return Vec::new();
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
    let mut matched = Vec::new();
    for link in links {
        if destinations.get(link.label.as_str()) == Some(&None) {
            continue;
        }
        let Some(destination) =
            crate::terminal_awareness::safe_link_destination(&link.destination, workspace)
        else {
            continue;
        };
        let Some(cells) = match_label_cells(buffer, area, &positions, &link.label) else {
            continue;
        };
        matched.push(MatchedTranscriptLink {
            label: crate::terminal_text::sanitize_terminal_text(&link.label),
            destination,
            cells,
        });
    }
    matched
}

pub(crate) fn hinted_visible_links(
    buffer: &Buffer,
    area: Rect,
    links: &[MarkdownLink],
    workspace: &WorkspaceContext,
) -> Vec<HintedTranscriptLink> {
    let mut matched = matched_safe_links(buffer, area, links, workspace);
    matched.sort_by_key(|link| {
        link.cells
            .first()
            .map(|(column, row)| (*row, *column))
            .unwrap_or((u16::MAX, u16::MAX))
    });
    let mut seen = std::collections::HashSet::new();
    matched.retain(|link| seen.insert(link.destination.clone()));
    matched
        .into_iter()
        .enumerate()
        .map(|(index, link)| HintedTranscriptLink {
            hint: hint_label(index),
            label: link.label,
            destination: link.destination,
            cells: link.cells,
        })
        .collect()
}

pub(crate) fn paint_link_hints(
    buffer: &mut Buffer,
    hints: &[HintedTranscriptLink],
    selected: Option<usize>,
    accent: ratatui::style::Color,
    surface: ratatui::style::Color,
) {
    for (index, link) in hints.iter().enumerate() {
        let style = if selected == Some(index) {
            Style::default()
                .fg(surface)
                .bg(accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(accent).add_modifier(Modifier::BOLD)
        };
        for (offset, character) in link.hint.chars().enumerate() {
            let Some(&(column, row)) = link.cells.get(offset) else {
                break;
            };
            let cell = &mut buffer[(column, row)];
            cell.set_symbol(&character.to_string());
            cell.set_style(style);
        }
    }
}

pub(crate) fn openable_http_destination(destination: &str) -> Option<String> {
    let url = url::Url::parse(destination).ok()?;
    match url.scheme() {
        "http" | "https" if url.host_str().is_some() => Some(url.to_string()),
        _ => None,
    }
}

pub(crate) fn open_http_url(destination: &str) -> Result<(), ()> {
    let Some(url) = openable_http_destination(destination) else {
        return Err(());
    };
    spawn_platform_opener(&url)
}

fn spawn_platform_opener(url: &str) -> Result<(), ()> {
    #[cfg(target_os = "macos")]
    let mut command = std::process::Command::new("/usr/bin/open");
    #[cfg(not(target_os = "macos"))]
    let mut command = std::process::Command::new("xdg-open");
    command
        .arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|_| ())
}

pub(crate) fn enter_transcript_link_mode(state: &mut crate::app::AppState) {
    state.pending_key_chord = None;
    state.transcript_link_mode = Some(TranscriptLinkModeState::default());
    if state.transcript_cache.hinted_links().is_empty() {
        state.status_message = Some("No visible links".into());
    } else {
        state.status_message = Some("Type a link hint · c copy · o open · Esc cancel".into());
    }
}

pub(crate) fn leave_transcript_link_mode(state: &mut crate::app::AppState) {
    state.transcript_link_mode = None;
}

pub(crate) fn handle_transcript_link_mode(
    state: &mut crate::app::AppState,
    code: crossterm::event::KeyCode,
    mods: crossterm::event::KeyModifiers,
) -> bool {
    handle_transcript_link_mode_with(
        state,
        code,
        mods,
        crate::tui::input::copy_text_to_clipboard_or_osc52,
        open_http_url,
    )
}

pub(crate) fn handle_transcript_link_mode_with<C, O>(
    state: &mut crate::app::AppState,
    code: crossterm::event::KeyCode,
    mods: crossterm::event::KeyModifiers,
    copy: C,
    open: O,
) -> bool
where
    C: FnOnce(&str) -> Result<(), ()>,
    O: FnOnce(&str) -> Result<(), ()>,
{
    use crossterm::event::{KeyCode, KeyModifiers};
    if mods == KeyModifiers::CONTROL && matches!(code, KeyCode::Char('c' | 'C')) {
        state.pending_key_chord = None;
        state.should_quit = true;
        return true;
    }
    if code == KeyCode::Esc && mods.is_empty() {
        leave_transcript_link_mode(state);
        return true;
    }
    if state.transcript_link_mode.is_none() {
        return true;
    }
    let hints = state.transcript_cache.hinted_links();
    let selected = state
        .transcript_link_mode
        .as_ref()
        .and_then(|mode| mode.selected);
    if let Some(index) = selected {
        match code {
            KeyCode::Char('c') if mods.is_empty() => {
                if let Some(link) = hints.get(index) {
                    copy_selected_destination(state, &link.destination, copy);
                }
                return true;
            }
            KeyCode::Char('o') if mods.is_empty() => {
                if let Some(link) = hints.get(index) {
                    open_selected_destination(state, &link.destination, open);
                }
                return true;
            }
            KeyCode::Enter if mods.is_empty() => {
                if let Some(link) = hints.get(index) {
                    open_selected_destination(state, &link.destination, open);
                }
                return true;
            }
            _ => {}
        }
    }
    match code {
        KeyCode::Backspace if mods.is_empty() => {
            if let Some(mode) = state.transcript_link_mode.as_mut() {
                mode.typed.pop();
                mode.selected = unique_hint_index(&hints, &mode.typed);
            }
        }
        KeyCode::Char(character)
            if character.is_ascii_lowercase()
                && !mods.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
        {
            if let Some(mode) = state.transcript_link_mode.as_mut() {
                if mode.selected.is_some() {
                    return true;
                }
                mode.typed.push(character);
                if !hints.iter().any(|link| link.hint.starts_with(&mode.typed)) {
                    mode.typed.pop();
                } else {
                    mode.selected = unique_hint_index(&hints, &mode.typed);
                }
            }
        }
        _ => {}
    }
    true
}

fn unique_hint_index(hints: &[HintedTranscriptLink], typed: &str) -> Option<usize> {
    if typed.is_empty() {
        return None;
    }
    let mut found = None;
    for (index, link) in hints.iter().enumerate() {
        if link.hint == typed {
            if found.is_some() {
                return None;
            }
            found = Some(index);
        } else if link.hint.starts_with(typed) {
            return None;
        }
    }
    found
}

fn copy_selected_destination<C>(state: &mut crate::app::AppState, destination: &str, copy: C)
where
    C: FnOnce(&str) -> Result<(), ()>,
{
    if copy(destination).is_ok() {
        state.status_message = Some("Link copied".into());
        state.show_toast("Link copied", crate::app::ToastKind::Success);
    } else {
        state.status_message = Some("Clipboard unavailable; nothing was copied".into());
        state.show_toast("Clipboard unavailable", crate::app::ToastKind::Error);
    }
}

fn open_selected_destination<O>(state: &mut crate::app::AppState, destination: &str, open: O)
where
    O: FnOnce(&str) -> Result<(), ()>,
{
    if let Some(url) = openable_http_destination(destination) {
        if open(&url).is_ok() {
            state.status_message = Some("Opened link".into());
        } else {
            state.status_message = Some("Could not open link".into());
        }
        return;
    }
    if open_workspace_location(state, destination) {
        return;
    }
    state.status_message = Some("Only http and https links can be opened".into());
}

pub(crate) fn open_workspace_location(state: &mut crate::app::AppState, destination: &str) -> bool {
    let Some(location) =
        crate::diagnostic_location::opened_location_from_destination(destination, &state.workspace)
    else {
        return false;
    };
    match crate::diagnostic_location::read_location_view(&location.path, location.line) {
        Ok((content, scroll)) => {
            state.learning_review_pager_open = false;
            state.pager_content = content;
            state.pager_scroll = scroll;
            state.pager_open = true;
            leave_transcript_link_mode(state);
            let shown = location
                .path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("file");
            state.status_message = Some(format!("Opened {shown}:{}", location.line));
            true
        }
        Err(error) => {
            state.status_message = Some(error);
            true
        }
    }
}

pub(crate) fn match_label_cells(
    buffer: &Buffer,
    area: Rect,
    positions: &std::collections::HashMap<String, Vec<(u16, u16)>>,
    raw_label: &str,
) -> Option<Vec<(u16, u16)>> {
    let label = crate::terminal_text::sanitize_terminal_text(raw_label);
    if label.is_empty() || label.contains('\n') {
        return None;
    }
    let graphemes = label.graphemes(true).collect::<Vec<_>>();
    let candidates = positions.get(graphemes[0])?;
    for &(column, row) in candidates {
        let mut cursor = (column, row);
        let mut matched = Vec::with_capacity(graphemes.len());
        let mut valid = true;
        for grapheme in &graphemes {
            if cursor.1 >= area.bottom() {
                valid = false;
                break;
            }
            let cell = &buffer[cursor];
            if cell.symbol() != *grapheme || cell.symbol().contains('\u{1b}') {
                valid = false;
                break;
            }
            matched.push(cursor);
            let width = grapheme.width().max(1) as u16;
            cursor.0 = cursor.0.saturating_add(width);
            while cursor.0 >= area.right() {
                cursor.0 = area.left().saturating_add(cursor.0 - area.right());
                cursor.1 = cursor.1.saturating_add(1);
            }
        }
        if valid {
            return Some(matched);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::markdown::MarkdownLink;

    fn workspace() -> (tempfile::TempDir, WorkspaceContext) {
        let root = tempfile::tempdir().unwrap();
        let workspace = WorkspaceContext::from_roots(root.path(), &[]).unwrap();
        (root, workspace)
    }

    fn buffer_with(area: Rect, rows: &[&str]) -> Buffer {
        let mut buffer = Buffer::empty(area);
        for (row, text) in rows.iter().enumerate() {
            for (column, grapheme) in text.graphemes(true).enumerate() {
                let x = area.left() + column as u16;
                let y = area.top() + row as u16;
                if x < area.right() && y < area.bottom() {
                    buffer[(x, y)].set_symbol(grapheme);
                }
            }
        }
        buffer
    }

    #[test]
    fn link_hint_labels_are_stable_and_excel_ordered() {
        assert_eq!(hint_label(0), "a");
        assert_eq!(hint_label(25), "z");
        assert_eq!(hint_label(26), "aa");
        assert_eq!(hint_label(27), "ab");
    }

    #[test]
    fn link_hint_assignment_follows_display_order_and_skips_unsafe_destinations() {
        let (_root, workspace) = workspace();
        let area = Rect::new(0, 0, 40, 3);
        let buffer = buffer_with(
            area,
            &["see beta then alpha", "javascript:alert(1)", "file outside"],
        );
        let hints = hinted_visible_links(
            &buffer,
            area,
            &[
                MarkdownLink {
                    label: "alpha".into(),
                    destination: "https://example.test/alpha".into(),
                },
                MarkdownLink {
                    label: "beta".into(),
                    destination: "https://example.test/beta".into(),
                },
                MarkdownLink {
                    label: "javascript:alert(1)".into(),
                    destination: "javascript:alert(1)".into(),
                },
                MarkdownLink {
                    label: "bad".into(),
                    destination: "https://example.test/\u{1b}".into(),
                },
                MarkdownLink {
                    label: "file outside".into(),
                    destination: "file:///etc/passwd".into(),
                },
            ],
            &workspace,
        );
        assert_eq!(
            hints
                .iter()
                .map(|link| (link.hint.as_str(), link.destination.as_str()))
                .collect::<Vec<_>>(),
            vec![
                ("a", "https://example.test/beta"),
                ("b", "https://example.test/alpha"),
            ]
        );
    }

    #[test]
    fn link_hint_dedupes_the_same_destination() {
        let (_root, workspace) = workspace();
        let area = Rect::new(0, 0, 24, 1);
        let buffer = buffer_with(area, &["docs and docs"]);
        let hints = hinted_visible_links(
            &buffer,
            area,
            &[
                MarkdownLink {
                    label: "docs".into(),
                    destination: "https://example.test/docs".into(),
                },
                MarkdownLink {
                    label: "docs".into(),
                    destination: "https://example.test/docs".into(),
                },
            ],
            &workspace,
        );
        assert_eq!(hints.len(), 1);
        assert_eq!(hints[0].hint, "a");
    }
}
