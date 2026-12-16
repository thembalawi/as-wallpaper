//! Never hold the lock across a Win32 call on a host window: those calls run
//! the agent synchronously, and the agent reads the registry.

use std::collections::HashMap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, RwLock};
use std::time::Instant;

use windows::Win32::UI::WindowsAndMessaging::WINDOWPLACEMENT;

use crate::{DesktopMode, Event, EventSink, InputOptions, Level, Rect, WindowState};

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Original {
    pub style: u32,
    pub ex_style: u32,
    pub parent: isize,
    pub owner: isize,
    pub maximized: Option<WINDOWPLACEMENT>,
    /// The work area of the monitor the window was maximised on, to re-fit
    /// the maximised rect if the monitors changed while attached.
    pub maximized_work: Rect,
    pub window: Rect,
    pub client: Rect,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Entry {
    pub state: WindowState,
    /// Distinguishes this entry from a later one for a reused handle value.
    pub generation: u64,
    /// Set while attached or pending.
    pub original: Option<Original>,
    pub mode: Option<DesktopMode>,
    pub parent: isize,
    pub shell_pid: u32,
    pub insert_after: isize,
    pub retries: u8,
    /// The host made the window topmost itself, before this library pinned
    /// or attached it. Restores keep it topmost.
    pub was_topmost: bool,
    /// When the library thread last posted a verification reconcile, so a hung
    /// window thread is not flooded. Cleared when the reconcile runs.
    pub reconcile_posted: Option<Instant>,
}

static WINDOWS: LazyLock<RwLock<HashMap<isize, Entry>>> = LazyLock::new(Default::default);
static SINK: RwLock<Option<Arc<dyn EventSink>>> = RwLock::new(None);
static GENERATION: AtomicU64 = AtomicU64::new(1);

fn read() -> std::sync::RwLockReadGuard<'static, HashMap<isize, Entry>> {
    WINDOWS.read().unwrap_or_else(|e| e.into_inner())
}

fn write() -> std::sync::RwLockWriteGuard<'static, HashMap<isize, Entry>> {
    WINDOWS.write().unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn targets() -> Vec<(isize, crate::Rect, f32, crate::InputOptions)> {
    read()
        .iter()
        .filter(|(_, e)| e.state.attached && !e.state.pending)
        .map(|(hwnd, e)| (*hwnd, e.state.rect, e.state.scale, e.state.input))
        .collect()
}

pub(crate) fn sink() -> Option<std::sync::Arc<dyn crate::EventSink>> {
    SINK.read().unwrap_or_else(|e| e.into_inner()).clone()
}

pub(crate) fn host_pid() -> u32 {
    std::process::id()
}

pub(crate) fn set_sink(sink: Arc<dyn EventSink>) {
    *SINK.write().unwrap_or_else(|e| e.into_inner()) = Some(sink);
}

/// Sends an event to the host. A panicking sink is contained: this runs
/// inside window procedures, where a panic would abort the process.
pub(crate) fn emit(event: Event) {
    if let Some(sink) = sink() {
        let _ = catch_unwind(AssertUnwindSafe(|| sink.send(event)));
    }
}

pub(crate) fn next_generation() -> u64 {
    GENERATION.fetch_add(1, Ordering::Relaxed)
}

pub(crate) fn new_entry(level: Level, rect: Rect, scale: f32, monitor: Option<String>) -> Entry {
    Entry {
        state: WindowState {
            attached: false,
            pending: false,
            level,
            placement: crate::Placement::Keep,
            input: InputOptions::default(),
            rect,
            scale,
            monitor,
            icons: crate::Icons::Above,
        },
        generation: next_generation(),
        original: None,
        mode: None,
        parent: 0,
        shell_pid: 0,
        insert_after: 0,
        retries: 0,
        was_topmost: false,
        reconcile_posted: None,
    }
}

pub(crate) fn get(hwnd: isize) -> Option<Entry> {
    read().get(&hwnd).cloned()
}

pub(crate) fn with<R>(hwnd: isize, f: impl FnOnce(&Entry) -> R) -> Option<R> {
    read().get(&hwnd).map(f)
}

pub(crate) fn insert(hwnd: isize, entry: Entry) {
    write().insert(hwnd, entry);
}

/// Changes an entry in place and returns what `f` returns, under one write
/// lock: a check-and-set. `None` when there is no entry.
pub(crate) fn modify<R>(hwnd: isize, f: impl FnOnce(&mut Entry) -> R) -> Option<R> {
    write().get_mut(&hwnd).map(f)
}

pub(crate) fn update(hwnd: isize, f: impl FnOnce(&mut Entry)) -> bool {
    match write().get_mut(&hwnd) {
        Some(entry) => {
            f(entry);
            true
        }
        None => false,
    }
}

pub(crate) fn remove(hwnd: isize) -> Option<Entry> {
    write().remove(&hwnd)
}

pub(crate) fn remove_generation(hwnd: isize, generation: u64) -> Option<Entry> {
    let mut map = write();
    if map.get(&hwnd).map(|e| e.generation) == Some(generation) {
        map.remove(&hwnd)
    } else {
        None
    }
}

pub(crate) fn entries() -> Vec<(isize, Entry)> {
    read().iter().map(|(hwnd, e)| (*hwnd, e.clone())).collect()
}

pub(crate) fn state(hwnd: isize) -> Option<WindowState> {
    with(hwnd, |e| e.state.clone())
}
