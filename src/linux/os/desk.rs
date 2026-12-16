//! Found in `_NET_CLIENT_LIST_STACKING`, so the order is the stacking order,
//! and in `_NET_CLIENT_LIST` for those the stacking list lacks (xfwm4 writes
//! no stacking list until the stacking first changes, so a fresh session
//! has xfdesktop's window in the client list only).

use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _, Window};

use super::conn::Xc;
use crate::linux::plan::{self, Desk, DeskWindow};

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Desktop {
    pub stacking: Vec<Window>,
    /// The desktop manager's windows, bottom to top (those found only in
    /// `_NET_CLIENT_LIST` last).
    pub windows: Vec<DeskWindow>,
}

impl Desktop {
    pub(crate) fn ids(&self) -> Vec<Window> {
        self.windows.iter().map(|w| w.id).collect()
    }

    pub(crate) fn kind(&self) -> Desk {
        plan::desk(&self.windows)
    }
}

pub(crate) fn read(x: &Xc, ours: &[Window]) -> Desktop {
    let stacking = x.stacking();
    let clients = x
        .get32(x.root, x.atoms._NET_CLIENT_LIST)
        .unwrap_or_default();
    let candidates = plan::desk_candidates(&stacking, &clients, ours);
    let cookies: Vec<_> = candidates
        .iter()
        .map(|w| {
            x.conn
                .get_property(
                    false,
                    *w,
                    x.atoms._NET_WM_WINDOW_TYPE,
                    AtomEnum::ATOM,
                    0,
                    32,
                )
                .ok()
        })
        .collect();
    let desktop_type: Vec<Window> = candidates
        .iter()
        .zip(cookies)
        .filter_map(|(w, cookie)| {
            let reply = cookie?.reply().ok()?;
            let types: Vec<u32> = reply.value32()?.collect();
            types
                .first()
                .is_some_and(|t| *t == x.atoms._NET_WM_WINDOW_TYPE_DESKTOP)
                .then_some(*w)
        })
        .collect();
    let geometry: Vec<_> = desktop_type
        .iter()
        .map(|w| x.conn.get_geometry(*w).ok())
        .collect();
    let windows = desktop_type
        .iter()
        .zip(geometry)
        .filter_map(|(w, cookie)| {
            let reply = cookie?.reply().ok()?;
            Some(DeskWindow {
                id: *w,
                depth: reply.depth,
            })
        })
        .collect();
    Desktop { stacking, windows }
}
