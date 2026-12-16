//! Session facts: MIT-SCREEN-SAVER for the lock, DPMS when the server has it,
//! `/sys/class/power_supply` for the battery.

use std::sync::Mutex;

use x11rb::connection::Connection;
use x11rb::protocol::dpms::{self, ConnectionExt as _};
use x11rb::protocol::screensaver::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _, MapState, Window};

use super::conn::{self, Xc};
use super::monitors::{self, values};
use super::registry;
use crate::linux::facts::{self, Kind, PowerSupply, XWindow};
use crate::linux::props::{self, WmState};
use crate::visibility::{self, MonitorArea, SessionFacts};
use crate::{Event, MonitorVisibility, Rect};

static LAST: Mutex<Vec<MonitorVisibility>> = Mutex::new(Vec::new());

pub(crate) fn tick(x: &Xc) {
    let next = compute(x);
    let changed = {
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        let changed = visibility::changes(&last, &next);
        *last = next;
        changed
    };
    for entry in changed {
        registry::emit(Event::Visibility(entry));
    }
}

pub(crate) fn reset() {
    LAST.lock().unwrap_or_else(|e| e.into_inner()).clear();
}

pub(crate) fn current() -> Vec<MonitorVisibility> {
    let last = LAST.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if !last.is_empty() {
        return last;
    }
    match conn::existing() {
        Some(x) => compute(&x),
        None => Vec::new(),
    }
}

fn compute(x: &Xc) -> Vec<MonitorVisibility> {
    let areas: Vec<MonitorArea> = monitors::read(x)
        .into_iter()
        .map(|m| MonitorArea {
            device: m.device,
            rect: m.rect,
            work_area: m.work_area,
        })
        .collect();
    let windows = windows(x);
    let reasons = facts::decide(&areas, &windows, &session(x), std::process::id());
    visibility::build(&areas, &reasons, &registry::attached_rects())
}

fn kind(x: &Xc, types: &[u32]) -> Kind {
    let a = &x.atoms;
    match types.first() {
        None => Kind::App,
        Some(t) if *t == a._NET_WM_WINDOW_TYPE_NORMAL || *t == a._NET_WM_WINDOW_TYPE_DIALOG => {
            Kind::App
        }
        Some(t) if *t == a._NET_WM_WINDOW_TYPE_DESKTOP || *t == a._NET_WM_WINDOW_TYPE_DOCK => {
            Kind::Shell
        }
        Some(_) => Kind::Auxiliary,
    }
}

fn windows(x: &Xc) -> Vec<XWindow> {
    let a = &x.atoms;
    let stacking: Vec<Window> = x.stacking();
    let current = x.get_one(x.root, a._NET_CURRENT_DESKTOP);
    let property = |w: Window, atom: u32| {
        x.conn
            .get_property(false, w, atom, AtomEnum::ANY, 0, 64)
            .ok()
    };
    let cookies: Vec<_> = stacking
        .iter()
        .map(|w| {
            (
                property(*w, a._NET_WM_WINDOW_TYPE),
                property(*w, a._NET_WM_STATE),
                property(*w, a.WM_STATE),
                property(*w, a._NET_WM_DESKTOP),
                property(*w, a._NET_WM_PID),
                property(*w, a._NET_WM_WINDOW_OPACITY),
                property(*w, a._NET_FRAME_EXTENTS),
                x.conn.get_window_attributes(*w).ok(),
                x.conn.get_geometry(*w).ok(),
                x.conn.translate_coordinates(*w, x.root, 0, 0).ok(),
            )
        })
        .collect();
    let mut out = Vec::with_capacity(stacking.len());
    for (types, state, wm_state, desktop, pid, opacity, extents, attributes, geometry, origin) in
        cookies
    {
        let types = values(types).unwrap_or_default();
        let state = values(state).unwrap_or_default();
        let wm_state = props::wm_state(values(wm_state).as_deref());
        let desktop = values(desktop).and_then(|v| v.first().copied());
        let pid = values(pid).and_then(|v| v.first().copied()).unwrap_or(0);
        let opacity = values(opacity).and_then(|v| v.first().copied());
        let extents = values(extents);
        let viewable = attributes
            .and_then(|c| c.reply().ok())
            .is_some_and(|r| r.map_state == MapState::VIEWABLE);
        let (Some(geometry), Some(origin)) = (
            geometry.and_then(|c| c.reply().ok()),
            origin.and_then(|c| c.reply().ok()),
        ) else {
            continue;
        };
        let client = Rect::new(
            i32::from(origin.dst_x),
            i32::from(origin.dst_y),
            i32::from(geometry.width),
            i32::from(geometry.height),
        );
        let states = x.net_states(&state);
        use crate::linux::plan::NetState;
        out.push(XWindow {
            kind: kind(x, &types),
            rect: props::frame_rect(client, extents.as_deref()),
            viewable,
            minimized: states.contains(&NetState::Hidden) || wm_state == WmState::Iconic,
            maximized_vert: states.contains(&NetState::MaximizedVert),
            maximized_horz: states.contains(&NetState::MaximizedHorz),
            fullscreen: states.contains(&NetState::Fullscreen),
            on_current_desktop: facts::on_current_desktop(desktop, current),
            opacity,
            pid,
        });
    }
    out
}

fn session(x: &Xc) -> SessionFacts {
    let locked = x.ext.screensaver
        && x.conn
            .screensaver_query_info(x.root)
            .ok()
            .and_then(|c| c.reply().ok())
            .is_some_and(|r| r.state == u8::from(screensaver::State::ON));
    let display_on = !x.ext.dpms
        || x.conn
            .dpms_info()
            .ok()
            .and_then(|c| c.reply().ok())
            .is_none_or(|r| !r.state || r.power_level == dpms::DPMSMode::ON);
    SessionFacts {
        locked,
        display_on,
        on_battery: facts::on_battery(&power_supplies()),
        remote: x.remote,
        ..SessionFacts::default()
    }
}

fn power_supplies() -> Vec<PowerSupply> {
    let Ok(dir) = std::fs::read_dir("/sys/class/power_supply") else {
        return Vec::new();
    };
    let read = |path: &std::path::Path, name: &str| {
        std::fs::read_to_string(path.join(name))
            .map(|s| s.trim().to_string())
            .unwrap_or_default()
    };
    dir.flatten()
        .map(|entry| {
            let path = entry.path();
            PowerSupply {
                kind: read(&path, "type"),
                status: read(&path, "status"),
                online: match read(&path, "online").as_str() {
                    "1" => Some(true),
                    "0" => Some(false),
                    _ => None,
                },
                scope: read(&path, "scope"),
            }
        })
        .collect()
}

pub(crate) fn watch(x: &Xc) {
    if x.ext.screensaver {
        let _ = x
            .conn
            .screensaver_select_input(x.root, screensaver::Event::NOTIFY_MASK);
        let _ = x.conn.flush();
    }
}
