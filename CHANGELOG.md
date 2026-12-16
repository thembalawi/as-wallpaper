# Changelog

All notable changes to as-wallpaper are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com); versions follow
[SemVer](https://semver.org).

The release workflow creates a GitHub Release for each version it publishes; a
version published by hand is tagged by hand.

## 1.0.0 - 2026-12-16

First release.

- Turns any window into a desktop wallpaper behind the icons: `attach` takes the window handle as `isize` from Tauri, Electron, winit or plain Win32, and `detach` gives the window back.
- Placement on one monitor, every monitor or a rect, refitted when resolution, scale or monitor layout changes.
- Levels: a window that is not attached can be pinned on top and stays visible through Show Desktop.
- Mouse and keyboard input as `Event::Input`, for the host to forward to its renderer; keys arrive only after a click on the wallpaper, and desktop shortcuts still reach explorer.
- Visibility events per monitor when the desktop is covered or shown again.
- Recovery: when the desktop layer takes the window with it (explorer restarts), `Event::Lost` tells the host to attach a new window, and the desktop is repainted when an attached window closes.
- Works on the raised desktop, where Progman holds the icons, as well as the classic one; `dump_desktop()` prints the desktop layer for bug reports.
- Desktop modes: `DesktopMode::Raised` and `Classic` (Progman and WorkerW layouts), `DesktopType` (a desktop-type window on every X11 workspace) and `DesktopLevel` (the desktop window level on every macOS Space, below Finder's icons). `capabilities()` reports the mode, and the build number where there is one.
- Window handles: the `HWND`, an X11 client window ID (a handle that is not an X window returns `Error::InvalidWindow`), or an `NSWindow` or `NSView` pointer on macOS.
- Threads: `attach`, `detach` and `set_level` run on the thread that owns the window (Windows), the main thread (macOS) or any thread (X11), and return `Error::WrongThread` off it. The crate docs hold the table for every function.
- `Icons` (`Above`, `Covered`, `Absent`) in `Attached`, `WindowState` and `Capabilities` says where the icons sit against the wallpaper. The core routes input by it: a host forwards every `Event::Input` and never decides from `Icons`. `Event::Reattached` follows a change.
- `Capabilities::keyboard` (`Keyboard::Available`, `NeedsPermission`, `Unavailable`) says whether keys can reach the wallpaper; on macOS they need the Accessibility permission.
- X11: the window needs an X11 handle, which a host that runs on XWayland has. `attach`, `detach`, `set_level`, `set_placement` and `set_input` may wait for a running repair, about 1 s plus X round trips, and `attach` and `detach` wait for the window manager, up to 3 s in all; `state` and `visibility` never wait.
- Mirrored input on every desktop where the icons sit above the wallpaper: the core sends `Event::Input`; where the wallpaper covers the icons, the window takes input itself.
- Units: `Rect`, `Point` and `Monitor` use physical pixels with the origin at the primary monitor's top-left (`DesktopMode::Raised`, `Classic`) or the root window's top-left (`DesktopType`), and points times each display's backing scale with the origin at the primary display's top-left (`DesktopLevel`).
- `Capabilities` is `#[non_exhaustive]`: start from `Default` and set fields.
- `Event::Reattached` reports a repair or a change of `Icons`, after which `state()` is current; `Event::AttachFailed` reports a pending attach that failed or a window the library stopped keeping because something kept undoing it, with `dump_desktop()` text. After a window's `Event::Detached`, drop events about it.
- The sink may call back into the library: each function follows its thread rule, so `attach`, `detach` and `set_level` return `Error::WrongThread` where the sink runs off the window's thread.
- `Error::Unsupported` is what every fallible function returns on a target with no desktop module, and what `init` returns on Linux when no X display is reachable. The functions keep the same signatures on every target, so dependents build everywhere.
