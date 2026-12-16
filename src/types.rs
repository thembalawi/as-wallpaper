//! Public types. Every host (Tauri, Electron, a native toolkit) maps these.

use std::fmt;

/// A rectangle in screen coordinates unless stated; on every OS `y` grows
/// downward.
///
/// - Windows: physical pixels, origin at the top-left of the primary monitor.
/// - X11: physical pixels, origin at the top-left of the root window.
/// - macOS: tao's convention, points times that display's backing scale,
///   origin at the top-left of the primary display.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub const fn right(&self) -> i32 {
        self.x.saturating_add(self.width)
    }

    pub const fn bottom(&self) -> i32 {
        self.y.saturating_add(self.height)
    }

    pub const fn contains(&self, point: Point) -> bool {
        point.x >= self.x && point.x < self.right() && point.y >= self.y && point.y < self.bottom()
    }
}

/// A point in the units of [`Rect`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

/// One display, as the OS reports it.
#[derive(Debug, Clone, PartialEq)]
pub struct Monitor {
    /// The display's name, stable across a session: the Windows device name
    /// (e.g. `\\.\DISPLAY1`), the RandR output name on X11 (e.g. `HDMI-1`), or
    /// the display UUID on macOS. [`MonitorSelector::Device`] matches it.
    pub device: String,
    pub primary: bool,
    /// Full monitor area, in the units of [`Rect`].
    pub rect: Rect,
    /// Area without the taskbar, panels, dock and menu bar.
    pub work_area: Rect,
    /// Physical pixels per logical pixel: DPI / 96 on Windows, `Xft.dpi` / 96
    /// on X11 (one value for every monitor), the backing scale factor on macOS.
    pub scale: f32,
}

/// Where an attached window goes.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Placement {
    /// Keep the window's current screen rect.
    #[default]
    Keep,
    /// Cover one monitor exactly.
    Monitor(MonitorSelector),
    /// Cover every monitor (the virtual screen).
    Span,
    /// An explicit screen rect in physical pixels.
    Rect(Rect),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MonitorSelector {
    Primary,
    /// Index into [`crate::monitors`].
    Index(usize),
    /// A [`Monitor::device`] name.
    Device(String),
    /// The monitor containing this screen point.
    Containing(Point),
}

/// Z-order behaviour of a window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Level {
    /// Ordinary window behaviour.
    #[default]
    Normal,
    /// Always on top, and stays visible through Show Desktop (Win+D on
    /// Windows).
    Pinned,
    /// Bottom of the z-order, stays visible through Show Desktop.
    /// Not implemented yet: returns [`Error::Unsupported`].
    Desktop,
}

/// Which input an attached window receives. [`Icons`] decides the path:
///
/// - mirrored, with [`Icons::Above`]: the icons' window takes the input, the
///   core watches it and sends what falls on the wallpaper as
///   [`Event::Input`], for the host to forward;
/// - native, with [`Icons::Covered`] or [`Icons::Absent`]: the window gets
///   input itself, as any window does, and no [`Event::Input`] is sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct InputOptions {
    /// Mouse moves, buttons and wheel while the desktop is under the cursor.
    /// On the native path, off makes the window ignore the pointer.
    pub mouse: bool,
    /// Keys while the wallpaper is engaged (after a click on it). On the
    /// native path, whether the window takes focus.
    pub keyboard: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AttachOptions {
    pub placement: Placement,
    pub input: InputOptions,
}

/// How the wallpaper sits on the desktop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum DesktopMode {
    /// Windows 11 24H2 and later: Progman holds the icons and a WorkerW child.
    Raised,
    /// Earlier Windows builds: a top-level WorkerW behind the icons.
    Classic,
    /// X11: a managed window of type
    /// `_NET_WM_WINDOW_TYPE_DESKTOP` on every workspace, stacked by the window
    /// manager with the desktop's icon window.
    DesktopType,
    /// macOS: the desktop window level (`kCGDesktopWindowLevel`) on every
    /// Space, below Finder's icons.
    DesktopLevel,
}

/// Where the desktop icons are relative to an attached wallpaper, which also
/// sets the input path.
///
/// The core owns input routing: a host forwards every [`Event::Input`] it
/// receives and never decides anything from this value.
///
/// - `Above`: the core mirrors the input meant for the wallpaper as
///   [`Event::Input`].
/// - `Covered` or `Absent`: the window is the topmost thing on the desktop
///   and gets input natively; [`InputOptions`] decide it (with `mouse` off
///   the window ignores the pointer, `keyboard` says whether it takes focus).
///
/// When the icons change while a window is attached (the desktop's icon
/// window appears or goes), [`Event::Reattached`] reports it; after that
/// event [`crate::state`] returns the current value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum Icons {
    /// The icons are drawn above the wallpaper, which shows behind them.
    Above,
    /// The desktop's icon window is opaque and the wallpaper covers it: the
    /// icons are hidden while the wallpaper is attached.
    Covered,
    /// No icons are drawn on this desktop.
    #[default]
    Absent,
}

/// Result of a successful attach.
#[derive(Debug, Clone, PartialEq)]
pub struct Attached {
    pub mode: DesktopMode,
    /// The window's screen rect after placement.
    pub rect: Rect,
    /// [`Monitor::scale`] of the monitor holding most of the window.
    pub scale: f32,
    /// [`Monitor::device`] of that monitor.
    pub monitor: Option<String>,
    /// True when the desktop layer was not ready; [`Event::Attached`] or
    /// [`Event::AttachFailed`] follows.
    pub pending: bool,
    /// Where the desktop icons are relative to the window.
    pub icons: Icons,
}

/// What the registry knows about a window.
#[derive(Debug, Clone, PartialEq)]
pub struct WindowState {
    pub attached: bool,
    pub pending: bool,
    pub level: Level,
    pub placement: Placement,
    pub input: InputOptions,
    pub rect: Rect,
    pub scale: f32,
    pub monitor: Option<String>,
    /// Where the desktop icons are relative to the window.
    pub icons: Icons,
}

/// Why a wallpaper is not visible, per monitor. A set of flags.
#[derive(Clone, Copy, PartialEq, Eq, Default, Hash)]
pub struct Reasons(pub u32);

impl Reasons {
    pub const NONE: Reasons = Reasons(0);
    /// A fullscreen app, game or presentation is running.
    pub const FULLSCREEN: Reasons = Reasons(1 << 0);
    /// A window is maximised on, or covers 95% of, the monitor's work area.
    pub const COVERED: Reasons = Reasons(1 << 1);
    /// The session is locked.
    pub const LOCKED: Reasons = Reasons(1 << 2);
    /// The display is off.
    pub const DISPLAY_OFF: Reasons = Reasons(1 << 3);
    /// Running on battery.
    pub const ON_BATTERY: Reasons = Reasons(1 << 4);
    /// Battery saver is on.
    pub const BATTERY_SAVER: Reasons = Reasons(1 << 5);
    /// A remote desktop session.
    pub const REMOTE_SESSION: Reasons = Reasons(1 << 6);

    pub const ALL: [(Reasons, &'static str); 7] = [
        (Reasons::FULLSCREEN, "fullscreen"),
        (Reasons::COVERED, "covered"),
        (Reasons::LOCKED, "locked"),
        (Reasons::DISPLAY_OFF, "displayOff"),
        (Reasons::ON_BATTERY, "onBattery"),
        (Reasons::BATTERY_SAVER, "batterySaver"),
        (Reasons::REMOTE_SESSION, "remoteSession"),
    ];

    pub const fn contains(self, other: Reasons) -> bool {
        self.0 & other.0 == other.0
    }

    pub const fn union(self, other: Reasons) -> Reasons {
        Reasons(self.0 | other.0)
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Names of the set flags, e.g. `["covered", "onBattery"]`.
    pub fn names(self) -> Vec<&'static str> {
        Reasons::ALL
            .iter()
            .filter(|(flag, _)| self.contains(*flag))
            .map(|(_, name)| *name)
            .collect()
    }
}

impl fmt::Debug for Reasons {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.names()).finish()
    }
}

/// Wallpaper visibility on one monitor.
#[derive(Debug, Clone, PartialEq)]
pub struct MonitorVisibility {
    pub monitor: String,
    /// Attached windows on this monitor.
    pub hwnds: Vec<isize>,
    /// True when nothing hides the desktop on this monitor.
    pub visible: bool,
    pub reasons: Reasons,
}

/// What triggered a recovery.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Cause {
    ShellRestarted,
    LayerRebuilt,
    Unlocked,
    Resumed,
    DisplayChanged,
    Verification,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum MouseButton {
    Left,
    Right,
    Middle,
    Back,
    Forward,
}

/// Modifier keys held during an input event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Modifiers {
    pub shift: bool,
    pub control: bool,
    pub alt: bool,
    pub meta: bool,
}

/// Input for an attached window. `x`/`y` are client coordinates in physical
/// pixels; divide by the window's scale for CSS pixels.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum InputEvent {
    MouseMove {
        x: i32,
        y: i32,
        modifiers: Modifiers,
    },
    MouseDown {
        x: i32,
        y: i32,
        button: MouseButton,
        click_count: u32,
        modifiers: Modifiers,
    },
    MouseUp {
        x: i32,
        y: i32,
        button: MouseButton,
        click_count: u32,
        modifiers: Modifiers,
    },
    /// Deltas in wheel units: 120 = one notch; positive `delta_y` is away from the user.
    Wheel {
        x: i32,
        y: i32,
        delta_x: i32,
        delta_y: i32,
        modifiers: Modifiers,
    },
    /// The cursor left the window (or the desktop stopped being under it).
    MouseLeave,
    /// A key, in Windows terms on every OS: other systems map their key codes
    /// to these.
    Key {
        /// Windows virtual-key code.
        vk: u32,
        /// PC set-1 scan code, plus `0xE000` for an extended (E0) key.
        scan: u32,
        down: bool,
        repeat: bool,
        /// Characters the key produces with the current layout, if any.
        text: Option<String>,
        modifiers: Modifiers,
    },
}

/// Events a host receives through its [`EventSink`].
///
/// Every `hwnd` is the handle the host passed in, as `isize`: a Windows
/// `HWND`, an X11 client window ID (XID), or a macOS `NSWindow` or `NSView`
/// pointer. See
/// [handles and threads](crate#handles-and-threads).
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum Event {
    Attached {
        hwnd: isize,
        info: Attached,
    },
    /// An attach that was pending failed, or the library stopped keeping an
    /// attached window as attached because something kept undoing it.
    /// `dump` is [`crate::dump_desktop`] at that moment. The window may stay
    /// attached in its last state after this event ([`crate::state`] says
    /// whether it is); the library stops repairing it until a call to
    /// [`crate::attach`], [`crate::set_placement`] or [`crate::set_level`]
    /// for it succeeds, or a new window manager takes over.
    AttachFailed {
        hwnd: isize,
        error: Error,
        dump: String,
    },
    /// The library restored an attached window after `cause`, or the
    /// desktop icons changed place relative to it: [`crate::state`] then
    /// returns the current [`Icons`]. A host may receive more than one
    /// `Reattached` for one shell or desktop-manager restart; each matches
    /// [`crate::state`] at the moment it is sent. A repair the host undoes on
    /// every check may stop being reported after a few in a row, while it is
    /// still made.
    Reattached {
        hwnd: isize,
        cause: Cause,
    },
    /// The window is no longer managed: [`crate::detach`] ran, or the host
    /// destroyed an attached or pending window itself. Either way the desktop
    /// is repainted before this event, so nothing of the window stays drawn.
    ///
    /// On X11, a window manager stalled past [`crate::detach`] shows the
    /// window later, and the library then puts back its rect and states from
    /// before the attach. A move, a resize or a maximise the host asks for
    /// while the window manager is still stalled may be undone then, and so
    /// may one it asks for in the few milliseconds after the window manager
    /// shows the window again, until the library has put it back; what it
    /// asks for after that stays. The same holds for about a second after a
    /// `detach` that left the window hidden, for a show the host sent just
    /// before it that a busy window manager acts on only after `detach`
    /// returned; a maximise, a fullscreen, or a move to exactly the attached
    /// rect, that the host asks for and shows in that second may be taken for
    /// the window manager's and undone, with every state the window was not
    /// restored with. A hide the host's toolkit sends while `detach` runs may
    /// be undone too: the window is shown, and the host can hide it again.
    Detached {
        hwnd: isize,
    },
    /// The desktop layer went away and took the attached window with it (a
    /// child of the desktop is destroyed with its parent): `ShellRestarted`
    /// when explorer's process changed, `LayerRebuilt` when explorer rebuilt
    /// the layer. Recreate the window and attach again. Sent where the
    /// wallpaper is a child of the desktop layer, as on Windows; where it is
    /// a window of its own, it survives and [`Event::Reattached`] follows.
    Lost {
        hwnd: isize,
        cause: Cause,
    },
    /// Placement or scale changed (display change, DPI change, recovery).
    Geometry {
        hwnd: isize,
        rect: Rect,
        scale: f32,
        monitor: Option<String>,
    },
    Visibility(MonitorVisibility),
    /// Input for an attached window, mirrored by the core while the icons
    /// are [`Icons::Above`] it. Forward every one to the window's renderer.
    Input {
        hwnd: isize,
        event: InputEvent,
    },
    /// The Windows shell (explorer) restarted. `crash_loop` is true on a
    /// second restart within 30 s; automatic recovery then stops.
    ShellRestarted {
        crash_loop: bool,
    },
}

/// Receives events. It runs on a thread of the library, or, on Windows and
/// X11, for some events inside the call that caused them (as
/// [`Event::Detached`] from [`crate::detach`], before it returns); on macOS
/// every event comes from the library's own queue, possibly after that call
/// returned. It must return quickly and never block.
///
/// On X11, an event the library's thread decided about a window (such as
/// [`Event::Geometry`] or [`Event::AttachFailed`]) can still arrive after
/// the [`Event::Detached`] of a [`crate::detach`] that another thread ran
/// meanwhile: drop events about a window after its `Detached`. While that
/// thread repairs a window (another client undid the attach, or a window
/// manager back from a stall shows a detached window late), its other
/// events wait: up to about 1 s, plus X round trips; and while it waits its
/// turn behind host calls made before on other threads, up to 3 s of waits
/// each, plus round trips. Mirrored [`Event::Input`] keeps the place and
/// the timing it happened with.
///
/// It may call back into the library on every system. Each function then
/// follows its thread rule ([handles and threads](crate#handles-and-threads)):
/// where the sink runs off the window's thread (Windows) or off the main
/// thread (macOS), [`crate::attach`], [`crate::detach`] and
/// [`crate::set_level`] return [`Error::WrongThread`], so hand those calls to
/// that thread.
pub trait EventSink: Send + Sync + 'static {
    fn send(&self, event: Event);
}

impl<F> EventSink for F
where
    F: Fn(Event) + Send + Sync + 'static,
{
    fn send(&self, event: Event) {
        self(event)
    }
}

/// What this machine and desktop can do. Fields may be added: outside this
/// crate, start from [`Default`] and set fields.
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct Capabilities {
    /// True when a window can be attached on this desktop now.
    pub supported: bool,
    /// The Windows build number, e.g. 26100; 0 on other systems.
    pub build: u32,
    /// How [`crate::attach`] places a window on this desktop:
    /// [`DesktopMode::Raised`] or [`DesktopMode::Classic`] on Windows,
    /// [`DesktopMode::DesktopType`] on X11, [`DesktopMode::DesktopLevel`] on
    /// macOS; `None` when no desktop layer was found.
    pub mode: Option<DesktopMode>,
    pub remote_session: bool,
    /// Where the desktop icons are relative to an attached wallpaper.
    pub icons: Icons,
    /// Whether keys can reach an attached wallpaper, so
    /// [`InputOptions::keyboard`] has an effect.
    pub keyboard: Keyboard,
}

/// Whether keys can reach an attached wallpaper.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum Keyboard {
    /// Keys reach the wallpaper.
    Available,
    /// Keys need a permission the user has not granted yet: Accessibility on
    /// macOS.
    NeedsPermission,
    /// Keys cannot reach the wallpaper on this desktop.
    #[default]
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// The call cannot work here: it is not implemented, or the system,
    /// desktop or session lacks what it needs (on Linux, no reachable X
    /// display, for example).
    Unsupported(&'static str),
    /// [`crate::init`] has not been called.
    NotInitialized,
    /// Returned only by [`crate::attach`], [`crate::detach`] and
    /// [`crate::set_level`] off the thread they need: the thread that owns
    /// the window on Windows, the main thread on macOS (never on X11). See
    /// [handles and threads](crate#handles-and-threads).
    WrongThread,
    /// The handle is not a live window; on X11, not the ID of an existing X
    /// window.
    InvalidWindow,
    /// An argument cannot be used, e.g. a zero-size rect or a minimised window.
    InvalidArgument(&'static str),
    /// The window is not attached.
    NotAttached,
    /// No monitor matches the selector.
    MonitorNotFound,
    /// The desktop layer could not be found.
    DesktopNotFound,
    /// An OS call failed: `call` names it, `code` is the error it returned.
    Os { call: &'static str, code: i32 },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Unsupported(what) => write!(f, "not supported: {what}"),
            Error::NotInitialized => {
                f.write_str("as-wallpaper is not initialised: call init first")
            }
            Error::WrongThread => {
                f.write_str("must be called on the window's thread (the main thread on macOS)")
            }
            Error::InvalidWindow => f.write_str("the handle is not a live window"),
            Error::InvalidArgument(what) => write!(f, "invalid argument: {what}"),
            Error::NotAttached => f.write_str("the window is not attached"),
            Error::MonitorNotFound => f.write_str("no monitor matches the selector"),
            Error::DesktopNotFound => f.write_str("the desktop layer was not found"),
            Error::Os { call, code } => write!(f, "{call} failed with {code:#010x}"),
        }
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_capabilities_promise_nothing() {
        let caps = Capabilities::default();
        assert!(!caps.supported && !caps.remote_session);
        assert_eq!(
            (caps.build, caps.mode, caps.icons, caps.keyboard),
            (0, None, Icons::Absent, Keyboard::Unavailable)
        );
    }
}
