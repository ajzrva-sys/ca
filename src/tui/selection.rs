//! Shared selection viewport and Unicode-safe row helpers.

use std::ops::Range;
use std::time::Duration;

use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

pub const MULTI_CLICK_INTERVAL: Duration = Duration::from_millis(500);
pub const MULTI_CLICK_POSITION_TOLERANCE: u16 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CellClass {
    Word,
    Space,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RowGlyph {
    pub start: u16,
    pub end: u16,
    pub class: CellClass,
}

pub fn visible_cell_symbol(symbol: &str) -> &str {
    strip_osc8(symbol).unwrap_or(symbol)
}

pub fn cell_class(symbol: &str) -> CellClass {
    let visible = visible_cell_symbol(symbol);
    if visible.is_empty() || visible.chars().all(char::is_whitespace) {
        CellClass::Space
    } else if visible.chars().all(|ch| ch.is_alphanumeric() || ch == '_') {
        CellClass::Word
    } else {
        CellClass::Other
    }
}

pub fn clicks_are_repeat(previous: (u16, u16), current: (u16, u16), elapsed: Duration) -> bool {
    elapsed <= MULTI_CLICK_INTERVAL
        && previous.1 == current.1
        && previous.0.abs_diff(current.0) <= MULTI_CLICK_POSITION_TOLERANCE
}

pub fn row_glyphs(cells: &[(String, bool)], origin_x: u16) -> Vec<RowGlyph> {
    let mut glyphs = Vec::new();
    let mut index = 0usize;
    while index < cells.len() {
        if cells[index].1 {
            index += 1;
            continue;
        }
        let start = origin_x.saturating_add(u16::try_from(index).unwrap_or(u16::MAX));
        let mut end = start;
        let mut next = index + 1;
        while next < cells.len() && cells[next].1 {
            end = origin_x.saturating_add(u16::try_from(next).unwrap_or(u16::MAX));
            next += 1;
        }
        glyphs.push(RowGlyph {
            start,
            end,
            class: cell_class(&cells[index].0),
        });
        index = next;
    }
    glyphs
}

pub fn word_range_at(glyphs: &[RowGlyph], x: u16) -> Option<(u16, u16)> {
    let index = glyphs
        .iter()
        .position(|glyph| x >= glyph.start && x <= glyph.end)?;
    let class = glyphs[index].class;
    let mut left = index;
    while left > 0 && glyphs[left - 1].class == class {
        left -= 1;
    }
    let mut right = index;
    while right + 1 < glyphs.len() && glyphs[right + 1].class == class {
        right += 1;
    }
    Some((glyphs[left].start, glyphs[right].end))
}

pub fn line_range(glyphs: &[RowGlyph]) -> Option<(u16, u16)> {
    Some((glyphs.first()?.start, glyphs.last()?.end))
}

fn strip_osc8(symbol: &str) -> Option<&str> {
    let rest = symbol.strip_prefix("\u{1b}]8;")?;
    let visible_and_close = skip_osc_payload(rest)?;
    let close_at = visible_and_close.find("\u{1b}]8;")?;
    let visible = &visible_and_close[..close_at];
    if visible.is_empty() {
        return None;
    }
    let after_close = skip_osc_payload(&visible_and_close[close_at + "\u{1b}]8;".len()..])?;
    after_close.is_empty().then_some(visible)
}

fn skip_osc_payload(text: &str) -> Option<&str> {
    let bel = text.find('\u{7}');
    let st = text.find("\u{1b}\\");
    match (bel, st) {
        (Some(bel), Some(st)) if st < bel => Some(&text[st + 2..]),
        (Some(bel), _) => Some(&text[bel + 1..]),
        (None, Some(st)) => Some(&text[st + 2..]),
        (None, None) => None,
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ListViewport {
    pub offset: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectionRowLayout {
    pub label: String,
    pub gap: String,
    pub description: String,
    pub stacked: bool,
}

/// Lay out a picker label and its secondary description by terminal display
/// cells. Narrow surfaces stack the description; wider surfaces reserve a
/// stable label column so rows remain easy to scan.
pub fn layout_row(
    label: &str,
    description: &str,
    width: usize,
    stacked: bool,
) -> SelectionRowLayout {
    if stacked {
        return SelectionRowLayout {
            label: truncate_cells(label, width),
            gap: String::new(),
            description: truncate_cells(&format!("    {description}"), width),
            stacked: true,
        };
    }
    let label_width = (width / 2).max(12).min(width);
    let label = truncate_cells(label, label_width);
    let used = UnicodeWidthStr::width(label.as_str());
    let gap = " ".repeat(label_width.saturating_sub(used).saturating_add(1));
    let description = truncate_cells(
        description,
        width.saturating_sub(label_width.saturating_add(1)),
    );
    SelectionRowLayout {
        label,
        gap,
        description,
        stacked: false,
    }
}

impl ListViewport {
    pub fn visible(self, selected: usize, count: usize, rows: usize) -> Range<usize> {
        if count == 0 || rows == 0 {
            return 0..0;
        }
        let selected = selected.min(count - 1);
        let maximum = count.saturating_sub(rows);
        let mut offset = self.offset.min(maximum);
        if selected < offset {
            offset = selected;
        } else if selected >= offset + rows {
            offset = selected + 1 - rows;
        }
        offset..(offset + rows).min(count)
    }
}

pub fn previous_wrap(selected: usize, count: usize) -> usize {
    if count == 0 || selected == 0 {
        count.saturating_sub(1)
    } else {
        selected - 1
    }
}

pub fn next_wrap(selected: usize, count: usize) -> usize {
    if count == 0 {
        0
    } else {
        (selected + 1) % count
    }
}

pub fn page_up(selected: usize, rows: usize) -> usize {
    selected.saturating_sub(rows.max(1))
}

pub fn page_down(selected: usize, count: usize, rows: usize) -> usize {
    selected
        .saturating_add(rows.max(1))
        .min(count.saturating_sub(1))
}

pub fn truncate_cells(value: &str, width: usize) -> String {
    if UnicodeWidthStr::width(value) <= width {
        return value.to_string();
    }
    if width == 0 {
        return String::new();
    }
    if width == 1 {
        return "…".into();
    }
    let target = width - 1;
    let mut result = String::new();
    let mut used = 0;
    for grapheme in value.graphemes(true) {
        let next = UnicodeWidthStr::width(grapheme);
        if used + next > target {
            break;
        }
        result.push_str(grapheme);
        used += next;
    }
    result.push('…');
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn viewport_wraps_pages_and_keeps_selection_visible() {
        assert_eq!(previous_wrap(0, 4), 3);
        assert_eq!(next_wrap(3, 4), 0);
        assert_eq!(page_up(2, 5), 0);
        assert_eq!(page_down(2, 10, 5), 7);
        assert_eq!(ListViewport { offset: 0 }.visible(8, 10, 4), 5..9);
    }

    #[test]
    fn truncation_preserves_graphemes_and_display_width() {
        let truncated = truncate_cells("e\u{301}你abc", 5);
        assert_eq!(truncated, "e\u{301}你a…");
        assert_eq!(UnicodeWidthStr::width(truncated.as_str()), 5);
    }

    #[test]
    fn rows_stack_descriptions_on_narrow_surfaces() {
        let wide = layout_row("/provider", "configure providers", 40, false);
        assert!(!wide.stacked);
        assert_eq!(
            UnicodeWidthStr::width(
                format!("{}{}{}", wide.label, wide.gap, wide.description).as_str()
            ),
            40
        );
        let narrow = layout_row("/provider", "configure providers", 18, true);
        assert!(narrow.stacked);
        assert!(narrow.description.starts_with("    "));
    }

    #[test]
    fn visible_cell_symbol_strips_osc8_and_keeps_plain_text() {
        let wrapped = crate::terminal_awareness::osc8_cell("s", "https://example.test/path");
        assert_eq!(visible_cell_symbol(&wrapped), "s");
        assert_eq!(visible_cell_symbol("界"), "界");
    }

    #[test]
    fn word_and_line_ranges_cover_cjk_wide_cells() {
        let cells = vec![
            ("a".into(), false),
            ("b".into(), false),
            (" ".into(), false),
            ("世".into(), false),
            (String::new(), true),
            ("界".into(), false),
            (String::new(), true),
            (" ".into(), false),
            ("c".into(), false),
        ];
        let glyphs = row_glyphs(&cells, 0);
        assert_eq!(word_range_at(&glyphs, 4), Some((3, 6)));
        assert_eq!(word_range_at(&glyphs, 0), Some((0, 1)));
        assert_eq!(line_range(&glyphs), Some((0, 8)));
        assert!(clicks_are_repeat(
            (3, 1),
            (4, 1),
            Duration::from_millis(120)
        ));
        assert!(!clicks_are_repeat(
            (3, 1),
            (6, 1),
            Duration::from_millis(120)
        ));
        assert!(!clicks_are_repeat(
            (3, 1),
            (3, 1),
            Duration::from_millis(501)
        ));
    }
}
