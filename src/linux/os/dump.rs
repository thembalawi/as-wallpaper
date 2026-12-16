use std::fmt::Write;

use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _, Window};

use super::conn::{self, Xc};
use super::{attach, desk, monitors, registry};
use crate::linux::props;
use crate::Rect;

fn rect(r: Rect) -> String {
    format!("{}x{}+{}+{}", r.width, r.height, r.x, r.y)
}

fn class(x: &Xc, w: Window) -> String {
    x.get_bytes(w, AtomEnum::WM_CLASS.into())
        .map(|bytes| {
            let (instance, class) = props::wm_class(&bytes);
            format!("{instance}/{class}")
        })
        .unwrap_or_else(|| "-".into())
}

fn atoms(x: &Xc, values: &[u32], strip: &str) -> String {
    if values.is_empty() {
        return "-".into();
    }
    values
        .iter()
        .map(|a| x.atom_name(*a).replace(strip, ""))
        .collect::<Vec<_>>()
        .join(",")
}

fn name(x: &Xc, w: Window) -> String {
    x.get_bytes(w, x.atoms._NET_WM_NAME)
        .or_else(|| x.get_bytes(w, AtomEnum::WM_NAME.into()))
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default()
}

pub(crate) fn dump() -> String {
    let mut out = String::new();
    let _ = writeln!(out, "as-wallpaper desktop dump (X11)");
    let x = match conn::get() {
        Ok(x) => x,
        Err(error) => {
            let display = std::env::var("DISPLAY").unwrap_or_default();
            let _ = writeln!(out, "display: {display:?}: {error}");
            return out;
        }
    };
    let a = &x.atoms;
    let _ = writeln!(out, "display: {} remote={}", x.display, x.remote);
    let e = x.ext;
    let _ = writeln!(
        out,
        "extensions: randr1.5={} xinput2.1={} shape={} xfixes={} screensaver={} dpms={} xkb={}",
        e.randr, e.xinput, e.shape, e.xfixes, e.screensaver, e.dpms, e.xkb
    );
    match x.wm_check() {
        Some(check) => {
            let supported = x.supported();
            let support = x.support();
            let _ = writeln!(
                out,
                "window manager: {:?} check={check:#x} desktop_type={} restack={} wm_desktop={} states={:?}",
                name(&x, check),
                x.wm_supports_desktop(),
                supported.contains(&a._NET_RESTACK_WINDOW),
                support.desktop(),
                support.states(),
            );
        }
        None => {
            let _ = writeln!(out, "window manager: none (no EWMH check window)");
        }
    }
    for (label, selection) in [
        ("desktop manager", x.desk_selection),
        ("window manager selection", x.wm_selection),
        ("compositor", x.cm_selection),
    ] {
        let owner = x.selection_owner(selection);
        let _ = writeln!(
            out,
            "{label}: {owner:#x} {}",
            if owner != 0 {
                class(&x, owner)
            } else {
                String::new()
            }
        );
    }
    let desktop = desk::read(&x, &registry::ids());
    let _ = writeln!(out, "desktop windows ({:?}):", desktop.kind());
    for w in &desktop.windows {
        let geometry = x.root_rect(w.id).map(rect).unwrap_or_default();
        let _ = writeln!(
            out,
            "  {:#x} depth={} {} {}",
            w.id,
            w.depth,
            class(&x, w.id),
            geometry
        );
    }
    let _ = writeln!(out, "stacking (bottom to top):");
    for w in &desktop.stacking {
        let window_type = atoms(
            &x,
            &x.get32(*w, a._NET_WM_WINDOW_TYPE).unwrap_or_default(),
            "_NET_WM_WINDOW_TYPE_",
        );
        let state = atoms(&x, &x.state_of(*w), "_NET_WM_STATE_");
        let depth = x
            .conn
            .get_geometry(*w)
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|g| g.depth)
            .unwrap_or(0);
        let _ = writeln!(
            out,
            "  {w:#x} {} type={window_type} state={state} depth={depth} {} {:?}",
            class(&x, *w),
            x.root_rect(*w).map(rect).unwrap_or_default(),
            name(&x, *w),
        );
    }
    let active = x.get_one(x.root, a._NET_ACTIVE_WINDOW).unwrap_or(0);
    let _ = writeln!(out, "active window: {active:#x}");
    let _ = writeln!(out, "host pid: {}", std::process::id());
    let _ = writeln!(out, "desk windows raised: {} times", attach::raise_runs());
    let entries = registry::entries();
    let _ = writeln!(out, "managed windows: {}", entries.len());
    for (hwnd, e) in entries {
        let s = &e.state;
        let _ = writeln!(
            out,
            "  {hwnd:#x} attached={} level={:?} icons={:?} below={} stack={:?} stack_failed={} map_pending={} guard={} shaped={} focus_blocked={} rect={} scale={} monitor={} wm_state={:?}",
            s.attached,
            s.level,
            s.icons,
            e.below,
            e.stack,
            e.stack_failed,
            e.map_pending.pending(),
            if e.fixes.stopped() { "stopped" } else { "on" },
            e.shaped,
            e.focus_blocked,
            rect(s.rect),
            s.scale,
            s.monitor.as_deref().unwrap_or("-"),
            x.wm_state(hwnd as Window),
        );
    }
    let settling = registry::settling_ids();
    let _ = writeln!(
        out,
        "detached windows the window manager has yet to show: {}",
        settling.len()
    );
    for w in settling {
        let _ = writeln!(out, "  {w:#x} wm_state={:?}", x.wm_state(w));
    }
    let monitors = monitors::read(&x);
    let _ = writeln!(out, "monitors: {}", monitors.len());
    for m in monitors {
        let _ = writeln!(
            out,
            "  {} primary={} rect={} work={} scale={}",
            m.device,
            m.primary,
            rect(m.rect),
            rect(m.work_area),
            m.scale
        );
    }
    out
}
