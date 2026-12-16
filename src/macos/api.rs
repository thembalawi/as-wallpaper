#[cfg(target_os = "macos")]
use super::os as imp;
#[cfg(not(target_os = "macos"))]
use crate::unsupported as imp;

use crate::types::*;

/// Starts the library and sets the event sink. On the main thread it sets
/// up at once; on any other thread it posts its setup to the main thread.
/// A later call replaces the sink. The sink is called from a library queue
/// and must not block.
pub fn init(sink: impl EventSink) -> Result<()> {
    imp::init(sink)
}

/// Puts the window behind the desktop icons: the desktop window level on
/// every Space, borderless, covering its placement. `pending` is always
/// false and [`Event::Attached`] follows at once. Calling it again on an
/// attached window applies the new options. Main thread only, else
/// [`Error::WrongThread`].
pub fn attach(hwnd: isize, options: AttachOptions) -> Result<Attached> {
    imp::attach(hwnd, options)
}

/// Restores the window as it was before [`attach`]; [`Event::Detached`]
/// follows. Main thread only, else [`Error::WrongThread`].
pub fn detach(hwnd: isize) -> Result<()> {
    imp::detach(hwnd)
}

/// Sets the window's level: [`Level::Pinned`] floats it on every Space and
/// through Show Desktop. A level set on an attached window takes effect on
/// detach. [`Level::Desktop`] returns [`Error::Unsupported`]. Main thread
/// only, else [`Error::WrongThread`].
pub fn set_level(hwnd: isize, level: Level) -> Result<()> {
    imp::set_level(hwnd, level)
}

/// Moves an attached window. Any thread: checks the placement against the
/// displays, posts the move to the main queue and returns without waiting
/// on it; [`Event::Geometry`] follows when the rect changes.
/// [`Placement::Span`] returns [`Error::Unsupported`] while "Displays have
/// separate Spaces" is on with more than one display.
pub fn set_placement(hwnd: isize, placement: Placement) -> Result<()> {
    imp::set_placement(hwnd, placement)
}

/// Changes which input an attached window receives. Any thread: posts the
/// change to the main queue and returns without waiting on it.
pub fn set_input(hwnd: isize, input: InputOptions) -> Result<()> {
    imp::set_input(hwnd, input)
}

/// What the library knows about a window. Any thread; never waits.
pub fn state(hwnd: isize) -> Option<WindowState> {
    imp::state(hwnd)
}

/// The last computed visibility per monitor. Any thread; never waits.
pub fn visibility() -> Vec<MonitorVisibility> {
    imp::visibility()
}

/// Every display, in the units of [`Rect`]: primary first, then left to
/// right; [`Monitor::device`] is the display UUID. Any thread: reads a
/// cache the main thread refreshes on screen-change notifications, and
/// returns [`Error::NotInitialized`] off the main thread before the first
/// refresh.
pub fn monitors() -> Result<Vec<Monitor>> {
    imp::monitors()
}

/// What this machine and desktop can do; `mode` is
/// [`DesktopMode::DesktopLevel`], `keyboard` is
/// [`Keyboard::NeedsPermission`] until the process has the Accessibility
/// permission. Any thread.
pub fn capabilities() -> Capabilities {
    imp::capabilities()
}

/// A text dump of the system, the displays, the desktop-layer windows and
/// the managed windows. Any thread.
pub fn dump_desktop() -> String {
    imp::dump_desktop()
}

/// Does nothing and returns `Ok`: a closed or detached window leaves nothing
/// drawn on the macOS desktop. Any thread.
pub fn repaint_desktop() -> Result<()> {
    imp::repaint_desktop()
}

/// Whether Finder draws the desktop icons. Any thread.
pub fn desktop_icons_visible() -> Result<bool> {
    imp::desktop_icons_visible()
}

/// Returns [`Error::Unsupported`]: the library does not toggle Finder's
/// desktop. Any thread.
pub fn set_desktop_icons_visible(visible: bool) -> Result<()> {
    imp::set_desktop_icons_visible(visible)
}
