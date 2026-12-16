//! Monitors from RandR 1.5 `GetMonitors` (active monitors, including ones a
//! client defined with `RRSetMonitor`). Work area: the monitor minus the
//! panels' struts, intersected with `_NET_WORKAREA`. Scale: `Xft.dpi` / 96,
//! one value for every monitor (X11 has no per-monitor scale).

use x11rb::connection::Connection;
use x11rb::cookie::Cookie;
use x11rb::protocol::randr::ConnectionExt as _;
use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _, GetPropertyReply};
use x11rb::rust_connection::RustConnection;

use super::conn::Xc;
use crate::linux::props;
use crate::{geometry, Monitor, Rect};

/// Every monitor, primary first, then left to right. Without RandR 1.5, or
/// with no monitor reported, the root window is one monitor named `screen`.
pub(crate) fn read(x: &Xc) -> Vec<Monitor> {
    let root = root_rect(x);
    let mut monitors: Vec<(String, bool, Rect)> = Vec::new();
    if x.ext.randr {
        if let Some(reply) = x
            .conn
            .randr_get_monitors(x.root, true)
            .ok()
            .and_then(|c| c.reply().ok())
        {
            for m in reply.monitors {
                let rect = Rect::new(
                    i32::from(m.x),
                    i32::from(m.y),
                    i32::from(m.width),
                    i32::from(m.height),
                );
                if rect.width > 0 && rect.height > 0 {
                    monitors.push((x.atom_name(m.name), m.primary, rect));
                }
            }
        }
    }
    if monitors.is_empty() {
        monitors.push(("screen".to_string(), true, root));
    }
    if !monitors.iter().any(|(_, primary, _)| *primary) {
        // RandR may name no primary: take the one at the origin, else the
        // first, so `MonitorSelector::Primary` always matches.
        let index = monitors
            .iter()
            .position(|(_, _, r)| r.x == 0 && r.y == 0)
            .unwrap_or(0);
        monitors[index].1 = true;
    }

    let struts = struts(x, (root.width, root.height));
    let current = x.get_one(x.root, x.atoms._NET_CURRENT_DESKTOP).unwrap_or(0);
    let workarea = x
        .get32(x.root, x.atoms._NET_WORKAREA)
        .and_then(|v| props::workarea(&v, current));
    let scale = geometry::scale(dpi(x).unwrap_or(96));

    let mut out: Vec<Monitor> = monitors
        .into_iter()
        .map(|(device, primary, rect)| Monitor {
            device,
            primary,
            rect,
            work_area: props::work_area(rect, &struts, workarea),
            scale,
        })
        .collect();
    geometry::order(&mut out);
    out
}

fn root_rect(x: &Xc) -> Rect {
    x.conn
        .get_geometry(x.root)
        .ok()
        .and_then(|c| c.reply().ok())
        .map(|g| Rect::new(0, 0, i32::from(g.width), i32::from(g.height)))
        .or_else(|| {
            let screen = x.conn.setup().roots.first()?;
            Some(Rect::new(
                0,
                0,
                i32::from(screen.width_in_pixels),
                i32::from(screen.height_in_pixels),
            ))
        })
        .unwrap_or_default()
}

fn struts(x: &Xc, screen: (i32, i32)) -> Vec<(props::Edge, Rect)> {
    let clients = x
        .get32(x.root, x.atoms._NET_CLIENT_LIST)
        .unwrap_or_default();
    let request = |w: u32, atom: u32| {
        x.conn
            .get_property(false, w, atom, AtomEnum::CARDINAL, 0, 12)
            .ok()
    };
    let cookies: Vec<_> = clients
        .iter()
        .map(|w| {
            (
                request(*w, x.atoms._NET_WM_STRUT_PARTIAL),
                request(*w, x.atoms._NET_WM_STRUT),
            )
        })
        .collect();
    let mut out = Vec::new();
    for (partial, plain) in cookies {
        if let Some(value) = values(partial).or_else(|| values(plain)) {
            out.extend(props::strut_rects(&value, screen));
        }
    }
    out
}

type PropertyCookie<'c> = Cookie<'c, RustConnection, GetPropertyReply>;

pub(crate) fn values(cookie: Option<PropertyCookie<'_>>) -> Option<Vec<u32>> {
    let reply = cookie?.reply().ok()?;
    let values: Vec<u32> = reply.value32()?.collect();
    (!values.is_empty()).then_some(values)
}

pub(crate) fn dpi(x: &Xc) -> Option<u32> {
    let bytes = x.get_bytes(x.root, AtomEnum::RESOURCE_MANAGER.into())?;
    props::xft_dpi(&String::from_utf8_lossy(&bytes))
}
