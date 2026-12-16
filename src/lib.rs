//! Turn any window into a desktop wallpaper: behind the icons, with input,
//! visibility events, levels and automatic recovery.
//!
//! Hosts pass a raw window handle as `isize`, so any framework works: Tauri,
//! Electron (through a native addon), winit, egui or a plain native window.
//!
//! ```no_run
//! use as_wallpaper::{AttachOptions, Event, Placement, MonitorSelector};
//!
//! as_wallpaper::init(|event: Event| println!("{event:?}")).unwrap();
//! # let hwnd: isize = 0;
//! // On the thread the table below names:
//! as_wallpaper::attach(hwnd, AttachOptions {
//!     placement: Placement::Monitor(MonitorSelector::Primary),
//!     ..Default::default()
//! }).unwrap();
//! ```
//!
//! # Handles and threads
//!
//! Every function and event names a window by the `hwnd: isize` the host
//! passes in:
//!
//! | OS | `hwnd` |
//! | --- | --- |
//! | Windows | the `HWND` |
//! | X11 | the client window's ID (XID), not the window manager's frame |
//! | macOS | an `NSWindow` or `NSView` pointer, checked by class; a view stands for its window |
//!
//! On Linux, [`init`] returns [`Error::Unsupported`] when no X display is
//! reachable, and a handle that is not an X window returns
//! [`Error::InvalidWindow`]. A host refuses a native Wayland raw window
//! handle itself, before it calls the library.
//!
//! Where each function may be called:
//!
//! | Function | Windows | X11 | macOS |
//! | --- | --- | --- | --- |
//! | [`init`] | any thread | any thread | the main thread, or any thread: it posts its setup to the main thread |
//! | [`attach`] | the thread that owns the window | any thread | the main thread |
//! | [`detach`] | the thread that owns the window | any thread | the main thread |
//! | [`set_level`] | the thread that owns the window | any thread | the main thread |
//! | [`set_placement`] | any thread | any thread | any thread: posts to the main queue, never waits on it |
//! | [`set_input`] | any thread | any thread | any thread: posts to the main queue, never waits on it |
//! | [`state`] | any thread | any thread | any thread |
//! | [`visibility`] | any thread | any thread | any thread |
//! | [`monitors`] | any thread | any thread | any thread: reads a cache the main thread refreshes on screen changes |
//! | [`capabilities`] | any thread | any thread | any thread |
//! | [`dump_desktop`] | any thread | any thread | any thread |
//! | [`repaint_desktop`] | any thread | any thread | any thread |
//! | [`desktop_icons_visible`] | any thread | any thread | any thread |
//! | [`set_desktop_icons_visible`] | any thread | any thread | any thread |
//!
//! [`Error::WrongThread`] covers exactly [`attach`], [`detach`] and
//! [`set_level`] called off the thread the table names.
//!
//! On X11 [`attach`], [`detach`], [`set_level`], [`set_placement`] and
//! [`set_input`] take the library's attach lock: each may first wait for a
//! repair the library is running (another client undid the attach, or a
//! window manager back from a stall shows a detached window late: at most
//! 1 s of waits plus X round trips) and for those calls made earlier on
//! other threads; then [`attach`] and [`detach`] make a round trip, after
//! which the X server has in practice handled a show or hide the host's
//! toolkit flushed before the call (one not flushed yet lands after it; a
//! host that needs certainty syncs its own connection first, with `XSync`
//! or `gdk_display_sync`), and wait for the window manager, at most 1 s per
//! wait and 3 s in all, plus round trips.
//! [`state`] and [`visibility`] never wait.
//!
//! On Windows the window must render with the GPU (a browser engine, Direct3D,
//! OpenGL): on Windows 11 24H2 and later, GDI-painted child windows of the
//! desktop are not shown.

#[cfg_attr(not(windows), allow(dead_code))]
mod geometry;
#[cfg_attr(not(windows), allow(dead_code))]
mod input;
mod types;
#[cfg_attr(not(windows), allow(dead_code))]
mod visibility;

pub use types::*;

#[cfg(windows)]
mod sys;

#[cfg(windows)]
pub use sys::api::*;

#[cfg(any(target_os = "linux", test))]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod linux;

#[cfg(target_os = "linux")]
pub use linux::api::*;

#[cfg(any(target_os = "macos", test))]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod macos;

#[cfg(target_os = "macos")]
pub use macos::api::*;

#[cfg(any(not(any(windows, target_os = "linux", target_os = "macos")), test))]
#[cfg_attr(test, allow(dead_code))]
mod unsupported;

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
pub use unsupported::*;

#[cfg(test)]
mod parity;
