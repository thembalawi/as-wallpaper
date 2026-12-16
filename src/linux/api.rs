#[cfg(target_os = "linux")]
use super::os as imp;
use crate::types::*;
#[cfg(not(target_os = "linux"))]
use crate::unsupported as imp;

/// Starts the library: connects to the X server and starts the library
/// thread. Call once per process before anything else; a later call
/// replaces the sink and keeps the running thread. The sink is called from
/// library threads and must not block. Any thread. Returns
/// [`Error::Unsupported`] when no X display is reachable.
pub fn init(sink: impl EventSink) -> Result<()> {
    imp::init(sink)
}

/// Puts the window behind the desktop icons: a managed window of type
/// `_NET_WM_WINDOW_TYPE_DESKTOP` on every workspace. [`Attached::icons`]
/// says where the desktop's icons are. Calling it again on an attached
/// window applies the new options. Any thread. `hwnd` is the client
/// window's XID, not the window manager's frame; a handle that is not an X
/// window, a child window or a frame returns [`Error::InvalidWindow`], a
/// window of another process [`Error::InvalidArgument`].
///
/// The `_NET_WM_STATE` it sets (sticky, skip taskbar and pager, below) are
/// those the window manager lists in `_NET_SUPPORTED`; `_NET_WM_DESKTOP`
/// all keeps the window on every workspace where sticky is not listed.
/// While attached, the library puts back what the window manager or
/// another client changes. When the window is changed back again and again
/// (its fixes ran out in two rounds in a row), it stops for that window and
/// sends [`Event::AttachFailed`] once; the window stays attached in
/// [`state`]. Calling `attach`, [`set_placement`] or [`set_level`] again, or
/// a new window manager, starts it over.
pub fn attach(hwnd: isize, options: AttachOptions) -> Result<Attached> {
    imp::attach(hwnd, options)
}

/// Restores the window as it was before [`attach`], then sends
/// [`Event::Detached`]. Any thread.
pub fn detach(hwnd: isize) -> Result<()> {
    imp::detach(hwnd)
}

/// Sets the z-order level: [`Level::Pinned`] is `_NET_WM_STATE_ABOVE` and
/// `_NET_WM_STATE_STICKY`; where the window manager does not list sticky in
/// `_NET_SUPPORTED`, the window goes on every workspace through
/// `_NET_WM_DESKTOP` instead, and back to its workspace on unpin. A state
/// the window manager does not list is not set. A level set on an attached
/// window takes effect on detach. Pinning a window of another process returns
/// [`Error::InvalidArgument`]. Any thread.
pub fn set_level(hwnd: isize, level: Level) -> Result<()> {
    imp::set_level(hwnd, level)
}

/// Moves an attached window; [`Event::Geometry`] follows when its rect
/// changed. Any thread.
pub fn set_placement(hwnd: isize, placement: Placement) -> Result<()> {
    imp::set_placement(hwnd, placement)
}

/// Changes which input an attached window receives. Any thread.
pub fn set_input(hwnd: isize, input: InputOptions) -> Result<()> {
    imp::set_input(hwnd, input)
}

/// What the library knows about a window. Any thread; never waits.
pub fn state(hwnd: isize) -> Option<WindowState> {
    imp::state(hwnd)
}

/// The last computed visibility per monitor. Any thread; never waits on
/// the library thread.
pub fn visibility() -> Vec<MonitorVisibility> {
    imp::visibility()
}

/// Every RandR monitor: primary first, then left to right. Any thread.
pub fn monitors() -> Result<Vec<Monitor>> {
    imp::monitors()
}

/// What this X server and desktop can do. Any thread.
pub fn capabilities() -> Capabilities {
    imp::capabilities()
}

/// A text dump of the window manager, the desktop windows, the managed
/// windows and the monitors. Any thread.
pub fn dump_desktop() -> String {
    imp::dump_desktop()
}

/// Clears what a detached or closed wallpaper left on the desktop. On X11
/// the server repaints uncovered areas itself: this returns `Ok`. Any
/// thread.
pub fn repaint_desktop() -> Result<()> {
    imp::repaint_desktop()
}

/// Whether the desktop icons are shown: XFCE (xfdesktop) only, other
/// desktops return [`Error::Unsupported`]. Any thread.
pub fn desktop_icons_visible() -> Result<bool> {
    imp::desktop_icons_visible()
}

/// Shows or hides the desktop icons: XFCE (xfdesktop) only, other desktops
/// return [`Error::Unsupported`]. Applies asynchronously. Any thread.
pub fn set_desktop_icons_visible(visible: bool) -> Result<()> {
    imp::set_desktop_icons_visible(visible)
}
