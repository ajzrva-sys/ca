//! Per-path FIFO lock scheduler.
//!
//! Readers share. Writers are exclusive. A queued writer is not skipped by a
//! later reader. [`LockTable::try_begin`] returns [`Admission::Ready`] or
//! [`Admission::Queued`] and does not block. [`LockTable::end`] drops one
//! holder. [`release`] wakes the FIFO head.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
#[cfg(test)]
use std::sync::atomic::AtomicI64;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

/// Shared read or exclusive write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Read,
    Write,
}

/// Immediate grant, or a place at the tail of that path's queue.
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Admission {
    Ready,
    Queued,
}

pub trait WaitClock: Send + Sync {
    fn now_ms(&self) -> i64;
}

struct UtcClock;

impl WaitClock for UtcClock {
    fn now_ms(&self) -> i64 {
        chrono::Utc::now().timestamp_millis()
    }
}

#[derive(Clone, Debug, Default)]
pub struct WaiterId {
    pub call_id: Option<String>,
    pub label: Option<String>,
}

#[derive(Clone, Debug)]
struct Holder {
    access: Access,
    label: Option<String>,
    call_id: Option<String>,
}

#[derive(Debug)]
struct QueuedWait {
    access: Access,
    granted: Arc<AtomicBool>,
    started_ms: i64,
    waiter: WaiterId,
    holder_label: Option<String>,
    holder_call_id: Option<String>,
}

#[derive(Debug, Default)]
struct PathState {
    readers: usize,
    writer: bool,
    holders: Vec<Holder>,
    queue: VecDeque<QueuedWait>,
}

#[derive(Debug, Default)]
struct Inner {
    paths: HashMap<PathBuf, PathState>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveWait {
    pub path: String,
    pub holder: Option<String>,
    pub holder_call_id: Option<String>,
    pub waiter_call_id: Option<String>,
    pub waiter_label: Option<String>,
    pub started_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PathWait {
    pub path: String,
    pub holder: Option<String>,
    pub waited_ms: i64,
    pub queued: bool,
}

/// Scheduler. [`LockTable::try_begin`] does not block. [`LockTable::lock_until_ready`] waits.
pub struct LockTable {
    inner: Mutex<Inner>,
    cv: Condvar,
    clock: Arc<dyn WaitClock>,
}

impl Default for LockTable {
    fn default() -> Self {
        Self::new()
    }
}

impl LockTable {
    pub fn new() -> Self {
        Self::with_clock(Arc::new(UtcClock))
    }

    pub fn with_clock(clock: Arc<dyn WaitClock>) -> Self {
        Self {
            inner: Mutex::new(Inner::default()),
            cv: Condvar::new(),
            clock,
        }
    }

    /// Block until `access` holds `path`. A queued writer is not skipped.
    #[cfg(test)]
    pub fn lock_until_ready(&self, path: impl AsRef<Path>, access: Access) {
        let _ = self.lock_until_ready_as(path, access, WaiterId::default());
    }

    pub fn lock_until_ready_as(
        &self,
        path: impl AsRef<Path>,
        access: Access,
        waiter: WaiterId,
    ) -> PathWait {
        let path_buf = path.as_ref().to_path_buf();
        let path_text = path_buf.to_string_lossy().into_owned();
        let mut guard = self.lock();
        let started_ms = self.clock.now_ms();
        let granted = {
            let state = guard.paths.entry(path_buf.clone()).or_default();
            if !blocked(state, access) {
                grant(state, access, waiter.label.clone(), waiter.call_id.clone());
                None
            } else {
                Some(enqueue(state, access, waiter, started_ms))
            }
        };
        let Some(queued) = granted else {
            return PathWait {
                path: path_text,
                holder: None,
                waited_ms: 0,
                queued: false,
            };
        };
        while !queued.granted.load(Ordering::Acquire) {
            guard = self
                .cv
                .wait(guard)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        drop(guard);
        PathWait {
            path: path_text,
            holder: queued.holder_label,
            waited_ms: self.clock.now_ms().saturating_sub(started_ms).max(0),
            queued: true,
        }
    }

    /// Grant `access` on `path`, or queue it behind earlier waiters.
    #[cfg(test)]
    #[must_use]
    pub fn try_begin(&self, path: impl AsRef<Path>, access: Access) -> Admission {
        let path = path.as_ref().to_path_buf();
        let mut inner = self.lock();
        let state = inner.paths.entry(path).or_default();
        let admission = begin(state, access, self.clock.now_ms());
        debug_assert!(consistent(state));
        admission
    }

    /// Drop one held `access` on `path`. Does not wake waiters; call [`release`].
    pub fn end(&self, path: impl AsRef<Path>, access: Access) -> Result<(), String> {
        let path = path.as_ref();
        let mut inner = self.lock();
        let Some(state) = inner.paths.get_mut(path) else {
            return Err(missing_holder(path, access));
        };
        match access {
            Access::Read if state.readers == 0 => return Err(missing_holder(path, access)),
            Access::Read => state.readers -= 1,
            Access::Write if !state.writer => return Err(missing_holder(path, access)),
            Access::Write => state.writer = false,
        }
        drop_holder(state, access);
        debug_assert!(consistent(state));
        if idle(state) {
            inner.paths.remove(path);
        }
        Ok(())
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn wake(&self, path: &Path) -> Vec<Access> {
        let mut inner = self.lock();
        let Some(state) = inner.paths.get_mut(path) else {
            return Vec::new();
        };
        let woken = wake(state);
        debug_assert!(consistent(state));
        if idle(state) {
            inner.paths.remove(path);
        }
        self.cv.notify_all();
        woken
    }

    pub fn live_waits(&self) -> Vec<LiveWait> {
        let inner = self.lock();
        let mut waits = Vec::new();
        for (path, state) in &inner.paths {
            let (holder, holder_call_id) = current_holder(state);
            for queued in &state.queue {
                waits.push(LiveWait {
                    path: path.to_string_lossy().into_owned(),
                    holder: holder.clone().or_else(|| queued.holder_label.clone()),
                    holder_call_id: holder_call_id
                        .clone()
                        .or_else(|| queued.holder_call_id.clone()),
                    waiter_call_id: queued.waiter.call_id.clone(),
                    waiter_label: queued.waiter.label.clone(),
                    started_ms: queued.started_ms,
                });
            }
        }
        waits
    }

    #[cfg(test)]
    pub fn queued_waiters(&self, path: &str) -> usize {
        let guard = self.lock();
        guard
            .paths
            .get(Path::new(path))
            .map(|state| state.queue.len())
            .unwrap_or(0)
    }
}

/// Wake the FIFO head when `path` is free.
///
/// One writer, or every leading reader, becomes the holder. A queued writer
/// stops the scan, so later readers stay queued. A busy path wakes nobody.
#[cfg(test)]
#[must_use]
/// Wait until every access holds its path. A queued writer is not skipped by a later reader.
pub fn admit_batch(paths: &[(&str, Access)]) -> Vec<Admission> {
    admit_batch_as(paths, WaiterId::default())
        .into_iter()
        .map(|_| Admission::Ready)
        .collect()
}

pub fn admit_batch_as(paths: &[(&str, Access)], waiter: WaiterId) -> Vec<PathWait> {
    let table = process_table();
    paths
        .iter()
        .map(|(path, access)| table.lock_until_ready_as(Path::new(path), *access, waiter.clone()))
        .collect()
}

/// Block until `access` holds `path` on the process table.
#[cfg(test)]
pub fn acquire(path: &str, access: Access) {
    process_table().lock_until_ready(path, access);
}

#[cfg(test)]
pub fn acquire_as(path: &str, access: Access, waiter: WaiterId) {
    process_table().lock_until_ready_as(path, access, waiter);
}

/// How many waiters are behind the current holder of `path`.
#[cfg(test)]
pub fn queued_waiters(path: &str) -> usize {
    process_table().queued_waiters(path)
}

/// Drop one held access and wake the FIFO head. A missing holder is ignored.
pub fn release_held(path: &str, access: Access) {
    let table = process_table();
    if table.end(path, access).is_ok() {
        let _ = release(table, path);
    }
}

fn process_table() -> &'static LockTable {
    static TABLE: OnceLock<LockTable> = OnceLock::new();
    TABLE.get_or_init(|| LockTable::with_clock(process_clock()))
}

fn process_clock() -> Arc<dyn WaitClock> {
    #[cfg(test)]
    {
        Arc::new(ProcessClock)
    }
    #[cfg(not(test))]
    {
        Arc::new(UtcClock)
    }
}

#[cfg(test)]
struct ProcessClock;

#[cfg(test)]
impl WaitClock for ProcessClock {
    fn now_ms(&self) -> i64 {
        match TEST_NOW_MS.get().map(|now| now.load(Ordering::SeqCst)) {
            Some(now) if now != i64::MIN => now,
            _ => chrono::Utc::now().timestamp_millis(),
        }
    }
}

#[cfg(test)]
static TEST_NOW_MS: OnceLock<AtomicI64> = OnceLock::new();

#[cfg(test)]
static TEST_CLOCK_LOCK: Mutex<()> = Mutex::new(());

#[cfg(test)]
pub struct TestClockGuard {
    _lock: std::sync::MutexGuard<'static, ()>,
}

#[cfg(test)]
impl Drop for TestClockGuard {
    fn drop(&mut self) {
        TEST_NOW_MS
            .get_or_init(|| AtomicI64::new(i64::MIN))
            .store(i64::MIN, Ordering::SeqCst);
    }
}

#[cfg(test)]
pub fn install_test_clock(now_ms: i64) -> TestClockGuard {
    let lock = TEST_CLOCK_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    TEST_NOW_MS
        .get_or_init(|| AtomicI64::new(i64::MIN))
        .store(now_ms, Ordering::SeqCst);
    TestClockGuard { _lock: lock }
}

#[cfg(test)]
pub fn advance_test_clock(delta_ms: i64) {
    let clock = TEST_NOW_MS.get_or_init(|| AtomicI64::new(i64::MIN));
    let current = clock.load(Ordering::SeqCst);
    if current != i64::MIN {
        clock.store(current.saturating_add(delta_ms), Ordering::SeqCst);
    }
}

pub fn live_waits() -> Vec<LiveWait> {
    #[cfg(test)]
    {
        if let Some(waits) = TEST_LIVE_WAITS.with(|slot| slot.borrow().clone()) {
            return waits;
        }
    }
    process_table().live_waits()
}

#[cfg(test)]
thread_local! {
    static TEST_LIVE_WAITS: std::cell::RefCell<Option<Vec<LiveWait>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub fn set_test_live_waits(waits: Option<Vec<LiveWait>>) {
    TEST_LIVE_WAITS.with(|slot| *slot.borrow_mut() = waits);
}

#[cfg(test)]
pub fn now_ms() -> i64 {
    process_clock().now_ms()
}

pub fn display_path(path: &str, cwd: &str) -> String {
    let displayed = Path::new(path)
        .strip_prefix(cwd)
        .ok()
        .filter(|relative| !relative.as_os_str().is_empty())
        .map(|relative| relative.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string());
    displayed
}

pub fn format_elapsed_ms(waited_ms: i64) -> String {
    let seconds = (waited_ms.max(0) / 1000) as u64;
    if waited_ms > 0 && seconds == 0 {
        "<1s".into()
    } else if seconds >= 3_600 {
        format!("{}h{:02}m", seconds / 3_600, seconds % 3_600 / 60)
    } else if seconds >= 60 {
        format!("{}m{:02}s", seconds / 60, seconds % 60)
    } else {
        format!("{seconds}s")
    }
}

pub fn live_wait_label(wait: &LiveWait, now_ms: i64, cwd: &str) -> String {
    let path = display_path(&wait.path, cwd);
    let elapsed = format_elapsed_ms(now_ms.saturating_sub(wait.started_ms));
    match wait.holder.as_deref().filter(|holder| !holder.is_empty()) {
        Some(holder) => format!("waiting for {path} lock · held by {holder} · {elapsed}"),
        None => format!("waiting for {path} lock · {elapsed}"),
    }
}

pub fn wait_result_note(wait: &PathWait, cwd: &str) -> Option<String> {
    if !wait.queued {
        return None;
    }
    let path = display_path(&wait.path, cwd);
    let elapsed = format_elapsed_ms(wait.waited_ms);
    Some(
        match wait.holder.as_deref().filter(|holder| !holder.is_empty()) {
            Some(holder) => format!("Waited {elapsed} for {path} lock held by {holder}."),
            None => format!("Waited {elapsed} for {path} lock."),
        },
    )
}

pub fn wait_matches_call(wait: &LiveWait, call_id: &str, name: &str, arguments: &str) -> bool {
    if wait
        .holder_call_id
        .as_deref()
        .is_some_and(|holder| holder == call_id)
    {
        return false;
    }
    if wait
        .waiter_call_id
        .as_deref()
        .is_some_and(|waiter| waiter == call_id)
    {
        return true;
    }
    if wait.waiter_call_id.is_some() {
        return false;
    }
    if wait
        .waiter_label
        .as_deref()
        .is_some_and(|label| label != name)
    {
        return false;
    }
    argument_mentions_path(arguments, &wait.path)
}

fn argument_mentions_path(arguments: &str, path: &str) -> bool {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(arguments) else {
        return arguments.contains(path);
    };
    for key in ["path", "file_path"] {
        if let Some(candidate) = value.get(key).and_then(|item| item.as_str()) {
            if path == candidate || path.ends_with(candidate) || candidate.ends_with(path) {
                return true;
            }
        }
    }
    arguments.contains(path)
        || Path::new(path)
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| arguments.contains(name))
}

pub fn live_wait_stamp(now_ms: i64) -> Vec<(String, i64, Option<String>)> {
    live_waits()
        .into_iter()
        .map(|wait| {
            (
                wait.path,
                now_ms.saturating_sub(wait.started_ms) / 1000,
                wait.waiter_call_id.or(wait.holder),
            )
        })
        .collect()
}

pub fn release(table: &LockTable, path: impl AsRef<Path>) -> Vec<Access> {
    table.wake(path.as_ref())
}

fn blocked(state: &PathState, access: Access) -> bool {
    let writer_needs_quiet = matches!(access, Access::Write) && state.readers > 0;
    state.writer || !state.queue.is_empty() || writer_needs_quiet
}

fn grant(state: &mut PathState, access: Access, label: Option<String>, call_id: Option<String>) {
    match access {
        Access::Read => state.readers += 1,
        Access::Write => state.writer = true,
    }
    state.holders.push(Holder {
        access,
        label,
        call_id,
    });
}

fn drop_holder(state: &mut PathState, access: Access) {
    if let Some(index) = state
        .holders
        .iter()
        .position(|holder| holder.access == access)
    {
        state.holders.remove(index);
    }
}

fn current_holder(state: &PathState) -> (Option<String>, Option<String>) {
    if state.writer {
        if let Some(holder) = state
            .holders
            .iter()
            .find(|holder| holder.access == Access::Write)
        {
            return (holder.label.clone(), holder.call_id.clone());
        }
    }
    let labels = state
        .holders
        .iter()
        .filter(|holder| holder.access == Access::Read)
        .filter_map(|holder| holder.label.clone())
        .collect::<Vec<_>>();
    let call_id = state
        .holders
        .iter()
        .find(|holder| holder.access == Access::Read)
        .and_then(|holder| holder.call_id.clone());
    if labels.is_empty() {
        (None, call_id)
    } else {
        (Some(labels.join(", ")), call_id)
    }
}

fn enqueue(
    state: &mut PathState,
    access: Access,
    waiter: WaiterId,
    started_ms: i64,
) -> QueuedWaitHandle {
    let granted = Arc::new(AtomicBool::new(false));
    let (holder_label, holder_call_id) = current_holder(state);
    state.queue.push_back(QueuedWait {
        access,
        granted: Arc::clone(&granted),
        started_ms,
        waiter,
        holder_label: holder_label.clone(),
        holder_call_id: holder_call_id.clone(),
    });
    QueuedWaitHandle {
        granted,
        holder_label,
    }
}

struct QueuedWaitHandle {
    granted: Arc<AtomicBool>,
    holder_label: Option<String>,
}

#[cfg(test)]
fn begin(state: &mut PathState, access: Access, now_ms: i64) -> Admission {
    if blocked(state, access) {
        let _ = enqueue(state, access, WaiterId::default(), now_ms);
        return Admission::Queued;
    }
    grant(state, access, None, None);
    Admission::Ready
}

fn wake(state: &mut PathState) -> Vec<Access> {
    if state.readers > 0 || state.writer {
        return Vec::new();
    }
    let mut woken = Vec::new();
    loop {
        let next_access = state.queue.front().map(|next| next.access);
        match next_access {
            Some(Access::Write) if !woken.is_empty() => break,
            Some(Access::Write) => {
                let next = state.queue.pop_front().expect("queued writer");
                state.writer = true;
                state.holders.push(Holder {
                    access: Access::Write,
                    label: next.waiter.label.clone(),
                    call_id: next.waiter.call_id.clone(),
                });
                next.granted.store(true, Ordering::Release);
                woken.push(Access::Write);
                break;
            }
            Some(Access::Read) => {
                let next = state.queue.pop_front().expect("queued reader");
                state.readers += 1;
                state.holders.push(Holder {
                    access: Access::Read,
                    label: next.waiter.label.clone(),
                    call_id: next.waiter.call_id.clone(),
                });
                next.granted.store(true, Ordering::Release);
                woken.push(Access::Read);
            }
            None => break,
        }
    }
    woken
}

fn idle(state: &PathState) -> bool {
    state.readers == 0 && !state.writer && state.queue.is_empty()
}

fn consistent(state: &PathState) -> bool {
    !(state.writer && state.readers > 0)
}

fn missing_holder(path: &Path, access: Access) -> String {
    let kind = match access {
        Access::Read => "reader",
        Access::Write => "writer",
    };
    format!("no {kind} holds {}", path.display())
}

#[cfg(test)]
pub struct FakeClock {
    now_ms: AtomicI64,
}

#[cfg(test)]
impl FakeClock {
    pub fn new(now_ms: i64) -> Arc<Self> {
        Arc::new(Self {
            now_ms: AtomicI64::new(now_ms),
        })
    }

    pub fn advance(&self, delta_ms: i64) {
        self.now_ms.fetch_add(delta_ms, Ordering::SeqCst);
    }
}

#[cfg(test)]
impl WaitClock for FakeClock {
    fn now_ms(&self) -> i64 {
        self.now_ms.load(Ordering::SeqCst)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        live_wait_label, release, wait_result_note, Access, Admission, FakeClock, LiveWait,
        LockTable, PathWait, WaitClock, WaiterId,
    };
    use std::path::Path;
    use std::sync::Arc;

    #[test]
    fn two_writes_do_not_interleave() {
        let table = LockTable::new();
        let path = Path::new("/work/file");
        let mut order = Vec::new();

        assert_eq!(table.try_begin(path, Access::Write), Admission::Ready);
        order.push("enter");
        assert_eq!(table.try_begin(path, Access::Write), Admission::Queued);
        table.end(path, Access::Write).expect("first writer holds");
        order.push("leave");
        assert_eq!(release(&table, path), vec![Access::Write]);
        order.push("enter");
        table.end(path, Access::Write).expect("second writer holds");
        order.push("leave");
        assert!(release(&table, path).is_empty());
        assert_eq!(order, ["enter", "leave", "enter", "leave"]);
    }

    #[test]
    fn reader_cannot_enter_while_a_writer_holds() {
        let table = LockTable::new();
        let path = Path::new("/work/file");
        assert_eq!(table.try_begin(path, Access::Write), Admission::Ready);
        assert_eq!(table.try_begin(path, Access::Read), Admission::Queued);
        assert!(release(&table, path).is_empty());
    }

    #[test]
    fn readers_share_until_a_queued_writer_blocks_later_readers() {
        let table = LockTable::new();
        let path = Path::new("/work/file");
        assert_eq!(table.try_begin(path, Access::Read), Admission::Ready);
        assert_eq!(table.try_begin(path, Access::Read), Admission::Ready);
        assert_eq!(table.try_begin(path, Access::Write), Admission::Queued);
        assert_eq!(table.try_begin(path, Access::Read), Admission::Queued);
        assert!(release(&table, path).is_empty());

        table.end(path, Access::Read).expect("reader");
        assert!(release(&table, path).is_empty());
        table.end(path, Access::Read).expect("last reader");
        assert_eq!(release(&table, path), vec![Access::Write]);
        table.end(path, Access::Write).expect("writer");
        assert_eq!(release(&table, path), vec![Access::Read]);
    }

    #[test]
    fn queued_readers_run_before_a_writer_queued_ahead_of_later_readers() {
        let table = LockTable::new();
        let path = Path::new("/work/file");
        let mut order = Vec::new();

        assert_eq!(table.try_begin(path, Access::Write), Admission::Ready);
        order.push("enter-w0");
        assert_eq!(table.try_begin(path, Access::Read), Admission::Queued);
        assert_eq!(table.try_begin(path, Access::Read), Admission::Queued);
        assert_eq!(table.try_begin(path, Access::Write), Admission::Queued);
        assert_eq!(table.try_begin(path, Access::Read), Admission::Queued);

        table.end(path, Access::Write).expect("writer finished");
        order.push("leave-w0");
        assert_eq!(release(&table, path), vec![Access::Read, Access::Read]);
        order.push("enter-r1");
        order.push("enter-r2");

        table.end(path, Access::Read).expect("r1");
        assert!(release(&table, path).is_empty());
        table.end(path, Access::Read).expect("r2");
        order.push("leave-r1");
        order.push("leave-r2");
        assert_eq!(release(&table, path), vec![Access::Write]);
        order.push("enter-w1");
        table.end(path, Access::Write).expect("w1");
        order.push("leave-w1");
        assert_eq!(release(&table, path), vec![Access::Read]);
        order.push("enter-r3");

        assert_eq!(
            order,
            [
                "enter-w0", "leave-w0", "enter-r1", "enter-r2", "leave-r1", "leave-r2", "enter-w1",
                "leave-w1", "enter-r3",
            ]
        );
    }

    #[test]
    fn distinct_paths_do_not_share_a_queue() {
        let table = LockTable::new();
        assert_eq!(table.try_begin("/work/a", Access::Write), Admission::Ready);
        assert_eq!(table.try_begin("/work/b", Access::Write), Admission::Ready);
    }

    #[test]
    fn queued_wait_label_uses_injected_clock_without_sleeping() {
        let clock = FakeClock::new(1_000);
        let table = LockTable::with_clock(clock.clone());
        let path = "/workspace/ca/src/main.rs";
        table.lock_until_ready_as(
            path,
            Access::Write,
            WaiterId {
                call_id: Some("holder".into()),
                label: Some("write_file".into()),
            },
        );
        assert_eq!(table.try_begin(path, Access::Read), Admission::Queued);
        clock.advance(12_000);
        let waits = table.live_waits();
        assert_eq!(waits.len(), 1);
        assert_eq!(
            live_wait_label(&waits[0], clock.now_ms(), "/workspace/ca"),
            "waiting for src/main.rs lock · held by write_file · 12s"
        );
        table.end(path, Access::Write).expect("writer");
        assert_eq!(release(&table, path), vec![Access::Read]);
        assert!(table.live_waits().is_empty());
    }

    #[test]
    fn completed_wait_note_records_injected_duration() {
        let wait = PathWait {
            path: "/workspace/ca/src/main.rs".into(),
            holder: Some("write_file".into()),
            waited_ms: 12_000,
            queued: true,
        };
        assert_eq!(
            wait_result_note(&wait, "/workspace/ca").as_deref(),
            Some("Waited 12s for src/main.rs lock held by write_file.")
        );
        let immediate = PathWait {
            path: "/workspace/ca/src/main.rs".into(),
            holder: None,
            waited_ms: 0,
            queued: false,
        };
        assert_eq!(wait_result_note(&immediate, "/workspace/ca"), None);
    }

    #[test]
    fn live_wait_matches_the_waiting_call_and_skips_the_holder() {
        let wait = LiveWait {
            path: "/workspace/ca/src/main.rs".into(),
            holder: Some("write_file".into()),
            holder_call_id: Some("holder".into()),
            waiter_call_id: Some("waiter".into()),
            waiter_label: Some("read_file".into()),
            started_ms: 0,
        };
        assert!(super::wait_matches_call(
            &wait,
            "waiter",
            "read_file",
            r#"{"path":"src/main.rs"}"#
        ));
        assert!(!super::wait_matches_call(
            &wait,
            "holder",
            "write_file",
            r#"{"path":"src/main.rs"}"#
        ));
    }

    #[test]
    fn blocking_wait_records_injected_elapsed_time() {
        let clock = FakeClock::new(5_000);
        let table = Arc::new(LockTable::with_clock(clock.clone()));
        let path = "/workspace/ca/src/main.rs";
        table.lock_until_ready_as(
            path,
            Access::Write,
            WaiterId {
                call_id: Some("holder".into()),
                label: Some("write_file".into()),
            },
        );
        let waiter_table = Arc::clone(&table);
        let waiter = std::thread::spawn(move || {
            waiter_table.lock_until_ready_as(
                path,
                Access::Read,
                WaiterId {
                    call_id: Some("waiter".into()),
                    label: Some("read_file".into()),
                },
            )
        });
        let mut spins = 0;
        while table.queued_waiters(path) < 1 {
            spins += 1;
            assert!(spins < 1_000_000, "waiter did not queue");
            std::thread::yield_now();
        }
        clock.advance(12_000);
        let waits = table.live_waits();
        assert_eq!(
            live_wait_label(&waits[0], clock.now_ms(), "/workspace/ca"),
            "waiting for src/main.rs lock · held by write_file · 12s"
        );
        table.end(path, Access::Write).expect("writer");
        assert_eq!(release(table.as_ref(), path), vec![Access::Read]);
        let waited = waiter.join().expect("waiter");
        assert!(waited.queued);
        assert_eq!(waited.waited_ms, 12_000);
        assert_eq!(
            wait_result_note(&waited, "/workspace/ca").as_deref(),
            Some("Waited 12s for src/main.rs lock held by write_file.")
        );
        table.end(path, Access::Read).expect("reader");
    }
}
