//! Pane-local styled layout, with linear row indexes and bounded visible blocks.
use super::*;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::sync::{mpsc, Arc, Mutex};

const PAYLOAD_BUDGET: usize = 16 * 1024 * 1024;
const BLOCK_LINES: usize = 128;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Key {
    revision: u64,
    identity: (crate::panes::PaneId, Option<uuid::Uuid>),
    generation: u64,
    width: u16,
    theme: ThemePalette,
    focused: bool,
    messages: usize,
    endpoints: (
        Option<chrono::DateTime<chrono::Utc>>,
        Option<chrono::DateTime<chrono::Utc>>,
    ),
    stream: Option<(usize, usize, usize, u64)>,
    expanded: Vec<TranscriptBlockKey>,
    density: crate::tui::transcript::TranscriptDensity,
    expanded_runs: Vec<String>,
    user_prompt_scroll: Vec<(usize, usize)>,
    flags: (bool, bool, bool, bool, bool, bool),
    prose_width: Option<u16>,
    annotations: (usize, usize, usize),
    history: Option<crate::app::SessionHistoryState>,
    agent_focus: Option<crate::app::AgentActivityFocusState>,
    agent_clock: Option<i64>,
    lock_waits: Option<Vec<(String, i64, Option<String>)>>,
    window_start: usize,
    scrollback_selection: Option<usize>,
    searching: bool,
    foreground_job: Option<crate::jobs::JobId>,
    job_output_activity: Vec<(crate::jobs::JobId, Option<u64>, Option<u64>)>,
}

impl Key {
    fn for_state(state: &AppState, width: u16, height: u16, focused: bool) -> Self {
        let window = laid_out_message_window(state, height);
        Self {
            revision: state.transcript_cache.revision.get(),
            identity: (state.pane_id, state.current_session.as_ref().map(|s| s.id)),
            generation: state.stream_generation,
            width,
            theme: palette(state),
            focused,
            messages: state.messages.len(),
            endpoints: (
                state.messages.first().map(|m| m.timestamp),
                state.messages.last().map(|m| m.timestamp),
            ),
            stream: state.streaming.as_ref().map(|s| {
                (
                    s.content.len(),
                    s.thinking.as_deref().map_or(0, str::len),
                    s.tool_calls.len(),
                    s.visible_reasoning_duration()
                        .map_or(0, |d| d.as_millis() as u64 / 100),
                )
            }),
            expanded: state.expanded_blocks.clone(),
            density: state.transcript_scroll.density(),
            expanded_runs: state.transcript_scroll.expanded_run_ids(),
            user_prompt_scroll: {
                let mut pairs: Vec<(usize, usize)> = state
                    .user_prompt_scroll
                    .iter()
                    .map(|(k, v)| (*k, *v))
                    .collect();
                pairs.sort_unstable();
                pairs
            },
            flags: (
                state.show_thinking,
                state.show_line_numbers,
                state.show_transcript_timestamps,
                state.show_assistant_footers,
                state.screen_reader,
                state.reduced_motion,
            ),
            prose_width: state.max_prose_width,
            annotations: (
                state.transcript_annotations.len(),
                state.transcript_agent_summaries.len(),
                state.live_agent_activity.len(),
            ),
            history: state.session_history.clone(),
            agent_focus: state.agent_activity_focus.clone(),
            agent_clock: state
                .live_agent_activity
                .iter()
                .any(|agent| {
                    !agent.status.terminal()
                        && matches!(
                            agent.origin,
                            crate::agent::subagent::AgentRunOrigin::Conversation
                                | crate::agent::subagent::AgentRunOrigin::AutomaticReview
                        )
                })
                .then(|| state.agent_activity_now.timestamp()),
            lock_waits: {
                let waits = crate::path_lock::live_waits();
                (!waits.is_empty()).then(|| {
                    crate::path_lock::live_wait_stamp(state.agent_activity_now.timestamp_millis())
                })
            },
            window_start: window.start,
            scrollback_selection: (state.composer_focus == crate::app::ComposerFocus::Scrollback)
                .then_some(state.transcript_selection),
            searching: state.transcript_search.is_some(),
            foreground_job: state.foreground_job,
            job_output_activity: state
                .job_list
                .iter()
                .filter(|job| !job.status.is_terminal())
                .map(|job| {
                    (
                        job.id,
                        job.quiet_for.map(|quiet| quiet.as_secs()),
                        job.resumed_after.map(|quiet| quiet.as_secs()),
                    )
                })
                .collect(),
        }
    }

    fn compatible(&self, next: &Self) -> bool {
        self.identity == next.identity
            && self.width == next.width
            && self.theme == next.theme
            && self.focused == next.focused
            && self.flags == next.flags
            && self.prose_width == next.prose_width
            && self.expanded == next.expanded
            && self.density == next.density
            && self.expanded_runs == next.expanded_runs
            && self.window_start == next.window_start
            && self.scrollback_selection == next.scrollback_selection
            && self.searching == next.searching
    }
}

fn laid_out_message_window(state: &AppState, height: u16) -> std::ops::Range<usize> {
    if state.transcript_search.is_some() {
        return 0..state.messages.len();
    }
    transcript_message_window(
        state.messages.len(),
        height,
        state.transcript_scroll.bottom_offset(),
        state
            .messages
            .iter()
            .rposition(|message| message.role == Role::User),
    )
}

#[derive(Debug)]
struct Block {
    lines: Vec<Line<'static>>,
    rows: Vec<u32>,
    bytes: usize,
    last_used: std::sync::atomic::AtomicU64,
    ticket: Option<crate::cache_memory::Ticket>,
}

#[derive(Debug)]
struct Layout {
    starts: Vec<u32>,
    blocks: BTreeMap<usize, Arc<Block>>,
    headers: Vec<ActivityHeaderLine>,
    user_prompt_cards: Vec<crate::tui::render::UserPromptCardSpan>,
    links: Vec<crate::markdown::MarkdownLink>,
    selectable_blocks: Vec<crate::tui::transcript::SelectableBlock>,
    content_lines: u32,
    bytes: usize,
    fallback: (u16, ratatui::buffer::Buffer),
    _active_surface: crate::cache_memory::Essential,
    cache_epoch: Option<u64>,
    omitted_earlier: usize,
}

fn line_bytes(line: &Line<'_>) -> usize {
    std::mem::size_of::<Line>()
        + line
            .spans
            .iter()
            .map(|s| std::mem::size_of::<Span>() + s.content.len())
            .sum::<usize>()
}

fn settle_transcript_line(line: Line<'static>) -> Line<'static> {
    let style = line.style;
    let alignment = line.alignment;
    let spans = line
        .spans
        .into_iter()
        .map(|span| {
            let settled = crate::tui::output_layout::settle_transcript_text(span.content.as_ref());
            if settled.as_str() == span.content.as_ref() {
                span
            } else {
                Span::styled(settled, span.style)
            }
        })
        .collect::<Vec<_>>();
    let mut settled = Line::from(spans);
    settled.style = style;
    settled.alignment = alignment;
    settled
}

impl Layout {
    fn build(
        content: ConversationContent,
        width: u16,
        offset: u16,
        height: u16,
        trailing_rows: u16,
        previous: BTreeMap<usize, Arc<Block>>,
        theme: ThemePalette,
    ) -> Self {
        let mut content = content;
        content.lines = content
            .lines
            .into_iter()
            .map(settle_transcript_line)
            .map(|line| apply_transcript_fallback_line(line, theme))
            .collect();
        let mut starts = Vec::with_capacity(content.lines.len() + 1);
        starts.push(0u32);
        let mut blocks = BTreeMap::new();
        for (id, lines) in content.lines.chunks(BLOCK_LINES).enumerate() {
            let block = previous
                .get(&id)
                .filter(|old| {
                    old.ticket
                        .as_ref()
                        .is_some_and(crate::cache_memory::Ticket::valid)
                        && old.lines == lines
                })
                .cloned()
                .unwrap_or_else(|| {
                    let rows = lines
                        .iter()
                        .map(|line| {
                            Paragraph::new(line.clone())
                                .wrap(Wrap { trim: false })
                                .line_count(width.max(1))
                                .min(u32::MAX as usize) as u32
                        })
                        .collect();
                    let bytes = lines.iter().map(line_bytes).sum::<usize>()
                        + lines.len() * std::mem::size_of::<u32>();
                    Arc::new(Block {
                        bytes,
                        ticket: crate::cache_memory::reserve_wait(
                            "transcript layout blocks",
                            bytes,
                        ),
                        lines: lines.to_vec(),
                        rows,
                        last_used: std::sync::atomic::AtomicU64::new(0),
                    })
                });
            for rows in &block.rows {
                starts.push(starts.last().unwrap().saturating_add(*rows));
            }
            if block.ticket.is_some() {
                blocks.insert(id, block);
            }
        }
        let maximum = starts.last().copied().unwrap_or(0).min(u16::MAX as u32) as u16;
        let top = maximum
            .saturating_add(trailing_rows)
            .saturating_sub(height)
            .saturating_sub(offset);
        let mut fallback = ratatui::buffer::Buffer::empty(Rect::new(0, 0, width, height));
        // Materialize the requested viewport before evicting any oversized block.
        fallback.set_style(fallback.area, transcript_fallback_style(theme));
        render_indexed(
            &content.lines,
            &starts,
            top,
            &mut fallback,
            Rect::new(0, 0, width, height),
        );
        let surface =
            crate::cache_memory::Essential::new("active transcript surfaces and row indexes");
        surface.set(
            starts.capacity() * std::mem::size_of::<u32>()
                + fallback.content.len() * std::mem::size_of::<ratatui::buffer::Cell>()
                + content
                    .links
                    .iter()
                    .map(|link| link.label.len() + link.destination.len())
                    .sum::<usize>(),
        );
        let mut layout = Self {
            starts,
            blocks,
            headers: content.activity_headers,
            user_prompt_cards: content.user_prompt_cards,
            links: content.links,
            selectable_blocks: content.selectable,
            content_lines: u32::try_from(content.lines.len()).unwrap_or(u32::MAX),
            bytes: 0,
            fallback: (top, fallback),
            _active_surface: surface,
            cache_epoch: ACTIVE_MEMO
                .with(|slot| slot.borrow().as_ref().map(|context| context.expected)),
            omitted_earlier: content.omitted_earlier,
        };
        layout.bytes = layout.blocks.values().map(|block| block.bytes).sum();
        let first_visible = layout
            .starts
            .partition_point(|row| *row <= u32::from(top))
            .saturating_sub(1)
            / BLOCK_LINES;
        let next_clock = layout
            .blocks
            .values()
            .map(|b| b.last_used.load(std::sync::atomic::Ordering::Relaxed))
            .max()
            .unwrap_or(0)
            .saturating_add(1);
        if let Some(block) = layout.blocks.get(&first_visible) {
            if let Some(ticket) = &block.ticket {
                ticket.touch();
            }
            block
                .last_used
                .store(next_clock, std::sync::atomic::Ordering::Relaxed);
        }
        while layout.bytes > PAYLOAD_BUDGET {
            let Some((&id, _)) = layout
                .blocks
                .iter()
                .min_by_key(|(_, b)| b.last_used.load(std::sync::atomic::Ordering::Relaxed))
            else {
                break;
            };
            layout.bytes -= layout.blocks.remove(&id).unwrap().bytes;
        }
        layout
    }

    fn search_rows(&self) -> Option<Vec<(String, u32)>> {
        let count = self.starts.len().saturating_sub(1);
        let mut rows = Vec::with_capacity(count);
        for index in 0..count {
            let block = self.blocks.get(&(index / BLOCK_LINES))?;
            let line = block.lines.get(index % BLOCK_LINES)?;
            let text = line
                .spans
                .iter()
                .map(|span| span.content.as_ref())
                .collect::<String>();
            let visual = self.starts.get(index).copied().unwrap_or(0);
            rows.push((text, visual));
        }
        Some(rows)
    }

    fn rows(&self) -> u16 {
        self.starts
            .last()
            .copied()
            .unwrap_or(0)
            .min(u16::MAX as u32) as u16
    }

    fn has_view(&self, top: u16, height: u16) -> bool {
        if self.fallback.0 == top && self.fallback.1.area.height == height {
            return true;
        }
        let begin = self
            .starts
            .partition_point(|row| *row <= u32::from(top))
            .saturating_sub(1);
        let end = self
            .starts
            .partition_point(|row| *row < u32::from(top) + u32::from(height));
        (begin..end.min(self.starts.len().saturating_sub(1)))
            .all(|line| self.blocks.contains_key(&(line / BLOCK_LINES)))
    }

    fn draw(
        &self,
        frame: &mut ratatui::Frame,
        area: Rect,
        top: u16,
        clock: u64,
        dirty_rows: &mut [bool],
    ) {
        let begin = self
            .starts
            .partition_point(|row| *row <= u32::from(top))
            .saturating_sub(1);
        let end = self
            .starts
            .partition_point(|row| *row < u32::from(top) + u32::from(area.height));
        if (begin..end.min(self.starts.len().saturating_sub(1)))
            .all(|line| self.blocks.contains_key(&(line / BLOCK_LINES)))
        {
            for index in begin..end.min(self.starts.len().saturating_sub(1)) {
                let block = &self.blocks[&(index / BLOCK_LINES)];
                if let Some(ticket) = &block.ticket {
                    ticket.touch();
                }
                block
                    .last_used
                    .store(clock, std::sync::atomic::Ordering::Relaxed);
                draw_line(
                    frame.buffer_mut(),
                    area,
                    &block.lines[index % BLOCK_LINES],
                    self.starts[index],
                    self.starts[index + 1],
                    top,
                    dirty_rows,
                );
            }
        } else if self.fallback.0 == top && self.fallback.1.area.height == area.height {
            for y in 0..area.height {
                for x in 0..area.width {
                    frame.buffer_mut()[(area.x + x, area.y + y)] = self.fallback.1[(x, y)].clone();
                }
                if let Some(slot) = dirty_rows.get_mut(usize::from(y)) {
                    *slot = true;
                }
            }
        }
    }
}

fn draw_line(
    buffer: &mut ratatui::buffer::Buffer,
    area: Rect,
    line: &Line<'static>,
    start: u32,
    end: u32,
    top: u16,
    dirty_rows: &mut [bool],
) {
    let viewport_end = u32::from(top) + u32::from(area.height);
    if end <= u32::from(top) || start >= viewport_end {
        return;
    }
    let y = start.saturating_sub(u32::from(top)) as u16;
    let skip = u32::from(top).saturating_sub(start).min(u16::MAX as u32) as u16;
    let height = end
        .min(viewport_end)
        .saturating_sub(start.max(u32::from(top))) as u16;
    ratatui::widgets::Widget::render(
        Paragraph::new(line.clone())
            .style(line.style)
            .wrap(Wrap { trim: false })
            .scroll((skip, 0)),
        Rect::new(area.x, area.y + y, area.width, height),
        buffer,
    );
    for row in y..y.saturating_add(height) {
        if let Some(slot) = dirty_rows.get_mut(usize::from(row)) {
            *slot = true;
        }
    }
}

fn render_indexed(
    lines: &[Line<'static>],
    starts: &[u32],
    top: u16,
    buffer: &mut ratatui::buffer::Buffer,
    area: Rect,
) {
    let begin = starts
        .partition_point(|row| *row <= u32::from(top))
        .saturating_sub(1);
    let end = starts.partition_point(|row| *row < u32::from(top) + u32::from(area.height));
    for index in begin..end.min(lines.len()) {
        draw_line(
            buffer,
            area,
            &lines[index],
            starts[index],
            starts[index + 1],
            top,
            &mut [],
        );
    }
}

#[derive(Debug, Default)]
struct Inner {
    key: Option<Key>,
    layout: Option<Layout>,
    worker: Option<mpsc::Receiver<(Key, Layout)>>,
    clock: u64,
    builds: u64,
    observed_omitted_earlier: Option<usize>,
    hinted_links: Vec<crate::tui::link_hints::HintedTranscriptLink>,
    pinned_key: Option<Key>,
    pinned_window: Option<(usize, usize)>,
    pinned: Option<PinnedPromptIndex>,
}

#[derive(Debug)]
struct PinnedPromptIndex {
    heights: Vec<u32>,
    prompts: Vec<usize>,
    line_texts: Vec<String>,
    card_heights: Vec<(usize, usize)>,
}

impl PinnedPromptIndex {
    fn from_content(content: ConversationContent) -> Self {
        let mut heights = vec![1_u32; content.lines.len()];
        let mut card_heights = Vec::new();
        for card in &content.user_prompt_cards {
            let start = card.first_line;
            if start >= heights.len() {
                continue;
            }
            let card_height = u32::try_from(card.height).unwrap_or(1).max(1);
            heights[start] = card_height;
            for line in (start + 1)..start.saturating_add(card.height).min(heights.len()) {
                heights[line] = 0;
            }
            card_heights.push((start, card.height));
        }
        let prompts = content
            .user_prompt_cards
            .iter()
            .map(|card| card.first_line)
            .collect();
        let line_texts = content
            .lines
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect::<String>()
            })
            .collect();
        Self {
            heights,
            prompts,
            line_texts,
            card_heights,
        }
    }

    fn lookup(&self, viewport_top: u32) -> Option<(i32, String)> {
        let place = crate::tui::transcript::sticky_prompt_placement(
            &self.heights,
            &self.prompts,
            viewport_top,
        )?;
        let height = self
            .card_heights
            .iter()
            .find(|(first_line, _)| *first_line == place.prompt_row)
            .map(|(_, height)| *height)
            .unwrap_or(1);
        let end = place
            .prompt_row
            .saturating_add(height)
            .min(self.line_texts.len());
        let text = self.line_texts[place.prompt_row..end].join("\n");
        Some((place.offset, text))
    }
}

#[derive(Debug, Default)]
pub(crate) struct TranscriptCache {
    revision: Cell<u64>,
    inner: RefCell<Inner>,
    memo: Arc<Mutex<MarkdownMemo>>,
    epoch: Arc<std::sync::atomic::AtomicU64>,
    #[cfg(test)]
    async_build: Cell<bool>,
    #[cfg(test)]
    pinned_builds: Cell<u64>,
}

impl TranscriptCache {
    pub(crate) fn invalidate(&self) {
        self.revision.set(self.revision.get().wrapping_add(1));
    }
    /// Reclamation runs at the owner boundary, never while a worker holds its memo.
    pub(crate) fn maintain(&self) {
        let mut reclaimed = false;
        if let Ok(mut inner) = self.inner.try_borrow_mut() {
            if let Some(layout) = &mut inner.layout {
                let previous = layout.blocks.len();
                layout.blocks.retain(|_, block| {
                    block
                        .ticket
                        .as_ref()
                        .is_some_and(crate::cache_memory::Ticket::valid)
                });
                layout.bytes = layout.blocks.values().map(|block| block.bytes).sum();
                reclaimed |= previous != layout.blocks.len();
            }
        }
        if let Ok(mut memo) = self.memo.try_lock() {
            let previous = memo.documents.len();
            memo.reclaim();
            reclaimed |= previous != memo.documents.len();
        }
        if reclaimed {
            self.epoch
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    }
    pub(crate) fn pending(&self) -> bool {
        self.inner.borrow().worker.is_some()
    }

    #[cfg(test)]
    pub(crate) fn revision(&self) -> u64 {
        self.revision.get()
    }

    pub(crate) fn hinted_links(&self) -> Vec<crate::tui::link_hints::HintedTranscriptLink> {
        self.inner.borrow().hinted_links.clone()
    }

    #[cfg(test)]
    pub(crate) fn pinned_builds(&self) -> u64 {
        self.pinned_builds.get()
    }

    #[cfg(test)]
    pub(super) fn note_pinned_build(&self) {
        self.pinned_builds
            .set(self.pinned_builds.get().saturating_add(1));
    }

    pub(super) fn pinned_prompt_text(
        &self,
        state: &AppState,
        width: u16,
        viewport_top: u32,
        viewport_rows: Option<u16>,
    ) -> Option<(i32, String)> {
        let window = viewport_rows.map(|rows| {
            transcript_message_window(
                state.messages.len(),
                rows,
                state.transcript_scroll.bottom_offset(),
                state
                    .messages
                    .iter()
                    .rposition(|message| message.role == Role::User),
            )
        });
        let mut key = Key::for_state(state, width.max(1), viewport_rows.unwrap_or(0), false);
        let window_key = window
            .as_ref()
            .map(|range| (range.start, range.end))
            .unwrap_or((0, state.messages.len()));
        key.window_start = window_key.0;
        let mut inner = self.inner.borrow_mut();
        if inner.pinned_key.as_ref() != Some(&key) || inner.pinned_window != Some(window_key) {
            #[cfg(test)]
            self.note_pinned_build();
            let memo = MemoContext {
                memo: self.memo.clone(),
                epoch: self.epoch.clone(),
                expected: self.epoch.load(std::sync::atomic::Ordering::Relaxed),
            };
            let content = with_memo(memo, || {
                conversation_content(state, width.max(1), false, false, window)
            });
            inner.pinned = Some(PinnedPromptIndex::from_content(content));
            inner.pinned_key = Some(key);
            inner.pinned_window = Some(window_key);
        }
        inner
            .pinned
            .as_ref()
            .and_then(|index| index.lookup(viewport_top))
    }

    pub(crate) fn debug_stats(&self) -> (u64, usize, Option<usize>, bool) {
        let inner = self.inner.borrow();
        let layout = inner.layout.as_ref();
        let bytes = self
            .memo
            .try_lock()
            .ok()
            .map(|memo| memo.bytes + layout.map_or(0, |layout| layout.bytes));
        (
            inner.builds,
            layout.map_or(0, |layout| layout.blocks.len()),
            bytes,
            inner.worker.is_some(),
        )
    }

    #[cfg(test)]
    pub(crate) fn markdown_hits(&self) -> u64 {
        self.memo.lock().unwrap_or_else(|p| p.into_inner()).hits
    }

    #[cfg(test)]
    pub(crate) fn markdown_misses(&self) -> u64 {
        self.memo.lock().unwrap_or_else(|p| p.into_inner()).misses
    }

    #[cfg(test)]
    pub(crate) fn markdown_memo_bytes(&self) -> usize {
        self.memo.lock().unwrap_or_else(|p| p.into_inner()).bytes
    }

    #[cfg(test)]
    pub(crate) fn markdown_memo_entries(&self) -> usize {
        self.memo
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .documents
            .len()
    }

    pub(super) fn render(
        &self,
        frame: &mut ratatui::Frame,
        area: Rect,
        state: &AppState,
        focused: bool,
    ) -> u16 {
        if area.is_empty() {
            return 0;
        }
        state.transcript_scroll.note_viewport(area.height);
        self.maintain();
        let key = Key::for_state(state, area.width, area.height, focused);
        let mut inner = self.inner.borrow_mut();
        if let Some(result) = inner.worker.as_ref().and_then(|rx| match rx.try_recv() {
            Ok(result) => Some(Some(result)),
            Err(mpsc::TryRecvError::Disconnected) => Some(None),
            Err(mpsc::TryRecvError::Empty) => None,
        }) {
            inner.worker = None;
            if let Some((built_key, mut layout)) =
                result.filter(|(k, _)| k.compatible(&key) && k.generation == key.generation)
            {
                // Content revisions may advance during streaming. Display the compatible
                // snapshot while catching up; reclaimed generations retain only their viewport.
                if layout.cache_epoch.is_some_and(|epoch| {
                    epoch != self.epoch.load(std::sync::atomic::Ordering::Relaxed)
                }) {
                    layout.blocks.clear();
                    layout.bytes = 0;
                }
                inner.key = Some(built_key);
                inner.layout = Some(layout);
                inner.builds += 1;
            }
        }
        if inner.key.as_ref().is_some_and(|old| !old.compatible(&key)) {
            inner.layout = None;
        }
        let offset = state.transcript_scroll.bottom_offset();
        let mut controls = Vec::new();
        append_conversation_controls(&mut controls, state, area.width, true);
        append_private_move_progress(&mut controls, state, area.width);
        let control_rows = controls
            .iter()
            .map(|line| {
                Paragraph::new(line.clone())
                    .wrap(Wrap { trim: false })
                    .line_count(area.width)
            })
            .sum::<usize>()
            .min(u16::MAX as usize) as u16;
        let missing_view = inner.layout.as_ref().is_some_and(|layout| {
            let top = layout
                .rows()
                .saturating_add(control_rows)
                .saturating_sub(area.height)
                .saturating_sub(offset);
            !layout.has_view(top, area.height)
        });
        if (inner.key.as_ref() != Some(&key) || missing_view) && inner.worker.is_none() {
            let build = snapshot(state, area.width, focused, area.height);
            let worker_payload =
                crate::cache_memory::Essential::new("active transcript worker buffers");
            worker_payload.set(state.memory_observer.history_estimate());
            let memo = MemoContext {
                memo: self.memo.clone(),
                epoch: self.epoch.clone(),
                expected: self.epoch.load(std::sync::atomic::Ordering::Relaxed),
            };
            let previous = inner
                .layout
                .as_ref()
                .map_or_else(BTreeMap::new, |l| l.blocks.clone());
            #[cfg(test)]
            let inline = !self.async_build.get();
            #[cfg(not(test))]
            let inline = false;
            if inline || tokio::runtime::Handle::try_current().is_err() {
                inner.layout = Some(with_memo(memo, || {
                    Layout::build(
                        build(),
                        area.width,
                        offset,
                        area.height,
                        control_rows,
                        previous,
                        palette(state),
                    )
                }));
                inner.key = Some(key.clone());
                inner.builds += 1;
            } else {
                let (tx, rx) = mpsc::channel();
                let width = area.width;
                let height = area.height;
                let theme = key.theme;
                tokio::task::spawn_blocking(move || {
                    let _worker_payload = worker_payload;
                    let _ = tx.send((
                        key,
                        with_memo(memo, || {
                            Layout::build(
                                build(),
                                width,
                                offset,
                                height,
                                control_rows,
                                previous,
                                theme,
                            )
                        }),
                    ));
                });
                inner.worker = Some(rx);
            }
        }
        inner.clock = inner.clock.saturating_add(1);
        let base_rows = inner.layout.as_ref().map_or(0, Layout::rows);
        let paint_maximum = base_rows
            .saturating_add(control_rows)
            .saturating_sub(area.height);
        let omitted_rows = u16::try_from(
            inner
                .layout
                .as_ref()
                .map(|layout| layout.omitted_earlier.saturating_mul(2))
                .unwrap_or(0),
        )
        .unwrap_or(u16::MAX);
        let virtual_maximum = paint_maximum.saturating_add(omitted_rows);
        let omitted_earlier = inner.layout.as_ref().map(|layout| layout.omitted_earlier);
        let followed = match omitted_earlier {
            Some(omitted) => {
                if inner
                    .observed_omitted_earlier
                    .is_some_and(|previous| omitted < previous)
                {
                    state.transcript_scroll.suppress_growth_adjustment();
                }
                inner.observed_omitted_earlier = Some(omitted);
                state
                    .transcript_scroll
                    .observe_rendered_maximum(virtual_maximum)
            }
            None => state.transcript_scroll.bottom_offset(),
        };
        let scroll = paint_maximum.saturating_sub(followed.min(paint_maximum));
        let mut pending_hints = Vec::new();
        let mut dirty_rows = vec![false; usize::from(area.height)];
        if let Some(layout) = &inner.layout {
            layout.draw(frame, area, scroll, inner.clock, &mut dirty_rows);
            let targets = layout
                .headers
                .iter()
                .filter(|header| {
                    let row = layout.starts[header.line_index];
                    row >= u32::from(scroll) && row < u32::from(scroll) + u32::from(area.height)
                })
                .map(|header| crate::tui::transcript::ActivityHitTarget {
                    key: header.key.clone(),
                    row: layout.starts[header.line_index],
                    left: area.x.saturating_add(header.left).min(area.right()),
                    right: area
                        .x
                        .saturating_add(header.left)
                        .saturating_add(header.width)
                        .min(area.right()),
                })
                .collect();
            state.transcript_scroll.set_activity_hit_targets(targets);
            let user_targets = layout
                .user_prompt_cards
                .iter()
                .filter_map(|card| {
                    let first_row = *layout.starts.get(card.first_line)?;
                    let last_row = layout
                        .starts
                        .get(card.first_line + card.height.saturating_sub(1))
                        .copied()
                        .unwrap_or(first_row);
                    let visible_top = u32::from(scroll);
                    let visible_bottom = visible_top + u32::from(area.height);
                    if last_row < visible_top || first_row >= visible_bottom {
                        return None;
                    }
                    let y_start = first_row.saturating_sub(visible_top);
                    let y_end = last_row
                        .saturating_sub(visible_top)
                        .min(u32::from(area.height));
                    let height = y_end.saturating_sub(y_start).max(1);
                    Some(crate::tui::transcript::UserPromptHitTarget {
                        message_index: card.message_index,
                        x: area.x,
                        y: area.y.saturating_add(y_start as u16),
                        width: area.width,
                        height: height as u16,
                    })
                })
                .collect();
            state
                .transcript_scroll
                .set_user_prompt_hit_targets(user_targets);
            state
                .transcript_scroll
                .set_blocks(layout.selectable_blocks.clone());
            state
                .transcript_scroll
                .set_content_lines(layout.content_lines);
            let pending_search = state.transcript_search.as_ref().is_some_and(|search| {
                search.scroll_epoch != state.transcript_scroll.applied_search_epoch()
            });
            if pending_search {
                if let Some(rows) = layout.search_rows() {
                    super::note_transcript_search(state, &rows, area.height);
                } else {
                    let lines = super::transcript_search_lines_at(state, area.width);
                    let rows = lines
                        .into_iter()
                        .enumerate()
                        .map(|(index, text)| (text, u32::try_from(index).unwrap_or(u32::MAX)))
                        .collect::<Vec<_>>();
                    super::note_transcript_search(state, &rows, area.height);
                }
            }
            pending_hints = crate::tui::link_hints::hinted_visible_links(
                frame.buffer_mut(),
                area,
                &layout.links,
                &state.workspace,
            );
            if state.terminal_hyperlinks_supported {
                apply_hyperlinks(frame.buffer_mut(), area, &layout.links, &state.workspace);
            }
            if let Some(mode) = state.transcript_link_mode.as_ref() {
                let theme = super::palette(state);
                crate::tui::link_hints::paint_link_hints(
                    frame.buffer_mut(),
                    &pending_hints,
                    mode.selected,
                    theme.accent,
                    theme.surface,
                );
            }
        } else {
            state.transcript_scroll.clear_activity_hit_targets();
            state.transcript_scroll.clear_user_prompt_hit_targets();
        }
        inner.hinted_links = pending_hints;
        let mut row = u32::from(base_rows);
        let theme = palette(state);
        for line in &controls {
            let line = apply_transcript_fallback_line(line.clone(), theme);
            let next = row.saturating_add(
                Paragraph::new(line.clone())
                    .wrap(Wrap { trim: false })
                    .line_count(area.width) as u32,
            );
            draw_line(
                frame.buffer_mut(),
                area,
                &line,
                row,
                next,
                scroll,
                &mut dirty_rows,
            );
            row = next;
        }
        // Cursor blink changes only the visible cells, never markdown/layout.
        for (row, dirty) in dirty_rows.iter().enumerate() {
            if !*dirty {
                continue;
            }
            let y = area
                .top()
                .saturating_add(u16::try_from(row).unwrap_or(u16::MAX));
            if y >= area.bottom() {
                continue;
            }
            for x in area.left()..area.right() {
                let cell = &mut frame.buffer_mut()[(x, y)];
                if cell.symbol() == "▌" && cell.fg == Color::DarkGray {
                    if state.cursor_blink_visible {
                        cell.modifier.remove(Modifier::HIDDEN);
                    } else {
                        cell.modifier.insert(Modifier::HIDDEN);
                    }
                }
            }
        }
        scroll
    }
}

fn snapshot(
    state: &AppState,
    width: u16,
    focused: bool,
    viewport_rows: u16,
) -> impl FnOnce() -> ConversationContent + Send + 'static {
    let window = laid_out_message_window(state, viewport_rows);
    let theme = active_theme(state);
    let auto = state.theme_manager.is_none() && state.terminal_theme_auto;
    macro_rules! capture {
        ($($field:ident),* $(,)?) => {{
            $(let $field = state.$field.clone();)*
            move || {
                let mut copy = AppState::new(crate::context::ShellHistory::in_memory());
                $(copy.$field = $field;)*
                copy.ui_theme = theme; copy.terminal_theme_auto = auto;
                copy.cursor_blink_visible = true;
                conversation_content(&copy, width, true, focused, Some(window))
            }
        }};
    }
    capture!(
        messages,
        streaming,
        transcript_annotations,
        transcript_agent_summaries,
        live_agent_activity,
        agent_activity_now,
        agent_activity_focus,
        active_agent_turn_id,
        context_checkpoint,
        fallback_provenance,
        session_history,
        show_thinking,
        show_line_numbers,
        show_transcript_timestamps,
        show_assistant_footers,
        max_prose_width,
        reduced_motion,
        expanded_blocks,
        composer_focus,
        transcript_selection,
        user_prompt_scroll,
        workspace,
        command_presentations,
        file_activity_presentations,
        terminal_appearance,
        color_depth,
        code_theme,
        keymap,
        cwd,
        screen_reader,
        job_list,
        foreground_job
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct MarkdownCacheHint {
    stamp: i64,
    role: u8,
    kind: u8,
    collapsed: bool,
    cacheable: bool,
}

impl MarkdownCacheHint {
    pub(super) fn message(stamp: i64, role: u8, kind: u8, collapsed: bool) -> Self {
        Self {
            stamp,
            role,
            kind,
            collapsed,
            cacheable: true,
        }
    }

    pub(super) fn streaming() -> Self {
        Self {
            stamp: 0,
            role: 0,
            kind: 0,
            collapsed: false,
            cacheable: false,
        }
    }
}

impl Default for MarkdownCacheHint {
    fn default() -> Self {
        Self {
            stamp: 0,
            role: 0,
            kind: 0,
            collapsed: false,
            cacheable: true,
        }
    }
}

pub(super) const MARKDOWN_KIND_BODY: u8 = 1;
pub(super) const MARKDOWN_KIND_THINKING: u8 = 2;
pub(super) const MARKDOWN_ROLE_ASSISTANT: u8 = 2;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct MemoKey {
    text: [u8; 32],
    width: u16,
    numbers: bool,
    syntax: bool,
    theme: ThemePalette,
    prose_width: Option<u16>,
    stamp: i64,
    role: u8,
    kind: u8,
    collapsed: bool,
    no_color: bool,
}

#[derive(Debug, Default)]
struct MarkdownMemo {
    documents: HashMap<
        MemoKey,
        (
            crate::markdown::MarkdownDocument,
            usize,
            u64,
            crate::cache_memory::Ticket,
        ),
    >,
    bytes: usize,
    clock: u64,
    #[cfg(test)]
    hits: u64,
    #[cfg(test)]
    misses: u64,
}

impl MarkdownMemo {
    fn reclaim(&mut self) {
        self.documents.retain(|_, (_, _, _, ticket)| ticket.valid());
        self.bytes = self.documents.values().map(|(_, bytes, _, _)| *bytes).sum();
    }
}
#[derive(Clone)]
struct MemoContext {
    memo: Arc<Mutex<MarkdownMemo>>,
    epoch: Arc<std::sync::atomic::AtomicU64>,
    expected: u64,
}
impl MemoContext {
    fn valid(&self) -> bool {
        self.epoch.load(std::sync::atomic::Ordering::Relaxed) == self.expected
    }
}
thread_local! {
    static ACTIVE_MEMO: RefCell<Option<MemoContext>> = const { RefCell::new(None) };
    static MARKDOWN_HINT: Cell<MarkdownCacheHint> =
        const { Cell::new(MarkdownCacheHint {
            stamp: 0,
            role: 0,
            kind: 0,
            collapsed: false,
            cacheable: true,
        }) };
}

fn with_memo<T>(memo: MemoContext, operation: impl FnOnce() -> T) -> T {
    struct Restore(Option<MemoContext>);
    impl Drop for Restore {
        fn drop(&mut self) {
            ACTIVE_MEMO.with(|slot| *slot.borrow_mut() = self.0.take());
        }
    }
    let _restore = Restore(ACTIVE_MEMO.with(|slot| slot.replace(Some(memo))));
    operation()
}

pub(super) struct MemoBind {
    owned: bool,
}

impl Drop for MemoBind {
    fn drop(&mut self) {
        if self.owned {
            ACTIVE_MEMO.with(|slot| *slot.borrow_mut() = None);
        }
    }
}

pub(super) fn bind_memo_if_needed(cache: &TranscriptCache) -> MemoBind {
    if ACTIVE_MEMO.with(|slot| slot.borrow().is_some()) {
        return MemoBind { owned: false };
    }
    let memo = MemoContext {
        memo: cache.memo.clone(),
        epoch: cache.epoch.clone(),
        expected: cache.epoch.load(std::sync::atomic::Ordering::Relaxed),
    };
    ACTIVE_MEMO.with(|slot| *slot.borrow_mut() = Some(memo));
    MemoBind { owned: true }
}

pub(super) fn with_markdown_hint<T>(hint: MarkdownCacheHint, operation: impl FnOnce() -> T) -> T {
    struct Restore(MarkdownCacheHint);
    impl Drop for Restore {
        fn drop(&mut self) {
            MARKDOWN_HINT.with(|slot| slot.set(self.0));
        }
    }
    let previous = MARKDOWN_HINT.with(|slot| slot.replace(hint));
    let _restore = Restore(previous);
    operation()
}

fn current_markdown_hint() -> MarkdownCacheHint {
    MARKDOWN_HINT.with(Cell::get)
}

fn memo_key(
    input: &str,
    width: u16,
    numbers: bool,
    syntax: bool,
    theme: ThemePalette,
    prose_width: Option<u16>,
) -> MemoKey {
    use sha2::{Digest, Sha256};
    let hint = current_markdown_hint();
    MemoKey {
        text: Sha256::digest(input.as_bytes()).into(),
        width,
        numbers,
        syntax,
        theme,
        prose_width,
        stamp: hint.stamp,
        role: hint.role,
        kind: hint.kind,
        collapsed: hint.collapsed,
        no_color: no_color_enabled(),
    }
}

fn forget_stale_message_entries(memo: &mut MarkdownMemo, key: &MemoKey) {
    if key.stamp == 0 && key.role == 0 && key.kind == 0 {
        return;
    }
    let stale = memo
        .documents
        .keys()
        .filter(|existing| {
            existing.stamp == key.stamp
                && existing.role == key.role
                && existing.kind == key.kind
                && existing.text != key.text
        })
        .cloned()
        .collect::<Vec<_>>();
    for old in stale {
        if let Some((_, bytes, _, _)) = memo.documents.remove(&old) {
            memo.bytes = memo.bytes.saturating_sub(bytes);
        }
    }
}

pub(super) fn memo_document(
    input: &str,
    width: u16,
    numbers: bool,
    syntax: bool,
    theme: ThemePalette,
    prose_width: Option<u16>,
) -> Option<crate::markdown::MarkdownDocument> {
    if !current_markdown_hint().cacheable {
        return None;
    }
    let memo = ACTIVE_MEMO.with(|slot| slot.borrow().clone())?;
    if !memo.valid() {
        return None;
    }
    let key = memo_key(input, width, numbers, syntax, theme, prose_width);
    let mut memo = memo.memo.lock().unwrap_or_else(|p| p.into_inner());
    memo.reclaim();
    memo.clock = memo.clock.saturating_add(1);
    let clock = memo.clock;
    let cached = memo.documents.get_mut(&key).map(|(doc, _, age, ticket)| {
        ticket.touch();
        *age = clock;
        doc.clone()
    });
    #[cfg(test)]
    if cached.is_some() {
        memo.hits = memo.hits.saturating_add(1);
    } else {
        memo.misses = memo.misses.saturating_add(1);
    }
    cached
}

pub(super) fn memo_insert(
    input: &str,
    width: u16,
    numbers: bool,
    syntax: bool,
    theme: ThemePalette,
    prose_width: Option<u16>,
    doc: &crate::markdown::MarkdownDocument,
) {
    if !current_markdown_hint().cacheable {
        return;
    }
    let Some(memo) = ACTIVE_MEMO.with(|slot| slot.borrow().clone()) else {
        return;
    };
    if !memo.valid() {
        return;
    }
    let bytes = doc.lines.iter().map(line_bytes).sum::<usize>()
        + doc
            .links
            .iter()
            .map(|l| l.label.len() + l.destination.len())
            .sum::<usize>();
    if bytes > PAYLOAD_BUDGET {
        return;
    }
    let key = memo_key(input, width, numbers, syntax, theme, prose_width);
    let mut guard = memo.memo.lock().unwrap_or_else(|p| p.into_inner());
    if !memo.valid() {
        return;
    }
    let memo = &mut *guard;
    memo.reclaim();
    forget_stale_message_entries(memo, &key);
    if let Some((_, previous, _, _)) = memo.documents.remove(&key) {
        memo.bytes -= previous;
    }
    while memo.bytes + bytes > PAYLOAD_BUDGET {
        let Some(old) = memo
            .documents
            .iter()
            .min_by_key(|(_, (_, _, age, _))| *age)
            .map(|(key, _)| key.clone())
        else {
            break;
        };
        memo.bytes -= memo.documents.remove(&old).unwrap().1;
    }
    let Some(ticket) = crate::cache_memory::reserve_wait("Markdown memo entries", bytes) else {
        return;
    };
    let clock = memo.clock;
    memo.documents
        .insert(key, (doc.clone(), bytes, clock, ticket));
    memo.bytes += bytes;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indexed_rows_match_whole_paragraph_with_unicode_and_empty_lines() {
        for width in [1, 7, 40, 100] {
            let lines = vec![
                Line::from("你好 👩🏽‍💻 and a long word wraps cleanly"),
                Line::from(""),
                Line::from("    indented text\tand more"),
                Line::from(vec![
                    Span::styled("bold ", Style::default().add_modifier(Modifier::BOLD)),
                    Span::raw("ordinary"),
                ]),
            ]
            .into_iter()
            .map(settle_transcript_line)
            .collect::<Vec<_>>();
            let rows = Paragraph::new(Text::from(lines.clone()))
                .wrap(Wrap { trim: false })
                .line_count(width);
            let layout = Layout::build(
                ConversationContent {
                    lines: lines.clone(),
                    activity_headers: Vec::new(),
                    user_prompt_cards: Vec::new(),
                    links: Vec::new(),
                    omitted_earlier: 0,
                    selectable: Vec::new(),
                },
                width,
                0,
                5,
                0,
                BTreeMap::new(),
                palette(&crate::tui::test_support::test_state()),
            );
            assert_eq!(usize::from(layout.rows()), rows);
            for top in 0..rows.saturating_sub(1) {
                let area = Rect::new(0, 0, width, 5);
                let mut expected = ratatui::buffer::Buffer::empty(area);
                let mut actual = expected.clone();
                ratatui::widgets::Widget::render(
                    Paragraph::new(Text::from(lines.clone()))
                        .wrap(Wrap { trim: false })
                        .scroll((top as u16, 0)),
                    area,
                    &mut expected,
                );
                render_indexed(&lines, &layout.starts, top as u16, &mut actual, area);
                assert_eq!(actual, expected, "width={width}, top={top}");
            }
        }
    }

    #[test]
    fn tabbed_diff_line_does_not_share_a_row_with_the_following_header() {
        let plain = Line::from("no tabs here");
        assert_eq!(settle_transcript_line(plain.clone()), plain);
        let width = 24u16;
        let tail = "d ? &hi : &fg, font,";
        let diff = format!("+\t\t\t\t{tail}");
        let header = "search_replace";
        let layout = Layout::build(
            ConversationContent {
                lines: vec![Line::from(diff), Line::from(header)],
                activity_headers: Vec::new(),
                user_prompt_cards: Vec::new(),
                links: Vec::new(),
                omitted_earlier: 0,
                selectable: Vec::new(),
            },
            width,
            0,
            12,
            0,
            BTreeMap::new(),
            palette(&crate::tui::test_support::test_state()),
        );
        let painted = layout.blocks[&0].lines.clone();
        let area = Rect::new(0, 0, width, 12);
        let mut buffer = ratatui::buffer::Buffer::empty(area);
        render_indexed(&painted, &layout.starts, 0, &mut buffer, area);
        let header_row = layout.starts[1] as u16;
        assert!(
            header_row > 0,
            "the diff line occupies the row above the header"
        );
        assert_eq!(buffer[(0, header_row)].symbol(), "s");
        let row_text: String = (0..width)
            .map(|column| buffer[(column, header_row)].symbol())
            .collect();
        assert!(row_text.contains(header));
        assert!(!row_text.contains("font"));
        assert!(!row_text.contains("hi"));
        let mut above = String::new();
        for row in 0..header_row {
            for column in 0..width {
                above.push_str(buffer[(column, row)].symbol());
            }
        }
        assert!(above.contains("font"));
    }

    #[test]
    fn composer_and_blink_reuse_layout_and_expansion_invalidates_it() {
        let mut state = crate::tui::test_support::test_state();
        state.messages.push(crate::app::Message {
            retrieved_spans: Some(Vec::new()),
            role: crate::app::Role::Assistant,
            content: "history ".repeat(1000),
            thinking: None,
            tool_calls: None,
            response_items: Vec::new(),
            timestamp: chrono::Utc::now(),
        });
        crate::tui::test_support::render_to_text(&state, 100, 30);
        let builds = state.transcript_cache.inner.borrow().builds;
        state.input = "typed".into();
        state.cursor_blink_visible = false;
        crate::tui::test_support::render_to_text(&state, 100, 30);
        assert_eq!(state.transcript_cache.inner.borrow().builds, builds);
        state.show_thinking = !state.show_thinking;
        crate::tui::test_support::render_to_text(&state, 100, 30);
        assert_eq!(state.transcript_cache.inner.borrow().builds, builds + 1);
    }

    #[test]
    fn bug257_four_thousand_messages_have_bounded_warm_composer_latency() {
        let mut state = crate::tui::test_support::test_state();
        state.messages = (0..4096)
            .map(|index| crate::app::Message {
                retrieved_spans: Some(Vec::new()),
                role: crate::app::Role::Assistant,
                content: format!("Row {index}: **Unicode** 你好 `code` and normal text."),
                thinking: None,
                tool_calls: None,
                response_items: Vec::new(),
                timestamp: chrono::Utc::now(),
            })
            .collect();
        crate::tui::test_support::render_to_text(&state, 100, 30);
        let builds = state.transcript_cache.inner.borrow().builds;
        let mut samples = Vec::new();
        for index in 0..64 {
            state.input.push(char::from(b'a' + index % 26));
            state.input_cursor = state.input.len();
            let start = std::time::Instant::now();
            crate::tui::test_support::render_to_text(&state, 100, 30);
            samples.push(start.elapsed());
        }
        samples.sort();
        let p95 = samples[samples.len() * 95 / 100];
        eprintln!("BUG-257 warm 4096-message render p95: {p95:?}");
        assert!(
            p95 < std::time::Duration::from_millis(100),
            "warm p95: {p95:?}"
        );
        assert_eq!(state.transcript_cache.inner.borrow().builds, builds);
        assert!(
            state
                .transcript_cache
                .inner
                .borrow()
                .layout
                .as_ref()
                .unwrap()
                .bytes
                <= PAYLOAD_BUDGET
        );
        assert!(state.transcript_cache.memo.lock().unwrap().bytes <= PAYLOAD_BUDGET);
    }

    #[test]
    fn bug257_blocks_reuse_rows_and_evict_without_discarding_canonical_layout() {
        let lines: Vec<_> = (0..4096)
            .map(|index| Line::from(format!("row {index} 你好")))
            .collect();
        let build = |lines| ConversationContent {
            lines,
            activity_headers: Vec::new(),
            user_prompt_cards: Vec::new(),
            links: Vec::new(),
            omitted_earlier: 0,
            selectable: Vec::new(),
        };
        let theme = palette(&crate::tui::test_support::test_state());
        let layout = Layout::build(build(lines.clone()), 80, 0, 24, 0, BTreeMap::new(), theme);
        let first = layout.blocks[&0].clone();
        let mut changed = lines;
        changed.push(Line::from("new tail"));
        let next = Layout::build(build(changed), 80, 0, 24, 0, layout.blocks, theme);
        assert!(Arc::ptr_eq(&first, &next.blocks[&0]));
        assert_eq!(next.starts.len(), 4098);
        let oversized = Layout::build(
            build(vec![Line::from("x".repeat(PAYLOAD_BUDGET + 1024))]),
            80,
            0,
            24,
            3,
            BTreeMap::new(),
            theme,
        );
        assert!(oversized.bytes <= PAYLOAD_BUDGET);
        assert!(oversized.blocks.is_empty());
        let top = oversized.rows().saturating_add(3).saturating_sub(24);
        assert!(oversized.has_view(top, 24));
        assert_eq!(
            oversized.starts.len(),
            2,
            "row index survives styled-payload eviction"
        );
    }

    #[tokio::test]
    async fn bug257_workers_keep_history_visible_and_discard_other_session_results() {
        let mut state = crate::tui::test_support::test_state();
        let message = |text: &str| crate::app::Message {
            retrieved_spans: Some(Vec::new()),
            role: crate::app::Role::Assistant,
            content: text.into(),
            thinking: None,
            tool_calls: None,
            response_items: Vec::new(),
            timestamp: chrono::Utc::now(),
        };
        state.messages.push(message("previous visible history"));
        crate::tui::test_support::render_to_text(&state, 100, 30);
        state.transcript_cache.async_build.set(true);
        state.stream_generation += 1;
        state.messages.push(message("new tail"));
        state.transcript_cache.invalidate();
        let while_building = crate::tui::test_support::render_to_text(&state, 100, 30);
        assert!(state.transcript_cache.pending());
        assert!(while_building.contains("previous visible history"));
        state.current_session = Some(crate::session::SessionV2::new(
            "different",
            ".",
            "test",
            "model",
            Vec::new(),
        ));
        state.messages = vec![message("different session visible")];
        state.stream_generation += 1;
        let switched = crate::tui::test_support::render_to_text(&state, 100, 30);
        assert!(!switched.contains("previous visible history"));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        loop {
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
            let rendered = crate::tui::test_support::render_to_text(&state, 100, 30);
            if !state.transcript_cache.pending() {
                assert!(rendered.contains("different session visible"));
                assert!(!rendered.contains("previous visible history"));
                break;
            }
            assert!(std::time::Instant::now() < deadline);
        }
    }
    #[test]
    fn ocx_memory_pressure_releases_payloads_and_regenerates_identical_view() {
        for width in [60, 100] {
            let mut state = crate::tui::test_support::test_state();
            state.messages.push(crate::app::Message {
                retrieved_spans: Some(Vec::new()),
                role: crate::app::Role::Assistant,
                content: "**Memory** renders Unicode 你好 and `code`.\n".repeat(100),
                thinking: None,
                tool_calls: None,
                response_items: vec![crate::agent::stream::ProviderResponseItem::NativeContent { source: crate::agent::stream::ProviderStateSourceV1::for_test("memory-fixture", crate::agent::ProviderProtocol::AnthropicMessages), model: "memory-model".into(), prefix_sha256: "a".repeat(64), content: vec![serde_json::json!({"type":"thinking", "thinking":"", "signature":"OPAQUE_MEMORY_REPLAY"})] }],
                timestamp: chrono::Utc::now(),
            });
            let canonical = state.messages.clone();
            let before = crate::tui::test_support::render_to_text(&state, width, 30);
            let before_bytes = state.transcript_cache.debug_stats().2.unwrap();
            assert!(before_bytes > 0);
            {
                let inner = state.transcript_cache.inner.borrow();
                for block in inner.layout.as_ref().unwrap().blocks.values() {
                    block.ticket.as_ref().unwrap().revoke_for_test();
                }
            }
            {
                let memo = state.transcript_cache.memo.lock().unwrap();
                for (_, _, _, ticket) in memo.documents.values() {
                    ticket.revoke_for_test();
                }
            }
            state.transcript_cache.maintain();
            assert!(state.transcript_cache.debug_stats().2.unwrap() < before_bytes);
            state.transcript_cache.invalidate();
            let after = crate::tui::test_support::render_to_text(&state, width, 30);
            assert_eq!(after, before);
            assert_eq!(state.messages, canonical);
        }
    }
    #[test]
    fn ocx_memory_invalidated_workers_cannot_repopulate_markdown_memo() {
        let cache = TranscriptCache::default();
        let stale = MemoContext {
            memo: cache.memo.clone(),
            epoch: cache.epoch.clone(),
            expected: 0,
        };
        cache
            .epoch
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let doc = crate::markdown::MarkdownDocument {
            lines: vec![Line::from("late worker")],
            links: Vec::new(),
        };
        let theme = palette(&crate::tui::test_support::test_state());
        with_memo(stale, || {
            memo_insert("late worker", 80, false, true, theme, None, &doc)
        });
        assert!(cache.memo.lock().unwrap().documents.is_empty());
    }
    #[test]
    fn ocx_memory_pane_teardown_releases_shared_block_reservations() {
        let content = ConversationContent {
            lines: vec![Line::from("owned pane payload")],
            activity_headers: Vec::new(),
            user_prompt_cards: Vec::new(),
            links: Vec::new(),
            omitted_earlier: 0,
            selectable: Vec::new(),
        };
        let layout = Layout::build(
            content,
            80,
            0,
            20,
            0,
            BTreeMap::new(),
            palette(&crate::tui::test_support::test_state()),
        );
        let ticket = layout.blocks[&0].ticket.as_ref().unwrap();
        let weak = std::sync::Arc::downgrade(&layout.blocks[&0]);
        assert!(ticket.valid());
        drop(layout);
        assert!(weak.upgrade().is_none());
    }
    #[tokio::test]
    async fn ocx_memory_streaming_revisions_do_not_starve_snapshot_display() {
        let mut state = crate::tui::test_support::test_state();
        state.transcript_cache.async_build.set(true);
        state.messages.push(crate::app::Message {
            retrieved_spans: Some(Vec::new()),
            role: crate::app::Role::Assistant,
            content: "Streaming snapshot remains visible ".repeat(2048),
            thinking: None,
            tool_calls: None,
            response_items: Vec::new(),
            timestamp: chrono::Utc::now(),
        });
        crate::tui::test_support::render_to_text(&state, 100, 30);
        assert!(state.transcript_cache.pending());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            state.messages[0].content.push_str(" delta");
            state.transcript_cache.invalidate();
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
            let rendered = crate::tui::test_support::render_to_text(&state, 100, 30);
            if state.transcript_cache.inner.borrow().builds > 0 {
                assert!(rendered.contains("snapshot remains visible"));
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "compatible snapshots must display before streaming stops"
            );
        }
    }

    fn mixed_fold_calls() -> Vec<crate::tui::transcript::ToolFoldCall> {
        use crate::tui::transcript::{ToolFoldCall, ToolFoldKind};
        vec![
            ToolFoldCall {
                id: "read-1".into(),
                kind: ToolFoldKind::Read,
            },
            ToolFoldCall {
                id: "read-2".into(),
                kind: ToolFoldKind::Read,
            },
            ToolFoldCall {
                id: "read-3".into(),
                kind: ToolFoldKind::Read,
            },
            ToolFoldCall {
                id: "search-1".into(),
                kind: ToolFoldKind::Search,
            },
            ToolFoldCall {
                id: "search-2".into(),
                kind: ToolFoldKind::Search,
            },
            ToolFoldCall {
                id: "edit-1".into(),
                kind: ToolFoldKind::Edit {
                    added: 8,
                    removed: 1,
                },
            },
            ToolFoldCall {
                id: "edit-2".into(),
                kind: ToolFoldKind::Edit {
                    added: 4,
                    removed: 3,
                },
            },
            ToolFoldCall {
                id: "command-1".into(),
                kind: ToolFoldKind::Command,
            },
        ]
    }

    fn layout_folded(
        calls: &[crate::tui::transcript::ToolFoldCall],
        density: crate::tui::transcript::TranscriptDensity,
        expanded: &std::collections::BTreeSet<String>,
    ) -> Layout {
        let lines = crate::tui::transcript::fold_tool_run(calls, density, expanded)
            .into_iter()
            .map(|row| Line::from(row.text))
            .collect();
        Layout::build(
            ConversationContent {
                lines,
                activity_headers: Vec::new(),
                user_prompt_cards: Vec::new(),
                links: Vec::new(),
                omitted_earlier: 0,
                selectable: Vec::new(),
            },
            100,
            0,
            24,
            0,
            BTreeMap::new(),
            palette(&crate::tui::test_support::test_state()),
        )
    }

    #[test]
    fn folded_run_is_measured_after_folding_and_reads_stay_folded() {
        use crate::tui::transcript::TranscriptDensity;
        let calls = mixed_fold_calls();
        let expanded = std::collections::BTreeSet::new();
        let default_rows = layout_folded(&calls, TranscriptDensity::Default, &expanded).rows();
        let detailed_rows = layout_folded(&calls, TranscriptDensity::Detailed, &expanded).rows();
        assert!(default_rows < detailed_rows);
        let detailed =
            crate::tui::transcript::fold_tool_run(&calls, TranscriptDensity::Detailed, &expanded);
        assert!(detailed.len() < calls.len());
        assert_eq!(
            detailed
                .iter()
                .filter(|row| row.text.starts_with("Explored"))
                .count(),
            1
        );
        assert!(detailed.iter().all(|row| row.text != "Read file"));
        assert_eq!(PAYLOAD_BUDGET, 16 * 1024 * 1024);
        assert_eq!(BLOCK_LINES, 128);
    }

    #[test]
    fn cache_key_changes_when_density_or_expanded_runs_change() {
        use crate::tui::transcript::TranscriptDensity;
        let state = crate::tui::test_support::test_state();
        let base = Key::for_state(&state, 80, 24, true);
        state
            .transcript_scroll
            .set_density(TranscriptDensity::Detailed);
        let detailed = Key::for_state(&state, 80, 24, true);
        assert_ne!(base, detailed);
        assert_eq!(detailed.density, TranscriptDensity::Detailed);
        state
            .transcript_scroll
            .set_density(TranscriptDensity::Default);
        state.transcript_scroll.expand_run("run-1");
        let expanded = Key::for_state(&state, 80, 24, true);
        assert_ne!(base, expanded);
        assert_ne!(detailed, expanded);
        assert_eq!(expanded.expanded_runs, vec!["run-1".to_string()]);
        assert_eq!(expanded.density, TranscriptDensity::Default);
        state.transcript_scroll.collapse_run("run-1");
        assert_eq!(Key::for_state(&state, 80, 24, true), base);
    }

    #[tokio::test]
    async fn pending_layout_rebuild_preserves_scroll_offset() {
        use crate::app::{Message, Role};
        let mut state = crate::tui::test_support::test_state();
        let now = chrono::DateTime::from_timestamp(0, 0).unwrap();
        for index in 0..40usize {
            let ts = now + chrono::Duration::seconds(index as i64 * 7);
            state.messages.push(Message {
                retrieved_spans: Some(Vec::new()),
                role: Role::User,
                content: format!("user marker {index}"),
                tool_calls: None,
                thinking: None,
                timestamp: ts,
                response_items: Vec::new(),
            });
            state.messages.push(Message {
                retrieved_spans: Some(Vec::new()),
                role: Role::Assistant,
                content: format!("assistant marker {index}\n"),
                tool_calls: None,
                thinking: Some("x".repeat(2_000)),
                timestamp: ts,
                response_items: Vec::new(),
            });
        }
        let width = 120u16;
        let height = 40u16;
        let page_rows = height.saturating_sub(6).saturating_sub(2).max(1);
        let _ = crate::tui::test_support::render_to_text(&state, width, height);
        state.transcript_cache.async_build.set(true);
        state.transcript_scroll.page_up(page_rows);
        let requested = state.transcript_scroll.bottom_offset();
        assert!(requested > 0);
        let _ = crate::tui::test_support::render_to_text(&state, width, height);
        assert_eq!(
            state.transcript_scroll.bottom_offset(),
            requested,
            "a pending layout rebuild must not reset the scroll offset to the bottom"
        );
    }

    #[test]
    fn max_prose_width_wraps_assistant_prose_and_keeps_fenced_code() {
        use crate::app::{Message, Role};
        let sentence = "alpha bravo charlie delta echo foxtrot golf hotel india juliet";
        let code = "x".repeat(30);
        let body = format!("{sentence}\n\n```\n{code}\n```\n");
        let message = |content: String| Message {
            retrieved_spans: Some(Vec::new()),
            role: Role::Assistant,
            content,
            tool_calls: None,
            thinking: None,
            timestamp: chrono::DateTime::from_timestamp(0, 0).unwrap(),
            response_items: Vec::new(),
        };
        let mut wrapped = crate::tui::test_support::test_state();
        wrapped.max_prose_width = Some(24);
        wrapped.messages.push(message(body.clone()));
        let screen = crate::tui::test_support::render_to_text(&wrapped, 100, 40);
        assert!(screen.contains(&code), "{screen}");
        assert!(
            screen.lines().any(|line| line.contains("alpha"))
                && screen.lines().any(|line| line.contains("juliet"))
                && screen
                    .lines()
                    .all(|line| !(line.contains("alpha") && line.contains("juliet"))),
            "{screen}"
        );
        let mut full = crate::tui::test_support::test_state();
        full.messages.push(message(body));
        let screen = crate::tui::test_support::render_to_text(&full, 100, 40);
        assert!(
            screen
                .lines()
                .any(|line| line.contains("alpha") && line.contains("juliet")),
            "{screen}"
        );
    }

    fn markdown_assistant(content: &str, stamp: i64) -> crate::app::Message {
        crate::app::Message {
            retrieved_spans: Some(Vec::new()),
            role: crate::app::Role::Assistant,
            content: content.into(),
            thinking: None,
            tool_calls: None,
            response_items: Vec::new(),
            timestamp: chrono::DateTime::from_timestamp(stamp, 0).unwrap(),
        }
    }

    fn conversation_lines(state: &AppState, width: u16) -> Vec<String> {
        conversation_lines_at(state, width, false)
    }

    fn conversation_lines_at(state: &AppState, width: u16, include_transient: bool) -> Vec<String> {
        super::conversation_content(state, width, include_transient, false, None)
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

    #[test]
    fn conversation_content_reuses_markdown_for_unchanged_messages() {
        let mut state = crate::tui::test_support::test_state();
        state.messages.push(markdown_assistant(
            "## Notes\n\nInspected `src/module.rs`.\n\n```rust\nfn helper() {}\n```\n",
            1_700_000_000,
        ));
        let first = conversation_lines(&state, 80);
        assert!(
            !state
                .transcript_cache
                .memo
                .lock()
                .unwrap()
                .documents
                .is_empty(),
            "unchanged transcript markdown should be stored in the transcript cache"
        );
        let misses = state.transcript_cache.markdown_misses();
        let hits = state.transcript_cache.markdown_hits();
        let second = conversation_lines(&state, 80);
        assert_eq!(first, second);
        assert_eq!(state.transcript_cache.markdown_misses(), misses);
        assert!(state.transcript_cache.markdown_hits() > hits);
    }

    #[test]
    fn conversation_content_markdown_invalidates_on_content_width_theme_and_color() {
        let mut state = crate::tui::test_support::test_state();
        state.messages.push(markdown_assistant(
            "## Notes\n\nInspected `src/module.rs`.\n\n```rust\nfn helper() {}\n```\n",
            1_700_000_000,
        ));
        let original = conversation_lines(&state, 80);
        let misses = state.transcript_cache.markdown_misses();
        state.messages[0].content =
            "## Notes\n\nInspected `src/other.rs`.\n\n```rust\nfn helper() {}\n```\n".into();
        let changed = conversation_lines(&state, 80);
        assert_ne!(original, changed);
        assert!(state.transcript_cache.markdown_misses() > misses);

        let misses = state.transcript_cache.markdown_misses();
        let narrowed = conversation_lines(&state, 40);
        assert_ne!(changed, narrowed);
        assert!(state.transcript_cache.markdown_misses() > misses);

        let misses = state.transcript_cache.markdown_misses();
        state.ui_theme = crate::ui_settings::UiTheme::Ocean;
        let themed = conversation_lines(&state, 40);
        assert_eq!(
            narrowed
                .iter()
                .map(|line| line.trim_end())
                .collect::<Vec<_>>(),
            themed
                .iter()
                .map(|line| line.trim_end())
                .collect::<Vec<_>>()
        );
        assert!(state.transcript_cache.markdown_misses() > misses);

        let misses = state.transcript_cache.markdown_misses();
        let _guard = ForceColorGuard::no_color();
        let mono = conversation_lines(&state, 40);
        assert_eq!(
            themed
                .iter()
                .map(|line| line.trim_end())
                .collect::<Vec<_>>(),
            mono.iter().map(|line| line.trim_end()).collect::<Vec<_>>()
        );
        assert!(state.transcript_cache.markdown_misses() > misses);
    }

    #[test]
    fn conversation_content_markdown_invalidates_when_thinking_expands() {
        let mut state = crate::tui::test_support::test_state();
        let mut message = markdown_assistant("Visible answer with `code`.", 1_700_000_000);
        message.thinking = Some("Need to inspect `src/module.rs` before answering.".into());
        state.messages.push(message);
        state.show_thinking = false;
        let collapsed = conversation_lines(&state, 80);
        assert!(!collapsed.iter().any(|line| line.contains("src/module.rs")));
        let misses = state.transcript_cache.markdown_misses();
        state.show_thinking = true;
        let expanded = conversation_lines(&state, 80);
        assert!(expanded.iter().any(|line| line.contains("src/module.rs")));
        assert!(state.transcript_cache.markdown_misses() > misses);
        let hits = state.transcript_cache.markdown_hits();
        let again = conversation_lines(&state, 80);
        assert_eq!(expanded, again);
        assert!(state.transcript_cache.markdown_hits() > hits);
    }

    #[test]
    fn streaming_markdown_stays_uncached_and_follows_new_content() {
        let mut state = crate::tui::test_support::test_state();
        state.messages.push(markdown_assistant(
            "## Notes\n\nInspected `src/module.rs`.\n",
            1_700_000_000,
        ));
        let _ = conversation_lines_at(&state, 80, true);
        let entries = state.transcript_cache.markdown_memo_entries();
        state.streaming = Some(crate::app::StreamingState {
            provider_text: Default::default(),
            content: "Streaming **partial** answer".into(),
            tool_calls: Vec::new(),
            thinking: Some("Considering `src/stream.rs`.".into()),
            response_items: Vec::new(),
            last_usage: None,
            usage_handle: crate::usage::UsageHandle::test_handle(),
            reasoning_started_at: None,
            reasoning_duration: None,
            generation_started_at: None,
        });
        state.show_thinking = true;
        let first = conversation_lines_at(&state, 80, true);
        assert!(first.iter().any(|line| line.contains("partial")));
        assert_eq!(state.transcript_cache.markdown_memo_entries(), entries);
        state.streaming.as_mut().unwrap().content = "Streaming **complete** answer".into();
        let second = conversation_lines_at(&state, 80, true);
        assert!(second.iter().any(|line| line.contains("complete")));
        assert!(!second.iter().any(|line| line.contains("partial")));
        assert_eq!(state.transcript_cache.markdown_memo_entries(), entries);
    }

    #[test]
    fn markdown_memo_stays_within_payload_budget() {
        let mut state = crate::tui::test_support::test_state();
        for index in 0..48 {
            state.messages.push(markdown_assistant(
                &format!(
                    "## Block {index}\n\n{}\n\n```rust\nfn item_{index}() {{}}\n```\n",
                    "memoized markdown payload ".repeat(80)
                ),
                1_700_000_000 + index,
            ));
        }
        let _ = conversation_lines(&state, 80);
        assert!(state.transcript_cache.markdown_memo_bytes() <= PAYLOAD_BUDGET);
        assert!(state.transcript_cache.markdown_memo_entries() > 0);
    }

    fn long_markdown_body(index: usize) -> String {
        format!(
            "## Step {index}\n\nInspected `src/module_{index}.rs` and compared the helper.\n\n```rust\nfn helper_{index}(value: u32) -> u32 {{\n    value.saturating_add({index})\n}}\n```\n\nSee [docs](https://example.com/step/{index}) for the remaining notes.\n"
        )
    }

    fn long_transcript_state() -> AppState {
        let mut state = crate::tui::test_support::test_state();
        let now = chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap();
        for index in 0..80 {
            let stamp = now + chrono::Duration::seconds(index as i64 * 2);
            state.messages.push(crate::app::Message {
                retrieved_spans: Some(Vec::new()),
                role: crate::app::Role::User,
                content: format!("Please inspect module {index} and keep the notes."),
                tool_calls: None,
                thinking: None,
                response_items: Vec::new(),
                timestamp: stamp,
            });
            state.messages.push(crate::app::Message {
                retrieved_spans: Some(Vec::new()),
                role: crate::app::Role::Assistant,
                content: long_markdown_body(index),
                tool_calls: None,
                thinking: Some(format!("Need to read module {index} before answering.")),
                response_items: Vec::new(),
                timestamp: stamp + chrono::Duration::seconds(1),
            });
        }
        state.show_thinking = true;
        state
    }

    #[test]
    fn conversation_content_long_transcript_markdown_timing() {
        let state = long_transcript_state();
        let width = 200;
        let first_started = std::time::Instant::now();
        let first = conversation_lines(&state, width);
        let first_us = first_started.elapsed().as_micros();
        let mut warm = Vec::new();
        for _ in 0..5 {
            let started = std::time::Instant::now();
            let again = conversation_lines(&state, width);
            warm.push(started.elapsed().as_micros());
            assert_eq!(first, again);
        }
        warm.sort_unstable();
        let hits = state.transcript_cache.markdown_hits();
        let misses = state.transcript_cache.markdown_misses();
        let again = conversation_lines(&state, width);
        assert_eq!(first, again);
        assert_eq!(state.transcript_cache.markdown_misses(), misses);
        assert!(state.transcript_cache.markdown_hits() > hits);
        eprintln!(
            "conversation_content_long_transcript messages={} width={} first_us={} warm_median_us={}",
            state.messages.len(),
            width,
            first_us,
            warm[warm.len() / 2]
        );
        assert!(!first.is_empty());
    }
}
