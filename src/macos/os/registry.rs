//! No static holds an `NSWindow`: windows are stored as their pointer value
//! and looked up again on the main thread before use.
//!
//! Every event is sent from the library queue: that keeps their order and never
//! runs the host's sink on the main thread, so a sink that locks something the
//! main thread holds cannot deadlock it.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, RwLock};

use super::queue;
use crate::macos::coords::RectF;
use crate::macos::plan::{Look, Streak};
use crate::{Event, EventSink, Icons, InputOptions, Level, Placement, Rect, WindowState};

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Entry {
    pub state: WindowState,
    /// The `NSWindow` pointer (the host's handle may be its view).
    pub window: isize,
    pub listed: bool,
    pub number: i64,
    pub original: Option<Look>,
    /// The content rect before attach in Quartz points:
    /// [`Placement::Keep`] keeps it.
    pub keep: RectF,
    pub frame: RectF,
    pub pin_original: Option<(i64, u64)>,
    pub streak: Option<Streak>,
}

impl Entry {
    pub(crate) fn new(window: isize, listed: bool, number: i64) -> Self {
        Entry {
            state: WindowState {
                attached: false,
                pending: false,
                level: Level::Normal,
                placement: Placement::Keep,
                input: InputOptions::default(),
                rect: Rect::default(),
                scale: 1.0,
                monitor: None,
                icons: Icons::Absent,
            },
            window,
            listed,
            number,
            original: None,
            keep: RectF::default(),
            frame: RectF::default(),
            pin_original: None,
            streak: None,
        }
    }
}

static WINDOWS: LazyLock<RwLock<HashMap<isize, Entry>>> = LazyLock::new(Default::default);
static SINK: RwLock<Option<Arc<dyn EventSink>>> = RwLock::new(None);
static RUNNING: AtomicBool = AtomicBool::new(false);

fn read() -> std::sync::RwLockReadGuard<'static, HashMap<isize, Entry>> {
    WINDOWS.read().unwrap_or_else(|e| e.into_inner())
}

fn write() -> std::sync::RwLockWriteGuard<'static, HashMap<isize, Entry>> {
    WINDOWS.write().unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn running() -> bool {
    RUNNING.load(Ordering::Acquire)
}

pub(crate) fn set_sink(sink: Arc<dyn EventSink>) {
    *SINK.write().unwrap_or_else(|e| e.into_inner()) = Some(sink);
    RUNNING.store(true, Ordering::Release);
}

fn sink() -> Option<Arc<dyn EventSink>> {
    SINK.read().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Sends an event from the library queue: call it there.
pub(crate) fn send(event: Event) {
    if let Some(sink) = sink() {
        queue::guarded(|| sink.send(event));
    }
}

/// Sends an event from any thread: posts it to the library queue.
pub(crate) fn emit(event: Event) {
    queue::on_owner(move || send(event));
}

pub(crate) fn get(hwnd: isize) -> Option<Entry> {
    read().get(&hwnd).cloned()
}

pub(crate) fn insert(hwnd: isize, entry: Entry) {
    write().insert(hwnd, entry);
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

pub(crate) fn entries() -> Vec<(isize, Entry)> {
    read().iter().map(|(hwnd, e)| (*hwnd, e.clone())).collect()
}

pub(crate) fn state(hwnd: isize) -> Option<WindowState> {
    read().get(&hwnd).map(|e| e.state.clone())
}

pub(crate) fn any_attached() -> bool {
    read().values().any(|e| e.state.attached)
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Attached {
    pub hwnd: isize,
    pub number: i64,
    pub frame: RectF,
    pub scale: f32,
    pub rect: Rect,
    pub input: InputOptions,
    pub icons: Icons,
}

pub(crate) fn attached() -> Vec<Attached> {
    read()
        .iter()
        .filter(|(_, e)| e.state.attached)
        .map(|(hwnd, e)| Attached {
            hwnd: *hwnd,
            number: e.number,
            frame: e.frame,
            scale: e.state.scale,
            rect: e.state.rect,
            input: e.state.input,
            icons: e.state.icons,
        })
        .collect()
}
