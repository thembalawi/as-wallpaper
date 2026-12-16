mod attach;
mod conn;
mod desk;
mod dump;
mod icons;
mod input;
mod monitors;
mod owner;
mod registry;
mod scan;

use std::sync::Arc;

use crate::types::*;

pub(crate) fn init(sink: impl EventSink) -> Result<()> {
    let x = conn::get()?;
    registry::set_sink(Arc::new(sink));
    owner::start(x)
}

pub(crate) fn attach(hwnd: isize, options: AttachOptions) -> Result<Attached> {
    attach::attach(hwnd, options)
}

pub(crate) fn detach(hwnd: isize) -> Result<()> {
    attach::detach(hwnd)
}

pub(crate) fn set_level(hwnd: isize, level: Level) -> Result<()> {
    attach::set_level(hwnd, level)
}

pub(crate) fn set_placement(hwnd: isize, placement: Placement) -> Result<()> {
    attach::set_placement(hwnd, placement)
}

pub(crate) fn set_input(hwnd: isize, input: InputOptions) -> Result<()> {
    attach::set_input(hwnd, input)
}

pub(crate) fn state(hwnd: isize) -> Option<WindowState> {
    registry::state(hwnd)
}

pub(crate) fn visibility() -> Vec<MonitorVisibility> {
    scan::current()
}

pub(crate) fn monitors() -> Result<Vec<Monitor>> {
    let x = conn::get()?;
    Ok(monitors::read(&x))
}

pub(crate) fn capabilities() -> Capabilities {
    let Ok(x) = conn::get() else {
        return Capabilities::default();
    };
    let supported = x.wm_supports_desktop();
    let icons = if supported {
        crate::linux::plan::plan(desk::read(&x, &registry::ids()).kind()).icons
    } else {
        Icons::Absent
    };
    Capabilities {
        supported,
        build: 0,
        mode: supported.then_some(DesktopMode::DesktopType),
        remote_session: x.remote,
        icons,
        keyboard: Keyboard::Available,
    }
}

pub(crate) fn dump_desktop() -> String {
    dump::dump()
}

/// The X server repaints what a window uncovered (its own background or
/// an expose to the window below): nothing to do.
pub(crate) fn repaint_desktop() -> Result<()> {
    Ok(())
}

pub(crate) fn desktop_icons_visible() -> Result<bool> {
    icons::visible()
}

pub(crate) fn set_desktop_icons_visible(visible: bool) -> Result<()> {
    icons::set_visible(visible)
}
