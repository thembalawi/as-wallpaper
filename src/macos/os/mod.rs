//! Threads:
//! - main thread: `attach`, `detach`, `set_level` (else
//!   [`Error::WrongThread`]), every `NSWindow`, `NSScreen` and event-monitor
//!   call, and the setup `init` runs there or posts there;
//! - library queue (`queue.rs`): a serial background queue for the window-list
//!   scan, input routing and every call of the host's sink; it never touches
//!   an `NSWindow`;
//! - any thread: `set_placement` and `set_input` check, store and post the
//!   change to the main queue (applying it at once when called on the main
//!   thread); queries read the registry and caches.
//!
//! Events: `Attached` on attach, `Detached` on detach or when the host
//! closes the window, `Reattached` after a reconcile repaired a window or
//! the icons changed place, `Geometry` when a window's rect, scale or
//! display changed (displays reconfigured, wake, a new placement),
//! `Visibility` from the scan, `Input` while input is mirrored. `Lost` and
//! `ShellRestarted` are never sent: the wallpaper is a window of its own.
//!
//! `init` from a background thread finds the main queue serviced by the host's
//! run loop (Tauri and Electron run `NSApplication` on the main thread).

mod dump;
mod ffi;
mod input;
mod notify;
mod queue;
mod registry;
mod scan;
mod screens;
mod window;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use objc2::MainThreadMarker;

use crate::macos::coords;
use crate::types::*;

static SETUP: AtomicBool = AtomicBool::new(false);

fn setup(mtm: MainThreadMarker) {
    if SETUP.swap(true, Ordering::AcqRel) {
        return;
    }
    screens::refresh(mtm);
    notify::install(mtm);
    input::note_front();
    scan::start();
}

fn main_thread() -> Result<MainThreadMarker> {
    if !registry::running() {
        return Err(Error::NotInitialized);
    }
    let mtm = MainThreadMarker::new().ok_or(Error::WrongThread)?;
    setup(mtm);
    Ok(mtm)
}

pub(crate) fn init(sink: impl EventSink) -> Result<()> {
    registry::set_sink(Arc::new(sink));
    match MainThreadMarker::new() {
        Some(mtm) => setup(mtm),
        None => queue::on_main(setup),
    }
    Ok(())
}

pub(crate) fn attach(hwnd: isize, options: AttachOptions) -> Result<Attached> {
    let mtm = main_thread()?;
    window::attach(hwnd, options, mtm)
}

pub(crate) fn detach(hwnd: isize) -> Result<()> {
    let mtm = main_thread()?;
    window::detach(hwnd, mtm)
}

pub(crate) fn set_level(hwnd: isize, level: Level) -> Result<()> {
    let mtm = main_thread()?;
    window::set_level(hwnd, level, mtm)
}

fn apply_on_main(hwnd: isize) {
    match MainThreadMarker::new() {
        Some(mtm) => window::apply(hwnd, mtm),
        None => queue::on_main(move |mtm| window::apply(hwnd, mtm)),
    }
}

pub(crate) fn set_placement(hwnd: isize, placement: Placement) -> Result<()> {
    if !registry::running() {
        return Err(Error::NotInitialized);
    }
    let entry = registry::get(hwnd)
        .filter(|e| e.state.attached)
        .ok_or(Error::NotAttached)?;
    window::check_placement(&entry, &placement)?;
    registry::update(hwnd, |e| e.state.placement = placement);
    apply_on_main(hwnd);
    Ok(())
}

pub(crate) fn set_input(hwnd: isize, input: InputOptions) -> Result<()> {
    if !registry::running() {
        return Err(Error::NotInitialized);
    }
    if !registry::get(hwnd).is_some_and(|e| e.state.attached) {
        return Err(Error::NotAttached);
    }
    registry::update(hwnd, |e| e.state.input = input);
    apply_on_main(hwnd);
    Ok(())
}

pub(crate) fn state(hwnd: isize) -> Option<WindowState> {
    registry::state(hwnd)
}

pub(crate) fn visibility() -> Vec<MonitorVisibility> {
    scan::current()
}

pub(crate) fn monitors() -> Result<Vec<Monitor>> {
    if let Some(displays) = screens::cached() {
        return Ok(coords::monitors(&displays.screens));
    }
    let mtm = MainThreadMarker::new().ok_or(Error::NotInitialized)?;
    Ok(coords::monitors(&screens::refresh(mtm).screens))
}

pub(crate) fn capabilities() -> Capabilities {
    let icons = scan::icons_now();
    // Without Finder's desktop the window takes keys natively; mirrored
    // keys need the Accessibility permission.
    let keyboard = if icons == Icons::Absent || ffi::accessibility_trusted() {
        Keyboard::Available
    } else {
        Keyboard::NeedsPermission
    };
    Capabilities {
        supported: true,
        build: 0,
        mode: Some(DesktopMode::DesktopLevel),
        remote_session: false,
        icons,
        keyboard,
    }
}

pub(crate) fn dump_desktop() -> String {
    dump::dump()
}

pub(crate) fn repaint_desktop() -> Result<()> {
    Ok(())
}

pub(crate) fn desktop_icons_visible() -> Result<bool> {
    Ok(scan::icons_now() == Icons::Above)
}

pub(crate) fn set_desktop_icons_visible(_visible: bool) -> Result<()> {
    Err(Error::Unsupported(
        "the library does not toggle Finder's desktop icons",
    ))
}
