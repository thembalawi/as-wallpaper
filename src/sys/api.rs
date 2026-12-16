use std::sync::Arc;

use windows::Win32::UI::WindowsAndMessaging::{
    SetWindowPos, HWND_NOTOPMOST, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    WS_EX_TOPMOST,
};

use super::{agent, desktop, dump, owner, registry, scan, shell, win};
use crate::geometry;
use crate::types::*;

/// Starts the library: its thread and the event sink. Call once per
/// process before anything else; a later call replaces the sink and keeps
/// the running thread. The sink is called from library threads and must not
/// block. Any thread on Windows; other systems: see [threads](crate#handles-and-threads).
pub fn init(sink: impl EventSink) -> Result<()> {
    registry::set_sink(Arc::new(sink));
    owner::start()
}

fn on_window_thread(hwnd: isize) -> Result<()> {
    if !owner::running() {
        return Err(Error::NotInitialized);
    }
    if !win::is_window(hwnd) {
        return Err(Error::InvalidWindow);
    }
    if win::thread_of(hwnd).0 != win::current_thread() {
        return Err(Error::WrongThread);
    }
    Ok(())
}

/// Puts the window behind the desktop icons. When the desktop layer is not
/// ready yet, returns `pending: true` and [`Event::Attached`] or
/// [`Event::AttachFailed`] follows. Calling it again on an attached window
/// applies the new options. Must run on the thread that owns `hwnd`, else
/// [`Error::WrongThread`]; other systems: see [threads](crate#handles-and-threads).
pub fn attach(hwnd: isize, options: AttachOptions) -> Result<Attached> {
    on_window_thread(hwnd)?;
    desktop::attach(hwnd, options.placement, options.input)
}

/// Restores the window exactly as it was before [`attach`]. Must run on the
/// thread that owns `hwnd`, else [`Error::WrongThread`]; other systems: see
/// [threads](crate#handles-and-threads).
pub fn detach(hwnd: isize) -> Result<()> {
    on_window_thread(hwnd)?;
    desktop::detach(hwnd)
}

/// Sets the z-order level. A level applies while the window is not
/// attached; set on an attached window it takes effect on detach. Must run
/// on the thread that owns `hwnd`, else [`Error::WrongThread`]; other
/// systems: see [threads](crate#handles-and-threads).
pub fn set_level(hwnd: isize, level: Level) -> Result<()> {
    on_window_thread(hwnd)?;
    let topmost = |insert| unsafe {
        SetWindowPos(
            win::hwnd(hwnd),
            Some(insert),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        )
        .map_err(|e| win::os("SetWindowPos", e))
    };
    match level {
        Level::Desktop => Err(Error::Unsupported("Level::Desktop is not implemented yet")),
        Level::Pinned => {
            let previous = registry::get(hwnd);
            let attached = match &previous {
                Some(entry) => {
                    if entry.state.level != Level::Pinned {
                        let was_topmost = win::ex_style(hwnd) & WS_EX_TOPMOST.0 != 0;
                        registry::update(hwnd, |e| {
                            e.state.level = Level::Pinned;
                            if !e.state.attached {
                                e.was_topmost = was_topmost;
                            }
                        });
                    }
                    entry.state.attached || entry.state.pending
                }
                None => {
                    let _dpi = win::DpiScope::new();
                    let rect = win::client_rect(hwnd);
                    let (scale, monitor) = desktop::monitor_info(&win::monitors(), rect);
                    let mut entry = registry::new_entry(Level::Pinned, rect, scale, monitor);
                    entry.was_topmost = win::ex_style(hwnd) & WS_EX_TOPMOST.0 != 0;
                    registry::insert(hwnd, entry);
                    if let Err(error) = agent::install(hwnd) {
                        registry::remove(hwnd);
                        return Err(error);
                    }
                    false
                }
            };
            if !attached {
                if let Err(error) = topmost(HWND_TOPMOST) {
                    match previous {
                        Some(before) => {
                            registry::update(hwnd, |e| {
                                e.state.level = before.state.level;
                                e.was_topmost = before.was_topmost;
                            });
                        }
                        None => {
                            registry::remove(hwnd);
                            agent::remove(hwnd);
                        }
                    }
                    return Err(error);
                }
            }
            Ok(())
        }
        Level::Normal => {
            let Some(entry) = registry::get(hwnd) else {
                return Ok(());
            };
            let busy = entry.state.attached || entry.state.pending;
            registry::update(hwnd, |e| e.state.level = Level::Normal);
            if !busy {
                if desktop::unpin_clears_topmost(entry.state.level, entry.was_topmost) {
                    if let Err(error) = topmost(HWND_NOTOPMOST) {
                        registry::update(hwnd, |e| e.state.level = entry.state.level);
                        return Err(error);
                    }
                }
                desktop::release(hwnd);
            }
            Ok(())
        }
    }
}

/// Moves an attached window. Any thread on every system; see
/// [threads](crate#handles-and-threads). On Windows, on the window's own
/// thread it applies at once; otherwise the window applies it when it next
/// pumps messages and [`Event::Geometry`] follows.
pub fn set_placement(hwnd: isize, placement: Placement) -> Result<()> {
    if !owner::running() {
        return Err(Error::NotInitialized);
    }
    let Some(entry) = registry::get(hwnd).filter(|e| e.state.attached || e.state.pending) else {
        return Err(if win::is_window(hwnd) {
            Error::NotAttached
        } else {
            Error::InvalidWindow
        });
    };
    if let Some(original) = entry.original {
        geometry::target(&placement, &win::monitors(), original.client)?;
    }
    registry::update(hwnd, |e| e.state.placement = placement);
    if entry.state.attached {
        if win::thread_of(hwnd).0 == win::current_thread() {
            desktop::reconcile(hwnd, None);
        } else {
            owner::post_reconcile(hwnd, agent::APPLY);
        }
    }
    Ok(())
}

/// Changes which input an attached window receives. Any thread on every
/// system; see [threads](crate#handles-and-threads).
pub fn set_input(hwnd: isize, input: InputOptions) -> Result<()> {
    if !owner::running() {
        return Err(Error::NotInitialized);
    }
    let attached = registry::with(hwnd, |e| e.state.attached || e.state.pending).unwrap_or(false);
    if !attached {
        return Err(if win::is_window(hwnd) {
            Error::NotAttached
        } else {
            Error::InvalidWindow
        });
    }
    registry::update(hwnd, |e| e.state.input = input);
    owner::send(owner::Command::Refresh);
    Ok(())
}

/// What the library knows about a window, or `None` if it manages nothing
/// for it. Any thread on every system; never waits.
pub fn state(hwnd: isize) -> Option<WindowState> {
    registry::state(hwnd)
}

/// The last computed visibility per monitor. Any thread on every system;
/// never waits.
pub fn visibility() -> Vec<MonitorVisibility> {
    scan::current()
}

/// Every display, in the units of [`Rect`]: primary first, then left to
/// right. [`MonitorSelector::Index`] indexes this list. Any thread on every
/// system; see [threads](crate#handles-and-threads).
pub fn monitors() -> Result<Vec<Monitor>> {
    Ok(win::monitors())
}

/// What this machine and desktop can do. Any thread on every system.
pub fn capabilities() -> Capabilities {
    let mode = desktop::current_layer().map(|l| l.mode);
    Capabilities {
        supported: mode.is_some(),
        build: win::build(),
        mode,
        remote_session: win::remote_session(),
        icons: Icons::Above,
        keyboard: Keyboard::Available,
    }
}

/// A text dump of the desktop layer, the managed windows and the monitors.
/// Any thread on every system.
pub fn dump_desktop() -> String {
    dump::dump()
}

/// Clears what a detached or closed wallpaper left on the desktop. Any
/// thread on every system.
pub fn repaint_desktop() -> Result<()> {
    shell::repaint()
}

/// Whether the desktop icons are shown. Any thread on every system.
pub fn desktop_icons_visible() -> Result<bool> {
    shell::icons_visible()
}

/// Shows or hides the desktop icons. Applies asynchronously: explorer
/// handles the request when it next pumps messages. Any thread on every
/// system.
pub fn set_desktop_icons_visible(visible: bool) -> Result<()> {
    shell::set_icons_visible(visible)
}
