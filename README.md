<p align="center">
  <img src="media/logo.svg" alt="as-wallpaper" width="96" height="96">
</p>

# as-wallpaper

A Rust crate that turns any window into a desktop wallpaper, behind the icons.

It is the engine of two libraries, and most apps want one of them: [tauri-plugin-wallpaper](https://github.com/thembalawi/tauri-plugin-wallpaper) for Tauri and [electron-as-wallpaper](https://github.com/thembalawi/electron-as-wallpaper) for Electron. Use this crate directly to build on another framework.

as-wallpaper runs on Windows 10 (22H2) and Windows 11, on Linux desktops with X11 or XWayland, and on macOS.

## Install

```sh
cargo add as-wallpaper
```

## Use

```rust
use as_wallpaper::{AttachOptions, Event, InputOptions, MonitorSelector, Placement};

as_wallpaper::init(|event: Event| println!("{event:?}"))?;

// On the thread the table in "Handles and threads" names:
let attached = as_wallpaper::attach(hwnd, AttachOptions {
    placement: Placement::Monitor(MonitorSelector::Primary),
    input: InputOptions { mouse: true, keyboard: true },
})?;
println!("{:?}, icons {:?}", attached.mode, attached.icons);
```

`hwnd` is the window handle as `isize`, from any framework: Tauri, Electron through a native addon, winit or a plain native window.

- Placement: one monitor, every monitor or a rect, refitted on resolution, scale and layout changes.
- Levels: a window that is not attached can be pinned on top, visible through Show Desktop.
- Input: mouse and keyboard as `Event::Input`, for the host to forward to its renderer.
- Visibility: per monitor, an event when the desktop is covered or shown again.
- Recovery: when the desktop layer takes the window with it, `Event::Lost` tells the host to attach a new window.

## Window handles

`hwnd` names the window in every call and event:

- Windows: the `HWND`.
- X11: the client window's ID (XID), not the window manager's frame. Any other handle returns `Error::InvalidWindow`.
- macOS: an `NSWindow` or `NSView` pointer, checked by class. A view stands for its window.

## Desktop modes and icons

`Attached::mode` and `Capabilities::mode` name how a window sits on the desktop:

- `DesktopMode::Raised`: Progman holds the icons and a WorkerW child.
- `DesktopMode::Classic`: a top-level WorkerW behind the icons.
- `DesktopMode::DesktopType`: a window of type `_NET_WM_WINDOW_TYPE_DESKTOP` on every workspace.
- `DesktopMode::DesktopLevel`: the desktop window level on every Space, below Finder's icons.

`Icons` says where the icons are against an attached window: `Above` (shown over it), `Covered` (hidden under it) or `Absent` (none drawn). It is in `Attached`, `WindowState` and `Capabilities`; `Event::Reattached` follows a change.

`Capabilities::keyboard` is `Keyboard::Available`, `NeedsPermission` (Accessibility on macOS) or `Unavailable`.

## Handles and threads

`attach`, `detach` and `set_level` run on the thread that owns the window on Windows, the main thread on macOS, and any thread on X11. Anywhere else they return `Error::WrongThread`. Every other call runs on any thread. The crate docs hold the table for each function.

## Rules for hosts

- The event sink is called from library threads and must not block.
- Forward every `Event::Input` to the renderer and never decide from `Icons`: the core routes input. With `Icons::Covered` or `Absent` the window gets input itself, and `InputOptions` decide it.
- Mirrored keys arrive after a click on the wallpaper.
- The window needs an X11 handle. A host whose window is a native Wayland window has none: it refuses that window before calling the crate, with a message that names how to run its windows as X11 windows (XWayland).
- On X11, `attach`, `detach`, `set_level`, `set_placement` and `set_input` may first wait for a repair the core is running, about 1 s plus X round trips. `attach` and `detach` then wait for the window manager, up to 3 s. `state` and `visibility` never wait.
- Render with the GPU (a browser engine, Direct3D, OpenGL). On the raised desktop, GDI-painted child windows are not shown.
- When the desktop layer takes a child window with it (explorer restarts), `Event::Lost` follows: recreate the window and attach again. A wallpaper that is a window of its own survives, and `Event::Reattached` follows.

## Requirements

Rust 1.93 or newer.

## License

MIT. Not affiliated with Microsoft, Apple, Tauri or Electron.
