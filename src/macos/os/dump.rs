//! `operatingSystemVersionString` and the window list answer from any thread.

use std::fmt::Write;

use objc2::rc::autoreleasepool;
use objc2_foundation::NSProcessInfo;

use super::{ffi, registry, scan, screens};
use crate::macos::coords::RectF;
use crate::macos::windows::{self, DESKTOP_ICON_LEVEL, DESKTOP_LEVEL};
use crate::Rect;

fn points(r: RectF) -> String {
    format!("({:.1},{:.1}) {:.1}x{:.1}", r.x, r.y, r.width, r.height)
}

fn whole(r: Rect) -> String {
    format!("({},{}) {}x{}", r.x, r.y, r.width, r.height)
}

fn layer_name(layer: i64) -> String {
    match layer {
        DESKTOP_LEVEL => "desktop".into(),
        DESKTOP_ICON_LEVEL => "desktop icons".into(),
        _ => format!("desktop{:+}", layer - DESKTOP_LEVEL),
    }
}

/// Any thread: the Foundation calls run in their own autorelease pool, since
/// the calling thread may have none.
pub(crate) fn dump() -> String {
    autoreleasepool(|_| text())
}

fn text() -> String {
    let mut out = String::new();
    let _ = writeln!(out, "as-wallpaper desktop dump");
    let os = NSProcessInfo::processInfo()
        .operatingSystemVersionString()
        .to_string();
    let _ = writeln!(out, "system: macOS {os}");
    let _ = writeln!(out, "mode: desktop level ({DESKTOP_LEVEL})");
    let _ = writeln!(
        out,
        "accessibility trusted: {}",
        ffi::accessibility_trusted()
    );

    let list = scan::list();
    let _ = writeln!(out, "finder desktop: {}", windows::finder_desktop(&list));

    match screens::cached() {
        Some(displays) => {
            let _ = writeln!(
                out,
                "displays: {} (separate spaces: {})",
                displays.screens.len(),
                displays.separate_spaces
            );
            for screen in &displays.screens {
                let _ = writeln!(
                    out,
                    "  {} primary={} scale={} frame={} visible={}",
                    screen.device,
                    screen.primary,
                    screen.scale,
                    points(screen.frame),
                    points(screen.visible),
                );
            }
        }
        None => {
            let _ = writeln!(
                out,
                "displays: not read yet (init has not reached the main thread)"
            );
        }
    }

    let _ = writeln!(out, "desktop-layer windows:");
    for window in windows::desktop_layer(&list) {
        let _ = writeln!(
            out,
            "  #{} {} layer={} pid={} alpha={} points={}",
            window.number,
            window.owner,
            layer_name(window.layer),
            window.pid,
            window.alpha,
            whole(windows::bounds(window)),
        );
    }

    let mut entries = registry::entries();
    entries.sort_by_key(|(hwnd, _)| *hwnd);
    let _ = writeln!(out, "managed windows: {}", entries.len());
    for (hwnd, entry) in entries {
        let s = &entry.state;
        let _ = writeln!(
            out,
            "  {hwnd:#x} window={:#x} #{} listed={} attached={} level={:?} placement={:?} input={:?} icons={:?} rect={} scale={} monitor={} frame={}",
            entry.window,
            entry.number,
            entry.listed,
            s.attached,
            s.level,
            s.placement,
            s.input,
            s.icons,
            whole(s.rect),
            s.scale,
            s.monitor.as_deref().unwrap_or("none"),
            points(entry.frame),
        );
        if let Some(streak) = entry.streak {
            let _ = writeln!(
                out,
                "    repeated repair: {} x{}{}",
                streak.repairs.names(),
                streak.count,
                if streak.silenced() {
                    " (no longer reported; the host keeps undoing it)"
                } else {
                    ""
                },
            );
        }
    }
    out
}
