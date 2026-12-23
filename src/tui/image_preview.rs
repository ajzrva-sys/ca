use std::io::IsTerminal;

use ratatui_image::picker::Picker;
use ratatui_image::protocol::StatefulProtocol;

/// A 24-row pane is the smallest height that still leaves a picture and a transcript.
pub const PANE_MIN_HEIGHT: u16 = 24;
const FRAME_MIN_ROWS: u16 = 7;
const TRANSCRIPT_ROWS: u16 = 8;

#[derive(Clone, Copy, PartialEq, Eq)]
struct ImageIdentity {
    ordinal: usize,
    width: u32,
    height: u32,
    encoded_len: usize,
    ptr: usize,
}

struct CachedProtocol {
    identity: ImageIdentity,
    protocol: StatefulProtocol,
}

pub struct ImagePreviewState {
    picker: Picker,
    cached: Option<CachedProtocol>,
}

impl std::fmt::Debug for ImagePreviewState {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ImagePreviewState")
            .field("protocol", &self.picker.protocol_type())
            .finish()
    }
}

impl ImagePreviewState {
    pub fn halfblocks() -> Self {
        Self {
            picker: Picker::halfblocks(),
            cached: None,
        }
    }

    pub fn install(&mut self, picker: Picker) {
        self.picker = picker;
        self.cached = None;
    }

    pub fn draw(
        &mut self,
        frame: &mut ratatui::Frame,
        area: ratatui::layout::Rect,
        ordinal: usize,
        image: &crate::image_content::ModelImage,
    ) {
        if area.width == 0 || area.height == 0 {
            return;
        }
        let identity = ImageIdentity {
            ordinal,
            width: image.width(),
            height: image.height(),
            encoded_len: image.encoded_len(),
            ptr: image.png_bytes().as_ptr() as usize,
        };
        let fresh = self
            .cached
            .as_ref()
            .is_none_or(|cached| cached.identity != identity);
        if fresh {
            let Ok(decoded) = image::load_from_memory(image.png_bytes()) else {
                return;
            };
            self.cached = Some(CachedProtocol {
                identity,
                protocol: self.picker.new_resize_protocol(decoded),
            });
        }
        let Some(cached) = self.cached.as_mut() else {
            return;
        };
        frame.render_stateful_widget(
            ratatui_image::StatefulImage::<StatefulProtocol>::new(),
            area,
            &mut cached.protocol,
        );
    }
}

/// Rows for the picture frame inside the transcript. Zero means the pane is too short.
pub fn frame_rows(conversation_height: u16) -> u16 {
    if conversation_height < FRAME_MIN_ROWS + TRANSCRIPT_ROWS {
        return 0;
    }
    let room = conversation_height - TRANSCRIPT_ROWS;
    let half = (conversation_height / 2).max(FRAME_MIN_ROWS);
    room.min(half)
}

pub fn query_picker() -> Option<Picker> {
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        return None;
    }
    Picker::from_query_stdio().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_rows_leave_a_transcript_and_collapse_when_short() {
        assert_eq!(frame_rows(14), 0);
        assert_eq!(frame_rows(15), 7);
        assert_eq!(frame_rows(30), 15);
    }

    #[test]
    fn byte_size_matches_the_composer_caption() {
        assert_eq!(crate::tui::composer::format_byte_size(64_205), "62.7 KB");
        assert_eq!(crate::tui::composer::format_byte_size(131_072), "128 KB");
        assert_eq!(
            crate::tui::composer::format_byte_size(2 * 1024 * 1024),
            "2 MB"
        );
        assert_eq!(crate::tui::composer::format_byte_size(512), "512 B");
    }

    #[test]
    fn caption_names_the_focused_image_and_counts_the_rest() {
        let one = crate::tui::composer::image_preview_caption(
            0,
            1,
            "PNG",
            1284,
            584,
            64_205,
            "Screenshot.png",
        );
        assert_eq!(one, "Image #1 — PNG · 1284×584 · 62.7 KB · Screenshot.png");
        let second =
            crate::tui::composer::image_preview_caption(1, 4, "JPEG", 10, 20, 1536, "shot.jpg");
        assert_eq!(second, "Image #2 of 4 — JPEG · 10×20 · 1.5 KB · shot.jpg");
    }
}
