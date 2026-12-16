//! Never hold the lock across an X request, and never call the sink with it
//! (or the attach lock) held.

use std::collections::HashMap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, RwLock};
use std::time::Instant;

use crate::input::Target;
use crate::linux::plan::{Budget, Fixes, PendingMaps, Stack};
use crate::{Event, EventSink, Icons, InputOptions, Level, Placement, Rect, WindowState};

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Original {
    pub window_type: Option<Vec<u32>>,
    pub state: Vec<u32>,
    pub desktop: Option<Vec<u32>>,
    pub motif: Option<Vec<u32>>,
    pub normal_hints: Option<Vec<u32>>,
    pub hints: Option<Vec<u32>>,
    pub protocols: Option<Vec<u32>>,
    pub frame: Option<Vec<u32>>,
    pub rect: Rect,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Pin {
    pub had_above: bool,
    pub had_sticky: bool,
    /// The pin put the window on every workspace through `_NET_WM_DESKTOP`
    /// (the window manager lists no `STICKY`): the workspace it goes back
    /// to on unpin.
    pub moved_from: Option<u32>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Entry {
    pub state: WindowState,
    /// Fixed for the life of the entry; a new entry (also for a reused XID) gets a
    /// fresh one, so a library event sent after the lock is let go is dropped
    /// when it is about an older attach.
    pub generation: u64,
    pub original: Option<Original>,
    pub below: bool,
    pub stack: Stack,
    pub shaped: bool,
    pub focus_blocked: bool,
    pub pin: Option<Pin>,
    /// Guard fixes, so a client that keeps undoing them is not fought; it stops
    /// the guard for this window after two exhausted windows in a row.
    pub fixes: Fixes,
    pub restacks: Budget,
    pub stack_failed: bool,
    /// Restack chains in a row that the waits cut short; the second marks
    /// [`Entry::stack_failed`].
    pub stack_cut: u8,
    /// The maps of the window the library asked for that the window manager has
    /// not shown yet: the window is shown as far as the host knows, though not
    /// viewable yet. Each is marked before its request goes out, and done with its
    /// own `MapNotify` ([`map_seen`]); seeing the window shown (the map's wait, the
    /// guard) settles them when one was asked for at a time ([`PendingMaps`]).
    pub map_pending: PendingMaps,
}

/// A window `detach` restored while the window manager stalled (its map was
/// still pending when `detach` returned), or left hidden (no pending map: a
/// show of the host's that a busy window manager had not acted on yet may
/// still map it). Either way the window manager may map it later, at the size
/// it had attached (xfwm4 then maximises it). The library thread puts its
/// restored states and rect back once it is shown, or drops the record at the
/// deadline, 10 s or for a window left hidden 1 s (`attach.rs`,
/// [`late_step`]). Its events stay selected until then. A later successful
/// `attach` of the same XID takes it over ([`insert_over_settling`]).
///
/// [`late_step`]: crate::linux::plan::late_step
#[derive(Debug, Clone)]
pub(crate) struct Settling {
    pub generation: u64,
    pub original: Original,
    pub pinned: bool,
    pub attached: Rect,
    pub maps: PendingMaps,
    pub deadline: Instant,
    pub touched: bool,
}

static WINDOWS: LazyLock<RwLock<HashMap<isize, Entry>>> = LazyLock::new(Default::default);
/// Taken after [`WINDOWS`] when both are held, never before.
static SETTLING: LazyLock<RwLock<HashMap<isize, Settling>>> = LazyLock::new(Default::default);
static SINK: RwLock<Option<Arc<dyn EventSink>>> = RwLock::new(None);
static GENERATION: AtomicU64 = AtomicU64::new(1);

fn read() -> std::sync::RwLockReadGuard<'static, HashMap<isize, Entry>> {
    WINDOWS.read().unwrap_or_else(|e| e.into_inner())
}

fn write() -> std::sync::RwLockWriteGuard<'static, HashMap<isize, Entry>> {
    WINDOWS.write().unwrap_or_else(|e| e.into_inner())
}

fn settling() -> std::sync::RwLockWriteGuard<'static, HashMap<isize, Settling>> {
    SETTLING.write().unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn set_sink(sink: Arc<dyn EventSink>) {
    *SINK.write().unwrap_or_else(|e| e.into_inner()) = Some(sink);
}

/// Sends an event to the host; a panicking sink is contained. Call it with
/// no lock of this library held: the sink may call back into it.
pub(crate) fn emit(event: Event) {
    let sink = SINK.read().unwrap_or_else(|e| e.into_inner()).clone();
    if let Some(sink) = sink {
        let _ = catch_unwind(AssertUnwindSafe(|| sink.send(event)));
    }
}

pub(crate) fn emit_all(events: Vec<Event>) {
    for event in events {
        emit(event);
    }
}

pub(crate) fn new_entry(level: Level, rect: Rect) -> Entry {
    Entry {
        state: WindowState {
            attached: false,
            pending: false,
            level,
            placement: Placement::Keep,
            input: InputOptions::default(),
            rect,
            scale: 1.0,
            monitor: None,
            icons: Icons::Absent,
        },
        generation: GENERATION.fetch_add(1, Ordering::Relaxed),
        original: None,
        below: true,
        stack: Stack::Free,
        shaped: false,
        focus_blocked: false,
        pin: None,
        fixes: Fixes::new(10, 2000),
        restacks: Budget::new(3, 5000),
        stack_failed: false,
        stack_cut: 0,
        map_pending: PendingMaps::default(),
    }
}

pub(crate) fn modify_all(mut f: impl FnMut(&mut Entry)) {
    for entry in write().values_mut() {
        f(entry);
    }
}

pub(crate) fn get(hwnd: isize) -> Option<Entry> {
    read().get(&hwnd).cloned()
}

pub(crate) fn insert(hwnd: isize, entry: Entry) {
    write().insert(hwnd, entry);
}

pub(crate) fn modify<R>(hwnd: isize, f: impl FnOnce(&mut Entry) -> R) -> Option<R> {
    write().get_mut(&hwnd).map(f)
}

/// The oldest map the library asked for and the window manager had not shown
/// is done, when the event comes from that request on
/// ([`PendingMaps::map_notify`]), for the entry and for a settling record
/// alike. Reader thread; registry writes only.
pub(crate) fn map_seen(hwnd: isize, sequence: u16) {
    let mut windows = write();
    if let Some(entry) = windows.get_mut(&hwnd) {
        entry.map_pending.map_notify(sequence);
    }
    if let Some(record) = settling().get_mut(&hwnd) {
        record.maps.map_notify(sequence);
    }
}

pub(crate) fn ask_map(hwnd: isize, request: u16) {
    modify(hwnd, |e| e.map_pending.ask(request));
}

pub(crate) fn maps_settled_by_sight(hwnd: isize) -> bool {
    read()
        .get(&hwnd)
        .is_none_or(|e| e.map_pending.settled_by_sight())
}

pub(crate) fn maps_shown(hwnd: isize) {
    modify(hwnd, |e| e.map_pending.shown());
}

/// One registry write, so a `MapNotify` the reader reads meanwhile lands on
/// the entry before or on the record after.
pub(crate) fn start_settling(hwnd: isize, mut record: Settling, keep_entry: bool) {
    let mut windows = write();
    if let Some(entry) = windows.get_mut(&hwnd) {
        record.maps = std::mem::take(&mut entry.map_pending);
    }
    if !keep_entry {
        windows.remove(&hwnd);
    }
    settling().insert(hwnd, record);
}

pub(crate) fn take_settling(hwnd: isize) -> Option<Settling> {
    settling().remove(&hwnd)
}

/// Left in place: a `MapNotify` the reader reads meanwhile still lands on it.
pub(crate) fn settling_record(hwnd: isize) -> Option<Settling> {
    SETTLING
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .get(&hwnd)
        .cloned()
}

pub(crate) fn end_settling(hwnd: isize, generation: u64) {
    let mut records = settling();
    if records
        .get(&hwnd)
        .is_some_and(|r| r.generation == generation)
    {
        records.remove(&hwnd);
    }
}

/// The record's pending maps move to the entry in one registry write, so a
/// `MapNotify` the reader reads meanwhile lands on the record before or on the
/// entry after. True when a map is pending then.
pub(crate) fn insert_over_settling(hwnd: isize, mut entry: Entry) -> bool {
    let mut windows = write();
    if let Some(record) = settling().remove(&hwnd) {
        entry.map_pending = record.maps;
    }
    let pending = entry.map_pending.pending();
    windows.insert(hwnd, entry);
    pending
}

pub(crate) fn touch_settling(hwnd: isize) {
    if let Some(record) = settling().get_mut(&hwnd) {
        record.touched = true;
    }
}

/// The sequence numbers of the pending maps in the settling records belong to
/// the old connection, and the `MapNotify`s they waited for may have gone
/// unseen: every record starts over with no pending map, so the library looks
/// at each window as it is.
pub(crate) fn forget_settling_maps() {
    for record in settling().values_mut() {
        record.maps = PendingMaps::default();
    }
}

pub(crate) fn settling_state(hwnd: isize) -> Option<(u64, bool, Instant)> {
    SETTLING
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .get(&hwnd)
        .map(|r| (r.generation, r.maps.seen_since_latest(), r.deadline))
}

pub(crate) fn settling_ids() -> Vec<u32> {
    SETTLING
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .keys()
        .map(|hwnd| *hwnd as u32)
        .collect()
}

pub(crate) fn remove(hwnd: isize) -> Option<Entry> {
    write().remove(&hwnd)
}

pub(crate) fn entries() -> Vec<(isize, Entry)> {
    read().iter().map(|(hwnd, e)| (*hwnd, e.clone())).collect()
}

/// Read under the registry lock, which is released before the caller sends,
/// so a `detach` on another thread can still send its `Detached` first.
pub(crate) fn same_attach(hwnd: isize, generation: u64) -> bool {
    read()
        .get(&hwnd)
        .is_some_and(|e| e.state.attached && e.generation == generation)
}

/// Of a host detach and the library thread's [`remove`] of a destroyed
/// window, exactly one sees it attached, so `Detached` goes out once.
pub(crate) fn take_attached(hwnd: isize) -> Option<Entry> {
    let mut windows = write();
    let entry = windows.get_mut(&hwnd).filter(|e| e.state.attached)?;
    let was = entry.clone();
    entry.state.attached = false;
    Some(was)
}

pub(crate) fn state(hwnd: isize) -> Option<WindowState> {
    read().get(&hwnd).map(|e| e.state.clone())
}

/// A desktop scan leaves these out, so a window that is being attached (it is
/// of type `DESKTOP` already) never counts as the desktop manager's.
pub(crate) fn ids() -> Vec<u32> {
    read().keys().map(|hwnd| *hwnd as u32).collect()
}

pub(crate) fn attached() -> Vec<u32> {
    read()
        .iter()
        .filter(|(_, e)| e.state.attached)
        .map(|(hwnd, _)| *hwnd as u32)
        .collect()
}

pub(crate) fn mirrored_targets() -> Vec<Target> {
    read()
        .iter()
        .filter(|(_, e)| e.state.attached && e.state.icons == Icons::Above)
        .map(|(hwnd, e)| Target {
            hwnd: *hwnd,
            rect: e.state.rect,
            input: e.state.input,
        })
        .collect()
}

pub(crate) fn attached_rects() -> Vec<(isize, Rect)> {
    read()
        .iter()
        .filter(|(_, e)| e.state.attached)
        .map(|(hwnd, e)| (*hwnd, e.state.rect))
        .collect()
}
