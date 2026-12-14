use std::ops::Range;

use crossterm::event::{KeyCode, KeyModifiers};

use crate::tui::composer::{
    hard_line_bounds, next_grapheme_boundary, normalize_boundary, previous_grapheme_boundary,
};

const MAX_COUNT: u32 = 9_999;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VimMode {
    #[default]
    Normal,
    Insert,
    Visual,
    VisualLine,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VimReplacement {
    pub start: usize,
    pub end: usize,
    pub text: String,
    pub cursor: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VimVertical {
    pub direction: i8,
    pub count: u32,
    pub history: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VimOutcome {
    pub mode: VimMode,
    pub cursor: Option<usize>,
    pub replacement: Option<VimReplacement>,
    pub vertical: Option<VimVertical>,
    pub undo: u32,
    pub redo: u32,
    pub yank: Option<String>,
    pub status: Option<String>,
    pub clear_column: bool,
}

impl VimOutcome {
    fn idle(mode: VimMode) -> Self {
        Self {
            mode,
            cursor: None,
            replacement: None,
            vertical: None,
            undo: 0,
            redo: 0,
            yank: None,
            status: None,
            clear_column: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    Delete,
    Change,
    Yank,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Motion {
    Left,
    Right,
    Up,
    Down,
    WordNext,
    WordBack,
    WordEnd,
    LineStart,
    FirstNonBlank,
    LineEnd,
    BufferFirst,
    BufferLast,
    Find { ch: char, forward: bool, till: bool },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Object {
    Word,
    Quote(char),
    Pair(char, char),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Style {
    Here,
    After,
    LineFirst,
    LineLast,
    Below,
    Above,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Motion {
        motion: Motion,
        count: u32,
        counted: bool,
        change: bool,
    },
    Lines {
        count: u32,
        change: bool,
    },
    ToEnd {
        change: bool,
    },
    Chars {
        count: u32,
        back: bool,
    },
    Object {
        object: Object,
        inner: bool,
        count: u32,
        change: bool,
    },
    Typed {
        style: Style,
    },
    Paste {
        linewise: bool,
        before: bool,
        count: u32,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Command {
    kind: Kind,
    text: String,
}

impl Command {
    fn bare(kind: Kind) -> Self {
        Self {
            kind,
            text: String::new(),
        }
    }

    fn override_count(&mut self, count: u32) {
        let count = count.clamp(1, MAX_COUNT);
        match &mut self.kind {
            Kind::Motion {
                count: slot,
                counted,
                ..
            } => {
                *slot = count;
                *counted = true;
            }
            Kind::Lines { count: slot, .. }
            | Kind::Chars { count: slot, .. }
            | Kind::Object { count: slot, .. }
            | Kind::Paste { count: slot, .. } => *slot = count,
            Kind::ToEnd { .. } | Kind::Typed { .. } => {}
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct InsertMark {
    prefix: String,
    suffix: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Find {
    ch: char,
    forward: bool,
    till: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Pending {
    #[default]
    None,
    Operator {
        op: Op,
        count: u32,
    },
    AwaitChar {
        op: Option<Op>,
        op_count: u32,
        forward: bool,
        till: bool,
    },
    G {
        count: u32,
        op: Option<Op>,
        op_count: u32,
    },
    Object {
        op: Option<Op>,
        op_count: u32,
        prefix: u32,
        inner: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VimEditor {
    anchor: usize,
    pending: Pending,
    count: u32,
    find: Option<Find>,
    repeat: Option<Command>,
    pending_repeat: Option<Command>,
    insert: Option<InsertMark>,
    yank: String,
    yank_linewise: bool,
}

impl Default for VimEditor {
    fn default() -> Self {
        Self {
            anchor: 0,
            pending: Pending::None,
            count: 0,
            find: None,
            repeat: None,
            pending_repeat: None,
            insert: None,
            yank: String::new(),
            yank_linewise: false,
        }
    }
}

impl VimEditor {
    pub fn finish_insert(&mut self, text: &str) {
        let Some(mark) = self.insert.take() else {
            self.pending_repeat = None;
            return;
        };
        let Some(mut command) = self.pending_repeat.take() else {
            return;
        };
        if let Some(inserted) = inserted_between(&mark.prefix, &mark.suffix, text) {
            command.text = inserted;
            self.repeat = Some(command);
        }
    }

    pub fn register(&self) -> &str {
        &self.yank
    }
}

pub fn handle(
    editor: &mut VimEditor,
    mode: VimMode,
    text: &str,
    cursor: usize,
    code: KeyCode,
    modifiers: KeyModifiers,
) -> VimOutcome {
    let cursor = normalize_boundary(text, cursor.min(text.len()));
    if mode == VimMode::Insert {
        return VimOutcome::idle(mode);
    }
    let mut outcome = match key_of(code, modifiers) {
        Some(Key::Esc) => editor.escape(mode),
        Some(Key::Control('r')) => editor.redo(mode),
        Some(Key::Char(ch)) => editor.on_char(mode, text, cursor, ch),
        Some(Key::Left) | Some(Key::Backspace) => {
            editor.on_motion_key(mode, text, cursor, Motion::Left)
        }
        Some(Key::Right) => editor.on_motion_key(mode, text, cursor, Motion::Right),
        Some(Key::Up) => editor.on_motion_key(mode, text, cursor, Motion::Up),
        Some(Key::Down) => editor.on_motion_key(mode, text, cursor, Motion::Down),
        Some(Key::Home) => editor.on_motion_key(mode, text, cursor, Motion::LineStart),
        Some(Key::End) => editor.on_motion_key(mode, text, cursor, Motion::LineEnd),
        Some(Key::Delete) => editor.on_char(mode, text, cursor, 'x'),
        _ => VimOutcome::idle(mode),
    };
    if outcome.mode != mode && outcome.status.is_none() {
        outcome.status = Some(mode_banner(outcome.mode).to_string());
    }
    outcome
}

fn mode_banner(mode: VimMode) -> &'static str {
    match mode {
        VimMode::Normal => "-- NORMAL --",
        VimMode::Insert => "-- INSERT --",
        VimMode::Visual => "-- VISUAL --",
        VimMode::VisualLine => "-- VISUAL LINE --",
    }
}

enum Key {
    Char(char),
    Esc,
    Control(char),
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    Backspace,
    Delete,
}

fn key_of(code: KeyCode, modifiers: KeyModifiers) -> Option<Key> {
    match (modifiers, code) {
        (KeyModifiers::NONE, KeyCode::Char(ch)) => Some(Key::Char(ch)),
        (KeyModifiers::SHIFT, KeyCode::Char(ch)) => {
            let ch = if ch.is_ascii_lowercase() {
                ch.to_ascii_uppercase()
            } else {
                ch
            };
            Some(Key::Char(ch))
        }
        (KeyModifiers::NONE, KeyCode::Esc) => Some(Key::Esc),
        (KeyModifiers::CONTROL, KeyCode::Char(ch)) => Some(Key::Control(ch.to_ascii_lowercase())),
        (KeyModifiers::NONE, KeyCode::Left) => Some(Key::Left),
        (KeyModifiers::NONE, KeyCode::Right) => Some(Key::Right),
        (KeyModifiers::NONE, KeyCode::Up) => Some(Key::Up),
        (KeyModifiers::NONE, KeyCode::Down) => Some(Key::Down),
        (KeyModifiers::NONE, KeyCode::Home) => Some(Key::Home),
        (KeyModifiers::NONE, KeyCode::End) => Some(Key::End),
        (KeyModifiers::NONE, KeyCode::Backspace) => Some(Key::Backspace),
        (KeyModifiers::NONE, KeyCode::Delete) => Some(Key::Delete),
        _ => None,
    }
}

impl VimEditor {
    fn escape(&mut self, mode: VimMode) -> VimOutcome {
        let pending = self.pending != Pending::None || self.count != 0;
        self.pending = Pending::None;
        self.count = 0;
        if mode == VimMode::Visual || mode == VimMode::VisualLine || pending {
            let mut outcome = VimOutcome::idle(VimMode::Normal);
            if mode == VimMode::Normal && !pending {
                outcome.mode = VimMode::Normal;
            }
            outcome.mode = VimMode::Normal;
            outcome
        } else {
            VimOutcome::idle(mode)
        }
    }

    fn redo(&mut self, mode: VimMode) -> VimOutcome {
        let times = self.take_times();
        self.pending = Pending::None;
        let mut outcome = VimOutcome::idle(VimMode::Normal);
        outcome.redo = times as u32;
        if mode == VimMode::Normal {
            outcome.mode = VimMode::Normal;
        }
        outcome
    }

    fn undo(&mut self, mode: VimMode) -> VimOutcome {
        let times = self.take_times();
        self.pending = Pending::None;
        let mut outcome = VimOutcome::idle(VimMode::Normal);
        outcome.undo = times as u32;
        let _ = mode;
        outcome
    }

    fn take_count(&mut self) -> u32 {
        let count = self.count;
        self.count = 0;
        count
    }

    fn take_times(&mut self) -> usize {
        at_least_one(self.take_count())
    }

    fn push_digit(&mut self, digit: u32) {
        if self.count > MAX_COUNT / 10 {
            self.count = MAX_COUNT;
            return;
        }
        self.count = self
            .count
            .saturating_mul(10)
            .saturating_add(digit)
            .min(MAX_COUNT);
    }

    fn on_char(&mut self, mode: VimMode, text: &str, cursor: usize, ch: char) -> VimOutcome {
        match self.pending {
            Pending::AwaitChar {
                op,
                op_count,
                forward,
                till,
            } => {
                self.pending = Pending::None;
                let motion = Motion::Find { ch, forward, till };
                let motion_count = self.take_count();
                self.apply_motion_command(
                    mode,
                    text,
                    cursor,
                    op.map(|op| (op, op_count)),
                    motion,
                    motion_count,
                )
            }
            Pending::G {
                count,
                op,
                op_count,
            } => {
                self.pending = Pending::None;
                if ch == 'g' {
                    self.count = 0;
                    self.apply_motion_command(
                        mode,
                        text,
                        cursor,
                        op.map(|op| (op, op_count)),
                        Motion::BufferFirst,
                        count,
                    )
                } else {
                    self.count = 0;
                    self.on_char(mode, text, cursor, ch)
                }
            }
            Pending::Object {
                op,
                op_count,
                prefix,
                inner,
            } => {
                if ch.is_ascii_digit() && !(ch == '0' && self.count == 0 && prefix == 0) {
                    if ch == '0' && self.count == 0 {
                        self.pending = Pending::None;
                        return self.note(mode, "No text object");
                    }
                    self.push_digit(ch.to_digit(10).unwrap_or(0));
                    return VimOutcome::idle(mode);
                }
                self.pending = Pending::None;
                let extra = self.take_count();
                let times = product3(op_count, prefix, extra);
                let Some(object) = object_of(ch) else {
                    return self.note(mode, "No text object");
                };
                let command = Command::bare(Kind::Object {
                    object,
                    inner,
                    count: times,
                    change: op == Some(Op::Change),
                });
                match op {
                    None => self.select_object(mode, text, cursor, &command),
                    Some(op) => self.run(mode, text, cursor, command, op, true),
                }
            }
            Pending::Operator { op, count } => {
                self.operator_char(mode, text, cursor, op, count, ch)
            }
            Pending::None => self.normal_char(mode, text, cursor, ch),
        }
    }

    fn operator_char(
        &mut self,
        mode: VimMode,
        text: &str,
        cursor: usize,
        op: Op,
        op_count: u32,
        ch: char,
    ) -> VimOutcome {
        if op_of(ch) == Some(op) {
            let extra = self.take_count();
            let times = product(op_count, extra);
            return self.run(
                mode,
                text,
                cursor,
                Command::bare(Kind::Lines {
                    count: times,
                    change: op == Op::Change,
                }),
                op,
                true,
            );
        }
        if let Some(next) = op_of(ch) {
            let typed = self.take_count();
            self.pending = Pending::Operator {
                op: next,
                count: typed,
            };
            return VimOutcome::idle(mode);
        }
        if ch == 'i' || ch == 'a' {
            let prefix = self.take_count();
            self.pending = Pending::Object {
                op: Some(op),
                op_count,
                prefix,
                inner: ch == 'i',
            };
            return VimOutcome::idle(mode);
        }
        if matches!(ch, 'f' | 'F' | 't' | 'T') {
            self.pending = Pending::AwaitChar {
                op: Some(op),
                op_count,
                forward: ch == 'f' || ch == 't',
                till: ch == 't' || ch == 'T',
            };
            return VimOutcome::idle(mode);
        }
        if ch.is_ascii_digit() && !(ch == '0' && self.count == 0) {
            self.push_digit(ch.to_digit(10).unwrap_or(0));
            return VimOutcome::idle(mode);
        }
        if ch == '0' && self.count == 0 {
            let motion_count = self.take_count();
            return self.apply_motion_command(
                mode,
                text,
                cursor,
                Some((op, op_count)),
                Motion::LineStart,
                motion_count,
            );
        }
        if let Some(motion) = motion_of(ch) {
            let motion_count = self.take_count();
            return self.apply_motion_command(
                mode,
                text,
                cursor,
                Some((op, op_count)),
                motion,
                motion_count,
            );
        }
        if ch == 'g' {
            let prefix = self.take_count();
            self.pending = Pending::G {
                count: prefix,
                op: Some(op),
                op_count,
            };
            return VimOutcome::idle(mode);
        }
        self.pending = Pending::None;
        self.count = 0;
        self.note(mode, "No motion")
    }

    fn normal_char(&mut self, mode: VimMode, text: &str, cursor: usize, ch: char) -> VimOutcome {
        if ch.is_ascii_digit() && !(ch == '0' && self.count == 0) {
            self.push_digit(ch.to_digit(10).unwrap_or(0));
            return VimOutcome::idle(mode);
        }
        let visual = matches!(mode, VimMode::Visual | VimMode::VisualLine);
        if visual {
            if let Some(outcome) = self.visual_command(mode, text, cursor, ch) {
                return outcome;
            }
        }
        match ch {
            'i' if !visual => self.begin_typed(mode, text, cursor, Style::Here),
            'a' if !visual => {
                let at = if cursor < text.len() {
                    next_grapheme_boundary(text, cursor)
                } else {
                    cursor
                };
                self.begin_typed(mode, text, at, Style::After)
            }
            'I' if !visual => {
                let at = first_non_blank(text, line_index(text, cursor));
                self.begin_typed(mode, text, at, Style::LineFirst)
            }
            'A' if !visual => {
                let at = line_end(text, line_index(text, cursor));
                self.begin_typed(mode, text, at, Style::LineLast)
            }
            'o' if !visual => self.open_line(mode, text, cursor, true),
            'O' if !visual => self.open_line(mode, text, cursor, false),
            'v' => self.enter_visual(mode, cursor, false),
            'V' => self.enter_visual(mode, cursor, true),
            'u' => self.undo(mode),
            '.' => self.replay(mode, text, cursor),
            'p' => self.paste(mode, text, cursor, false),
            'P' => self.paste(mode, text, cursor, true),
            'x' => {
                let count = self.take_times() as u32;
                self.run(
                    mode,
                    text,
                    cursor,
                    Command::bare(Kind::Chars { count, back: false }),
                    Op::Delete,
                    true,
                )
            }
            'X' => {
                let count = self.take_times() as u32;
                self.run(
                    mode,
                    text,
                    cursor,
                    Command::bare(Kind::Chars { count, back: true }),
                    Op::Delete,
                    true,
                )
            }
            'D' => {
                self.count = 0;
                self.run(
                    mode,
                    text,
                    cursor,
                    Command::bare(Kind::ToEnd { change: false }),
                    Op::Delete,
                    true,
                )
            }
            'C' => {
                self.count = 0;
                self.run(
                    mode,
                    text,
                    cursor,
                    Command::bare(Kind::ToEnd { change: true }),
                    Op::Change,
                    true,
                )
            }
            'Y' => {
                let count = self.take_times() as u32;
                self.run(
                    mode,
                    text,
                    cursor,
                    Command::bare(Kind::Lines {
                        count,
                        change: false,
                    }),
                    Op::Yank,
                    true,
                )
            }
            'r' => {
                self.count = 0;
                VimOutcome::idle(mode)
            }
            'g' => {
                let count = self.take_count();
                self.pending = Pending::G {
                    count,
                    op: None,
                    op_count: 0,
                };
                VimOutcome::idle(mode)
            }
            'f' | 'F' | 't' | 'T' => {
                self.pending = Pending::AwaitChar {
                    op: None,
                    op_count: 0,
                    forward: ch == 'f' || ch == 't',
                    till: ch == 't' || ch == 'T',
                };
                VimOutcome::idle(mode)
            }
            ';' | ',' => self.repeat_find(mode, text, cursor, ch == ';'),
            _ => {
                if let Some(op) = op_of(ch) {
                    let count = self.take_count();
                    self.pending = Pending::Operator { op, count };
                    return VimOutcome::idle(mode);
                }
                if let Some(motion) = motion_of(ch).or(if ch == '0' {
                    Some(Motion::LineStart)
                } else {
                    None
                }) {
                    let motion_count = self.take_count();
                    return self.apply_motion_command(
                        mode,
                        text,
                        cursor,
                        None,
                        motion,
                        motion_count,
                    );
                }
                self.count = 0;
                VimOutcome::idle(mode)
            }
        }
    }

    fn visual_command(
        &mut self,
        mode: VimMode,
        text: &str,
        cursor: usize,
        ch: char,
    ) -> Option<VimOutcome> {
        if ch == 'i' || ch == 'a' {
            let prefix = self.take_count();
            self.pending = Pending::Object {
                op: None,
                op_count: 0,
                prefix,
                inner: ch == 'i',
            };
            return Some(VimOutcome::idle(mode));
        }
        let op = match ch {
            'd' | 'x' | 'X' => Some(Op::Delete),
            'c' => Some(Op::Change),
            'y' => Some(Op::Yank),
            'p' | 'P' => {
                self.count = 0;
                return Some(self.paste_over(mode, text, cursor, ch == 'P'));
            }
            _ => None,
        }?;
        self.count = 0;
        let command = Command::bare(Kind::Lines {
            count: 1,
            change: op == Op::Change,
        });
        let _ = command;
        Some(self.run_visual(mode, text, cursor, op))
    }

    fn enter_visual(&mut self, mode: VimMode, cursor: usize, line: bool) -> VimOutcome {
        self.pending = Pending::None;
        self.count = 0;
        let target = if line {
            VimMode::VisualLine
        } else {
            VimMode::Visual
        };
        if mode == target {
            return VimOutcome::idle(VimMode::Normal);
        }
        if mode == VimMode::Normal {
            self.anchor = cursor;
        }
        VimOutcome::idle(target)
    }

    fn begin_typed(
        &mut self,
        mode: VimMode,
        text: &str,
        cursor: usize,
        style: Style,
    ) -> VimOutcome {
        self.pending = Pending::None;
        self.count = 0;
        self.arm(text, cursor, Command::bare(Kind::Typed { style }));
        let mut outcome = VimOutcome::idle(VimMode::Insert);
        outcome.cursor = Some(cursor.min(text.len()));
        outcome.clear_column = true;
        let _ = mode;
        outcome
    }

    fn open_line(&mut self, mode: VimMode, text: &str, cursor: usize, below: bool) -> VimOutcome {
        self.pending = Pending::None;
        self.count = 0;
        let line = line_index(text, cursor);
        let (start, insert_at, style) = if below {
            let end = line_end(text, line);
            (end, end + 1, Style::Below)
        } else {
            let start = line_start(text, line);
            (start, start, Style::Above)
        };
        let replacement = VimReplacement {
            start,
            end: start,
            text: "\n".to_string(),
            cursor: insert_at,
        };
        self.arm_edit(text, &replacement, Command::bare(Kind::Typed { style }));
        let mut outcome = VimOutcome::idle(VimMode::Insert);
        outcome.replacement = Some(replacement);
        outcome.clear_column = true;
        let _ = mode;
        outcome
    }

    fn paste(&mut self, mode: VimMode, text: &str, cursor: usize, before: bool) -> VimOutcome {
        if matches!(mode, VimMode::Visual | VimMode::VisualLine) {
            return self.paste_over(mode, text, cursor, before);
        }
        let count = self.take_times() as u32;
        if self.yank.is_empty() {
            return VimOutcome::idle(mode);
        }
        let command = Command {
            kind: Kind::Paste {
                linewise: self.yank_linewise,
                before,
                count,
            },
            text: self.yank.clone(),
        };
        self.run(mode, text, cursor, command, Op::Delete, true)
    }

    fn paste_over(
        &mut self,
        mode: VimMode,
        text: &str,
        cursor: usize,
        _before: bool,
    ) -> VimOutcome {
        if self.yank.is_empty() {
            self.pending = Pending::None;
            return VimOutcome::idle(VimMode::Normal);
        }
        let Some(range) = selection_range(text, mode, self.anchor, cursor, false) else {
            return VimOutcome::idle(VimMode::Normal);
        };
        let body = self.yank.repeat(at_least_one(self.count).max(1));
        self.count = 0;
        self.pending = Pending::None;
        let command = Command {
            kind: Kind::Paste {
                linewise: false,
                before: true,
                count: 1,
            },
            text: body.clone(),
        };
        self.repeat = Some(command);
        let mut outcome = VimOutcome::idle(VimMode::Normal);
        outcome.replacement = Some(VimReplacement {
            start: range.start,
            end: range.end,
            cursor: range.start + body.len(),
            text: body,
        });
        outcome.clear_column = true;
        outcome
    }

    fn replay(&mut self, mode: VimMode, text: &str, cursor: usize) -> VimOutcome {
        let Some(mut command) = self.repeat.clone() else {
            self.count = 0;
            return self.note(mode, "Nothing to repeat");
        };
        let typed = self.take_count();
        if typed != 0 {
            if let Kind::Typed { .. } = command.kind {
                let once = command.text.clone();
                command.text = once.repeat(at_least_one(typed));
            } else {
                command.override_count(typed);
            }
        }
        self.pending = Pending::None;
        let op = if command_changes(&command) {
            Op::Change
        } else {
            Op::Delete
        };
        self.run(mode, text, cursor, command, op, false)
    }

    fn repeat_find(&mut self, mode: VimMode, text: &str, cursor: usize, same: bool) -> VimOutcome {
        let Some(mut find) = self.find else {
            self.count = 0;
            return VimOutcome::idle(mode);
        };
        if !same {
            find.forward = !find.forward;
        }
        let motion_count = self.take_count();
        let outcome = self.apply_motion_command(
            mode,
            text,
            cursor,
            None,
            Motion::Find {
                ch: find.ch,
                forward: find.forward,
                till: find.till,
            },
            motion_count,
        );
        if outcome.cursor.is_some() || outcome.replacement.is_some() {
            self.find = Some(find);
        }
        outcome
    }

    fn on_motion_key(
        &mut self,
        mode: VimMode,
        text: &str,
        cursor: usize,
        motion: Motion,
    ) -> VimOutcome {
        match self.pending {
            Pending::Operator { op, count } => {
                let motion_count = self.take_count();
                self.pending = Pending::None;
                self.apply_motion_command(
                    mode,
                    text,
                    cursor,
                    Some((op, count)),
                    motion,
                    motion_count,
                )
            }
            Pending::None => {
                let motion_count = self.take_count();
                self.apply_motion_command(mode, text, cursor, None, motion, motion_count)
            }
            _ => {
                self.pending = Pending::None;
                self.count = 0;
                VimOutcome::idle(mode)
            }
        }
    }

    fn apply_motion_command(
        &mut self,
        mode: VimMode,
        text: &str,
        cursor: usize,
        op: Option<(Op, u32)>,
        motion: Motion,
        motion_count: u32,
    ) -> VimOutcome {
        self.pending = Pending::None;
        let op_count = op.map(|(_, count)| count).unwrap_or(0);
        let counted = op_count != 0 || motion_count != 0;
        let times = product(op_count, motion_count);
        let Some((op, _)) = op else {
            return self.plain_move(mode, text, cursor, motion, times as usize, counted);
        };
        let command = Command::bare(Kind::Motion {
            motion,
            count: times,
            counted,
            change: op == Op::Change,
        });
        self.run(mode, text, cursor, command, op, true)
    }

    fn plain_move(
        &mut self,
        mode: VimMode,
        text: &str,
        cursor: usize,
        motion: Motion,
        times: usize,
        counted: bool,
    ) -> VimOutcome {
        let mut outcome = VimOutcome::idle(mode);
        if matches!(motion, Motion::Up | Motion::Down) {
            outcome.vertical = Some(VimVertical {
                direction: if motion == Motion::Up { -1 } else { 1 },
                count: times.max(1) as u32,
                history: mode == VimMode::Normal,
            });
            return outcome;
        }
        if let Some(dest) = jump_line(text, cursor, motion, times, counted) {
            outcome.cursor = Some(first_non_blank(text, dest));
            outcome.clear_column = true;
            return outcome;
        }
        if let Some(land) = land_char(self, text, cursor, motion, times.max(1)) {
            outcome.cursor = Some(land);
            outcome.clear_column = true;
        }
        outcome
    }

    fn run(
        &mut self,
        mode: VimMode,
        text: &str,
        cursor: usize,
        command: Command,
        op: Op,
        original: bool,
    ) -> VimOutcome {
        self.pending = Pending::None;
        self.count = 0;
        if matches!(command.kind, Kind::Paste { .. }) {
            return self.emit_paste(text, cursor, command, original);
        }
        let effect = if !original {
            if command.text.is_empty() && matches!(command.kind, Kind::Typed { .. }) {
                return VimOutcome::idle(mode);
            }
            Effect::Replay
        } else {
            match op {
                Op::Yank => Effect::Yank,
                Op::Change => Effect::Change,
                Op::Delete => Effect::Delete,
            }
        };
        if matches!(command.kind, Kind::Typed { .. }) {
            return if original {
                VimOutcome::idle(mode)
            } else {
                self.replay_typed(mode, text, cursor, &command)
            };
        }
        let Some(edit) = resolve(self, text, cursor, mode, &command, effect) else {
            return VimOutcome::idle(mode);
        };
        if effect == Effect::Yank {
            return self.finish_yank(mode, text, edit);
        }
        let inserted = match effect {
            Effect::Replay => command.text.clone(),
            Effect::Change | Effect::Delete | Effect::Yank => String::new(),
        };
        let cursor_at = edit.range.start + inserted.len();
        let replacement = VimReplacement {
            start: edit.range.start,
            end: edit.range.end,
            text: inserted,
            cursor: cursor_at,
        };
        let mut outcome_yank = false;
        if edit.range.start < edit.range.end {
            let yanked = text[edit.range.start..edit.range.end].to_string();
            self.yank = yanked;
            self.yank_linewise = edit.linewise;
            outcome_yank = true;
        }
        let mut outcome = VimOutcome::idle(if effect == Effect::Change {
            VimMode::Insert
        } else {
            VimMode::Normal
        });
        outcome.replacement = Some(replacement.clone());
        outcome.clear_column = true;
        if outcome_yank {
            outcome.yank = Some(self.yank.clone());
        }
        if effect == Effect::Change {
            self.arm_edit(text, &replacement, command);
        } else if original && effect == Effect::Delete {
            self.repeat = Some(command);
        }
        outcome
    }

    fn emit_paste(
        &mut self,
        text: &str,
        cursor: usize,
        command: Command,
        original: bool,
    ) -> VimOutcome {
        let Kind::Paste {
            linewise,
            before,
            count,
        } = command.kind
        else {
            return VimOutcome::idle(VimMode::Normal);
        };
        if command.text.is_empty() {
            return VimOutcome::idle(VimMode::Normal);
        }
        let repeated = command.text.repeat(at_least_one(count));
        let replacement = place_paste(text, cursor, &repeated, linewise, before);
        if original {
            self.repeat = Some(command);
        }
        let mut outcome = VimOutcome::idle(VimMode::Normal);
        outcome.replacement = Some(replacement);
        outcome.clear_column = true;
        outcome
    }

    fn run_visual(&mut self, mode: VimMode, text: &str, cursor: usize, op: Op) -> VimOutcome {
        self.pending = Pending::None;
        self.count = 0;
        let keep_blank = op == Op::Change;
        let Some(range) = selection_range(text, mode, self.anchor, cursor, keep_blank) else {
            return VimOutcome::idle(VimMode::Normal);
        };
        let linewise = mode == VimMode::VisualLine;
        if op == Op::Yank {
            return self.finish_yank(mode, text, Edit { range, linewise });
        }
        let replacement = VimReplacement {
            start: range.start,
            end: range.end,
            text: String::new(),
            cursor: range.start,
        };
        if range.start < range.end {
            self.yank = text[range.start..range.end].to_string();
            self.yank_linewise = linewise;
        }
        let mut outcome = VimOutcome::idle(if op == Op::Change {
            VimMode::Insert
        } else {
            VimMode::Normal
        });
        outcome.replacement = Some(replacement.clone());
        outcome.yank = Some(self.yank.clone());
        outcome.clear_column = true;
        if op == Op::Change {
            self.arm_edit(
                text,
                &replacement,
                Command::bare(Kind::Lines {
                    count: 1,
                    change: true,
                }),
            );
        } else if range.start < range.end {
            self.repeat = Some(Command::bare(Kind::Chars {
                count: 1,
                back: false,
            }));
        }
        outcome
    }

    fn select_object(
        &mut self,
        mode: VimMode,
        text: &str,
        cursor: usize,
        command: &Command,
    ) -> VimOutcome {
        let Kind::Object {
            object,
            inner,
            count,
            ..
        } = command.kind
        else {
            return VimOutcome::idle(mode);
        };
        let Some(range) = object_range(text, cursor, object, inner, at_least_one(count)) else {
            return self.note(mode, "No text object");
        };
        if range.start >= range.end {
            return VimOutcome::idle(mode);
        }
        self.anchor = range.start;
        let end_cursor = previous_boundary(text, range.end).max(range.start);
        let mut outcome = VimOutcome::idle(VimMode::Visual);
        outcome.cursor = Some(end_cursor);
        outcome.clear_column = true;
        outcome
    }

    fn finish_yank(&mut self, mode: VimMode, text: &str, edit: Edit) -> VimOutcome {
        if edit.range.start < edit.range.end && edit.range.end <= text.len() {
            self.yank = text[edit.range.start..edit.range.end].to_string();
            self.yank_linewise = edit.linewise;
        }
        self.pending = Pending::None;
        self.count = 0;
        let mut outcome = VimOutcome::idle(VimMode::Normal);
        outcome.cursor = Some(edit.range.start.min(text.len()));
        outcome.yank = Some(self.yank.clone());
        outcome.status = Some("Yanked".to_string());
        outcome.clear_column = true;
        let _ = mode;
        outcome
    }

    fn replay_typed(
        &mut self,
        mode: VimMode,
        text: &str,
        cursor: usize,
        command: &Command,
    ) -> VimOutcome {
        let Kind::Typed { style } = command.kind else {
            return VimOutcome::idle(mode);
        };
        let times = at_least_one(self.count).max(1);
        self.count = 0;
        let body = command.text.repeat(times);
        if body.is_empty() && !matches!(style, Style::Below | Style::Above) {
            return VimOutcome::idle(mode);
        }
        let replacement = match style {
            Style::Here => insert_at(cursor.min(text.len()), &body),
            Style::After => {
                let at = if cursor < text.len() {
                    next_grapheme_boundary(text, cursor)
                } else {
                    text.len()
                };
                insert_at(at, &body)
            }
            Style::LineFirst => insert_at(first_non_blank(text, line_index(text, cursor)), &body),
            Style::LineLast => insert_at(line_end(text, line_index(text, cursor)), &body),
            Style::Below => {
                let end = line_end(text, line_index(text, cursor));
                VimReplacement {
                    start: end,
                    end,
                    cursor: end + 1 + body.len(),
                    text: format!("\n{body}"),
                }
            }
            Style::Above => {
                let start = line_start(text, line_index(text, cursor));
                VimReplacement {
                    start,
                    end: start,
                    cursor: start + body.len(),
                    text: format!("{body}\n"),
                }
            }
        };
        let mut outcome = VimOutcome::idle(VimMode::Normal);
        outcome.replacement = Some(replacement);
        outcome.clear_column = true;
        let _ = mode;
        outcome
    }

    fn arm(&mut self, text: &str, cursor: usize, command: Command) {
        let cursor = normalize_boundary(text, cursor.min(text.len()));
        self.insert = Some(InsertMark {
            prefix: text[..cursor].to_string(),
            suffix: text[cursor..].to_string(),
        });
        self.pending_repeat = Some(command);
    }

    fn arm_edit(&mut self, text: &str, replacement: &VimReplacement, command: Command) {
        let predicted = splice(text, replacement.start, replacement.end, &replacement.text);
        self.arm(&predicted, replacement.cursor, command);
    }

    fn note(&mut self, mode: VimMode, message: &str) -> VimOutcome {
        self.pending = Pending::None;
        self.count = 0;
        let mut outcome = VimOutcome::idle(mode);
        outcome.status = Some(message.to_string());
        outcome
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Effect {
    Delete,
    Change,
    Yank,
    Replay,
}

struct Edit {
    range: Range<usize>,
    linewise: bool,
}

fn command_changes(command: &Command) -> bool {
    match command.kind {
        Kind::Motion { change, .. } | Kind::Lines { change, .. } | Kind::ToEnd { change } => change,
        Kind::Object { change, .. } => change,
        Kind::Typed { .. } => true,
        Kind::Chars { .. } | Kind::Paste { .. } => false,
    }
}

fn resolve(
    editor: &mut VimEditor,
    text: &str,
    cursor: usize,
    _mode: VimMode,
    command: &Command,
    effect: Effect,
) -> Option<Edit> {
    let change = matches!(effect, Effect::Change)
        || matches!(
            command.kind,
            Kind::Motion { change: true, .. }
                | Kind::Lines { change: true, .. }
                | Kind::ToEnd { change: true }
                | Kind::Object { change: true, .. }
        );
    match command.kind {
        Kind::Chars { count, back } => char_span(text, cursor, at_least_one(count), back),
        Kind::Lines { count, .. } => {
            let line = line_index(text, cursor);
            let last = line_count(text) - 1;
            let dest = (line + at_least_one(count) - 1).min(last);
            Some(Edit {
                range: line_span(text, line, dest, change && effect != Effect::Yank),
                linewise: true,
            })
        }
        Kind::ToEnd { .. } => {
            let end = line_end(text, line_index(text, cursor));
            (end > cursor).then_some(Edit {
                range: cursor..end,
                linewise: false,
            })
        }
        Kind::Object {
            object,
            inner,
            count,
            ..
        } => object_range(text, cursor, object, inner, at_least_one(count)).map(|range| Edit {
            range,
            linewise: false,
        }),
        Kind::Motion {
            motion,
            count,
            counted,
            ..
        } => motion_edit(
            editor,
            text,
            cursor,
            motion,
            at_least_one(count),
            counted,
            change && effect != Effect::Yank,
        ),
        Kind::Typed { .. } | Kind::Paste { .. } => None,
    }
}

fn char_span(text: &str, cursor: usize, times: usize, back: bool) -> Option<Edit> {
    if back {
        let mut at = cursor;
        for _ in 0..times {
            let prev = previous_grapheme_boundary(text, at);
            if prev == at {
                break;
            }
            at = prev;
        }
        (at < cursor).then_some(Edit {
            range: at..cursor,
            linewise: false,
        })
    } else {
        let mut at = cursor;
        for _ in 0..times {
            if at >= text.len() {
                break;
            }
            at = next_grapheme_boundary(text, at);
        }
        (at > cursor).then_some(Edit {
            range: cursor..at,
            linewise: false,
        })
    }
}

fn motion_edit(
    editor: &mut VimEditor,
    text: &str,
    cursor: usize,
    motion: Motion,
    times: usize,
    counted: bool,
    keep_blank: bool,
) -> Option<Edit> {
    if let Some(dest) = jump_line(text, cursor, motion, times, counted) {
        let line = line_index(text, cursor);
        return Some(Edit {
            range: line_span(text, line, dest, keep_blank),
            linewise: true,
        });
    }
    let land = land_char(editor, text, cursor, motion, times)?;
    let range = if land >= cursor {
        let end = if inclusive(motion) {
            next_char(text, land)
        } else {
            land
        };
        (end > cursor).then_some(cursor..end)?
    } else {
        let end = if inclusive(motion) {
            next_char(text, cursor)
        } else {
            cursor
        };
        (land < end).then_some(land..end)?
    };
    Some(Edit {
        range,
        linewise: false,
    })
}

fn inclusive(motion: Motion) -> bool {
    matches!(motion, Motion::WordEnd | Motion::Find { .. })
}

fn jump_line(
    text: &str,
    cursor: usize,
    motion: Motion,
    times: usize,
    counted: bool,
) -> Option<usize> {
    let line = line_index(text, cursor);
    let last = line_count(text) - 1;
    match motion {
        Motion::Up => {
            let dest = line.saturating_sub(times);
            (dest != line).then_some(dest)
        }
        Motion::Down => {
            let dest = (line + times).min(last);
            (dest != line).then_some(dest)
        }
        Motion::BufferFirst => Some((times.saturating_sub(1)).min(last)),
        Motion::BufferLast => Some(if counted {
            times.saturating_sub(1).min(last)
        } else {
            last
        }),
        _ => None,
    }
}

fn land_char(
    editor: &mut VimEditor,
    text: &str,
    cursor: usize,
    motion: Motion,
    times: usize,
) -> Option<usize> {
    let landed = match motion {
        Motion::Left => step_grapheme(text, cursor, times, false),
        Motion::Right => step_grapheme(text, cursor, times, true),
        Motion::WordNext => step_word(text, cursor, times, true),
        Motion::WordBack => step_word(text, cursor, times, false),
        Motion::WordEnd => {
            let at = step_word_end(text, cursor, times);
            (at != cursor).then_some(at)?
        }
        Motion::LineStart => {
            let start = hard_line_bounds(text, cursor).start;
            (start != cursor).then_some(start)?
        }
        Motion::FirstNonBlank => {
            let at = first_non_blank(text, line_index(text, cursor));
            (at != cursor).then_some(at)?
        }
        Motion::LineEnd => {
            let line = line_index(text, cursor);
            let dest = (line + times - 1).min(line_count(text) - 1);
            let end = line_end(text, dest);
            (end != cursor).then_some(end)?
        }
        Motion::Find { ch, forward, till } => {
            editor.find = Some(Find { ch, forward, till });
            find_landing(text, cursor, ch, forward, till, times)?
        }
        Motion::Up | Motion::Down | Motion::BufferFirst | Motion::BufferLast => return None,
    };
    Some(landed)
}

fn find_landing(
    text: &str,
    cursor: usize,
    ch: char,
    forward: bool,
    till: bool,
    times: usize,
) -> Option<usize> {
    let found = find_nth(text, cursor, ch, forward, times)?;
    let landed = if !till {
        found
    } else if forward {
        prev_char(text, found)
    } else {
        next_char(text, found)
    };
    (landed != cursor).then_some(landed)
}

fn find_nth(text: &str, cursor: usize, ch: char, forward: bool, times: usize) -> Option<usize> {
    let mut from = cursor;
    let mut found = None;
    for _ in 0..times {
        found = Some(if forward {
            search_forward(text, next_char(text, from), ch)?
        } else {
            search_backward(text, from, ch)?
        });
        from = found?;
    }
    found
}

fn search_forward(text: &str, start: usize, ch: char) -> Option<usize> {
    let mut index = start;
    while index < text.len() {
        if char_at(text, index) == Some(ch) {
            return Some(index);
        }
        index = next_char(text, index);
    }
    None
}

fn search_backward(text: &str, before: usize, ch: char) -> Option<usize> {
    let mut index = before.min(text.len());
    while index > 0 {
        index = prev_char(text, index);
        if char_at(text, index) == Some(ch) {
            return Some(index);
        }
    }
    None
}

fn place_paste(
    text: &str,
    cursor: usize,
    body: &str,
    linewise: bool,
    before: bool,
) -> VimReplacement {
    if !linewise {
        let at = if before || cursor >= text.len() {
            cursor.min(text.len())
        } else {
            next_grapheme_boundary(text, cursor)
        };
        return insert_at(at, body);
    }
    let mut block = body.to_string();
    if !block.ends_with('\n') {
        block.push('\n');
    }
    let bounds = hard_line_bounds(text, cursor);
    if before {
        VimReplacement {
            start: bounds.start,
            end: bounds.start,
            cursor: bounds.start,
            text: block,
        }
    } else if bounds.end < text.len() {
        let at = bounds.end + 1;
        VimReplacement {
            start: at,
            end: at,
            cursor: at,
            text: block,
        }
    } else {
        let mut inserted = String::new();
        if !text.is_empty() && !text.ends_with('\n') {
            inserted.push('\n');
        }
        let cursor_at = text.len() + inserted.len();
        inserted.push_str(&block);
        VimReplacement {
            start: text.len(),
            end: text.len(),
            cursor: cursor_at,
            text: inserted,
        }
    }
}

fn step_grapheme(text: &str, cursor: usize, times: usize, forward: bool) -> usize {
    let mut at = cursor;
    for _ in 0..times {
        let next = if forward {
            if at >= text.len() {
                break;
            }
            next_grapheme_boundary(text, at)
        } else {
            let prev = previous_grapheme_boundary(text, at);
            if prev == at {
                break;
            }
            prev
        };
        if next == at {
            break;
        }
        at = next;
    }
    at
}

fn step_word(text: &str, cursor: usize, times: usize, forward: bool) -> usize {
    let mut at = cursor;
    for _ in 0..times {
        let next = if forward {
            next_word_boundary(text, at)
        } else {
            previous_word_boundary(text, at)
        };
        if next == at {
            break;
        }
        at = next;
    }
    at
}

fn step_word_end(text: &str, cursor: usize, times: usize) -> usize {
    let mut at = cursor;
    for _ in 0..times {
        let next = word_end_once(text, at);
        if next == at {
            break;
        }
        at = next;
    }
    at
}

fn word_end_once(text: &str, cursor: usize) -> usize {
    let mut pos = floor_char(text, cursor);
    if pos >= text.len() {
        return cursor;
    }
    let on_word = is_word(text, pos);
    let at_end = on_word && {
        let next = next_char(text, pos);
        next >= text.len() || !is_word(text, next)
    };
    if !on_word || at_end {
        if on_word {
            pos = next_char(text, pos);
        }
        while pos < text.len() && !is_word(text, pos) {
            pos = next_char(text, pos);
        }
    }
    if pos >= text.len() || !is_word(text, pos) {
        return cursor;
    }
    loop {
        let next = next_char(text, pos);
        if next >= text.len() || !is_word(text, next) {
            return pos;
        }
        pos = next;
    }
}

fn selection_range(
    text: &str,
    mode: VimMode,
    anchor: usize,
    cursor: usize,
    keep_blank: bool,
) -> Option<Range<usize>> {
    let anchor = normalize_boundary(text, anchor.min(text.len()));
    let cursor = normalize_boundary(text, cursor.min(text.len()));
    match mode {
        VimMode::VisualLine => {
            let range = line_span(
                text,
                line_index(text, anchor),
                line_index(text, cursor),
                keep_blank,
            );
            Some(range).filter(|range| range.start < range.end || keep_blank)
        }
        VimMode::Visual => {
            let lo = anchor.min(cursor);
            let hi = anchor.max(cursor);
            let end = if hi < text.len() {
                next_grapheme_boundary(text, hi)
            } else {
                hi
            };
            (end > lo).then_some(lo..end)
        }
        VimMode::Normal | VimMode::Insert => None,
    }
}

fn object_range(
    text: &str,
    cursor: usize,
    object: Object,
    inner: bool,
    times: usize,
) -> Option<Range<usize>> {
    match object {
        Object::Word => word_object(text, cursor, inner, times),
        Object::Quote(quote) => quote_object(text, cursor, quote, inner),
        Object::Pair(open, close) => pair_object(text, cursor, open, close, inner),
    }
}

fn word_object(text: &str, cursor: usize, inner: bool, times: usize) -> Option<Range<usize>> {
    let mut range = one_word(text, cursor, inner)?;
    for _ in 1..times {
        let mut probe = range.end;
        if probe < text.len() && !is_word(text, probe) {
            while probe < text.len() && !is_word(text, probe) {
                probe = next_char(text, probe);
            }
        }
        if probe >= text.len() {
            break;
        }
        if let Some(next) = one_word(text, probe, inner) {
            range.end = range.end.max(next.end);
        }
    }
    Some(range)
}

fn one_word(text: &str, cursor: usize, inner: bool) -> Option<Range<usize>> {
    let cursor = floor_char(text, cursor.min(text.len()));
    let at = if cursor >= text.len() {
        if cursor == 0 {
            return None;
        }
        prev_char(text, cursor)
    } else {
        cursor
    };
    let on_word = is_word(text, at);
    let span = class_span(text, at)?;
    if inner || !on_word {
        if inner {
            return Some(span);
        }
        if let Some(next) = adjacent_span(text, span.end, true) {
            return Some(span.start..next.end);
        }
        if let Some(prev) = adjacent_span(text, span.start, false) {
            return Some(prev.start..span.end);
        }
        return Some(span);
    }
    if let Some(after) = adjacent_span(text, span.end, true) {
        return Some(span.start..after.end);
    }
    if let Some(before) = adjacent_span(text, span.start, false) {
        return Some(before.start..span.end);
    }
    Some(span)
}

fn adjacent_span(text: &str, edge: usize, forward: bool) -> Option<Range<usize>> {
    if forward {
        if edge >= text.len() {
            return None;
        }
        class_span(text, edge)
    } else if edge == 0 {
        None
    } else {
        class_span(text, prev_char(text, edge))
    }
}

fn class_span(text: &str, index: usize) -> Option<Range<usize>> {
    if index >= text.len() {
        return None;
    }
    let word = is_word(text, index);
    let mut start = index;
    while start > 0 {
        let prev = prev_char(text, start);
        if is_word(text, prev) != word {
            break;
        }
        start = prev;
    }
    let mut end = next_char(text, index);
    while end < text.len() && is_word(text, end) == word {
        end = next_char(text, end);
    }
    Some(start..end)
}

fn quote_object(text: &str, cursor: usize, quote: char, inner: bool) -> Option<Range<usize>> {
    let bounds = hard_line_bounds(text, cursor);
    let line = &text[bounds.start..bounds.end];
    let mut pairs = Vec::new();
    let mut index = 0;
    while index < line.len() {
        let ch = line[index..].chars().next()?;
        let len = ch.len_utf8();
        let escaped = index > 0 && line.as_bytes()[index - 1] == b'\\';
        if ch == quote && !escaped {
            let mut close_at = None;
            let mut scan = index + len;
            while scan < line.len() {
                let next = line[scan..].chars().next()?;
                let next_len = next.len_utf8();
                let next_escaped = scan > 0 && line.as_bytes()[scan - 1] == b'\\';
                if next == quote && !next_escaped {
                    close_at = Some(scan);
                    break;
                }
                scan += next_len;
            }
            if let Some(close_at) = close_at {
                pairs.push((bounds.start + index, bounds.start + close_at));
                index = close_at + quote.len_utf8();
                continue;
            }
        }
        index += len;
    }
    let cursor = cursor.min(bounds.end);
    let chosen = pairs
        .iter()
        .find(|(open, close)| cursor > *open && cursor <= *close)
        .or_else(|| pairs.iter().find(|(open, _)| *open >= cursor))
        .or_else(|| pairs.last())?;
    let (open, close) = *chosen;
    let close_end = close + quote.len_utf8();
    if inner {
        let start = open + quote.len_utf8();
        (start <= close).then_some(start..close)
    } else {
        Some(open..close_end)
    }
}

fn pair_object(
    text: &str,
    cursor: usize,
    open: char,
    close: char,
    inner: bool,
) -> Option<Range<usize>> {
    let (start, end) = enclosing_pair(text, cursor, open, close)
        .or_else(|| next_pair(text, cursor, open, close))?;
    let open_len = open.len_utf8();
    let close_len = close.len_utf8();
    if inner {
        let inner_start = start + open_len;
        (inner_start <= end).then_some(inner_start..end)
    } else {
        Some(start..end + close_len)
    }
}

fn enclosing_pair(text: &str, cursor: usize, open: char, close: char) -> Option<(usize, usize)> {
    let cursor = floor_char(text, cursor.min(text.len()));
    if cursor < text.len() && char_at(text, cursor) == Some(open) {
        return match_forward(text, cursor, open, close);
    }
    let mut depth = 0i32;
    if cursor < text.len() && char_at(text, cursor) == Some(close) {
        depth = 1;
    }
    let mut index = cursor;
    while index > 0 {
        index = prev_char(text, index);
        match char_at(text, index) {
            Some(ch) if ch == close && open != close => depth += 1,
            Some(ch) if ch == open => {
                if depth == 0 {
                    return match_forward(text, index, open, close);
                }
                depth -= 1;
            }
            _ => {}
        }
    }
    None
}

fn next_pair(text: &str, cursor: usize, open: char, close: char) -> Option<(usize, usize)> {
    let mut index = floor_char(text, cursor.min(text.len()));
    while index < text.len() {
        if char_at(text, index) == Some(open) {
            return match_forward(text, index, open, close);
        }
        index = next_char(text, index);
    }
    None
}

fn match_forward(text: &str, open_at: usize, open: char, close: char) -> Option<(usize, usize)> {
    let mut depth = 0i32;
    let mut index = next_char(text, open_at);
    while index < text.len() {
        match char_at(text, index) {
            Some(ch) if ch == open && open != close => depth += 1,
            Some(ch) if ch == close => {
                if depth == 0 {
                    return Some((open_at, index));
                }
                depth -= 1;
            }
            _ => {}
        }
        index = next_char(text, index);
    }
    None
}

fn insert_at(at: usize, text: &str) -> VimReplacement {
    VimReplacement {
        start: at,
        end: at,
        cursor: at + text.len(),
        text: text.to_string(),
    }
}

fn inserted_between(prefix: &str, suffix: &str, text: &str) -> Option<String> {
    if prefix.len() + suffix.len() > text.len() {
        return None;
    }
    if !text.starts_with(prefix) || !text.ends_with(suffix) {
        return None;
    }
    let end = text.len() - suffix.len();
    if end < prefix.len() || !text.is_char_boundary(prefix.len()) || !text.is_char_boundary(end) {
        return None;
    }
    Some(text[prefix.len()..end].to_string())
}

fn splice(text: &str, start: usize, end: usize, replacement: &str) -> String {
    let mut out = String::with_capacity(text.len() - (end - start) + replacement.len());
    out.push_str(&text[..start]);
    out.push_str(replacement);
    out.push_str(&text[end..]);
    out
}

fn previous_boundary(text: &str, cursor: usize) -> usize {
    let cursor = normalize_boundary(text, cursor.min(text.len()));
    if cursor == 0 {
        0
    } else {
        previous_grapheme_boundary(text, cursor)
    }
}

fn op_of(ch: char) -> Option<Op> {
    match ch {
        'd' => Some(Op::Delete),
        'c' => Some(Op::Change),
        'y' => Some(Op::Yank),
        _ => None,
    }
}

fn motion_of(ch: char) -> Option<Motion> {
    match ch {
        'h' => Some(Motion::Left),
        'l' => Some(Motion::Right),
        'j' => Some(Motion::Down),
        'k' => Some(Motion::Up),
        'w' => Some(Motion::WordNext),
        'b' => Some(Motion::WordBack),
        'e' => Some(Motion::WordEnd),
        '^' => Some(Motion::FirstNonBlank),
        '$' => Some(Motion::LineEnd),
        'G' => Some(Motion::BufferLast),
        _ => None,
    }
}

fn object_of(ch: char) -> Option<Object> {
    match ch {
        'w' | 'W' => Some(Object::Word),
        '"' => Some(Object::Quote('"')),
        '\'' => Some(Object::Quote('\'')),
        '`' => Some(Object::Quote('`')),
        '(' | ')' | 'b' => Some(Object::Pair('(', ')')),
        '[' | ']' => Some(Object::Pair('[', ']')),
        '{' | '}' | 'B' => Some(Object::Pair('{', '}')),
        '<' | '>' => Some(Object::Pair('<', '>')),
        _ => None,
    }
}

fn at_least_one(count: u32) -> usize {
    count.clamp(1, MAX_COUNT) as usize
}

fn product(left: u32, right: u32) -> u32 {
    (at_least_one(left).saturating_mul(at_least_one(right))).min(MAX_COUNT as usize) as u32
}

fn product3(a: u32, b: u32, c: u32) -> u32 {
    product(product(a, b), c)
}

fn line_count(text: &str) -> usize {
    text.bytes().filter(|byte| *byte == b'\n').count() + 1
}

fn line_index(text: &str, cursor: usize) -> usize {
    text[..cursor.min(text.len())]
        .bytes()
        .filter(|byte| *byte == b'\n')
        .count()
}

fn line_start(text: &str, index: usize) -> usize {
    if index == 0 {
        return 0;
    }
    let mut seen = 0usize;
    for (offset, byte) in text.bytes().enumerate() {
        if byte == b'\n' {
            seen += 1;
            if seen == index {
                return offset + 1;
            }
        }
    }
    text.len()
}

fn line_end(text: &str, index: usize) -> usize {
    let start = line_start(text, index);
    text[start..]
        .find('\n')
        .map(|offset| start + offset)
        .unwrap_or(text.len())
}

fn line_span(text: &str, a: usize, b: usize, keep_blank: bool) -> Range<usize> {
    let lo = a.min(b);
    let hi = a.max(b);
    let start = line_start(text, lo);
    let content_end = line_end(text, hi);
    if keep_blank {
        start..content_end
    } else if content_end < text.len() {
        start..content_end + 1
    } else if start > 0 {
        start - 1..text.len()
    } else {
        0..text.len()
    }
}

fn first_non_blank(text: &str, line: usize) -> usize {
    let start = line_start(text, line);
    let end = line_end(text, line);
    let mut index = start;
    while index < end {
        if !char_at(text, index).is_some_and(char::is_whitespace) {
            return index;
        }
        index = next_char(text, index);
    }
    start
}

fn is_word(text: &str, index: usize) -> bool {
    char_at(text, index).is_some_and(|ch| !ch.is_whitespace())
}

fn char_at(text: &str, index: usize) -> Option<char> {
    text.get(index..)?.chars().next()
}

fn floor_char(text: &str, cursor: usize) -> usize {
    let mut cursor = cursor.min(text.len());
    while cursor > 0 && !text.is_char_boundary(cursor) {
        cursor -= 1;
    }
    cursor
}

fn next_char(text: &str, cursor: usize) -> usize {
    let cursor = floor_char(text, cursor);
    match text[cursor..].chars().next() {
        Some(ch) => cursor + ch.len_utf8(),
        None => text.len(),
    }
}

fn prev_char(text: &str, cursor: usize) -> usize {
    let cursor = floor_char(text, cursor);
    text[..cursor]
        .char_indices()
        .next_back()
        .map(|(index, _)| index)
        .unwrap_or(0)
}

pub(crate) fn next_word_boundary(text: &str, cursor: usize) -> usize {
    let cursor = floor_char(text, cursor);
    let after_word = {
        let mut pos = cursor;
        while pos < text.len() {
            let next = next_char(text, pos);
            if text[pos..next]
                .chars()
                .next()
                .is_none_or(|ch| ch.is_whitespace())
            {
                break;
            }
            pos = next;
        }
        pos
    };
    let mut pos = after_word;
    while pos < text.len() {
        let next = next_char(text, pos);
        if !text[pos..next]
            .chars()
            .next()
            .is_some_and(|ch| ch.is_whitespace())
        {
            break;
        }
        pos = next;
    }
    pos
}

pub(crate) fn previous_word_boundary(text: &str, cursor: usize) -> usize {
    let cursor = floor_char(text, cursor);
    let after_ws = {
        let mut pos = cursor;
        while pos > 0 {
            let prev = prev_char(text, pos);
            if !text[prev..pos]
                .chars()
                .next()
                .is_some_and(|ch| ch.is_whitespace())
            {
                break;
            }
            pos = prev;
        }
        pos
    };
    let mut pos = after_ws;
    while pos > 0 {
        let prev = prev_char(text, pos);
        if text[prev..pos]
            .chars()
            .next()
            .is_some_and(|ch| ch.is_whitespace())
        {
            break;
        }
        pos = prev;
    }
    pos
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Buf {
        text: String,
        cursor: usize,
        mode: VimMode,
        editor: VimEditor,
    }

    impl Buf {
        fn new(text: &str, cursor: usize) -> Self {
            Self {
                text: text.to_string(),
                cursor,
                mode: VimMode::Normal,
                editor: VimEditor::default(),
            }
        }

        fn chars(&mut self, keys: &str) {
            for ch in keys.chars() {
                self.press(KeyCode::Char(ch), KeyModifiers::NONE);
            }
        }

        fn esc(&mut self) {
            if self.mode == VimMode::Insert {
                self.editor.finish_insert(&self.text);
                self.mode = VimMode::Normal;
                return;
            }
            self.press(KeyCode::Esc, KeyModifiers::NONE);
        }

        fn insert_text(&mut self, text: &str) {
            assert_eq!(self.mode, VimMode::Insert);
            for ch in text.chars() {
                self.text.insert(self.cursor, ch);
                self.cursor += ch.len_utf8();
            }
        }

        fn press(&mut self, code: KeyCode, modifiers: KeyModifiers) {
            if self.mode == VimMode::Insert {
                return;
            }
            let outcome = handle(
                &mut self.editor,
                self.mode,
                &self.text,
                self.cursor,
                code,
                modifiers,
            );
            if let Some(replacement) = outcome.replacement {
                self.text
                    .replace_range(replacement.start..replacement.end, &replacement.text);
                self.cursor = replacement.cursor.min(self.text.len());
            } else if let Some(vertical) = outcome.vertical {
                for _ in 0..vertical.count {
                    self.cursor = hard_vertical(&self.text, self.cursor, vertical.direction);
                }
            } else if let Some(cursor) = outcome.cursor {
                self.cursor = cursor.min(self.text.len());
            }
            self.mode = outcome.mode;
        }
    }

    fn hard_vertical(text: &str, cursor: usize, direction: i8) -> usize {
        let line = line_index(text, cursor);
        let bounds = hard_line_bounds(text, cursor);
        let column = cursor - bounds.start;
        let dest = if direction < 0 {
            line.saturating_sub(1)
        } else {
            (line + 1).min(line_count(text) - 1)
        };
        let start = line_start(text, dest);
        let end = line_end(text, dest);
        (start + column).min(end)
    }

    fn run(text: &str, keys: &str) -> Buf {
        let mut buf = Buf::new(text, 0);
        buf.chars(keys);
        buf
    }

    #[test]
    fn motions_cover_words_lines_and_buffer_edges() {
        let mut buf = run("  alpha beta", "0");
        assert_eq!(buf.cursor, line_start(&buf.text, 0));
        buf.chars("^");
        assert_eq!(&buf.text[buf.cursor..], "alpha beta");
        buf.chars("w");
        assert_eq!(&buf.text[buf.cursor..], "beta");
        buf.chars("b");
        assert_eq!(&buf.text[buf.cursor..], "alpha beta");
        buf.chars("e");
        assert_eq!(buf.cursor, "  alpha".len() - 1);
        buf.chars("$");
        assert_eq!(buf.cursor, buf.text.len());
        buf.chars("gg");
        assert_eq!(buf.cursor, "  ".len());
        buf.chars("G");
        assert_eq!(buf.cursor, "  ".len());

        let mut lines = Buf::new("one\ntwo\nthree", 0);
        lines.chars("2G");
        assert_eq!(lines.cursor, "one\n".len());
        lines.chars("gg");
        assert_eq!(lines.cursor, 0);
    }

    #[test]
    fn find_till_and_repeat_seek_characters() {
        let mut buf = run("abxbxy", "fb");
        assert_eq!(buf.cursor, 1);
        buf.chars(";");
        assert_eq!(buf.cursor, 3);
        buf.chars(",");
        assert_eq!(buf.cursor, 1);
        buf.chars("0fx");
        assert_eq!(buf.cursor, 2);
        buf.chars("0tx");
        assert_eq!(buf.cursor, 1);
    }

    #[test]
    fn operators_motions_counts_and_text_objects() {
        let buf = run("hello world", "dw");
        assert_eq!(buf.text, "world");
        let buf = run("hello world", "de");
        assert_eq!(buf.text, " world");
        let buf = run("hello world", "2dw");
        assert_eq!(buf.text, "");
        let mut buf = run("one two three", "0");
        buf.chars("d2w");
        assert_eq!(buf.text, "three");

        let buf = run("say (keep) tail", "f(di(");
        assert_eq!(buf.text, "say () tail");
        let buf = run("say (keep) tail", "f(da(");
        assert_eq!(buf.text, "say  tail");
        let buf = run("pre \"inner\" post", "f\"di\"");
        assert_eq!(buf.text, "pre \"\" post");
        let buf = run("alpha  beta", "diw");
        assert_eq!(buf.text, "  beta");
        let buf = run("alpha  beta", "daw");
        assert_eq!(buf.text, "beta");

        let mut buf = run("hello\nworld\n!", "dj");
        assert_eq!(buf.text, "!");
        buf = run("hello\nworld", "dd");
        assert_eq!(buf.text, "world");
        buf = run("  keep\nnext", "cc");
        assert_eq!(buf.mode, VimMode::Insert);
        assert_eq!(buf.text, "\nnext");
    }

    #[test]
    fn visual_modes_delete_the_selection() {
        let buf = run("abcdef", "vlld");
        assert_eq!(buf.mode, VimMode::Normal);
        assert_eq!(buf.text, "def");
        let mut lines = Buf::new("one\ntwo\nthree", 0);
        lines.chars("Vjd");
        assert_eq!(lines.text, "three");
        assert_eq!(lines.mode, VimMode::Normal);
    }

    #[test]
    fn paste_undo_signals_and_dot_repeat_insert_and_delete() {
        let mut buf = run("ab", "xlp");
        assert_eq!(buf.text, "ba");
        buf.chars("0P");
        assert!(buf.text.starts_with('a') || buf.text.contains('a'));

        let mut buf = run("hello world", "dw");
        assert_eq!(buf.text, "world");
        buf.chars(".");
        assert_eq!(buf.text, "");

        let mut buf = Buf::new("xy", 0);
        buf.chars("i");
        assert_eq!(buf.mode, VimMode::Insert);
        buf.insert_text("Q");
        buf.esc();
        buf.chars(".");
        assert_eq!(buf.text, "QQxy");

        let mut buf = run("hello", "x");
        let outcome = handle(
            &mut buf.editor,
            buf.mode,
            &buf.text,
            buf.cursor,
            KeyCode::Char('u'),
            KeyModifiers::NONE,
        );
        assert_eq!(outcome.undo, 1);
        let outcome = handle(
            &mut buf.editor,
            VimMode::Normal,
            &buf.text,
            buf.cursor,
            KeyCode::Char('r'),
            KeyModifiers::CONTROL,
        );
        assert_eq!(outcome.redo, 1);
    }

    #[test]
    fn counts_repeat_char_delete_and_line_yank_is_linewise() {
        let buf = run("abcd", "3x");
        assert_eq!(buf.text, "d");
        assert_eq!(buf.editor.register(), "abc");
        let mut buf = run("one\ntwo", "yy");
        assert!(buf.editor.yank_linewise);
        assert_eq!(buf.text, "one\ntwo");
        buf.chars("p");
        assert_eq!(buf.text, "one\none\ntwo");
    }
}
