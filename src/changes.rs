use sha2::{Digest, Sha256};
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::process::Command;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DiffNoise {
    pub whitespace_only: bool,
    pub comment_only: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReviewHide {
    pub lockfiles: bool,
    pub tests: bool,
    pub whitespace: bool,
    pub comments: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewFilter {
    Lockfiles,
    Tests,
    Whitespace,
    Comments,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeKind {
    Modified,
    Added,
    Deleted,
    Renamed,
    Untracked,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeFile {
    pub path: PathBuf,
    pub old_path: Option<PathBuf>,
    pub kind: ChangeKind,
    pub conflicted: bool,
    pub staged: bool,
    pub unstaged: bool,
    pub additions: Option<u64>,
    pub deletions: Option<u64>,
    pub state_fingerprint: String,
    pub noise: DiffNoise,
}

impl ChangeFile {
    pub fn marker(&self) -> &'static str {
        if self.conflicted {
            return "U";
        }
        match self.kind {
            ChangeKind::Modified => "M",
            ChangeKind::Added => "A",
            ChangeKind::Deleted => "D",
            ChangeKind::Renamed => "R",
            ChangeKind::Untracked => "?",
        }
    }

    pub fn location_label(&self) -> &'static str {
        if self.conflicted {
            return "conflict";
        }
        match (self.staged, self.unstaged) {
            (true, true) => "staged+unstaged",
            (true, false) => "staged",
            (false, true) => "unstaged",
            (false, false) => "metadata",
        }
    }

    pub fn is_tracked(&self) -> bool {
        self.kind != ChangeKind::Untracked
    }

    pub fn display_path(&self) -> String {
        sanitize_terminal_text(&self.path.to_string_lossy())
    }

    pub fn display_old_path(&self) -> Option<String> {
        self.old_path
            .as_ref()
            .map(|path| sanitize_terminal_text(&path.to_string_lossy()))
    }

    fn literal_pathspecs(&self) -> Vec<OsString> {
        let mut paths = Vec::with_capacity(2);
        if let Some(old_path) = &self.old_path {
            paths.push(old_path.as_os_str().to_os_string());
        }
        paths.push(self.path.as_os_str().to_os_string());
        paths
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChangeSet {
    pub files: Vec<ChangeFile>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitRepositoryState {
    pub root: PathBuf,
    pub branch: String,
    pub head: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeReviewLoad {
    pub repository: Option<GitRepositoryState>,
    pub changes: ChangeSet,
    pub hunk_keys: BTreeMap<String, Vec<String>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileReviewMark {
    None,
    Some,
    All,
}

impl FileReviewMark {
    pub fn marker(self) -> &'static str {
        match self {
            Self::None => "[ ]",
            Self::Some => "[~]",
            Self::All => "[x]",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagedChange {
    pub path: PathBuf,
    pub old_path: Option<PathBuf>,
    pub kind: ChangeKind,
    pub additions: Option<u64>,
    pub deletions: Option<u64>,
}

impl StagedChange {
    pub fn display_path(&self) -> String {
        let path = sanitize_terminal_text(&self.path.to_string_lossy());
        self.old_path.as_ref().map_or(path.clone(), |old_path| {
            format!(
                "{} → {path}",
                sanitize_terminal_text(&old_path.to_string_lossy())
            )
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitCommitSnapshot {
    pub branch: String,
    pub head: Option<String>,
    pub index_tree: String,
    pub files: Vec<StagedChange>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitCommitResult {
    pub sha: String,
    pub short_sha: String,
    pub subject: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitCommitFailure {
    pub message: String,
    pub uncertain: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeReviewPurpose {
    Inspect,
    Commit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeViewMode {
    List,
    Diff,
    Comments,
    Subject,
    Confirm,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitReviewOperation {
    Loading,
    Staging,
    Unstaging,
    Preparing,
    Committing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewCommentSide {
    Old,
    New,
}

impl ReviewCommentSide {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Old => "old",
            Self::New => "new",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewComment {
    pub path: String,
    pub hunk: Option<usize>,
    pub side: ReviewCommentSide,
    pub start_line: Option<u32>,
    pub end_line: Option<u32>,
    pub excerpt: String,
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommentEditor {
    pub text: String,
    pub cursor: usize,
    pub path: String,
    pub hunk: Option<usize>,
    pub side: ReviewCommentSide,
    pub start_line: Option<u32>,
    pub end_line: Option<u32>,
    pub excerpt: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowLocation {
    pub hunk: Option<usize>,
    pub hunk_header: bool,
    pub side: ReviewCommentSide,
    pub old_line: Option<u32>,
    pub new_line: Option<u32>,
    pub excerpt: String,
}

const MAX_REVIEW_COMMENT_CHARS: usize = 4096;
const MAX_REVIEW_MESSAGE_BYTES: usize = 16 * 1024;
const MAX_REVIEW_EXCERPT_LINES: usize = 3;

#[derive(Debug, Clone)]
pub struct ChangeReviewState {
    pub open: bool,
    pub purpose: ChangeReviewPurpose,
    pub loading: bool,
    pub operation: Option<GitReviewOperation>,
    pub error: Option<String>,
    pub notice: Option<String>,
    pub repository: Option<GitRepositoryState>,
    pub files: Vec<ChangeFile>,
    pub selected_index: usize,
    pub mode: ChangeViewMode,
    pub diff_path: Option<String>,
    pub diff_content: String,
    pub scroll: u16,
    pub hunk_index: usize,
    pub reviewed_paths: BTreeSet<String>,
    pub hunk_keys: BTreeMap<String, Vec<String>>,
    pub reviewed_hunks: BTreeMap<String, BTreeSet<String>>,
    pub review_columns: Cell<u16>,
    pub subject: String,
    pub subject_cursor: usize,
    pub commit_snapshot: Option<GitCommitSnapshot>,
    pub commit_selected: bool,
    pub confirm_scroll: u16,
    pub cancelled_operation: bool,
    pub cancelled_commit_head: Option<Option<String>>,
    pub generation: u64,
    pub hide: ReviewHide,
    pub cursor: usize,
    pub select_anchor: Option<usize>,
    pub comments: Vec<ReviewComment>,
    pub comment_editor: Option<CommentEditor>,
    pub comment_list_index: usize,
    pub comment_list_return: ChangeViewMode,
    pub review_body_height: Cell<u16>,
}

impl Default for ChangeReviewState {
    fn default() -> Self {
        Self {
            open: false,
            purpose: ChangeReviewPurpose::Inspect,
            loading: false,
            operation: None,
            error: None,
            notice: None,
            repository: None,
            files: Vec::new(),
            selected_index: 0,
            mode: ChangeViewMode::List,
            diff_path: None,
            diff_content: String::new(),
            scroll: 0,
            hunk_index: 0,
            reviewed_paths: BTreeSet::new(),
            hunk_keys: BTreeMap::new(),
            reviewed_hunks: BTreeMap::new(),
            review_columns: Cell::new(0),
            subject: String::new(),
            subject_cursor: 0,
            commit_snapshot: None,
            commit_selected: false,
            confirm_scroll: 0,
            cancelled_operation: false,
            cancelled_commit_head: None,
            generation: 0,
            hide: ReviewHide::default(),
            cursor: 0,
            select_anchor: None,
            comments: Vec::new(),
            comment_editor: None,
            comment_list_index: 0,
            comment_list_return: ChangeViewMode::List,
            review_body_height: Cell::new(0),
        }
    }
}

impl ChangeReviewState {
    pub fn open_for(purpose: ChangeReviewPurpose) -> Self {
        Self {
            open: true,
            purpose,
            loading: true,
            operation: Some(GitReviewOperation::Loading),
            generation: 1,
            ..Self::default()
        }
    }

    pub fn is_commit(&self) -> bool {
        self.purpose == ChangeReviewPurpose::Commit
    }

    pub fn columns_for_layout(&self, viewport_width: u16) -> u16 {
        let stored = self.review_columns.get();
        if stored == 0 {
            viewport_width
        } else {
            stored
        }
    }

    pub fn adjacent_tracked_index(&self, delta: isize) -> Option<usize> {
        let len = self.files.len();
        if len == 0 || delta == 0 {
            return None;
        }
        let mut index = self.selected_index.min(len - 1);
        let step: isize = if delta < 0 { -1 } else { 1 };
        loop {
            let next = index as isize + step;
            if next < 0 || next as usize >= len {
                return None;
            }
            index = next as usize;
            if self.files[index].is_tracked() && !self.is_file_hidden(&self.files[index]) {
                return Some(index);
            }
        }
    }

    pub fn toggle_review_mark(&mut self) -> Option<(String, bool)> {
        let path = self.review_path()?;
        if self.mode == ChangeViewMode::Diff {
            self.remember_diff_hunks();
        }
        let marked = self.file_review_mark(&path) != FileReviewMark::All;
        if marked {
            if let Some(keys) = self.hunk_keys.get(&path).cloned() {
                self.reviewed_hunks
                    .entry(path.clone())
                    .or_default()
                    .extend(keys);
            }
            self.reviewed_paths.insert(path.clone());
        } else {
            self.reviewed_hunks.remove(&path);
            self.reviewed_paths.remove(&path);
        }
        Some((path, marked))
    }

    pub fn toggle_hunk_review_mark(&mut self, split: bool) -> Option<(String, usize, bool)> {
        if self.mode != ChangeViewMode::Diff {
            return None;
        }
        self.remember_diff_hunks();
        let path = self.diff_path.clone()?;
        let keys = self.hunk_keys.get(&path)?.clone();
        if keys.is_empty() {
            return None;
        }
        let hunk = review_row_location(&self.diff_content, split, self.cursor)
            .and_then(|location| location.hunk)
            .unwrap_or(self.hunk_index)
            .min(keys.len() - 1);
        let key = keys[hunk].clone();
        let marks = self.reviewed_hunks.entry(path.clone()).or_default();
        let marked = if marks.contains(&key) {
            marks.remove(&key);
            false
        } else {
            marks.insert(key);
            true
        };
        self.sync_reviewed_path(&path);
        Some((path, hunk, marked))
    }

    pub fn selected_is_reviewed(&self) -> bool {
        self.review_path()
            .is_some_and(|path| self.file_review_mark(&path) == FileReviewMark::All)
    }

    pub fn remember_diff_hunks(&mut self) {
        if let Some(path) = self.diff_path.clone() {
            let diff = self.diff_content.clone();
            self.remember_hunks(&path, &diff);
        }
    }

    pub fn remember_hunks(&mut self, path: &str, diff: &str) {
        let keys = review_hunk_keys(diff);
        let file_marked = self.reviewed_paths.contains(path);
        let marks_empty = self
            .reviewed_hunks
            .get(path)
            .map(|marks| marks.is_empty())
            .unwrap_or(true);
        self.hunk_keys.insert(path.to_string(), keys.clone());
        let marks = self.reviewed_hunks.entry(path.to_string()).or_default();
        if file_marked && marks_empty && !keys.is_empty() {
            marks.extend(keys);
        } else {
            marks.retain(|key| keys.iter().any(|current| current == key));
        }
        self.sync_reviewed_path(path);
    }

    pub fn apply_loaded_hunks(&mut self, hunk_keys: BTreeMap<String, Vec<String>>) {
        self.hunk_keys = hunk_keys;
        let paths = self
            .files
            .iter()
            .map(ChangeFile::display_path)
            .collect::<Vec<_>>();
        for path in &paths {
            if let Some(keys) = self.hunk_keys.get(path).cloned() {
                let file_marked = self.reviewed_paths.contains(path);
                let marks_empty = self
                    .reviewed_hunks
                    .get(path)
                    .map(|marks| marks.is_empty())
                    .unwrap_or(true);
                let marks = self.reviewed_hunks.entry(path.clone()).or_default();
                if file_marked && marks_empty && !keys.is_empty() {
                    marks.extend(keys);
                } else {
                    marks.retain(|key| keys.iter().any(|current| current == key));
                }
            }
            self.sync_reviewed_path(path);
        }
        self.reviewed_hunks
            .retain(|path, _| paths.iter().any(|current| current == path));
        self.reviewed_paths
            .retain(|path| paths.iter().any(|current| current == path));
        self.hunk_keys
            .retain(|path, _| paths.iter().any(|current| current == path));
    }

    pub fn file_review_mark(&self, path: &str) -> FileReviewMark {
        if let Some(keys) = self.hunk_keys.get(path) {
            if keys.is_empty() {
                return if self.reviewed_paths.contains(path) {
                    FileReviewMark::All
                } else {
                    FileReviewMark::None
                };
            }
            let reviewed = keys
                .iter()
                .filter(|key| self.hunk_key_is_reviewed(path, key))
                .count();
            if reviewed == 0 {
                FileReviewMark::None
            } else if reviewed == keys.len() {
                FileReviewMark::All
            } else {
                FileReviewMark::Some
            }
        } else if self.reviewed_paths.contains(path) {
            FileReviewMark::All
        } else {
            FileReviewMark::None
        }
    }

    pub fn hunk_is_reviewed(&self, path: &str, hunk_index: usize) -> bool {
        self.hunk_keys
            .get(path)
            .and_then(|keys| keys.get(hunk_index))
            .is_some_and(|key| self.hunk_key_is_reviewed(path, key))
    }

    pub fn hunk_key_is_reviewed(&self, path: &str, key: &str) -> bool {
        if self
            .reviewed_hunks
            .get(path)
            .is_some_and(|marks| marks.contains(key))
        {
            return true;
        }
        self.reviewed_paths.contains(path)
            && self
                .reviewed_hunks
                .get(path)
                .map(|marks| marks.is_empty())
                .unwrap_or(true)
    }

    fn sync_reviewed_path(&mut self, path: &str) {
        match self.file_review_mark(path) {
            FileReviewMark::All => {
                self.reviewed_paths.insert(path.to_string());
            }
            FileReviewMark::None | FileReviewMark::Some => {
                self.reviewed_paths.remove(path);
            }
        }
    }

    fn review_path(&self) -> Option<String> {
        if self.mode == ChangeViewMode::Diff {
            if let Some(path) = &self.diff_path {
                return Some(path.clone());
            }
        }
        self.files
            .get(self.selected_index)
            .map(|file| file.display_path())
    }

    pub fn is_file_hidden(&self, file: &ChangeFile) -> bool {
        (self.hide.lockfiles && is_lockfile_path(&file.path))
            || (self.hide.tests && is_test_path(&file.path))
            || (self.hide.whitespace && file.noise.whitespace_only)
            || (self.hide.comments && file.noise.comment_only)
    }

    pub fn visible_indices(&self) -> Vec<usize> {
        self.files
            .iter()
            .enumerate()
            .filter_map(|(index, file)| (!self.is_file_hidden(file)).then_some(index))
            .collect()
    }

    pub fn hidden_count(&self) -> usize {
        self.files
            .len()
            .saturating_sub(self.visible_indices().len())
    }

    pub fn realign_selection(&mut self) {
        if self.files.is_empty() {
            self.selected_index = 0;
            return;
        }
        let visible = self.visible_indices();
        if visible.is_empty() {
            self.selected_index = self.selected_index.min(self.files.len() - 1);
            return;
        }
        if visible.contains(&self.selected_index) {
            return;
        }
        let anchor = self.selected_index.min(self.files.len() - 1);
        self.selected_index = visible
            .iter()
            .copied()
            .find(|index| *index >= anchor)
            .unwrap_or(visible[visible.len() - 1]);
    }

    pub fn move_visible(&mut self, delta: isize) {
        self.realign_selection();
        let visible = self.visible_indices();
        if visible.is_empty() || delta == 0 {
            return;
        }
        let current = visible
            .iter()
            .position(|index| *index == self.selected_index)
            .unwrap_or(0);
        let next = if delta < 0 {
            current.saturating_sub(delta.unsigned_abs())
        } else {
            current
                .saturating_add(delta as usize)
                .min(visible.len() - 1)
        };
        self.selected_index = visible[next];
    }

    pub fn toggle_filter(&mut self, filter: ReviewFilter) {
        match filter {
            ReviewFilter::Lockfiles => self.hide.lockfiles = !self.hide.lockfiles,
            ReviewFilter::Tests => self.hide.tests = !self.hide.tests,
            ReviewFilter::Whitespace => self.hide.whitespace = !self.hide.whitespace,
            ReviewFilter::Comments => self.hide.comments = !self.hide.comments,
        }
        self.realign_selection();
    }

    pub fn reset_diff_cursor(&mut self) {
        self.cursor = 0;
        self.select_anchor = None;
        self.comment_editor = None;
    }

    pub fn inspect_row_count(&self, split: bool) -> usize {
        review_diff_rows(&self.diff_content, split).len()
    }

    pub fn clamp_cursor(&mut self, split: bool) {
        let count = self.inspect_row_count(split);
        if count == 0 {
            self.cursor = 0;
            self.select_anchor = None;
            return;
        }
        self.cursor = self.cursor.min(count - 1);
        if let Some(anchor) = self.select_anchor {
            self.select_anchor = Some(anchor.min(count - 1));
        }
    }

    pub fn move_cursor(&mut self, delta: isize, split: bool) {
        self.clamp_cursor(split);
        let count = self.inspect_row_count(split);
        if count == 0 || delta == 0 {
            return;
        }
        let max = count - 1;
        self.cursor = if delta < 0 {
            self.cursor.saturating_sub(delta.unsigned_abs())
        } else {
            self.cursor.saturating_add(delta as usize).min(max)
        };
        self.follow_cursor();
    }

    pub fn follow_cursor(&mut self) {
        let height = usize::from(self.review_body_height.get().max(1));
        let cursor = self.cursor;
        let scroll = usize::from(self.scroll);
        if cursor < scroll {
            self.scroll = u16::try_from(cursor).unwrap_or(u16::MAX);
        } else if cursor >= scroll.saturating_add(height) {
            let next = cursor.saturating_add(1).saturating_sub(height);
            self.scroll = u16::try_from(next).unwrap_or(u16::MAX);
        }
    }

    pub fn toggle_line_selection(&mut self) {
        if self.select_anchor.is_some() {
            self.select_anchor = None;
        } else {
            self.select_anchor = Some(self.cursor);
        }
    }

    pub fn selection_range(&self) -> (usize, usize) {
        match self.select_anchor {
            Some(anchor) => (anchor.min(self.cursor), anchor.max(self.cursor)),
            None => (self.cursor, self.cursor),
        }
    }

    pub fn row_is_selected(&self, row: usize) -> bool {
        let (start, end) = self.selection_range();
        self.select_anchor.is_some() && row >= start && row <= end
    }

    pub fn open_comment_editor(&mut self, split: bool) -> bool {
        self.clamp_cursor(split);
        let Some(path) = self.diff_path.clone() else {
            return false;
        };
        let (start, end) = self.selection_range();
        let rows = review_diff_rows(&self.diff_content, split);
        if rows.is_empty() {
            return false;
        }
        let on_hunk = self.select_anchor.is_none()
            && rows.get(self.cursor).is_some_and(|row| row.hunk_header);
        let (range_start, range_end) = if on_hunk {
            (self.cursor, self.cursor)
        } else {
            (start, end)
        };
        let mut excerpt_lines = Vec::new();
        let mut hunk = None;
        let mut old_start = None;
        let mut old_end = None;
        let mut new_start = None;
        let mut new_end = None;
        for index in range_start..=range_end {
            let Some(location) = review_row_location(&self.diff_content, split, index) else {
                continue;
            };
            if hunk.is_none() {
                hunk = location.hunk;
            }
            if let Some(line) = location.old_line {
                old_start = Some(old_start.map_or(line, |current: u32| current.min(line)));
                old_end = Some(old_end.map_or(line, |current: u32| current.max(line)));
            }
            if let Some(line) = location.new_line {
                new_start = Some(new_start.map_or(line, |current: u32| current.min(line)));
                new_end = Some(new_end.map_or(line, |current: u32| current.max(line)));
            }
            if excerpt_lines.len() < MAX_REVIEW_EXCERPT_LINES {
                excerpt_lines.push(location.excerpt);
            }
        }
        let (side, start_line, end_line) = if on_hunk {
            (ReviewCommentSide::New, None, None)
        } else if new_start.is_some() {
            (ReviewCommentSide::New, new_start, new_end)
        } else {
            (ReviewCommentSide::Old, old_start, old_end)
        };
        self.comment_editor = Some(CommentEditor {
            text: String::new(),
            cursor: 0,
            path,
            hunk,
            side,
            start_line,
            end_line,
            excerpt: excerpt_lines.join("\n"),
        });
        true
    }

    pub fn save_comment_editor(&mut self) -> bool {
        let Some(editor) = self.comment_editor.take() else {
            return false;
        };
        let body = editor.text.trim().to_string();
        if body.is_empty() {
            self.comment_editor = Some(editor);
            return false;
        }
        self.comments.push(ReviewComment {
            path: editor.path,
            hunk: editor.hunk,
            side: editor.side,
            start_line: editor.start_line,
            end_line: editor.end_line,
            excerpt: editor.excerpt,
            body,
        });
        self.select_anchor = None;
        true
    }

    pub fn delete_comment_at_cursor(&mut self, split: bool) -> bool {
        let Some(path) = self.diff_path.clone() else {
            return false;
        };
        let Some(location) = review_row_location(&self.diff_content, split, self.cursor) else {
            return false;
        };
        let Some(index) = self.comments.iter().rposition(|comment| {
            comment.path == path && comment_covers_location(comment, &location)
        }) else {
            return false;
        };
        self.comments.remove(index);
        true
    }

    pub fn row_has_comment(&self, split: bool, row: usize) -> bool {
        let Some(path) = self.diff_path.as_deref() else {
            return false;
        };
        let Some(location) = review_row_location(&self.diff_content, split, row) else {
            return false;
        };
        self.comments
            .iter()
            .any(|comment| comment.path == path && comment_covers_location(comment, &location))
    }

    pub fn open_comment_list(&mut self) -> bool {
        if self.is_commit() {
            return false;
        }
        if !matches!(
            self.mode,
            ChangeViewMode::List | ChangeViewMode::Diff | ChangeViewMode::Comments
        ) {
            return false;
        }
        if self.mode != ChangeViewMode::Comments {
            self.comment_list_return = self.mode;
        }
        self.mode = ChangeViewMode::Comments;
        self.clamp_comment_list_index();
        true
    }

    pub fn close_comment_list(&mut self) {
        if self.mode != ChangeViewMode::Comments {
            return;
        }
        self.mode = match self.comment_list_return {
            ChangeViewMode::Diff => ChangeViewMode::Diff,
            _ => ChangeViewMode::List,
        };
    }

    pub fn clamp_comment_list_index(&mut self) {
        if self.comments.is_empty() {
            self.comment_list_index = 0;
        } else {
            self.comment_list_index = self.comment_list_index.min(self.comments.len() - 1);
        }
    }

    pub fn move_comment_list(&mut self, delta: isize) {
        if self.comments.is_empty() {
            self.comment_list_index = 0;
            return;
        }
        let last = self.comments.len() as isize - 1;
        let next = (self.comment_list_index as isize + delta).clamp(0, last);
        self.comment_list_index = next as usize;
    }

    pub fn delete_comment_at_list_index(&mut self) -> bool {
        if self.comment_list_index >= self.comments.len() {
            return false;
        }
        self.comments.remove(self.comment_list_index);
        self.clamp_comment_list_index();
        true
    }

    pub fn discard_comments(&mut self) -> bool {
        if self.comments.is_empty() && self.comment_editor.is_none() {
            return false;
        }
        self.comments.clear();
        self.comment_editor = None;
        self.select_anchor = None;
        self.comment_list_index = 0;
        true
    }

    pub fn insert_comment_char(&mut self, character: char) {
        let Some(editor) = self.comment_editor.as_mut() else {
            return;
        };
        if editor.text.chars().count() >= MAX_REVIEW_COMMENT_CHARS {
            return;
        }
        editor.text.insert(editor.cursor, character);
        editor.cursor += character.len_utf8();
    }

    pub fn insert_comment_text(&mut self, text: &str) {
        for character in text.chars().filter(|character| !character.is_control()) {
            self.insert_comment_char(character);
        }
    }

    pub fn filter_hint(&self) -> String {
        let token = |active: bool, key: &str, label: &str| {
            let text = format!("{key} {label}");
            if active {
                text.to_uppercase()
            } else {
                text
            }
        };
        format!(
            "{} · {} · {} · {} · hidden: {}",
            token(self.hide.lockfiles, "l", "lock"),
            token(self.hide.tests, "t", "tests"),
            token(self.hide.whitespace, "f", "space"),
            token(self.hide.comments, "h", "comments"),
            self.hidden_count()
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewDiffKind {
    Meta,
    Hunk,
    Delete,
    Insert,
    Context,
    Empty,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewDiffRow {
    pub left: String,
    pub right: Option<String>,
    pub left_kind: ReviewDiffKind,
    pub right_kind: ReviewDiffKind,
    pub hunk: Option<usize>,
    pub hunk_header: bool,
}

pub fn classify_diff_line(line: &str) -> ReviewDiffKind {
    if line.starts_with("@@") {
        ReviewDiffKind::Hunk
    } else if line.starts_with("+++") || line.starts_with("---") {
        ReviewDiffKind::Meta
    } else if line.starts_with('+') {
        ReviewDiffKind::Insert
    } else if line.starts_with('-') {
        ReviewDiffKind::Delete
    } else if line.starts_with(' ') || line.starts_with('\t') {
        ReviewDiffKind::Context
    } else {
        ReviewDiffKind::Meta
    }
}

pub fn review_diff_rows(diff: &str, split: bool) -> Vec<ReviewDiffRow> {
    let mut rows = Vec::new();
    let mut hunk = None;
    let mut next_hunk = 0usize;
    let mut lines = diff.lines().peekable();
    while let Some(line) = lines.next() {
        let kind = classify_diff_line(line);
        match kind {
            ReviewDiffKind::Hunk => {
                hunk = Some(next_hunk);
                next_hunk += 1;
                rows.push(span_row(line, ReviewDiffKind::Hunk, hunk, true));
            }
            ReviewDiffKind::Delete | ReviewDiffKind::Insert if split && hunk.is_some() => {
                let mut deletes = Vec::new();
                let mut inserts = Vec::new();
                if kind == ReviewDiffKind::Delete {
                    deletes.push(line.to_string());
                    while lines
                        .peek()
                        .is_some_and(|next| classify_diff_line(next) == ReviewDiffKind::Delete)
                    {
                        deletes.push(lines.next().unwrap_or_default().to_string());
                    }
                } else {
                    inserts.push(line.to_string());
                }
                while lines
                    .peek()
                    .is_some_and(|next| classify_diff_line(next) == ReviewDiffKind::Insert)
                {
                    inserts.push(lines.next().unwrap_or_default().to_string());
                }
                let count = deletes.len().max(inserts.len());
                for index in 0..count {
                    let left_present = index < deletes.len();
                    let right_present = index < inserts.len();
                    rows.push(ReviewDiffRow {
                        left: deletes.get(index).cloned().unwrap_or_default(),
                        right: Some(inserts.get(index).cloned().unwrap_or_default()),
                        left_kind: if left_present {
                            ReviewDiffKind::Delete
                        } else {
                            ReviewDiffKind::Empty
                        },
                        right_kind: if right_present {
                            ReviewDiffKind::Insert
                        } else {
                            ReviewDiffKind::Empty
                        },
                        hunk,
                        hunk_header: false,
                    });
                }
            }
            ReviewDiffKind::Context if split && hunk.is_some() => {
                rows.push(ReviewDiffRow {
                    left: line.to_string(),
                    right: Some(line.to_string()),
                    left_kind: ReviewDiffKind::Context,
                    right_kind: ReviewDiffKind::Context,
                    hunk,
                    hunk_header: false,
                });
            }
            other => rows.push(span_row(line, other, hunk, false)),
        }
    }
    if split && rows.iter().any(|row| row.hunk_header) {
        rows.insert(
            0,
            ReviewDiffRow {
                left: "- removed".into(),
                right: Some("+ added".into()),
                left_kind: ReviewDiffKind::Delete,
                right_kind: ReviewDiffKind::Insert,
                hunk: None,
                hunk_header: false,
            },
        );
    }
    rows
}

pub fn review_hunk_keys(diff: &str) -> Vec<String> {
    let mut keys = Vec::new();
    let mut seen = BTreeMap::<String, usize>::new();
    for section in review_hunk_sections(diff) {
        let digest = format!("{:x}", Sha256::digest(section.as_bytes()));
        let count = seen.entry(digest.clone()).or_insert(0);
        let key = if *count == 0 {
            digest
        } else {
            format!("{digest}#{count}")
        };
        *count += 1;
        keys.push(key);
    }
    keys
}

fn review_hunk_sections(diff: &str) -> Vec<String> {
    let mut hunks = Vec::new();
    let mut current: Option<String> = None;
    for line in diff.lines() {
        if line.starts_with("diff --git ") {
            if let Some(body) = current.take() {
                hunks.push(body);
            }
            continue;
        }
        if line.starts_with("@@") {
            if let Some(body) = current.take() {
                hunks.push(body);
            }
            current = Some(format!("{line}\n"));
            continue;
        }
        if let Some(body) = current.as_mut() {
            body.push_str(line);
            body.push('\n');
        }
    }
    if let Some(body) = current {
        hunks.push(body);
    }
    hunks
}

pub fn hunk_scroll_offsets(diff: &str, split: bool) -> Vec<u16> {
    review_diff_rows(diff, split)
        .iter()
        .enumerate()
        .filter(|(_, row)| row.hunk_header)
        .map(|(index, _)| u16::try_from(index).unwrap_or(u16::MAX))
        .collect()
}

pub fn review_row_location(diff: &str, split: bool, row: usize) -> Option<RowLocation> {
    let rows = review_diff_rows(diff, split);
    let target = rows.get(row)?;
    let mut old_line = 0u32;
    let mut new_line = 0u32;
    let mut in_hunk = false;
    for (index, current) in rows.iter().enumerate() {
        if current.hunk_header {
            if let Some((old_start, new_start)) = parse_hunk_header(&current.left) {
                old_line = old_start;
                new_line = new_start;
                in_hunk = true;
            }
            if index == row {
                return Some(RowLocation {
                    hunk: current.hunk,
                    hunk_header: true,
                    side: ReviewCommentSide::New,
                    old_line: in_hunk.then_some(old_line),
                    new_line: in_hunk.then_some(new_line),
                    excerpt: current.left.clone(),
                });
            }
            continue;
        }
        if !in_hunk {
            if index == row {
                return Some(RowLocation {
                    hunk: current.hunk,
                    hunk_header: false,
                    side: ReviewCommentSide::New,
                    old_line: None,
                    new_line: None,
                    excerpt: row_excerpt(current),
                });
            }
            continue;
        }
        let location = locate_body_row(current, &mut old_line, &mut new_line);
        if index == row {
            return Some(location);
        }
    }
    Some(RowLocation {
        hunk: target.hunk,
        hunk_header: target.hunk_header,
        side: ReviewCommentSide::New,
        old_line: None,
        new_line: None,
        excerpt: row_excerpt(target),
    })
}

pub fn format_review_comments_message(comments: &[ReviewComment]) -> Option<String> {
    if comments.is_empty() {
        return None;
    }
    let mut ordered = comments.to_vec();
    ordered.sort_by(|left, right| {
        left.path
            .cmp(&right.path)
            .then_with(|| {
                left.start_line
                    .unwrap_or(u32::MAX)
                    .cmp(&right.start_line.unwrap_or(u32::MAX))
            })
            .then_with(|| left.hunk.cmp(&right.hunk))
            .then_with(|| left.end_line.cmp(&right.end_line))
    });
    let mut message = String::from("Review comments on the working-tree diff:\n");
    for (index, comment) in ordered.iter().enumerate() {
        let path = crate::terminal_text::sanitize_terminal_text(&comment.path);
        let location = comment_location_label(comment);
        if location.is_empty() {
            message.push_str(&format!("{}. {path}:\n", index + 1));
        } else {
            message.push_str(&format!("{}. {path} ({location}):\n", index + 1));
        }
        let excerpt = crate::terminal_text::sanitize_terminal_text(&comment.excerpt);
        for line in excerpt.lines().take(MAX_REVIEW_EXCERPT_LINES) {
            message.push_str("   > ");
            message.push_str(line);
            message.push('\n');
        }
        let body = crate::terminal_text::sanitize_terminal_text(&comment.body);
        for line in body.lines() {
            message.push_str("   ");
            message.push_str(line);
            message.push('\n');
        }
    }
    if message.len() > MAX_REVIEW_MESSAGE_BYTES {
        let mut end = MAX_REVIEW_MESSAGE_BYTES;
        while end > 0 && !message.is_char_boundary(end) {
            end -= 1;
        }
        message.truncate(end);
    }
    Some(message)
}

pub fn review_comment_list_line(comment: &ReviewComment) -> String {
    let path = crate::terminal_text::sanitize_terminal_text(&comment.path);
    let location = comment_location_label(comment);
    let body = crate::terminal_text::sanitize_terminal_text(&comment.body);
    let body = body.lines().next().unwrap_or("").trim();
    if location.is_empty() {
        format!("{path} · {body}")
    } else {
        format!("{path} ({location}) · {body}")
    }
}

fn comment_location_label(comment: &ReviewComment) -> String {
    match (comment.start_line, comment.end_line) {
        (Some(start), Some(end)) if start == end => {
            format!("{} line {start}", comment.side.as_str())
        }
        (Some(start), Some(end)) => {
            format!("{} lines {start}-{end}", comment.side.as_str())
        }
        (Some(start), None) => format!("{} line {start}", comment.side.as_str()),
        _ => comment
            .hunk
            .map(|hunk| format!("hunk {}", hunk + 1))
            .unwrap_or_default(),
    }
}

fn comment_covers_location(comment: &ReviewComment, location: &RowLocation) -> bool {
    let hunk_comment = comment.excerpt.starts_with("@@");
    if location.hunk_header || hunk_comment {
        return hunk_comment && location.hunk_header && comment.hunk == location.hunk;
    }
    let line = match comment.side {
        ReviewCommentSide::Old => location.old_line,
        ReviewCommentSide::New => location.new_line.or(location.old_line),
    };
    match (comment.start_line, comment.end_line, line) {
        (Some(start), Some(end), Some(line)) => line >= start && line <= end,
        (Some(start), None, Some(line)) => line == start,
        _ => comment.hunk == location.hunk && comment.start_line.is_none(),
    }
}

fn locate_body_row(row: &ReviewDiffRow, old_line: &mut u32, new_line: &mut u32) -> RowLocation {
    let mut row_old = None;
    let mut row_new = None;
    if row.right.is_some() {
        match row.left_kind {
            ReviewDiffKind::Delete | ReviewDiffKind::Context => {
                row_old = Some(*old_line);
                *old_line = old_line.saturating_add(1);
            }
            _ => {}
        }
        match row.right_kind {
            ReviewDiffKind::Insert | ReviewDiffKind::Context => {
                row_new = Some(*new_line);
                *new_line = new_line.saturating_add(1);
            }
            _ => {}
        }
    } else {
        match row.left_kind {
            ReviewDiffKind::Delete => {
                row_old = Some(*old_line);
                *old_line = old_line.saturating_add(1);
            }
            ReviewDiffKind::Insert => {
                row_new = Some(*new_line);
                *new_line = new_line.saturating_add(1);
            }
            ReviewDiffKind::Context => {
                row_old = Some(*old_line);
                row_new = Some(*new_line);
                *old_line = old_line.saturating_add(1);
                *new_line = new_line.saturating_add(1);
            }
            _ => {}
        }
    }
    let side = if row_new.is_some() {
        ReviewCommentSide::New
    } else {
        ReviewCommentSide::Old
    };
    RowLocation {
        hunk: row.hunk,
        hunk_header: false,
        side,
        old_line: row_old,
        new_line: row_new,
        excerpt: row_excerpt(row),
    }
}

fn row_excerpt(row: &ReviewDiffRow) -> String {
    if let Some(right) = &row.right {
        if row.right_kind != ReviewDiffKind::Empty && !right.is_empty() {
            return right.clone();
        }
        if row.left_kind != ReviewDiffKind::Empty && !row.left.is_empty() {
            return row.left.clone();
        }
        return right.clone();
    }
    row.left.clone()
}

fn parse_hunk_header(line: &str) -> Option<(u32, u32)> {
    let rest = line.strip_prefix("@@")?;
    let rest = rest.trim_start();
    let rest = rest.strip_prefix('-')?;
    let (old_part, rest) = rest.split_once(' ')?;
    let old_start = parse_hunk_start(old_part)?;
    let rest = rest.trim_start().strip_prefix('+')?;
    let new_part = rest.split_whitespace().next()?;
    let new_start = parse_hunk_start(new_part)?;
    Some((old_start, new_start))
}

fn parse_hunk_start(part: &str) -> Option<u32> {
    let start = part.split(',').next()?;
    start.parse().ok()
}

const LOCKFILE_NAMES: &[&str] = &[
    "Cargo.lock",
    "cargo.lock",
    "package-lock.json",
    "npm-shrinkwrap.json",
    "yarn.lock",
    "pnpm-lock.yaml",
    "pnpm-lock.yml",
    "bun.lock",
    "bun.lockb",
    "Gemfile.lock",
    "composer.lock",
    "poetry.lock",
    "Pipfile.lock",
    "pdm.lock",
    "uv.lock",
    "go.sum",
    "Gopkg.lock",
    "packages.lock.json",
    "pubspec.lock",
    "mix.lock",
    "flake.lock",
    "deno.lock",
    "Package.resolved",
    "Podfile.lock",
    "gradle.lockfile",
];

pub fn is_lockfile_path(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| LOCKFILE_NAMES.contains(&name))
}

pub fn is_test_path(path: &Path) -> bool {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    if is_test_filename(name) {
        return true;
    }
    path.parent().is_some_and(|parent| {
        parent.components().any(
            |component| matches!(component, std::path::Component::Normal(part) if part == "tests"),
        )
    })
}

fn is_test_filename(name: &str) -> bool {
    if let Some((prefix, rest)) = name.split_once(".spec.") {
        if !prefix.is_empty() && !rest.is_empty() {
            return true;
        }
    }
    if let Some((stem, extension)) = name.rsplit_once('.') {
        if !extension.is_empty() && !stem.is_empty() && stem.ends_with("_test") {
            return true;
        }
    }
    false
}

pub fn classify_diff_noise(path: &Path, diff: &str) -> DiffNoise {
    let style = comment_style(path);
    let mut saw = false;
    let mut whitespace = true;
    let mut comments = true;
    for hunk in diff_hunks(diff) {
        let payloads = changed_payloads(&hunk);
        if payloads.is_empty() {
            continue;
        }
        saw = true;
        let removed = joined_prefix(&hunk, '-');
        let added = joined_prefix(&hunk, '+');
        let whitespace_hunk = without_whitespace(&removed) == without_whitespace(&added);
        if !whitespace_hunk {
            whitespace = false;
        }
        let (old, new) = hunk_sides(&hunk);
        let equivalent = without_whitespace(&strip_comments(&old, style))
            == without_whitespace(&strip_comments(&new, style));
        let shaped = payloads
            .iter()
            .all(|line| line_is_comment_text(line, style));
        if !(whitespace_hunk || equivalent || shaped) {
            comments = false;
        }
    }
    DiffNoise {
        whitespace_only: saw && whitespace,
        comment_only: saw && !whitespace && comments,
    }
}

fn joined_prefix(hunk: &str, prefix: char) -> String {
    hunk.lines()
        .filter_map(|line| {
            line.strip_prefix(prefix).map(|rest| {
                let mut owned = rest.to_string();
                owned.push('\n');
                owned
            })
        })
        .collect()
}

fn changed_payloads(hunk: &str) -> Vec<String> {
    hunk.lines()
        .filter_map(|line| {
            line.strip_prefix('+')
                .or_else(|| line.strip_prefix('-'))
                .map(str::to_string)
        })
        .collect()
}

fn hunk_sides(hunk: &str) -> (String, String) {
    let mut old = String::new();
    let mut new = String::new();
    for line in hunk.lines() {
        if let Some(rest) = line.strip_prefix('+') {
            new.push_str(rest);
            new.push('\n');
        } else if let Some(rest) = line.strip_prefix('-') {
            old.push_str(rest);
            old.push('\n');
        } else {
            let rest = line.strip_prefix(' ').unwrap_or(line);
            old.push_str(rest);
            old.push('\n');
            new.push_str(rest);
            new.push('\n');
        }
    }
    (old, new)
}

fn diff_hunks(diff: &str) -> Vec<String> {
    let mut hunks = Vec::new();
    let mut current: Option<String> = None;
    for line in diff.lines() {
        if line.starts_with("diff --git ") {
            if let Some(body) = current.take().filter(|body| !body.is_empty()) {
                hunks.push(body);
            }
            continue;
        }
        if line.starts_with("@@") {
            if let Some(body) = current.take().filter(|body| !body.is_empty()) {
                hunks.push(body);
            }
            current = Some(String::new());
            continue;
        }
        if let Some(body) = current.as_mut() {
            if line.starts_with('\\') {
                continue;
            }
            body.push_str(line);
            body.push('\n');
        }
    }
    if let Some(body) = current.filter(|body| !body.is_empty()) {
        hunks.push(body);
    }
    hunks
}

fn without_whitespace(text: &str) -> String {
    text.chars()
        .filter(|character| !character.is_whitespace())
        .collect()
}

fn merge_diff_sections(combined: &mut BTreeMap<String, String>, diff: &str) {
    let mut path = None;
    let mut body = String::new();
    for line in diff.lines() {
        if let Some(parsed) = path_from_git_header(line) {
            push_diff_section(combined, &mut path, &mut body);
            path = Some(parsed);
            body.push_str(line);
            body.push('\n');
            continue;
        }
        if path.is_none() {
            continue;
        }
        if let Some(parsed) = path_from_plus_header(line) {
            path = Some(parsed);
        }
        body.push_str(line);
        body.push('\n');
    }
    push_diff_section(combined, &mut path, &mut body);
}

fn push_diff_section(
    combined: &mut BTreeMap<String, String>,
    path: &mut Option<String>,
    body: &mut String,
) {
    if let Some(path) = path.take() {
        if !path.is_empty() {
            combined.entry(path).or_default().push_str(body);
        }
    }
    body.clear();
}

fn path_from_git_header(line: &str) -> Option<String> {
    let rest = line.strip_prefix("diff --git ")?;
    if rest.starts_with('"') {
        return quoted_git_paths(rest)
            .get(1)
            .map(|path| strip_git_prefix(path));
    }
    let split = rest.rfind(" b/")?;
    Some(rest[split + 3..].to_string())
}

fn path_from_plus_header(line: &str) -> Option<String> {
    let rest = line.strip_prefix("+++ ")?;
    let token = rest.split('\t').next().unwrap_or(rest).trim();
    if token == "/dev/null" {
        return None;
    }
    let path = if token.starts_with('"') {
        quoted_git_paths(token).into_iter().next()?
    } else {
        token.to_string()
    };
    Some(strip_git_prefix(&path))
}

fn quoted_git_paths(text: &str) -> Vec<String> {
    let mut paths = Vec::new();
    let mut chars = text.chars().peekable();
    while chars.peek().is_some() {
        while chars
            .peek()
            .is_some_and(|character| character.is_whitespace())
        {
            chars.next();
        }
        if chars.peek() != Some(&'"') {
            break;
        }
        chars.next();
        let mut path = String::new();
        while let Some(character) = chars.next() {
            if character == '\\' {
                match chars.next() {
                    Some('n') => path.push('\n'),
                    Some('t') => path.push('\t'),
                    Some('"') => path.push('"'),
                    Some('\\') => path.push('\\'),
                    Some(other) => path.push(other),
                    None => break,
                }
                continue;
            }
            if character == '"' {
                break;
            }
            path.push(character);
        }
        paths.push(path);
    }
    paths
}

fn strip_git_prefix(path: &str) -> String {
    path.strip_prefix("a/")
        .or_else(|| path.strip_prefix("b/"))
        .unwrap_or(path)
        .to_string()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CommentStyle {
    Rust,
    Slash,
    Hash,
    Sql,
    Lua,
    Dash,
    Html,
    Block,
    Php,
    Plain,
}

fn comment_style(path: &Path) -> CommentStyle {
    if path.file_name().is_some_and(|name| {
        matches!(
            name.to_str(),
            Some("Dockerfile" | "Containerfile" | "Makefile" | "makefile")
        )
    }) {
        return CommentStyle::Hash;
    }
    match path.extension().and_then(|ext| ext.to_str()).unwrap_or("") {
        "rs" => CommentStyle::Rust,
        "go" | "js" | "jsx" | "mjs" | "cjs" | "ts" | "tsx" | "mts" | "cts" | "java" | "c" | "h"
        | "cc" | "cpp" | "cxx" | "hpp" | "hh" | "cs" | "swift" | "kt" | "kts" | "scala"
        | "dart" | "zig" | "groovy" | "scss" | "less" => CommentStyle::Slash,
        "css" => CommentStyle::Block,
        "py" | "pyi" | "rb" | "sh" | "bash" | "zsh" | "toml" | "yaml" | "yml" | "r" | "pl"
        | "pm" | "ex" | "exs" | "tf" | "ini" | "cfg" | "conf" => CommentStyle::Hash,
        "sql" => CommentStyle::Sql,
        "lua" => CommentStyle::Lua,
        "hs" | "elm" => CommentStyle::Dash,
        "html" | "xml" | "svg" | "htm" => CommentStyle::Html,
        "php" => CommentStyle::Php,
        _ => CommentStyle::Plain,
    }
}

fn line_is_comment_text(payload: &str, style: CommentStyle) -> bool {
    let trimmed = payload.trim();
    if trimmed.is_empty() {
        return true;
    }
    let star = trimmed == "*" || trimmed.starts_with("* ") || trimmed.starts_with("*/");
    match style {
        CommentStyle::Rust | CommentStyle::Slash | CommentStyle::Block => {
            trimmed.starts_with("//") || trimmed.starts_with("/*") || star
        }
        CommentStyle::Php => {
            trimmed.starts_with("//")
                || trimmed.starts_with('#')
                || trimmed.starts_with("/*")
                || star
        }
        CommentStyle::Hash => trimmed.starts_with('#'),
        CommentStyle::Sql => trimmed.starts_with("--") || trimmed.starts_with("/*") || star,
        CommentStyle::Lua | CommentStyle::Dash => trimmed.starts_with("--"),
        CommentStyle::Html => trimmed.starts_with("<!--") || trimmed.starts_with("-->"),
        CommentStyle::Plain => {
            trimmed.starts_with("//")
                || trimmed.starts_with('#')
                || trimmed.starts_with("--")
                || trimmed.starts_with("/*")
                || trimmed.starts_with("<!--")
                || star
        }
    }
}

fn strip_comments(src: &str, style: CommentStyle) -> String {
    let chars: Vec<char> = src.chars().collect();
    let mut out = String::new();
    let mut index = 0;
    while index < chars.len() {
        if let Some(end) = consume_string(&chars, index, style) {
            out.extend(chars[index..end].iter().copied());
            index = end;
            continue;
        }
        if let Some(end) = line_comment_end(&chars, index, style) {
            index = end;
            continue;
        }
        if let Some((end, kept)) = block_comment(&chars, index, style) {
            out.push_str(&kept);
            index = end;
            continue;
        }
        out.push(chars[index]);
        index += 1;
    }
    out
}

fn consume_string(chars: &[char], index: usize, style: CommentStyle) -> Option<usize> {
    let character = *chars.get(index)?;
    match style {
        CommentStyle::Rust => {
            if character == '"' {
                return Some(end_quote(chars, index + 1, '"', true));
            }
            if character == 'r' {
                return rust_raw_string(chars, index);
            }
            if character == '\'' {
                return rust_char(chars, index);
            }
            None
        }
        CommentStyle::Hash | CommentStyle::Php => {
            if character == '"' || character == '\'' {
                if chars.get(index + 1) == Some(&character)
                    && chars.get(index + 2) == Some(&character)
                {
                    return Some(end_triple(chars, index + 3, character));
                }
                return Some(end_quote(chars, index + 1, character, true));
            }
            None
        }
        CommentStyle::Slash => {
            if character == '"' || character == '\'' || character == '`' {
                return Some(end_quote(chars, index + 1, character, character != '`'));
            }
            None
        }
        _ => {
            if character == '"' {
                return Some(end_quote(chars, index + 1, '"', true));
            }
            None
        }
    }
}

fn rust_raw_string(chars: &[char], index: usize) -> Option<usize> {
    if chars.get(index) != Some(&'r') {
        return None;
    }
    let mut hashes = 0;
    let mut cursor = index + 1;
    while chars.get(cursor) == Some(&'#') {
        hashes += 1;
        cursor += 1;
    }
    if chars.get(cursor) != Some(&'"') {
        return None;
    }
    cursor += 1;
    while cursor < chars.len() {
        if chars[cursor] == '"' {
            let mut seen = 0;
            while seen < hashes && chars.get(cursor + 1 + seen) == Some(&'#') {
                seen += 1;
            }
            if seen == hashes {
                return Some(cursor + 1 + hashes);
            }
        }
        cursor += 1;
    }
    Some(chars.len())
}

fn rust_char(chars: &[char], index: usize) -> Option<usize> {
    if chars.get(index) != Some(&'\'') {
        return None;
    }
    let next = *chars.get(index + 1)?;
    if next == '\\' {
        if chars.get(index + 2) == Some(&'u') && chars.get(index + 3) == Some(&'{') {
            let end = chars
                .iter()
                .skip(index + 4)
                .position(|character| *character == '}')?;
            let close = index + 4 + end + 1;
            if chars.get(close) == Some(&'\'') {
                return Some(close + 1);
            }
            return None;
        }
        if chars.get(index + 3) == Some(&'\'') {
            return Some(index + 4);
        }
        return None;
    }
    if chars.get(index + 2) == Some(&'\'') {
        return Some(index + 3);
    }
    None
}

fn end_quote(chars: &[char], mut index: usize, quote: char, escapes: bool) -> usize {
    while index < chars.len() {
        if escapes && chars[index] == '\\' {
            index = (index + 2).min(chars.len());
            continue;
        }
        if chars[index] == quote {
            return index + 1;
        }
        if chars[index] == '\n' {
            return index;
        }
        index += 1;
    }
    chars.len()
}

fn end_triple(chars: &[char], mut index: usize, quote: char) -> usize {
    while index + 2 < chars.len() {
        if chars[index] == quote && chars[index + 1] == quote && chars[index + 2] == quote {
            return index + 3;
        }
        index += 1;
    }
    chars.len()
}

fn line_comment_end(chars: &[char], index: usize, style: CommentStyle) -> Option<usize> {
    let slash = matches!(
        style,
        CommentStyle::Rust | CommentStyle::Slash | CommentStyle::Php
    ) && starts_with(chars, index, &['/', '/'])
        && !preceded_by_colon(chars, index);
    let hash =
        matches!(style, CommentStyle::Hash | CommentStyle::Php) && chars.get(index) == Some(&'#');
    let dash = matches!(
        style,
        CommentStyle::Sql | CommentStyle::Lua | CommentStyle::Dash
    ) && starts_with(chars, index, &['-', '-'])
        && !(style == CommentStyle::Lua && starts_with(chars, index, &['-', '-', '[', '[']));
    let plain = style == CommentStyle::Plain
        && at_line_start(chars, index)
        && (starts_with(chars, index, &['/', '/'])
            || chars.get(index) == Some(&'#')
            || starts_with(chars, index, &['-', '-']));
    if slash || hash || dash || plain {
        Some(skip_line_comment(chars, index))
    } else {
        None
    }
}

fn block_comment(chars: &[char], index: usize, style: CommentStyle) -> Option<(usize, String)> {
    let slash_block = matches!(
        style,
        CommentStyle::Rust
            | CommentStyle::Slash
            | CommentStyle::Php
            | CommentStyle::Sql
            | CommentStyle::Block
            | CommentStyle::Plain
    ) && starts_with(chars, index, &['/', '*']);
    if slash_block {
        return Some(skip_until(chars, index + 2, &['*', '/']));
    }
    let html = matches!(style, CommentStyle::Html | CommentStyle::Plain)
        && starts_with(chars, index, &['<', '!', '-', '-']);
    if html {
        return Some(skip_until(chars, index + 4, &['-', '-', '>']));
    }
    if style == CommentStyle::Lua && starts_with(chars, index, &['-', '-', '[', '[']) {
        return Some(skip_until(chars, index + 4, &[']', ']']));
    }
    if style == CommentStyle::Dash && starts_with(chars, index, &['{', '-']) {
        return Some(skip_until(chars, index + 2, &['-', '}']));
    }
    None
}

fn starts_with(chars: &[char], index: usize, pattern: &[char]) -> bool {
    chars.get(index..index + pattern.len()) == Some(pattern)
}

fn preceded_by_colon(chars: &[char], index: usize) -> bool {
    index > 0 && chars[index - 1] == ':'
}

fn at_line_start(chars: &[char], index: usize) -> bool {
    chars[..index]
        .iter()
        .rev()
        .take_while(|character| **character != '\n')
        .all(|character| character.is_whitespace())
}

fn skip_line_comment(chars: &[char], mut index: usize) -> usize {
    while index < chars.len() && chars[index] != '\n' {
        index += 1;
    }
    index
}

fn skip_until(chars: &[char], mut index: usize, closer: &[char]) -> (usize, String) {
    let mut kept = String::new();
    while index < chars.len() {
        if starts_with(chars, index, closer) {
            return (index + closer.len(), kept);
        }
        if chars[index] == '\n' {
            kept.push('\n');
        }
        index += 1;
    }
    (chars.len(), kept)
}

fn span_row(
    text: &str,
    kind: ReviewDiffKind,
    hunk: Option<usize>,
    hunk_header: bool,
) -> ReviewDiffRow {
    ReviewDiffRow {
        left: text.to_string(),
        right: None,
        left_kind: kind,
        right_kind: ReviewDiffKind::Empty,
        hunk,
        hunk_header,
    }
}

#[derive(Debug, Clone)]
pub struct GitChangeService {
    root: PathBuf,
}

pub const MAX_REVIEW_DIFF_BYTES: usize = 1024 * 1024;
const MAX_GIT_MUTATION_OUTPUT_BYTES: usize = 1024 * 1024;
pub const MAX_COMMIT_SUBJECT_CHARS: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewTarget {
    Working,
    Base(String),
    Commit(String),
    Custom(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewInput {
    pub scope: String,
    pub diff: String,
    pub included_files: Vec<String>,
    pub omitted_files: Vec<String>,
    pub untracked_files: Vec<String>,
    pub custom_instructions: Option<String>,
}

impl GitChangeService {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub async fn load(&self) -> Result<ChangeSet, String> {
        self.load_internal(false, None).await
    }

    async fn load_internal(
        &self,
        capture_exact_state: bool,
        timeout_secs: Option<u64>,
    ) -> Result<ChangeSet, String> {
        if crate::git_status::metadata_down(&self.root) {
            let text = crate::git_status::in_process_status(&self.root)?;
            let files = text.lines().filter_map(change_from_scan_line).collect();
            return Ok(ChangeSet { files });
        }
        let _status_threads = crate::git_status::thread_cap(crate::git_status::soft_nproc());
        let status_args = ["status", "--porcelain=v1", "-z", "--untracked-files=all"];
        let output = if let Some(timeout_secs) = timeout_secs {
            let args = status_args.iter().map(OsString::from).collect::<Vec<_>>();
            run_git_bounded_bytes(&self.root, &args, timeout_secs).await?
        } else {
            run_git_bytes(&self.root, &status_args).await?
        };
        let mut files = parse_porcelain(&output)?;
        for file in files.iter_mut().filter(|file| file.is_tracked()) {
            let mut additions = 0u64;
            let mut deletions = 0u64;
            let mut binary = false;
            if file.staged {
                let paths = std::slice::from_ref(&file.path);
                accumulate_numstat(
                    &if let Some(timeout_secs) = timeout_secs {
                        run_git_paths_bounded(
                            &self.root,
                            &["diff", "--cached", "--numstat", "--"],
                            paths,
                            timeout_secs,
                        )
                        .await?
                    } else {
                        run_git_paths(&self.root, &["diff", "--cached", "--numstat", "--"], paths)
                            .await?
                    },
                    &mut additions,
                    &mut deletions,
                    &mut binary,
                );
            }
            if file.unstaged {
                let paths = std::slice::from_ref(&file.path);
                accumulate_numstat(
                    &if let Some(timeout_secs) = timeout_secs {
                        run_git_paths_bounded(
                            &self.root,
                            &["diff", "--numstat", "--"],
                            paths,
                            timeout_secs,
                        )
                        .await?
                    } else {
                        run_git_paths(&self.root, &["diff", "--numstat", "--"], paths).await?
                    },
                    &mut additions,
                    &mut deletions,
                    &mut binary,
                );
            }
            if !binary {
                file.additions = Some(additions);
                file.deletions = Some(deletions);
            }
        }
        if capture_exact_state {
            let timeout_secs = timeout_secs.expect("exact commit state is always bounded");
            for file in &mut files {
                file.state_fingerprint =
                    change_state_fingerprint(&self.root, file, timeout_secs).await?;
            }
        }
        Ok(ChangeSet { files })
    }

    pub async fn unified_diff(&self, file: &ChangeFile) -> Result<String, String> {
        self.unified_diff_internal(file, None).await
    }

    pub async fn unified_diff_bounded(
        &self,
        file: &ChangeFile,
        timeout_secs: u64,
    ) -> Result<String, String> {
        self.unified_diff_internal(file, Some(timeout_secs)).await
    }

    async fn unified_diff_internal(
        &self,
        file: &ChangeFile,
        timeout_secs: Option<u64>,
    ) -> Result<String, String> {
        if crate::git_status::metadata_down(&self.root) {
            return crate::git_status::in_process_diff(&self.root, &file.path);
        }
        if !file.is_tracked() {
            return Err("Untracked file contents are not opened automatically".into());
        }
        let mut sections = Vec::new();
        if file.staged {
            let args = [
                "diff",
                "--cached",
                "--no-color",
                "--no-ext-diff",
                "--unified=3",
                "--",
            ];
            let paths = std::slice::from_ref(&file.path);
            let diff = if let Some(timeout_secs) = timeout_secs {
                run_git_paths_bounded(&self.root, &args, paths, timeout_secs).await?
            } else {
                run_git_paths(&self.root, &args, paths).await?
            };
            if !diff.is_empty() {
                sections.push(format!("Staged changes\n{}", sanitize_terminal_text(&diff)));
            }
        }
        if file.unstaged {
            let args = ["diff", "--no-color", "--no-ext-diff", "--unified=3", "--"];
            let paths = std::slice::from_ref(&file.path);
            let diff = if let Some(timeout_secs) = timeout_secs {
                run_git_paths_bounded(&self.root, &args, paths, timeout_secs).await?
            } else {
                run_git_paths(&self.root, &args, paths).await?
            };
            if !diff.is_empty() {
                sections.push(format!(
                    "Unstaged changes\n{}",
                    sanitize_terminal_text(&diff)
                ));
            }
        }
        if sections.is_empty() {
            Ok("No textual diff is available for this tracked path".into())
        } else {
            Ok(sections.join("\n\n"))
        }
    }

    pub async fn review_input(&self, target: ReviewTarget) -> Result<ReviewInput, String> {
        let (scope, paths, untracked_files, custom_instructions) = match &target {
            ReviewTarget::Working | ReviewTarget::Custom(_) => {
                let changes = self.load().await?;
                let tracked = changes
                    .files
                    .iter()
                    .filter(|file| file.is_tracked())
                    .map(ChangeFile::display_path)
                    .collect();
                let untracked = changes
                    .files
                    .iter()
                    .filter(|file| !file.is_tracked())
                    .map(ChangeFile::display_path)
                    .collect();
                (
                    if matches!(&target, ReviewTarget::Working) {
                        "working tree".into()
                    } else {
                        "custom working-tree review".into()
                    },
                    tracked,
                    untracked,
                    match &target {
                        ReviewTarget::Custom(instructions) => Some(instructions.clone()),
                        _ => None,
                    },
                )
            }
            ReviewTarget::Base(reference) => {
                validate_git_ref(reference)?;
                verify_commit(&self.root, reference).await?;
                let range = format!("{reference}...HEAD");
                (
                    format!("base {reference}"),
                    git_paths(&self.root, &["diff", "--name-only", "-z", &range, "--"]).await?,
                    Vec::new(),
                    None,
                )
            }
            ReviewTarget::Commit(sha) => {
                validate_commit_sha(sha)?;
                verify_commit(&self.root, sha).await?;
                (
                    format!("commit {sha}"),
                    git_paths(
                        &self.root,
                        &[
                            "diff-tree",
                            "--root",
                            "--no-commit-id",
                            "--name-only",
                            "-r",
                            "-z",
                            sha,
                        ],
                    )
                    .await?,
                    Vec::new(),
                    None,
                )
            }
        };
        let mut diff = String::new();
        let mut included_files = Vec::new();
        let mut omitted_files = Vec::new();
        for path in paths {
            let section = match &target {
                ReviewTarget::Working | ReviewTarget::Custom(_) => {
                    run_git(
                        &self.root,
                        &[
                            "diff",
                            "HEAD",
                            "--no-color",
                            "--no-ext-diff",
                            "--unified=3",
                            "--",
                            &path,
                        ],
                    )
                    .await?
                }
                ReviewTarget::Base(reference) => {
                    let range = format!("{reference}...HEAD");
                    run_git(
                        &self.root,
                        &[
                            "diff",
                            &range,
                            "--no-color",
                            "--no-ext-diff",
                            "--unified=3",
                            "--",
                            &path,
                        ],
                    )
                    .await?
                }
                ReviewTarget::Commit(sha) => {
                    run_git(
                        &self.root,
                        &[
                            "show",
                            "--format=",
                            "--no-color",
                            "--no-ext-diff",
                            "--unified=3",
                            sha,
                            "--",
                            &path,
                        ],
                    )
                    .await?
                }
            };
            let section = format!(
                "\n--- FILE: {} ---\n{}",
                sanitize_terminal_text(&path),
                sanitize_terminal_text(&section)
            );
            if diff.len().saturating_add(section.len()) > MAX_REVIEW_DIFF_BYTES {
                omitted_files.push(path);
            } else {
                diff.push_str(&section);
                included_files.push(path);
            }
        }
        Ok(ReviewInput {
            scope,
            diff,
            included_files,
            omitted_files,
            untracked_files,
            custom_instructions,
        })
    }

    pub async fn load_for_review(
        &self,
        purpose: ChangeReviewPurpose,
        timeout_secs: u64,
    ) -> Result<ChangeReviewLoad, String> {
        let (repository, mut changes) = if purpose == ChangeReviewPurpose::Commit {
            let repository = self.commit_repository_state(timeout_secs).await?;
            let changes = GitChangeService::new(&repository.root)
                .load_internal(true, Some(timeout_secs))
                .await?;
            (Some(repository), changes)
        } else {
            (None, self.load().await?)
        };
        if purpose == ChangeReviewPurpose::Commit {
            let conflicts = changes
                .files
                .iter()
                .filter(|file| file.conflicted)
                .map(ChangeFile::display_path)
                .collect::<Vec<_>>();
            if !conflicts.is_empty() {
                return Err(format!(
                    "Commit is unavailable while conflicts remain: {}",
                    conflicts.join(", ")
                ));
            }
        }
        let timeout = (purpose == ChangeReviewPurpose::Commit).then_some(timeout_secs);
        let noise_root = repository
            .as_ref()
            .map(|repository| repository.root.clone())
            .unwrap_or_else(|| self.root.clone());
        let hunk_keys = GitChangeService::new(noise_root)
            .annotate_review_noise(&mut changes.files, timeout)
            .await;
        Ok(ChangeReviewLoad {
            repository,
            changes,
            hunk_keys,
        })
    }

    async fn annotate_review_noise(
        &self,
        files: &mut [ChangeFile],
        timeout_secs: Option<u64>,
    ) -> BTreeMap<String, Vec<String>> {
        let mut hunk_keys = BTreeMap::new();
        if !files.iter().any(ChangeFile::is_tracked) || crate::git_status::metadata_down(&self.root)
        {
            return hunk_keys;
        }
        let timeout = timeout_secs.unwrap_or(30);
        let mut combined = BTreeMap::new();
        for cached in [true, false] {
            let args: &[&str] = if cached {
                &[
                    "diff",
                    "--cached",
                    "--no-color",
                    "--no-ext-diff",
                    "--unified=3",
                ]
            } else {
                &["diff", "--no-color", "--no-ext-diff", "--unified=3"]
            };
            if let Ok(Some(diff)) = optional_git_bounded(&self.root, args, timeout).await {
                merge_diff_sections(&mut combined, &diff);
            }
        }
        for file in files.iter_mut().filter(|file| file.is_tracked()) {
            let key = file.path.to_string_lossy();
            if let Some(diff) = combined.get(key.as_ref()) {
                file.noise = classify_diff_noise(&file.path, diff);
                hunk_keys.insert(
                    file.display_path(),
                    review_hunk_keys(&sanitize_terminal_text(diff)),
                );
            }
        }
        hunk_keys
    }

    pub async fn stage_file(
        &self,
        expected: &ChangeFile,
        timeout_secs: u64,
    ) -> Result<ChangeReviewLoad, String> {
        let current = self
            .load_for_review(ChangeReviewPurpose::Commit, timeout_secs)
            .await?;
        let file = exact_current_file(&current.changes, expected)?;
        let repository = current
            .repository
            .as_ref()
            .ok_or("repository state unavailable for staging")?;
        if file.staged && !file.unstaged {
            return Err(format!("{} is already fully staged", file.display_path()));
        }
        let mut args = vec![
            OsString::from("--literal-pathspecs"),
            OsString::from("add"),
            OsString::from("-A"),
            OsString::from("--"),
        ];
        if file.kind == ChangeKind::Renamed && file.staged {
            if let Some(old_path) = &file.old_path {
                let remove_old = vec![
                    OsString::from("--literal-pathspecs"),
                    OsString::from("update-index"),
                    OsString::from("--remove"),
                    OsString::from("--"),
                    old_path.as_os_str().to_os_string(),
                ];
                run_git_mutation(&repository.root, &remove_old, timeout_secs).await?;
            }
            args.push(file.path.as_os_str().to_os_string());
        } else {
            args.extend(file.literal_pathspecs());
        }
        run_git_mutation(&repository.root, &args, timeout_secs).await?;
        GitChangeService::new(&repository.root)
            .load_for_review(ChangeReviewPurpose::Commit, timeout_secs)
            .await
    }

    pub async fn unstage_file(
        &self,
        expected: &ChangeFile,
        timeout_secs: u64,
    ) -> Result<ChangeReviewLoad, String> {
        let current = self
            .load_for_review(ChangeReviewPurpose::Commit, timeout_secs)
            .await?;
        let repository = current
            .repository
            .as_ref()
            .ok_or("repository state unavailable for unstaging")?;
        let file = exact_current_file(&current.changes, expected)?;
        if !file.staged {
            return Err(format!("{} has no staged changes", file.display_path()));
        }
        let mut args = if repository.head.is_some() {
            vec![
                OsString::from("--literal-pathspecs"),
                OsString::from("restore"),
                OsString::from("--staged"),
                OsString::from("--source=HEAD"),
                OsString::from("--"),
            ]
        } else {
            vec![
                OsString::from("--literal-pathspecs"),
                OsString::from("rm"),
                OsString::from("--cached"),
                OsString::from("-f"),
                OsString::from("--ignore-unmatch"),
                OsString::from("--"),
            ]
        };
        args.extend(file.literal_pathspecs());
        run_git_mutation(&repository.root, &args, timeout_secs).await?;
        GitChangeService::new(&repository.root)
            .load_for_review(ChangeReviewPurpose::Commit, timeout_secs)
            .await
    }

    pub async fn prepare_commit(&self, timeout_secs: u64) -> Result<GitCommitSnapshot, String> {
        let loaded = self
            .load_for_review(ChangeReviewPurpose::Commit, timeout_secs)
            .await?;
        let repository = loaded
            .repository
            .as_ref()
            .ok_or("repository state unavailable for commit preparation")?;
        let index_tree = run_git_bounded(&repository.root, &["write-tree"], timeout_secs).await?;
        let index_tree = index_tree.trim().to_string();
        let head_tree = if repository.head.is_some() {
            Some(
                run_git_bounded(
                    &repository.root,
                    &["rev-parse", "HEAD^{tree}"],
                    timeout_secs,
                )
                .await?
                .trim()
                .to_string(),
            )
        } else {
            None
        };
        let staged = loaded
            .changes
            .files
            .iter()
            .filter(|file| file.staged)
            .collect::<Vec<_>>();
        if staged.is_empty() || head_tree.as_deref() == Some(index_tree.as_str()) {
            return Err("No staged changes to commit".into());
        }
        let mut files = Vec::with_capacity(staged.len());
        for file in staged {
            let mut additions = 0;
            let mut deletions = 0;
            let mut binary = false;
            let output = run_git_paths_bounded(
                &repository.root,
                &["diff", "--cached", "--numstat", "--"],
                std::slice::from_ref(&file.path),
                timeout_secs,
            )
            .await?;
            accumulate_numstat(&output, &mut additions, &mut deletions, &mut binary);
            files.push(StagedChange {
                path: file.path.clone(),
                old_path: file.old_path.clone(),
                kind: file.kind,
                additions: (!binary).then_some(additions),
                deletions: (!binary).then_some(deletions),
            });
        }
        Ok(GitCommitSnapshot {
            branch: repository.branch.clone(),
            head: repository.head.clone(),
            index_tree,
            files,
        })
    }

    pub async fn commit(
        &self,
        expected: &GitCommitSnapshot,
        subject: &str,
        timeout_secs: u64,
    ) -> Result<GitCommitResult, GitCommitFailure> {
        let subject = validate_commit_subject(subject).map_err(commit_failure)?;
        let current = self
            .prepare_commit(timeout_secs)
            .await
            .map_err(commit_failure)?;
        if current.branch != expected.branch
            || current.head != expected.head
            || current.index_tree != expected.index_tree
        {
            return Err(commit_failure(
                "Repository state changed after confirmation; refresh before committing".into(),
            ));
        }
        let repository = self
            .commit_repository_state(timeout_secs)
            .await
            .map_err(commit_failure)?;
        let index_tree = run_git_bounded(&repository.root, &["write-tree"], timeout_secs)
            .await
            .map_err(commit_failure)?;
        if repository.branch != expected.branch
            || repository.head != expected.head
            || index_tree.trim() != expected.index_tree
        {
            return Err(commit_failure(
                "Repository state changed immediately before commit; refresh and confirm again"
                    .into(),
            ));
        }
        let args = vec![
            OsString::from("commit"),
            OsString::from("-m"),
            OsString::from(&subject),
        ];
        let command_result = run_git_mutation(&repository.root, &args, timeout_secs).await;
        let after = self.commit_repository_state(timeout_secs).await;
        let after_head = after.as_ref().ok().and_then(|state| state.head.clone());
        if let Err(error) = command_result {
            let uncertain = after_head != expected.head;
            return Err(GitCommitFailure {
                message: if uncertain {
                    format!(
                        "Git did not report success, but HEAD changed; inspect the repository before retrying: {error}"
                    )
                } else {
                    error
                },
                uncertain,
            });
        }
        let after = after.map_err(|error| GitCommitFailure {
            message: format!(
                "Git reported success, but the new HEAD could not be verified; inspect the repository: {error}"
            ),
            uncertain: true,
        })?;
        let Some(sha) = after.head.clone() else {
            return Err(GitCommitFailure {
                message: "Git reported success, but HEAD is still unborn; inspect the repository"
                    .into(),
                uncertain: true,
            });
        };
        if after.branch != expected.branch {
            return Err(GitCommitFailure {
                message:
                    "Git reported success, but the current branch changed; inspect the repository"
                        .into(),
                uncertain: true,
            });
        }
        let tree = run_git_bounded(&after.root, &["rev-parse", "HEAD^{tree}"], timeout_secs)
            .await
            .map_err(|error| GitCommitFailure {
                message: format!(
                    "Git reported success, but the commit tree could not be verified: {error}"
                ),
                uncertain: true,
            })?;
        let parents = run_git_bounded(
            &after.root,
            &["rev-list", "--parents", "-n", "1", "HEAD"],
            timeout_secs,
        )
        .await
        .map_err(|error| GitCommitFailure {
            message: format!(
                "Git reported success, but the commit parent could not be verified: {error}"
            ),
            uncertain: true,
        })?;
        let parent_fields = parents.split_whitespace().collect::<Vec<_>>();
        let parent_matches = match expected.head.as_deref() {
            Some(parent) => parent_fields.len() == 2 && parent_fields[1] == parent,
            None => parent_fields.len() == 1,
        };
        if tree.trim() != expected.index_tree || !parent_matches {
            return Err(GitCommitFailure {
                message:
                    "The new commit does not match the confirmed tree and parent; inspect the repository"
                        .into(),
                uncertain: true,
            });
        }
        let short_sha = run_git_bounded(
            &after.root,
            &["rev-parse", "--short=12", "HEAD"],
            timeout_secs,
        )
        .await
        .map_err(|error| GitCommitFailure {
            message: format!("Commit created, but its short SHA could not be read: {error}"),
            uncertain: true,
        })?
        .trim()
        .to_string();
        Ok(GitCommitResult {
            sha,
            short_sha,
            subject,
        })
    }

    async fn commit_repository_state(
        &self,
        timeout_secs: u64,
    ) -> Result<GitRepositoryState, String> {
        let root_args = ["rev-parse", "--show-toplevel"]
            .into_iter()
            .map(OsString::from)
            .collect::<Vec<_>>();
        let root_bytes = run_git_bounded_bytes(&self.root, &root_args, timeout_secs).await?;
        let root = bytes_to_path(trim_line_end(&root_bytes))?;
        let branch = run_git_bounded(
            &root,
            &["symbolic-ref", "--quiet", "--short", "HEAD"],
            timeout_secs,
        )
        .await
        .map_err(|_| "Commit is unavailable while HEAD is detached".to_string())?;
        let branch = sanitize_terminal_text(branch.trim());
        if branch.is_empty() {
            return Err("Commit is unavailable without a named branch".into());
        }
        let head =
            optional_git_bounded(&root, &["rev-parse", "--verify", "HEAD"], timeout_secs).await?;
        let git_dir_args = ["rev-parse", "--absolute-git-dir"]
            .into_iter()
            .map(OsString::from)
            .collect::<Vec<_>>();
        let git_dir_bytes = run_git_bounded_bytes(&root, &git_dir_args, timeout_secs).await?;
        let git_dir = bytes_to_path(trim_line_end(&git_dir_bytes))?;
        if let Some(operation) = active_git_operation(&git_dir) {
            return Err(format!(
                "Commit is unavailable during an active Git {operation}; use Git directly"
            ));
        }
        Ok(GitRepositoryState {
            root,
            branch,
            head: head.map(|value| value.trim().to_string()),
        })
    }
}

pub fn validate_commit_subject(subject: &str) -> Result<String, String> {
    let subject = subject.trim();
    if subject.is_empty() {
        return Err("Commit subject cannot be empty".into());
    }
    if subject.chars().count() > MAX_COMMIT_SUBJECT_CHARS {
        return Err(format!(
            "Commit subject must be at most {MAX_COMMIT_SUBJECT_CHARS} characters"
        ));
    }
    if subject.chars().any(char::is_control) {
        return Err("Commit subject must be one line without control characters".into());
    }
    Ok(subject.to_string())
}

fn commit_failure(message: String) -> GitCommitFailure {
    GitCommitFailure {
        message,
        uncertain: false,
    }
}

fn exact_current_file<'a>(
    changes: &'a ChangeSet,
    expected: &ChangeFile,
) -> Result<&'a ChangeFile, String> {
    changes
        .files
        .iter()
        .find(|file| file.path == expected.path)
        .filter(|file| {
            file.old_path == expected.old_path
                && file.kind == expected.kind
                && file.conflicted == expected.conflicted
                && file.staged == expected.staged
                && file.unstaged == expected.unstaged
                && file.state_fingerprint == expected.state_fingerprint
        })
        .ok_or_else(|| {
            format!(
                "{} changed since it was displayed; refresh before changing the index",
                expected.display_path()
            )
        })
}

fn active_git_operation(git_dir: &Path) -> Option<&'static str> {
    [
        ("MERGE_HEAD", "merge"),
        ("CHERRY_PICK_HEAD", "cherry-pick"),
        ("REVERT_HEAD", "revert"),
        ("REBASE_HEAD", "rebase"),
        ("rebase-merge", "rebase"),
        ("rebase-apply", "rebase"),
        ("sequencer", "sequencer"),
        ("BISECT_LOG", "bisect"),
    ]
    .into_iter()
    .find_map(|(path, label)| git_dir.join(path).exists().then_some(label))
}

fn validate_git_ref(reference: &str) -> Result<(), String> {
    let valid = !reference.is_empty()
        && !reference.starts_with('-')
        && !reference.contains("..")
        && !reference.contains("@{")
        && !reference.ends_with('/')
        && reference
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || "._/-".contains(character));
    valid
        .then_some(())
        .ok_or_else(|| "Unsafe Git reference".into())
}

fn validate_commit_sha(sha: &str) -> Result<(), String> {
    (sha.len() >= 7
        && sha.len() <= 40
        && sha.chars().all(|character| character.is_ascii_hexdigit()))
    .then_some(())
    .ok_or_else(|| "Commit must be a 7-40 character hexadecimal SHA".into())
}

async fn verify_commit(root: &Path, reference: &str) -> Result<(), String> {
    let commit = format!("{reference}^{{commit}}");
    run_git(root, &["rev-parse", "--verify", "--quiet", &commit])
        .await
        .map(|_| ())
}

async fn git_paths(root: &Path, args: &[&str]) -> Result<Vec<String>, String> {
    Ok(run_git(root, args)
        .await?
        .split('\0')
        .filter(|path| !path.is_empty())
        .map(sanitize_terminal_text)
        .collect())
}

async fn run_git(root: &Path, args: &[&str]) -> Result<String, String> {
    let output = run_git_bytes(root, args).await?;
    Ok(String::from_utf8_lossy(&output).into_owned())
}

async fn run_git_bounded(root: &Path, args: &[&str], timeout_secs: u64) -> Result<String, String> {
    let args = args.iter().map(OsString::from).collect::<Vec<_>>();
    let output = run_git_bounded_bytes(root, &args, timeout_secs).await?;
    Ok(String::from_utf8_lossy(&output).into_owned())
}

async fn run_git_bytes(root: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    if ca_automation::runtime::current_run_store().is_some() {
        let args = args.iter().map(OsString::from).collect::<Vec<_>>();
        return run_git_bounded_bytes(root, &args, 30).await;
    }
    let output = Command::new("git")
        .args(args)
        .current_dir(root)
        .env("GIT_NO_LAZY_FETCH", "1")
        .output()
        .await
        .map_err(|error| format!("Git could not be started: {error}"))?;
    if !output.status.success() {
        return Err(interactive_git_stderr_error(&output.stderr));
    }
    Ok(output.stdout)
}

async fn optional_git_bounded(
    root: &Path,
    args: &[&str],
    timeout_secs: u64,
) -> Result<Option<String>, String> {
    let args = args.iter().map(OsString::from).collect::<Vec<_>>();
    let output = run_git_process(root, &args, timeout_secs).await?;
    if output.status.success() {
        Ok(Some(String::from_utf8_lossy(&output.stdout).into_owned()))
    } else {
        Ok(None)
    }
}

async fn run_git_paths(root: &Path, prefix: &[&str], paths: &[PathBuf]) -> Result<String, String> {
    Ok(String::from_utf8_lossy(&run_git_paths_bytes(root, prefix, paths).await?).into_owned())
}

async fn run_git_paths_bytes(
    root: &Path,
    prefix: &[&str],
    paths: &[PathBuf],
) -> Result<Vec<u8>, String> {
    let mut args = Vec::with_capacity(prefix.len() + paths.len() + 1);
    args.push(OsString::from("--literal-pathspecs"));
    args.extend(prefix.iter().map(OsString::from));
    args.extend(paths.iter().map(|path| path.as_os_str().to_os_string()));
    if ca_automation::runtime::current_run_store().is_some() {
        return run_git_bounded_bytes(root, &args, 30).await;
    }
    let output = Command::new("git")
        .args(&args)
        .current_dir(root)
        .env("GIT_NO_LAZY_FETCH", "1")
        .output()
        .await
        .map_err(|error| format!("Git could not be started: {error}"))?;
    if !output.status.success() {
        return Err(interactive_git_stderr_error(&output.stderr));
    }
    Ok(output.stdout)
}

async fn run_git_paths_bounded(
    root: &Path,
    prefix: &[&str],
    paths: &[PathBuf],
    timeout_secs: u64,
) -> Result<String, String> {
    let output = run_git_paths_bounded_bytes(root, prefix, paths, timeout_secs).await?;
    Ok(String::from_utf8_lossy(&output).into_owned())
}

async fn run_git_paths_bounded_bytes(
    root: &Path,
    prefix: &[&str],
    paths: &[PathBuf],
    timeout_secs: u64,
) -> Result<Vec<u8>, String> {
    let mut args = Vec::with_capacity(prefix.len() + paths.len() + 1);
    args.push(OsString::from("--literal-pathspecs"));
    args.extend(prefix.iter().map(OsString::from));
    args.extend(paths.iter().map(|path| path.as_os_str().to_os_string()));
    run_git_bounded_bytes(root, &args, timeout_secs).await
}

async fn change_state_fingerprint(
    root: &Path,
    file: &ChangeFile,
    timeout_secs: u64,
) -> Result<String, String> {
    let mut digest = Sha256::new();
    digest.update([file.kind as u8]);
    digest.update([
        u8::from(file.conflicted),
        u8::from(file.staged),
        u8::from(file.unstaged),
    ]);
    let paths = file
        .old_path
        .iter()
        .chain(std::iter::once(&file.path))
        .cloned()
        .collect::<Vec<_>>();
    let index = run_git_paths_bounded_bytes(
        root,
        &["ls-files", "--stage", "-z", "--"],
        &paths,
        timeout_secs,
    )
    .await?;
    digest.update((index.len() as u64).to_le_bytes());
    digest.update(index);
    for path in paths {
        update_os_str_digest(&mut digest, path.as_os_str());
        match tokio::fs::symlink_metadata(root.join(&path)).await {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                digest.update(b"symlink\0");
                let target = tokio::fs::read_link(root.join(&path))
                    .await
                    .map_err(|error| {
                        format!(
                            "Could not inspect {} while refreshing Git state: {error}",
                            sanitize_terminal_text(&path.to_string_lossy())
                        )
                    })?;
                update_os_str_digest(&mut digest, target.as_os_str());
            }
            Ok(metadata) if metadata.is_file() => {
                digest.update(b"file\0");
                let hash = run_git_paths_bounded_bytes(
                    root,
                    &["hash-object", "--no-filters", "--"],
                    std::slice::from_ref(&path),
                    timeout_secs,
                )
                .await?;
                digest.update(hash);
            }
            Ok(metadata) => {
                digest.update(b"other\0");
                digest.update(metadata.len().to_le_bytes());
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                digest.update(b"missing\0");
            }
            Err(error) => {
                return Err(format!(
                    "Could not inspect {} while refreshing Git state: {error}",
                    sanitize_terminal_text(&path.to_string_lossy())
                ));
            }
        }
    }
    Ok(format!("{:x}", digest.finalize()))
}

fn update_os_str_digest(digest: &mut Sha256, value: &std::ffi::OsStr) {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let bytes = value.as_bytes();
        digest.update((bytes.len() as u64).to_le_bytes());
        digest.update(bytes);
    }
    #[cfg(not(unix))]
    {
        let value = value.to_string_lossy();
        digest.update((value.len() as u64).to_le_bytes());
        digest.update(value.as_bytes());
    }
}

fn parse_porcelain(output: &[u8]) -> Result<Vec<ChangeFile>, String> {
    let records: Vec<&[u8]> = output
        .split(|byte| *byte == 0)
        .filter(|record| !record.is_empty())
        .collect();
    let mut files = Vec::new();
    let mut index = 0;
    while index < records.len() {
        let record = records[index];
        if record.len() < 3 {
            return Err("Git returned an invalid status record".into());
        }
        let staged_status = record[0] as char;
        let unstaged_status = record[1] as char;
        let path = bytes_to_path(&record[3..])?;
        let mut old_path = None;
        let renamed = staged_status == 'R'
            || staged_status == 'C'
            || unstaged_status == 'R'
            || unstaged_status == 'C';
        if renamed {
            index += 1;
            let Some(previous) = records.get(index) else {
                return Err("Git returned an incomplete rename record".into());
            };
            old_path = Some(bytes_to_path(previous)?);
        }
        let untracked = staged_status == '?' && unstaged_status == '?';
        let conflicted = matches!(
            (staged_status, unstaged_status),
            ('D', 'D')
                | ('A', 'U')
                | ('U', 'D')
                | ('U', 'A')
                | ('D', 'U')
                | ('A', 'A')
                | ('U', 'U')
        );
        let kind = if untracked {
            ChangeKind::Untracked
        } else if renamed {
            ChangeKind::Renamed
        } else if staged_status == 'D' || unstaged_status == 'D' {
            ChangeKind::Deleted
        } else if staged_status == 'A' || unstaged_status == 'A' {
            ChangeKind::Added
        } else {
            ChangeKind::Modified
        };
        if path.as_os_str().is_empty() {
            return Err("Git returned an empty status path".into());
        }
        files.push(ChangeFile {
            path,
            old_path,
            kind,
            conflicted,
            staged: !untracked && staged_status != ' ',
            unstaged: untracked || unstaged_status != ' ',
            additions: None,
            deletions: None,
            state_fingerprint: String::new(),
            noise: DiffNoise::default(),
        });
        index += 1;
    }
    Ok(files)
}

fn trim_line_end(mut bytes: &[u8]) -> &[u8] {
    while matches!(bytes.last(), Some(b'\n' | b'\r')) {
        bytes = &bytes[..bytes.len() - 1];
    }
    bytes
}

fn bytes_to_path(bytes: &[u8]) -> Result<PathBuf, String> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        Ok(PathBuf::from(OsString::from_vec(bytes.to_vec())))
    }
    #[cfg(not(unix))]
    {
        String::from_utf8(bytes.to_vec())
            .map(PathBuf::from)
            .map_err(|_| "Git returned a non-UTF-8 path on this platform".into())
    }
}

struct BoundedOutput {
    bytes: Vec<u8>,
    truncated: bool,
}

struct GitProcessOutput {
    status: std::process::ExitStatus,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

async fn read_bounded<R>(mut reader: R) -> std::io::Result<BoundedOutput>
where
    R: tokio::io::AsyncRead + Unpin,
{
    let mut bytes = Vec::new();
    let mut buffer = [0u8; 8192];
    let mut truncated = false;
    loop {
        let read = reader.read(&mut buffer).await?;
        if read == 0 {
            break;
        }
        let remaining = MAX_GIT_MUTATION_OUTPUT_BYTES.saturating_sub(bytes.len());
        let keep = remaining.min(read);
        bytes.extend_from_slice(&buffer[..keep]);
        truncated |= keep < read;
    }
    Ok(BoundedOutput { bytes, truncated })
}

struct ProcessGroupGuard {
    process_group: Option<i32>,
}

impl ProcessGroupGuard {
    fn disarm(&mut self) {
        self.process_group = None;
    }
}

impl Drop for ProcessGroupGuard {
    fn drop(&mut self) {
        terminate_process_group(self.process_group);
    }
}

#[cfg(unix)]
fn terminate_process_group(process_group: Option<i32>) {
    if let Some(process_group) = process_group {
        let _ = nix::sys::signal::killpg(
            nix::unistd::Pid::from_raw(process_group),
            nix::sys::signal::Signal::SIGKILL,
        );
    }
}

#[cfg(not(unix))]
fn terminate_process_group(_process_group: Option<i32>) {}

async fn run_git_mutation(root: &Path, args: &[OsString], timeout_secs: u64) -> Result<(), String> {
    let output = run_git_process(root, args, timeout_secs).await?;
    if !output.status.success() {
        return Err(git_process_error(&output));
    }
    Ok(())
}

async fn run_git_bounded_bytes(
    root: &Path,
    args: &[OsString],
    timeout_secs: u64,
) -> Result<Vec<u8>, String> {
    let output = run_git_process(root, args, timeout_secs).await?;
    if !output.status.success() {
        return Err(git_process_error(&output));
    }
    Ok(output.stdout)
}

async fn run_git_process(
    root: &Path,
    args: &[OsString],
    timeout_secs: u64,
) -> Result<GitProcessOutput, String> {
    let native = ca_automation::runtime::current_run_store().is_some();
    let mut command = if native {
        let root = root.to_path_buf();
        let trusted = tokio::task::spawn_blocking(move || {
            ca_automation::git_metadata::command_no_filters(&root)
        })
        .await
        .map_err(|error| format!("Git coordinator inventory stopped: {error}"))?
        .map_err(|error| format!("Git coordinator inventory failed: {error}"))?;
        Command::from(trusted)
    } else {
        let mut command = Command::new("git");
        command.env("GIT_NO_LAZY_FETCH", "1");
        command
    };
    let mut safe_args = args.to_vec();
    let command_index = usize::from(args.first().is_some_and(|arg| arg == "--literal-pathspecs"));
    if native && args.get(command_index).is_some_and(|arg| arg == "diff") {
        safe_args.splice(
            command_index + 1..command_index + 1,
            [
                OsString::from("--no-ext-diff"),
                OsString::from("--no-textconv"),
            ],
        );
    }
    command
        .args(&safe_args)
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let owned_group = !native || !crate::jobs::worker_contained();
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        if owned_group {
            command.as_std_mut().process_group(0);
        }
    }
    let mut child = command
        .spawn()
        .map_err(|error| format!("Git could not be started: {error}"))?;
    let process_group = owned_group
        .then(|| child.id().and_then(|id| i32::try_from(id).ok()))
        .flatten();
    let mut guard = ProcessGroupGuard { process_group };
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "Git stdout was unavailable".to_string())?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| "Git stderr was unavailable".to_string())?;
    let stdout_task = tokio::spawn(read_bounded(stdout));
    let stderr_task = tokio::spawn(read_bounded(stderr));
    let status =
        match tokio::time::timeout(Duration::from_secs(timeout_secs.max(1)), child.wait()).await {
            Ok(result) => result.map_err(|error| format!("Git wait failed: {error}"))?,
            Err(_) => {
                terminate_process_group(process_group);
                let _ = child.kill().await;
                let _ = child.wait().await;
                let _ = stdout_task.await;
                let _ = stderr_task.await;
                guard.disarm();
                return Err(format!(
                    "Git command timed out after {} seconds",
                    timeout_secs.max(1)
                ));
            }
        };
    let stdout = stdout_task
        .await
        .map_err(|error| format!("Git stdout task failed: {error}"))?
        .map_err(|error| format!("Git stdout read failed: {error}"))?;
    let stderr = stderr_task
        .await
        .map_err(|error| format!("Git stderr task failed: {error}"))?
        .map_err(|error| format!("Git stderr read failed: {error}"))?;
    guard.disarm();
    if stdout.truncated || stderr.truncated {
        return Err("Git command output exceeded the 1 MiB safety limit".into());
    }
    Ok(GitProcessOutput {
        status,
        stdout: stdout.bytes,
        stderr: stderr.bytes,
    })
}

const LAZY_FETCH_DISABLED_DIFF: &str =
    "Diff unavailable: object not present locally (lazy fetch disabled)";

fn interactive_git_stderr_error(stderr: &[u8]) -> String {
    let error = sanitize_terminal_text(&String::from_utf8_lossy(stderr));
    if missing_local_git_object(&error) {
        LAZY_FETCH_DISABLED_DIFF.into()
    } else if error.trim().is_empty() {
        "Git command failed".into()
    } else {
        error.trim().to_string()
    }
}

fn git_process_error(output: &GitProcessOutput) -> String {
    let stderr = sanitize_terminal_text(&String::from_utf8_lossy(&output.stderr));
    let stdout = sanitize_terminal_text(&String::from_utf8_lossy(&output.stdout));
    if missing_local_git_object(&stderr) || missing_local_git_object(&stdout) {
        LAZY_FETCH_DISABLED_DIFF.into()
    } else if !stderr.trim().is_empty() {
        stderr.trim().to_string()
    } else if !stdout.trim().is_empty() {
        stdout.trim().to_string()
    } else {
        "Git command failed".into()
    }
}

fn missing_local_git_object(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    if lower.contains("lazy fetching disabled") || lower.contains("promisor remote") {
        return true;
    }
    for marker in [
        "unable to read ",
        "could not fetch ",
        "missing blob ",
        "missing object ",
    ] {
        let mut rest = lower.as_str();
        while let Some(index) = rest.find(marker) {
            let after = &rest[index + marker.len()..];
            let token = after
                .split(|character: char| !character.is_ascii_hexdigit())
                .next()
                .unwrap_or("");
            if (7..=64).contains(&token.len()) {
                return true;
            }
            rest = if after.is_empty() {
                after
            } else {
                &after[after.chars().next().map(char::len_utf8).unwrap_or(1)..]
            };
        }
    }
    false
}

fn accumulate_numstat(output: &str, additions: &mut u64, deletions: &mut u64, binary: &mut bool) {
    for line in output.lines() {
        let mut fields = line.splitn(3, '\t');
        let added = fields.next().unwrap_or("-");
        let deleted = fields.next().unwrap_or("-");
        match (added.parse::<u64>(), deleted.parse::<u64>()) {
            (Ok(added), Ok(deleted)) => {
                *additions += added;
                *deletions += deleted;
            }
            _ => *binary = true,
        }
    }
}

pub use crate::terminal_text::sanitize_terminal_text;

fn change_from_scan_line(line: &str) -> Option<ChangeFile> {
    let path = line.strip_prefix("?? ")?;
    if path.is_empty() {
        return None;
    }
    Some(ChangeFile {
        path: PathBuf::from(path),
        old_path: None,
        kind: ChangeKind::Untracked,
        conflicted: false,
        staged: false,
        unstaged: true,
        additions: None,
        deletions: None,
        state_fingerprint: String::new(),
        noise: DiffNoise::default(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command as StdCommand;
    use tempfile::TempDir;

    const PAIRED_DIFF: &str = "@@ -1,3 +1,3 @@\n-a\n-b\n+c\n+d\n context\n@@ -20 +20 @@\n+z\n";

    fn review_with_diff(path: &str, diff: &str) -> ChangeReviewState {
        let mut review = ChangeReviewState::open_for(ChangeReviewPurpose::Inspect);
        review.loading = false;
        review.operation = None;
        review.mode = ChangeViewMode::Diff;
        review.diff_path = Some(path.into());
        review.diff_content = diff.into();
        review.files = vec![ChangeFile {
            path: path.into(),
            old_path: None,
            kind: ChangeKind::Modified,
            conflicted: false,
            staged: false,
            unstaged: true,
            additions: Some(1),
            deletions: Some(1),
            state_fingerprint: String::new(),
            noise: DiffNoise::default(),
        }];
        review.remember_diff_hunks();
        review
    }

    #[test]
    fn review_hunk_keys_change_when_hunk_content_changes() {
        let keys = review_hunk_keys(PAIRED_DIFF);
        assert_eq!(keys.len(), 2);
        assert_ne!(keys[0], keys[1]);
        let changed = "@@ -1,3 +1,3 @@\n-a\n-b\n+c\n+d\n context\n@@ -20 +20 @@\n+changed\n";
        let next = review_hunk_keys(changed);
        assert_eq!(keys[0], next[0]);
        assert_ne!(keys[1], next[1]);
        let twins = "@@ -1 +1 @@\n-a\n+b\n@@ -8 +8 @@\n-a\n+b\n";
        let twin_keys = review_hunk_keys(twins);
        assert_eq!(twin_keys.len(), 2);
        assert_ne!(twin_keys[0], twin_keys[1]);
    }

    #[test]
    fn hunk_review_mark_toggles_and_derives_file_tri_state() {
        let mut review = review_with_diff("src/foo.rs", PAIRED_DIFF);
        assert_eq!(review.file_review_mark("src/foo.rs"), FileReviewMark::None);
        assert_eq!(review.file_review_mark("src/foo.rs").marker(), "[ ]");
        review.cursor = 0;
        assert!(review.toggle_hunk_review_mark(false).is_some());
        assert!(review.hunk_is_reviewed("src/foo.rs", 0));
        assert!(!review.hunk_is_reviewed("src/foo.rs", 1));
        assert_eq!(review.file_review_mark("src/foo.rs"), FileReviewMark::Some);
        assert_eq!(review.file_review_mark("src/foo.rs").marker(), "[~]");
        assert!(!review.selected_is_reviewed());
        review.cursor = 6;
        review.hunk_index = 1;
        assert!(review.toggle_hunk_review_mark(false).is_some());
        assert_eq!(review.file_review_mark("src/foo.rs"), FileReviewMark::All);
        assert_eq!(review.file_review_mark("src/foo.rs").marker(), "[x]");
        assert!(review.selected_is_reviewed());
        review.toggle_hunk_review_mark(false);
        assert_eq!(review.file_review_mark("src/foo.rs"), FileReviewMark::Some);
        assert!(!review.reviewed_paths.contains("src/foo.rs"));
    }

    #[test]
    fn marking_a_file_reviewed_marks_all_hunks_and_unmarking_clears() {
        let mut review = review_with_diff("src/foo.rs", PAIRED_DIFF);
        let marked = review.toggle_review_mark().unwrap();
        assert_eq!(marked, ("src/foo.rs".into(), true));
        assert!(review.hunk_is_reviewed("src/foo.rs", 0));
        assert!(review.hunk_is_reviewed("src/foo.rs", 1));
        assert_eq!(review.file_review_mark("src/foo.rs"), FileReviewMark::All);
        assert!(review.reviewed_paths.contains("src/foo.rs"));
        let cleared = review.toggle_review_mark().unwrap();
        assert!(!cleared.1);
        assert!(!review.hunk_is_reviewed("src/foo.rs", 0));
        assert!(!review.hunk_is_reviewed("src/foo.rs", 1));
        assert_eq!(review.file_review_mark("src/foo.rs"), FileReviewMark::None);
        assert!(!review.reviewed_paths.contains("src/foo.rs"));
    }

    #[test]
    fn hunk_review_marks_survive_rerender_and_drop_when_hunk_content_changes() {
        let mut review = review_with_diff("src/foo.rs", PAIRED_DIFF);
        review.cursor = 0;
        review.toggle_hunk_review_mark(false);
        review.cursor = 6;
        review.hunk_index = 1;
        review.toggle_hunk_review_mark(false);
        let first = review_diff_rows(&review.diff_content, false);
        let second = review_diff_rows(&review.diff_content, false);
        assert_eq!(first, second);
        assert!(review.hunk_is_reviewed("src/foo.rs", 0));
        assert!(review.hunk_is_reviewed("src/foo.rs", 1));
        assert_eq!(review.file_review_mark("src/foo.rs"), FileReviewMark::All);

        let changed_second = "@@ -1,3 +1,3 @@\n-a\n-b\n+c\n+d\n context\n@@ -20 +20 @@\n+changed\n";
        review.diff_content = changed_second.into();
        review.remember_diff_hunks();
        assert!(review.hunk_is_reviewed("src/foo.rs", 0));
        assert!(!review.hunk_is_reviewed("src/foo.rs", 1));
        assert_eq!(review.file_review_mark("src/foo.rs"), FileReviewMark::Some);
        assert!(!review.reviewed_paths.contains("src/foo.rs"));

        let changed_first = "@@ -1,3 +1,3 @@\n-a\n-b\n+C\n+d\n context\n@@ -20 +20 @@\n+changed\n";
        review.diff_content = changed_first.into();
        review.remember_diff_hunks();
        assert!(!review.hunk_is_reviewed("src/foo.rs", 0));
        assert_eq!(review.file_review_mark("src/foo.rs"), FileReviewMark::None);
    }

    #[test]
    fn review_diff_pairs_removed_and_added_lines() {
        let unified = review_diff_rows(PAIRED_DIFF, false);
        assert!(unified.iter().all(|row| row.right.is_none()));
        assert_eq!(hunk_scroll_offsets(PAIRED_DIFF, false), vec![0, 6]);

        let split = review_diff_rows(PAIRED_DIFF, true);
        assert_eq!(split[0].left, "- removed");
        assert_eq!(split[0].right.as_deref(), Some("+ added"));
        let paired = split
            .iter()
            .find(|row| row.left == "-a" && row.right.as_deref() == Some("+c"))
            .expect("a removed line sits beside the added line");
        assert_eq!(paired.left_kind, ReviewDiffKind::Delete);
        assert_eq!(paired.right_kind, ReviewDiffKind::Insert);
        let context = split
            .iter()
            .find(|row| row.left == " context")
            .expect("context is copied to both columns");
        assert_eq!(context.right.as_deref(), Some(" context"));
        assert_eq!(hunk_scroll_offsets(PAIRED_DIFF, true), vec![1, 5]);
        let tail = split
            .iter()
            .find(|row| row.right.as_deref() == Some("+z"))
            .expect("an addition without a removal leaves the removed column empty");
        assert_eq!(tail.left, "");
        assert_eq!(tail.left_kind, ReviewDiffKind::Empty);
    }

    #[test]
    fn review_row_location_maps_unified_and_split_lines() {
        let unified = review_diff_rows(PAIRED_DIFF, false);
        assert_eq!(unified.len(), 8);
        let header = review_row_location(PAIRED_DIFF, false, 0).unwrap();
        assert!(header.hunk_header);
        assert_eq!(header.hunk, Some(0));
        assert_eq!(header.old_line, Some(1));
        assert_eq!(header.new_line, Some(1));

        let removed = review_row_location(PAIRED_DIFF, false, 1).unwrap();
        assert_eq!(removed.old_line, Some(1));
        assert_eq!(removed.new_line, None);
        assert_eq!(removed.side, ReviewCommentSide::Old);
        assert_eq!(removed.excerpt, "-a");

        let added = review_row_location(PAIRED_DIFF, false, 3).unwrap();
        assert_eq!(added.old_line, None);
        assert_eq!(added.new_line, Some(1));
        assert_eq!(added.side, ReviewCommentSide::New);
        assert_eq!(added.excerpt, "+c");

        let context = review_row_location(PAIRED_DIFF, false, 5).unwrap();
        assert_eq!(context.old_line, Some(3));
        assert_eq!(context.new_line, Some(3));
        assert_eq!(context.excerpt, " context");

        let later = review_row_location(PAIRED_DIFF, false, 7).unwrap();
        assert_eq!(later.hunk, Some(1));
        assert_eq!(later.new_line, Some(20));
        assert_eq!(later.excerpt, "+z");
        assert!(review_row_location(PAIRED_DIFF, false, 8).is_none());

        let split_header = review_row_location(PAIRED_DIFF, true, 1).unwrap();
        assert!(split_header.hunk_header);
        assert_eq!(split_header.hunk, Some(0));
        let paired = review_row_location(PAIRED_DIFF, true, 2).unwrap();
        assert_eq!(paired.old_line, Some(1));
        assert_eq!(paired.new_line, Some(1));
        assert_eq!(paired.excerpt, "+c");
        let split_context = review_row_location(PAIRED_DIFF, true, 4).unwrap();
        assert_eq!(split_context.old_line, Some(3));
        assert_eq!(split_context.new_line, Some(3));
        let split_added = review_row_location(PAIRED_DIFF, true, 6).unwrap();
        assert_eq!(split_added.old_line, None);
        assert_eq!(split_added.new_line, Some(20));
        assert_eq!(split_added.excerpt, "+z");
        let legend = review_row_location(PAIRED_DIFF, true, 0).unwrap();
        assert!(!legend.hunk_header);
        assert_eq!(legend.old_line, None);
        assert_eq!(legend.new_line, None);
    }

    #[test]
    fn format_review_comments_message_lists_file_and_line_order() {
        let comments = vec![
            ReviewComment {
                path: "src/b.rs".into(),
                hunk: Some(0),
                side: ReviewCommentSide::New,
                start_line: Some(2),
                end_line: Some(2),
                excerpt: "+b".into(),
                body: "Second file.".into(),
            },
            ReviewComment {
                path: "src/a.rs".into(),
                hunk: Some(0),
                side: ReviewCommentSide::New,
                start_line: Some(40),
                end_line: Some(42),
                excerpt: "+    let x = 1\n+    let y = 2\n+    let z = 3\n+    extra".into(),
                body: "Rename x to count.".into(),
            },
        ];
        let message = format_review_comments_message(&comments).unwrap();
        assert!(message.starts_with("Review comments on the working-tree diff:\n"));
        let first = message.find("1. src/a.rs (new lines 40-42):").unwrap();
        let second = message.find("2. src/b.rs (new line 2):").unwrap();
        assert!(first < second);
        assert!(message.contains("   > +    let x = 1\n"));
        assert!(message.contains("   Rename x to count.\n"));
        assert!(!message.contains("extra"));
        assert!(format_review_comments_message(&[]).is_none());
        assert_eq!(
            review_comment_list_line(&comments[1]),
            "src/a.rs (new lines 40-42) · Rename x to count."
        );
    }

    #[test]
    fn review_comment_range_orders_reversed_selection() {
        let mut review = ChangeReviewState::open_for(ChangeReviewPurpose::Inspect);
        review.loading = false;
        review.operation = None;
        review.mode = ChangeViewMode::Diff;
        review.diff_path = Some("src/foo.rs".into());
        review.diff_content = PAIRED_DIFF.into();
        review.cursor = 4;
        review.toggle_line_selection();
        review.cursor = 3;
        assert_eq!(review.selection_range(), (3, 4));
        assert!(review.open_comment_editor(false));
        review.comment_editor.as_mut().unwrap().text = "Rename both additions.".into();
        assert!(review.save_comment_editor());
        assert_eq!(review.comments.len(), 1);
        assert_eq!(review.comments[0].start_line, Some(1));
        assert_eq!(review.comments[0].end_line, Some(2));
        assert!(review.comments[0].excerpt.contains("+c"));
        assert!(review.comments[0].excerpt.contains("+d"));
    }

    #[test]
    fn review_comment_list_collects_across_files_and_discards() {
        let mut review = ChangeReviewState::open_for(ChangeReviewPurpose::Inspect);
        review.loading = false;
        review.operation = None;
        review.mode = ChangeViewMode::Diff;
        review.diff_path = Some("src/a.rs".into());
        review.diff_content = PAIRED_DIFF.into();
        review.cursor = 3;
        assert!(review.open_comment_editor(false));
        review.comment_editor.as_mut().unwrap().text = "First file.".into();
        assert!(review.save_comment_editor());
        review.diff_path = Some("src/b.rs".into());
        review.cursor = 7;
        assert!(review.open_comment_editor(false));
        review.comment_editor.as_mut().unwrap().text = "Second file.".into();
        assert!(review.save_comment_editor());
        assert_eq!(review.comments.len(), 2);
        assert_eq!(review.comments[0].path, "src/a.rs");
        assert_eq!(review.comments[1].path, "src/b.rs");
        let message = format_review_comments_message(&review.comments).unwrap();
        let first = message.find("src/a.rs").unwrap();
        let second = message.find("src/b.rs").unwrap();
        assert!(first < second);
        assert!(review.open_comment_list());
        assert_eq!(review.mode, ChangeViewMode::Comments);
        review.comment_list_index = 1;
        assert!(review.delete_comment_at_list_index());
        assert_eq!(review.comments.len(), 1);
        assert_eq!(review.comments[0].path, "src/a.rs");
        assert!(review.discard_comments());
        assert!(review.comments.is_empty());
        assert!(!review.discard_comments());
        review.close_comment_list();
        assert_eq!(review.mode, ChangeViewMode::Diff);
    }

    fn git(root: &Path, args: &[&str]) {
        let status = StdCommand::new("git")
            .args(args)
            .current_dir(root)
            .status()
            .unwrap();
        assert!(status.success(), "git command failed: {args:?}");
    }

    fn git_output(root: &Path, args: &[&str]) -> String {
        let output = StdCommand::new("git")
            .args(args)
            .current_dir(root)
            .output()
            .unwrap();
        assert!(output.status.success(), "git command failed: {args:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_string()
    }

    fn dirty_repository() -> TempDir {
        let root = TempDir::new().unwrap();
        git(root.path(), &["init", "-q"]);
        std::fs::write(root.path().join("modified.txt"), "base\n").unwrap();
        std::fs::write(root.path().join("deleted.txt"), "delete me\n").unwrap();
        std::fs::write(root.path().join("rename-me.txt"), "rename me\n").unwrap();
        std::fs::write(root.path().join("long.txt"), "short\n").unwrap();
        git(root.path(), &["add", "."]);
        git(
            root.path(),
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.com",
                "commit",
                "-qm",
                "base",
            ],
        );

        std::fs::write(root.path().join("modified.txt"), "base\nstaged\n").unwrap();
        git(root.path(), &["add", "modified.txt"]);
        std::fs::write(root.path().join("modified.txt"), "base\nstaged\nunstaged\n").unwrap();
        std::fs::remove_file(root.path().join("deleted.txt")).unwrap();
        git(root.path(), &["mv", "rename-me.txt", "renamed.txt"]);
        std::fs::write(root.path().join("renamed.txt"), "rename me\nupdated\n").unwrap();
        std::fs::write(root.path().join("added.txt"), "added\n").unwrap();
        git(root.path(), &["add", "added.txt"]);
        std::fs::write(root.path().join("unicodé-界.txt"), "private contents\n").unwrap();
        std::fs::write(
            root.path().join("long.txt"),
            format!("{}\n", "a very long changed line ".repeat(20)),
        )
        .unwrap();
        root
    }

    fn configure_identity(root: &Path) {
        git(root, &["config", "user.name", "Test User"]);
        git(root, &["config", "user.email", "test@example.com"]);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn native_git_callbacks_never_execute_repository_metadata_or_commit_helpers() {
        use std::os::unix::fs::PermissionsExt;
        let repository = dirty_repository();
        configure_identity(repository.path());
        let private = TempDir::new().unwrap();
        let private_root = private.path().canonicalize().unwrap();
        let marker = private.path().join("repository-helper-ran");
        let helper = private.path().join("helper");
        std::fs::write(
            &helper,
            format!("#!/bin/sh\ntouch '{}'\ncat\n", marker.display()),
        )
        .unwrap();
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o700)).unwrap();
        let helper = helper.to_str().unwrap();
        for key in [
            "core.fsmonitor",
            "diff.external",
            "diff.fixture.textconv",
            "filter.fixture.clean",
            "filter.fixture.process",
            "filter.fixture.smudge",
            "gpg.program",
        ] {
            git(repository.path(), &["config", key, helper]);
        }
        git(repository.path(), &["config", "commit.gpgSign", "true"]);
        std::fs::write(
            repository.path().join(".gitattributes"),
            "modified.txt diff=fixture filter=fixture\n",
        )
        .unwrap();
        let context = ca_automation::runtime::ExecutionContext {
            schema: ca_automation::runtime::EXECUTION_SCHEMA.into(),
            run_id: "changes-callback".into(),
            profile: "default".into(),
            state_root: private_root.join("state"),
            lease_root: private_root.join("leases"),
            definition_digest: "a".repeat(64),
            resource_binding_digest: "b".repeat(64),
            policy_digest: "c".repeat(64),
            resources: Vec::new(),
            runtime_seconds: 30,
            output_bytes: 8192,
        };
        let store = ca_automation::runtime::RunStore::open(&context).unwrap();
        ca_automation::runtime::EXECUTION_STORE
            .scope(store, async {
                run_git_bytes(repository.path(), &["status", "--porcelain=v1"])
                    .await
                    .unwrap();
                run_git_paths_bytes(
                    repository.path(),
                    &["diff", "--numstat", "--"],
                    &[PathBuf::from("modified.txt")],
                )
                .await
                .unwrap();
                run_git_mutation(repository.path(), &["add".into(), "--all".into()], 5)
                    .await
                    .unwrap();
                run_git_mutation(
                    repository.path(),
                    &["commit".into(), "-m".into(), "candidate".into()],
                    5,
                )
                .await
                .unwrap();
            })
            .await;
        assert!(!marker.exists());
        assert_eq!(
            std::fs::read_to_string(repository.path().join("modified.txt")).unwrap(),
            "base\nstaged\nunstaged\n"
        );
    }

    fn find_change(changes: &ChangeSet, path: &str) -> ChangeFile {
        changes
            .files
            .iter()
            .find(|file| file.path == Path::new(path))
            .unwrap_or_else(|| panic!("missing change {path}"))
            .clone()
    }

    #[tokio::test]
    async fn loads_all_working_tree_statuses_and_line_counts() {
        let root = dirty_repository();
        let changes = GitChangeService::new(root.path()).load().await.unwrap();

        assert!(changes.files.iter().any(|file| {
            file.path == Path::new("modified.txt") && file.staged && file.unstaged
        }));
        assert!(changes
            .files
            .iter()
            .any(|file| file.kind == ChangeKind::Deleted));
        assert!(changes.files.iter().any(|file| {
            file.kind == ChangeKind::Renamed
                && file.path == Path::new("renamed.txt")
                && file.old_path.as_deref() == Some(Path::new("rename-me.txt"))
        }));
        assert!(changes.files.iter().any(|file| {
            file.kind == ChangeKind::Untracked && file.path == Path::new("unicodé-界.txt")
        }));
        assert!(changes
            .files
            .iter()
            .filter(|file| file.is_tracked())
            .all(|file| { file.additions.is_some() && file.deletions.is_some() }));
    }

    #[tokio::test]
    async fn tracked_diff_is_sanitized_and_untracked_content_is_not_opened() {
        let root = dirty_repository();
        let service = GitChangeService::new(root.path());
        let changes = service.load().await.unwrap();
        let modified = changes
            .files
            .iter()
            .find(|file| file.path == Path::new("modified.txt"))
            .unwrap();
        let diff = service.unified_diff(modified).await.unwrap();
        assert!(diff.contains("Staged changes"));
        assert!(diff.contains("Unstaged changes"));
        assert!(!diff.contains('\u{1b}'));

        let untracked = changes
            .files
            .iter()
            .find(|file| file.kind == ChangeKind::Untracked)
            .unwrap();
        assert_eq!(
            service.unified_diff(untracked).await,
            Err("Untracked file contents are not opened automatically".into())
        );
    }

    #[tokio::test]
    async fn non_repository_error_is_deterministic() {
        let root = TempDir::new().unwrap();
        let error = GitChangeService::new(root.path()).load().await.unwrap_err();
        assert!(!error.is_empty());
        assert!(!error.contains('\u{1b}'));
    }

    #[tokio::test]
    async fn load_uses_the_in_process_scan_when_git_metadata_is_down() {
        let root = TempDir::new().unwrap();
        std::fs::create_dir(root.path().join(".git")).unwrap();
        std::fs::write(root.path().join("seen.txt"), "hello from scan\n").unwrap();
        let service = GitChangeService::new(root.path());
        let changes = service.load().await.expect("in-process status");
        let seen = changes
            .files
            .iter()
            .find(|file| file.path == Path::new("seen.txt"))
            .expect("scanned file");
        assert_eq!(seen.kind, ChangeKind::Untracked);
        let diff = service.unified_diff(seen).await.expect("in-process diff");
        assert!(diff.contains("seen.txt"), "{diff}");
        assert!(diff.contains("hello from scan"), "{diff}");
        assert!(diff.len() <= 8 * 1024, "{}", diff.len());
    }

    #[tokio::test]
    async fn working_review_includes_tracked_diff_but_only_names_untracked_files() {
        let root = dirty_repository();
        let input = GitChangeService::new(root.path())
            .review_input(ReviewTarget::Working)
            .await
            .unwrap();

        assert!(input.diff.contains("modified.txt"));
        assert!(input.untracked_files.contains(&"unicodé-界.txt".into()));
        assert!(!input.diff.contains("private contents"));
        assert!(input.omitted_files.is_empty());
    }

    #[tokio::test]
    async fn base_commit_and_custom_targets_are_argument_safe() {
        let root = TempDir::new().unwrap();
        git(root.path(), &["init", "-q"]);
        std::fs::write(root.path().join("source.rs"), "fn old() {}\n").unwrap();
        git(root.path(), &["add", "."]);
        git(
            root.path(),
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.com",
                "commit",
                "-qm",
                "base",
            ],
        );
        git(root.path(), &["branch", "base-point"]);
        std::fs::write(root.path().join("source.rs"), "fn new() {}\n").unwrap();
        git(root.path(), &["add", "."]);
        git(
            root.path(),
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.com",
                "commit",
                "-qm",
                "change",
            ],
        );
        let sha = git_output(root.path(), &["rev-parse", "HEAD"]);
        let service = GitChangeService::new(root.path());

        let base = service
            .review_input(ReviewTarget::Base("base-point".into()))
            .await
            .unwrap();
        assert!(base.diff.contains("fn new"));
        let commit = service
            .review_input(ReviewTarget::Commit(sha))
            .await
            .unwrap();
        assert!(commit.diff.contains("fn new"));
        let custom = service
            .review_input(ReviewTarget::Custom("focus on correctness".into()))
            .await
            .unwrap();
        assert_eq!(
            custom.custom_instructions.as_deref(),
            Some("focus on correctness")
        );

        assert!(service
            .review_input(ReviewTarget::Base("--help".into()))
            .await
            .is_err());
        assert!(service
            .review_input(ReviewTarget::Base("main..evil".into()))
            .await
            .is_err());
        assert!(service
            .review_input(ReviewTarget::Commit("not-a-sha".into()))
            .await
            .is_err());
    }

    #[tokio::test]
    async fn review_cap_omits_whole_files_instead_of_splitting_a_diff() {
        let root = TempDir::new().unwrap();
        git(root.path(), &["init", "-q"]);
        for name in ["one.txt", "two.txt"] {
            std::fs::write(root.path().join(name), "base\n").unwrap();
        }
        git(root.path(), &["add", "."]);
        git(
            root.path(),
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.com",
                "commit",
                "-qm",
                "base",
            ],
        );
        let large = format!("{}\n", "x".repeat(700_000));
        std::fs::write(root.path().join("one.txt"), &large).unwrap();
        std::fs::write(root.path().join("two.txt"), &large).unwrap();

        let input = GitChangeService::new(root.path())
            .review_input(ReviewTarget::Working)
            .await
            .unwrap();
        assert!(input.diff.len() <= MAX_REVIEW_DIFF_BYTES);
        assert_eq!(input.included_files.len(), 1);
        assert_eq!(input.omitted_files.len(), 1);
        assert!(input
            .diff
            .contains(&format!("--- FILE: {} ---", input.included_files[0])));
        assert!(!input
            .diff
            .contains(&format!("--- FILE: {} ---", input.omitted_files[0])));
    }

    #[test]
    fn sanitizer_removes_ansi_and_control_sequences() {
        assert_eq!(
            sanitize_terminal_text("\u{1b}[31mred\u{1b}[0m\u{7}\nnext"),
            "red\nnext"
        );
    }

    #[test]
    fn commit_subject_is_trimmed_bounded_and_single_line() {
        assert_eq!(
            validate_commit_subject("  focused change  ").unwrap(),
            "focused change"
        );
        assert!(validate_commit_subject("   ").is_err());
        assert!(validate_commit_subject("line one\nline two").is_err());
        assert!(validate_commit_subject(&"x".repeat(MAX_COMMIT_SUBJECT_CHARS + 1)).is_err());
        assert_eq!(
            validate_commit_subject("literal $(touch should-not-run); value").unwrap(),
            "literal $(touch should-not-run); value"
        );
    }

    #[tokio::test]
    async fn stage_and_unstage_are_exact_whole_file_mutations() {
        let root = dirty_repository();
        let service = GitChangeService::new(root.path());
        let before = service
            .load_for_review(ChangeReviewPurpose::Commit, 5)
            .await
            .unwrap();
        let modified = find_change(&before.changes, "modified.txt");
        let loaded = service.stage_file(&modified, 5).await.unwrap();
        let modified = find_change(&loaded.changes, "modified.txt");
        assert!(modified.staged);
        assert!(!modified.unstaged);
        assert_eq!(
            git_output(root.path(), &["show", ":modified.txt"]),
            "base\nstaged\nunstaged"
        );
        let added_before = git_output(root.path(), &["show", ":added.txt"]);

        let loaded = service.unstage_file(&modified, 5).await.unwrap();
        let modified = find_change(&loaded.changes, "modified.txt");
        assert!(!modified.staged);
        assert!(modified.unstaged);
        assert_eq!(
            std::fs::read_to_string(root.path().join("modified.txt")).unwrap(),
            "base\nstaged\nunstaged\n"
        );
        assert_eq!(
            git_output(root.path(), &["show", ":added.txt"]),
            added_before
        );
    }

    #[tokio::test]
    async fn literal_path_staging_does_not_expand_other_paths() {
        let root = TempDir::new().unwrap();
        git(root.path(), &["init", "-q"]);
        configure_identity(root.path());
        std::fs::write(root.path().join("base.txt"), "base\n").unwrap();
        git(root.path(), &["add", "base.txt"]);
        git(root.path(), &["commit", "-qm", "base"]);
        for name in ["-leading.txt", "[glob].txt", "space name.txt", "新規.txt"] {
            std::fs::write(root.path().join(name), format!("{name}\n")).unwrap();
        }
        let service = GitChangeService::new(root.path());
        let loaded = service
            .load_for_review(ChangeReviewPurpose::Commit, 5)
            .await
            .unwrap();
        let selected = find_change(&loaded.changes, "[glob].txt");
        let loaded = service.stage_file(&selected, 5).await.unwrap();
        assert!(find_change(&loaded.changes, "[glob].txt").staged);
        let selected = find_change(&loaded.changes, "[glob].txt");
        service.unstage_file(&selected, 5).await.unwrap();
        for selected_name in ["-leading.txt", "space name.txt", "新規.txt"] {
            let loaded = service
                .load_for_review(ChangeReviewPurpose::Commit, 5)
                .await
                .unwrap();
            let selected = find_change(&loaded.changes, selected_name);
            let loaded = service.stage_file(&selected, 5).await.unwrap();
            assert!(find_change(&loaded.changes, selected_name).staged);
            for other_name in ["-leading.txt", "[glob].txt", "space name.txt", "新規.txt"] {
                if other_name != selected_name {
                    assert!(
                        !find_change(&loaded.changes, other_name).staged,
                        "unexpectedly staged {other_name} while selecting {selected_name}"
                    );
                }
            }
            let selected = find_change(&loaded.changes, selected_name);
            let loaded = service.unstage_file(&selected, 5).await.unwrap();
            assert!(!find_change(&loaded.changes, selected_name).staged);
        }
    }

    #[tokio::test]
    async fn stage_and_unstage_cover_deleted_added_and_renamed_paths() {
        let root = dirty_repository();
        let service = GitChangeService::new(root.path());

        let loaded = service
            .load_for_review(ChangeReviewPurpose::Commit, 5)
            .await
            .unwrap();
        let deleted = find_change(&loaded.changes, "deleted.txt");
        let loaded = service.stage_file(&deleted, 5).await.unwrap();
        let deleted = find_change(&loaded.changes, "deleted.txt");
        assert!(deleted.staged && !deleted.unstaged);
        let loaded = service.unstage_file(&deleted, 5).await.unwrap();
        let deleted = find_change(&loaded.changes, "deleted.txt");
        assert!(!deleted.staged && deleted.unstaged);
        assert!(!root.path().join("deleted.txt").exists());

        let added = find_change(&loaded.changes, "added.txt");
        let loaded = service.unstage_file(&added, 5).await.unwrap();
        let added = find_change(&loaded.changes, "added.txt");
        assert_eq!(added.kind, ChangeKind::Untracked);
        let loaded = service.stage_file(&added, 5).await.unwrap();
        let added = find_change(&loaded.changes, "added.txt");
        assert!(added.staged && !added.unstaged);
        let loaded = service.unstage_file(&added, 5).await.unwrap();
        assert_eq!(
            std::fs::read_to_string(root.path().join("added.txt")).unwrap(),
            "added\n"
        );

        let renamed = find_change(&loaded.changes, "renamed.txt");
        assert_eq!(
            renamed.old_path.as_deref(),
            Some(Path::new("rename-me.txt"))
        );
        assert!(renamed.staged && renamed.unstaged);
        let loaded = service.stage_file(&renamed, 5).await.unwrap();
        let renamed = find_change(&loaded.changes, "renamed.txt");
        assert!(renamed.staged && !renamed.unstaged);
        let loaded = service.unstage_file(&renamed, 5).await.unwrap();
        assert!(find_change(&loaded.changes, "renamed.txt").unstaged);
        assert_eq!(
            std::fs::read_to_string(root.path().join("renamed.txt")).unwrap(),
            "rename me\nupdated\n"
        );
    }

    #[tokio::test]
    async fn staging_refuses_a_selected_path_whose_bytes_changed() {
        let root = TempDir::new().unwrap();
        git(root.path(), &["init", "-q"]);
        configure_identity(root.path());
        std::fs::write(root.path().join("selected.txt"), "first\n").unwrap();
        let service = GitChangeService::new(root.path());
        let loaded = service
            .load_for_review(ChangeReviewPurpose::Commit, 5)
            .await
            .unwrap();
        let selected = find_change(&loaded.changes, "selected.txt");
        std::fs::write(root.path().join("selected.txt"), "second\n").unwrap();

        let error = service.stage_file(&selected, 5).await.unwrap_err();
        assert!(error.contains("changed since it was displayed"));
        assert!(git_output(root.path(), &["diff", "--cached", "--name-only"]).is_empty());
    }

    #[tokio::test]
    async fn commit_review_resolves_root_before_using_literal_paths() {
        let root = TempDir::new().unwrap();
        git(root.path(), &["init", "-q"]);
        configure_identity(root.path());
        std::fs::create_dir(root.path().join("nested")).unwrap();
        std::fs::write(root.path().join("nested/file.txt"), "base\n").unwrap();
        git(root.path(), &["add", "nested/file.txt"]);
        git(root.path(), &["commit", "-qm", "base"]);
        std::fs::write(root.path().join("nested/file.txt"), "changed\n").unwrap();

        let service = GitChangeService::new(root.path().join("nested"));
        let loaded = service
            .load_for_review(ChangeReviewPurpose::Commit, 5)
            .await
            .unwrap();
        assert_eq!(
            loaded
                .repository
                .as_ref()
                .unwrap()
                .root
                .canonicalize()
                .unwrap(),
            root.path().canonicalize().unwrap()
        );
        let selected = find_change(&loaded.changes, "nested/file.txt");
        let loaded = service.stage_file(&selected, 5).await.unwrap();
        assert!(find_change(&loaded.changes, "nested/file.txt").staged);
    }

    #[tokio::test]
    async fn commit_uses_exact_confirmed_index_and_preserves_unstaged_bytes() {
        let root = TempDir::new().unwrap();
        git(root.path(), &["init", "-q"]);
        configure_identity(root.path());
        std::fs::write(root.path().join("tracked.txt"), "base\n").unwrap();
        git(root.path(), &["add", "tracked.txt"]);
        git(root.path(), &["commit", "-qm", "base"]);
        std::fs::write(root.path().join("tracked.txt"), "staged\n").unwrap();
        git(root.path(), &["add", "tracked.txt"]);
        std::fs::write(root.path().join("tracked.txt"), "unstaged after snapshot\n").unwrap();
        std::fs::write(root.path().join("untracked.txt"), "leave me\n").unwrap();

        let service = GitChangeService::new(root.path());
        let snapshot = service.prepare_commit(5).await.unwrap();
        assert_eq!(snapshot.files.len(), 1);
        let subject = "safe $(touch shell-marker); commit";
        let result = service.commit(&snapshot, subject, 5).await.unwrap();
        assert_eq!(result.subject, subject);
        assert!(!root.path().join("shell-marker").exists());
        assert_eq!(
            git_output(root.path(), &["log", "-1", "--pretty=%s"]),
            subject
        );
        assert_eq!(
            git_output(root.path(), &["show", "HEAD:tracked.txt"]),
            "staged"
        );
        assert_eq!(
            std::fs::read_to_string(root.path().join("tracked.txt")).unwrap(),
            "unstaged after snapshot\n"
        );
        assert_eq!(
            std::fs::read_to_string(root.path().join("untracked.txt")).unwrap(),
            "leave me\n"
        );
        let parent = git_output(root.path(), &["rev-parse", "HEAD^"]);
        assert_eq!(snapshot.head.as_deref(), Some(parent.as_str()));
    }

    #[tokio::test]
    async fn initial_commit_is_allowed_but_detached_and_special_states_refuse() {
        let root = TempDir::new().unwrap();
        git(root.path(), &["init", "-q"]);
        configure_identity(root.path());
        let service = GitChangeService::new(root.path());
        assert!(service
            .prepare_commit(5)
            .await
            .unwrap_err()
            .contains("No staged changes"));
        std::fs::write(root.path().join("initial.txt"), "initial\n").unwrap();
        git(root.path(), &["add", "initial.txt"]);
        let snapshot = service.prepare_commit(5).await.unwrap();
        assert!(snapshot.head.is_none());
        service.commit(&snapshot, "initial", 5).await.unwrap();

        git(root.path(), &["checkout", "--detach", "-q"]);
        std::fs::write(root.path().join("initial.txt"), "detached\n").unwrap();
        assert!(service
            .load_for_review(ChangeReviewPurpose::Commit, 5)
            .await
            .unwrap_err()
            .contains("detached"));

        git(root.path(), &["checkout", "-q", "-"]);
        let git_dir = PathBuf::from(git_output(
            root.path(),
            &["rev-parse", "--absolute-git-dir"],
        ));
        std::fs::write(git_dir.join("MERGE_HEAD"), "synthetic\n").unwrap();
        assert!(service
            .load_for_review(ChangeReviewPurpose::Commit, 5)
            .await
            .unwrap_err()
            .contains("merge"));
    }

    #[tokio::test]
    async fn conflicts_and_confirmed_snapshot_drift_refuse() {
        let conflicted = parse_porcelain(b"UU conflict.txt\0").unwrap();
        assert!(conflicted[0].conflicted);
        assert_eq!(conflicted[0].marker(), "U");

        let root = TempDir::new().unwrap();
        git(root.path(), &["init", "-q"]);
        configure_identity(root.path());
        std::fs::write(root.path().join("one.txt"), "base\n").unwrap();
        std::fs::write(root.path().join("two.txt"), "base\n").unwrap();
        git(root.path(), &["add", "."]);
        git(root.path(), &["commit", "-qm", "base"]);
        std::fs::write(root.path().join("one.txt"), "one\n").unwrap();
        git(root.path(), &["add", "one.txt"]);
        let service = GitChangeService::new(root.path());
        let snapshot = service.prepare_commit(5).await.unwrap();
        std::fs::write(root.path().join("two.txt"), "two\n").unwrap();
        git(root.path(), &["add", "two.txt"]);
        let failure = service.commit(&snapshot, "stale", 5).await.unwrap_err();
        assert!(!failure.uncertain);
        assert!(failure.message.contains("changed after confirmation"));
        assert_eq!(
            git_output(root.path(), &["log", "-1", "--pretty=%s"]),
            "base"
        );
    }

    #[tokio::test]
    async fn actual_conflicts_refuse_the_commit_surface() {
        let root = TempDir::new().unwrap();
        git(root.path(), &["init", "-q"]);
        configure_identity(root.path());
        std::fs::write(root.path().join("conflict.txt"), "base\n").unwrap();
        git(root.path(), &["add", "conflict.txt"]);
        git(root.path(), &["commit", "-qm", "base"]);
        let primary_branch = git_output(root.path(), &["branch", "--show-current"]);
        git(root.path(), &["checkout", "-qb", "side"]);
        std::fs::write(root.path().join("conflict.txt"), "side\n").unwrap();
        git(root.path(), &["commit", "-qam", "side"]);
        git(root.path(), &["checkout", "-q", &primary_branch]);
        std::fs::write(root.path().join("conflict.txt"), "master\n").unwrap();
        git(root.path(), &["commit", "-qam", "master"]);
        let merge = StdCommand::new("git")
            .args(["merge", "side"])
            .current_dir(root.path())
            .output()
            .unwrap();
        assert!(!merge.status.success());

        let error = GitChangeService::new(root.path())
            .load_for_review(ChangeReviewPurpose::Commit, 5)
            .await
            .unwrap_err();
        assert!(error.contains("merge") || error.contains("conflict"));
    }

    #[test]
    fn every_special_operation_marker_is_detected() {
        for (marker, expected, directory) in [
            ("MERGE_HEAD", "merge", false),
            ("CHERRY_PICK_HEAD", "cherry-pick", false),
            ("REVERT_HEAD", "revert", false),
            ("REBASE_HEAD", "rebase", false),
            ("rebase-merge", "rebase", true),
            ("rebase-apply", "rebase", true),
            ("sequencer", "sequencer", true),
            ("BISECT_LOG", "bisect", false),
        ] {
            let git_dir = TempDir::new().unwrap();
            if directory {
                std::fs::create_dir(git_dir.path().join(marker)).unwrap();
            } else {
                std::fs::write(git_dir.path().join(marker), "active\n").unwrap();
            }
            assert_eq!(active_git_operation(git_dir.path()), Some(expected));
        }
    }

    #[tokio::test]
    async fn changed_branch_and_head_refuse_a_confirmed_snapshot() {
        let root = TempDir::new().unwrap();
        git(root.path(), &["init", "-q"]);
        configure_identity(root.path());
        std::fs::write(root.path().join("file.txt"), "base\n").unwrap();
        git(root.path(), &["add", "file.txt"]);
        git(root.path(), &["commit", "-qm", "base"]);
        let primary_branch = git_output(root.path(), &["branch", "--show-current"]);
        std::fs::write(root.path().join("file.txt"), "staged\n").unwrap();
        git(root.path(), &["add", "file.txt"]);
        let service = GitChangeService::new(root.path());
        let snapshot = service.prepare_commit(5).await.unwrap();

        git(root.path(), &["checkout", "-qb", "other"]);
        let branch_failure = service
            .commit(&snapshot, "stale branch", 5)
            .await
            .unwrap_err();
        assert!(!branch_failure.uncertain);
        assert!(branch_failure
            .message
            .contains("changed after confirmation"));
        git(root.path(), &["checkout", "-q", &primary_branch]);

        let moved_head = git_output(
            root.path(),
            &["commit-tree", "HEAD^{tree}", "-p", "HEAD", "-m", "external"],
        );
        git(root.path(), &["update-ref", "HEAD", &moved_head]);
        let head_failure = service
            .commit(&snapshot, "stale head", 5)
            .await
            .unwrap_err();
        assert!(!head_failure.uncertain);
        assert!(head_failure.message.contains("changed after confirmation"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn failing_hook_preserves_head_and_timeout_kills_hook_group() {
        use std::os::unix::fs::PermissionsExt;

        let root = TempDir::new().unwrap();
        git(root.path(), &["init", "-q"]);
        configure_identity(root.path());
        std::fs::write(root.path().join("file.txt"), "base\n").unwrap();
        git(root.path(), &["add", "file.txt"]);
        git(root.path(), &["commit", "-qm", "base"]);
        let original_head = git_output(root.path(), &["rev-parse", "HEAD"]);
        std::fs::write(root.path().join("file.txt"), "changed\n").unwrap();
        git(root.path(), &["add", "file.txt"]);
        let service = GitChangeService::new(root.path());
        let snapshot = service.prepare_commit(5).await.unwrap();
        let hooks = PathBuf::from(git_output(
            root.path(),
            &["rev-parse", "--absolute-git-dir"],
        ))
        .join("hooks");
        let hook = hooks.join("pre-commit");
        std::fs::write(&hook, "#!/bin/sh\necho hook-refused >&2\nexit 1\n").unwrap();
        let mut permissions = std::fs::metadata(&hook).unwrap().permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&hook, permissions).unwrap();
        let failure = service.commit(&snapshot, "blocked", 5).await.unwrap_err();
        assert!(!failure.uncertain);
        assert!(failure.message.contains("hook-refused"));
        assert_eq!(
            git_output(root.path(), &["rev-parse", "HEAD"]),
            original_head
        );

        let marker = root.path().join("leaked-hook-child");
        std::fs::write(
            &hook,
            format!(
                "#!/bin/sh\n(sleep 3; printf leaked > '{}') &\nwait\n",
                marker.display()
            ),
        )
        .unwrap();
        let failure = service.commit(&snapshot, "timeout", 1).await.unwrap_err();
        assert!(!failure.uncertain);
        assert!(failure.message.contains("timed out"));
        tokio::time::sleep(Duration::from_millis(2300)).await;
        assert!(
            !marker.exists(),
            "hook child survived process-group timeout"
        );
        assert_eq!(
            git_output(root.path(), &["rev-parse", "HEAD"]),
            original_head
        );

        std::fs::write(
            &hook,
            "#!/bin/sh\ntree=$(git rev-parse 'HEAD^{tree}')\nparent=$(git rev-parse HEAD)\nmoved=$(git commit-tree \"$tree\" -p \"$parent\" -m hook-moved)\ngit update-ref HEAD \"$moved\"\necho moved-head >&2\nexit 1\n",
        )
        .unwrap();
        let failure = service.commit(&snapshot, "uncertain", 5).await.unwrap_err();
        assert!(failure.uncertain);
        assert!(failure.message.contains("HEAD changed"));
        assert_ne!(
            git_output(root.path(), &["rev-parse", "HEAD"]),
            original_head
        );
    }

    #[test]
    fn review_hide_classifies_lockfiles_tests_whitespace_and_comments() {
        assert!(is_lockfile_path(Path::new("vendor/Cargo.lock")));
        assert!(is_lockfile_path(Path::new("package-lock.json")));
        assert!(is_lockfile_path(Path::new("nested/yarn.lock")));
        assert!(!is_lockfile_path(Path::new("src/main.rs")));
        assert!(!is_lockfile_path(Path::new("notes/not-a.lockfile")));

        assert!(is_test_path(Path::new("tests/foo.rs")));
        assert!(is_test_path(Path::new("src/tests/mod.rs")));
        assert!(is_test_path(Path::new("src/widget_test.go")));
        assert!(is_test_path(Path::new("web/app.spec.ts")));
        assert!(!is_test_path(Path::new("src/main.rs")));
        assert!(!is_test_path(Path::new("src/render_tests.rs")));
        assert!(!is_test_path(Path::new("tests")));

        let whitespace = "@@ -1 +1 @@\n-fn value() {}\n+fn  value() {}\n";
        let noise = classify_diff_noise(Path::new("src/lib.rs"), whitespace);
        assert!(noise.whitespace_only, "{noise:?}");
        assert!(!noise.comment_only, "{noise:?}");

        let blank = "@@ -1,2 +1,3 @@\n fn value() {}\n+\n }\n";
        let noise = classify_diff_noise(Path::new("src/lib.rs"), blank);
        assert!(noise.whitespace_only, "{noise:?}");

        let code = "@@ -1 +1 @@\n-fn old() {}\n+fn new() {}\n";
        let noise = classify_diff_noise(Path::new("src/lib.rs"), code);
        assert!(!noise.whitespace_only && !noise.comment_only, "{noise:?}");

        let comment = "@@ -1 +1 @@\n-fn keep() {}\n+fn keep() {} // kept\n";
        let noise = classify_diff_noise(Path::new("src/lib.rs"), comment);
        assert!(noise.comment_only, "{noise:?}");
        assert!(!noise.whitespace_only, "{noise:?}");

        let line_comment = "@@ -1 +1 @@\n-// old note\n+// new note\n";
        let noise = classify_diff_noise(Path::new("src/lib.rs"), line_comment);
        assert!(noise.comment_only, "{noise:?}");

        let block = "@@ -1,3 +1,3 @@\n fn keep() {\n-    /* old */\n+    /* new */\n }\n";
        let noise = classify_diff_noise(Path::new("src/lib.rs"), block);
        assert!(noise.comment_only, "{noise:?}");

        let star = "@@ -1 +1 @@\n- * old\n+ * new\n";
        let noise = classify_diff_noise(Path::new("src/lib.rs"), star);
        assert!(noise.comment_only, "{noise:?}");

        let hash = "@@ -1 +1 @@\n-# old\n+# new\n";
        let noise = classify_diff_noise(Path::new("script.py"), hash);
        assert!(noise.comment_only, "{noise:?}");

        let attribute = "@@ -1 +1 @@\n-#[derive(Debug)]\n+#[derive(Clone)]\n";
        let noise = classify_diff_noise(Path::new("src/lib.rs"), attribute);
        assert!(!noise.comment_only && !noise.whitespace_only, "{noise:?}");

        let url =
            "@@ -1 +1 @@\n-let url = \"http://example.com\";\n+let url = \"http://example.org\";\n";
        let noise = classify_diff_noise(Path::new("src/lib.rs"), url);
        assert!(!noise.comment_only, "{noise:?}");

        let sql = "@@ -1 +1 @@\n--- old\n+-- new\n";
        let noise = classify_diff_noise(Path::new("query.sql"), sql);
        assert!(noise.comment_only, "{noise:?}");

        let mixed = "@@ -1 +1 @@\n-fn old() {}\n+fn new() {}\n@@ -4 +4 @@\n-// note\n+// other\n";
        let noise = classify_diff_noise(Path::new("src/lib.rs"), mixed);
        assert!(!noise.comment_only && !noise.whitespace_only, "{noise:?}");

        let none = "Binary files a/image.bin and b/image.bin differ\n";
        let noise = classify_diff_noise(Path::new("image.bin"), none);
        assert!(!noise.whitespace_only && !noise.comment_only);

        let mut combined = BTreeMap::new();
        merge_diff_sections(
            &mut combined,
            "diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1 +1 @@\n-fn value() {}\n+fn  value() {}\ndiff --git \"a/space name.rs\" \"b/space name.rs\"\n--- \"a/space name.rs\"\n+++ \"b/space name.rs\"\n@@ -1 +1 @@\n-fn old() {}\n+fn new() {}\n",
        );
        let parsed: BTreeMap<_, _> = combined
            .iter()
            .map(|(path, body)| (path.clone(), classify_diff_noise(Path::new(path), body)))
            .collect();
        assert!(parsed["src/lib.rs"].whitespace_only);
        assert!(!parsed["space name.rs"].whitespace_only);
        assert!(!parsed["space name.rs"].comment_only);
    }

    #[tokio::test]
    async fn review_hide_load_marks_whitespace_and_comment_diffs() {
        let root = TempDir::new().unwrap();
        git(root.path(), &["init", "-q"]);
        configure_identity(root.path());
        std::fs::create_dir(root.path().join("src")).unwrap();
        std::fs::create_dir(root.path().join("tests")).unwrap();
        std::fs::write(root.path().join("src/lib.rs"), "fn value() {}\n").unwrap();
        std::fs::write(root.path().join("tests/keep.rs"), "fn keep() {}\n").unwrap();
        std::fs::write(root.path().join("src/main.rs"), "fn old() {}\n").unwrap();
        std::fs::write(root.path().join("Cargo.lock"), "version = 1\n").unwrap();
        git(root.path(), &["add", "."]);
        git(root.path(), &["commit", "-qm", "base"]);
        std::fs::write(root.path().join("src/lib.rs"), "fn  value() {}\n").unwrap();
        std::fs::write(root.path().join("tests/keep.rs"), "fn keep() {} // kept\n").unwrap();
        std::fs::write(root.path().join("src/main.rs"), "fn new() {}\n").unwrap();
        std::fs::write(root.path().join("Cargo.lock"), "version =  1\n").unwrap();

        let loaded = GitChangeService::new(root.path())
            .load_for_review(ChangeReviewPurpose::Inspect, 5)
            .await
            .unwrap();
        let lib = find_change(&loaded.changes, "src/lib.rs");
        assert!(lib.noise.whitespace_only, "{:?}", lib.noise);
        assert!(!lib.noise.comment_only, "{:?}", lib.noise);
        let test_file = find_change(&loaded.changes, "tests/keep.rs");
        assert!(test_file.noise.comment_only, "{:?}", test_file.noise);
        assert!(is_test_path(&test_file.path));
        assert_eq!(loaded.hunk_keys.get("src/main.rs").map(Vec::len), Some(1));
        let main = find_change(&loaded.changes, "src/main.rs");
        let displayed = GitChangeService::new(root.path())
            .unified_diff(&main)
            .await
            .unwrap();
        assert_eq!(
            loaded
                .hunk_keys
                .get("src/main.rs")
                .cloned()
                .unwrap_or_default(),
            review_hunk_keys(&displayed)
        );
        assert!(
            !main.noise.whitespace_only && !main.noise.comment_only,
            "{:?}",
            main.noise
        );
        let lock = find_change(&loaded.changes, "Cargo.lock");
        assert!(is_lockfile_path(&lock.path));
        assert!(lock.noise.whitespace_only, "{:?}", lock.noise);
    }

    #[test]
    fn missing_local_git_object_maps_promisor_and_unreadable_blobs() {
        assert!(missing_local_git_object(
            "warning: lazy fetching disabled; some objects may not be available\nfatal: could not fetch c6ca45bafa3b279d65ebf626668633f204deb2b8 from promisor remote\n"
        ));
        assert!(missing_local_git_object(
            "fatal: unable to read 246b93b0dac1b0e54e675237c07af322c492c537\n"
        ));
        assert!(!missing_local_git_object("fatal: not a git repository"));
        assert!(!missing_local_git_object(
            "fatal: ambiguous argument 'diff'"
        ));
        assert_eq!(
            interactive_git_stderr_error(
                b"warning: lazy fetching disabled; some objects may not be available\nfatal: could not fetch c6ca45bafa3b279d65ebf626668633f204deb2b8 from promisor remote\n"
            ),
            LAZY_FETCH_DISABLED_DIFF
        );
        assert_eq!(
            interactive_git_stderr_error(b"fatal: not a git repository\n"),
            "fatal: not a git repository"
        );
    }

    #[tokio::test]
    async fn interactive_diff_sets_git_no_lazy_fetch() {
        if std::env::var_os("CA_TEST_GIT_NO_LAZY_FETCH_CHILD").is_some() {
            let root = dirty_repository();
            let service = GitChangeService::new(root.path());
            let changes = service.load().await.unwrap();
            let modified = changes
                .files
                .iter()
                .find(|file| file.path == Path::new("modified.txt"))
                .unwrap();
            let diff = service.unified_diff(modified).await.unwrap();
            assert!(diff.contains("Staged changes"));
            let bounded = service.unified_diff_bounded(modified, 5).await.unwrap();
            assert!(bounded.contains("Unstaged changes"));
            return;
        }
        let log = run_git_env_shim_child("changes::tests::interactive_diff_sets_git_no_lazy_fetch");
        assert_diff_commands_disable_lazy_fetch(&log);
    }

    #[tokio::test]
    async fn interactive_diff_reports_missing_local_object() {
        let origin = TempDir::new().unwrap();
        git(origin.path(), &["init", "-q"]);
        git(origin.path(), &["config", "uploadpack.allowFilter", "true"]);
        std::fs::write(origin.path().join("file.txt"), "hello blob content\n").unwrap();
        git(origin.path(), &["add", "file.txt"]);
        git(
            origin.path(),
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.com",
                "commit",
                "-qm",
                "base",
            ],
        );
        std::fs::write(origin.path().join("file.txt"), "changed blob content\n").unwrap();
        git(origin.path(), &["add", "file.txt"]);
        git(
            origin.path(),
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.com",
                "commit",
                "-qm",
                "change",
            ],
        );
        let partial = TempDir::new().unwrap();
        let clone = StdCommand::new("git")
            .args([
                "clone",
                "-q",
                "--filter=blob:none",
                "--no-checkout",
                &format!("file://{}", origin.path().display()),
                partial.path().to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(
            clone.status.success(),
            "partial clone failed: {}",
            String::from_utf8_lossy(&clone.stderr)
        );
        let error = GitChangeService::new(partial.path())
            .load()
            .await
            .unwrap_err();
        assert_eq!(error, LAZY_FETCH_DISABLED_DIFF);
        assert!(!error.contains("promisor"));
        assert!(!error.contains('\u{1b}'));
    }

    fn run_git_env_shim_child(test_name: &str) -> String {
        let shim_dir = TempDir::new().unwrap();
        let log_path = shim_dir.path().join("git-env.log");
        let real_git = real_git_path();
        let shim = shim_dir.path().join("git");
        std::fs::write(
            &shim,
            "#!/bin/sh\n{\nprintf 'GIT_NO_LAZY_FETCH=%s\\n' \"${GIT_NO_LAZY_FETCH-}\"\nfor arg in \"$@\"; do\nprintf 'ARG=%s\\n' \"$arg\"\ndone\nprintf 'END\\n'\n} >> \"$CA_TEST_GIT_ENV_LOG\"\nexec \"$CA_TEST_REAL_GIT\" \"$@\"\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut permissions = std::fs::metadata(&shim).unwrap().permissions();
            permissions.set_mode(0o755);
            std::fs::set_permissions(&shim, permissions).unwrap();
        }
        let mut path = std::ffi::OsString::from(shim_dir.path());
        path.push(":");
        path.push(std::env::var_os("PATH").unwrap_or_default());
        let output = StdCommand::new(std::env::current_exe().unwrap())
            .args(["--exact", test_name])
            .env("PATH", path)
            .env("CA_TEST_GIT_NO_LAZY_FETCH_CHILD", "1")
            .env("CA_TEST_GIT_ENV_LOG", &log_path)
            .env("CA_TEST_REAL_GIT", real_git)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "shim child failed: {}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        std::fs::read_to_string(&log_path).unwrap()
    }

    fn real_git_path() -> std::path::PathBuf {
        let path = std::env::var_os("PATH").unwrap_or_default();
        for dir in std::env::split_paths(&path) {
            let candidate = dir.join("git");
            if candidate.is_file() {
                return candidate;
            }
        }
        std::path::PathBuf::from("/usr/bin/git")
    }

    fn assert_diff_commands_disable_lazy_fetch(log: &str) {
        let mut saw_diff = false;
        for record in log.split("END\n") {
            if record.trim().is_empty() {
                continue;
            }
            let is_diff = record.lines().any(|line| line == "ARG=diff");
            if !is_diff {
                continue;
            }
            saw_diff = true;
            assert!(
                record.lines().any(|line| line == "GIT_NO_LAZY_FETCH=1"),
                "interactive git diff ran without GIT_NO_LAZY_FETCH=1:\n{record}"
            );
        }
        assert!(
            saw_diff,
            "shim log contained no git diff invocation:\n{log}"
        );
    }
}
