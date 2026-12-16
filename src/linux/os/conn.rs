//! `RustConnection` is `Send + Sync`: one thread may wait for events while
//! others send requests and wait for replies.
//!
//! The abstract socket `@/tmp/.X11-unix/X<n>` is tried first, as libxcb does:
//! x11rb 0.14 tries only the filesystem socket and TCP, and an X server whose
//! `/tmp/.X11-unix` another server owns listens on the abstract socket only.
//! Then x11rb's own connect.

use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixStream};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use x11rb::connection::Connection;
use x11rb::errors::{ConnectionError, ReplyError};
use x11rb::protocol::dpms::ConnectionExt as _;
use x11rb::protocol::randr::ConnectionExt as _;
use x11rb::protocol::screensaver::ConnectionExt as _;
use x11rb::protocol::shape::ConnectionExt as _;
use x11rb::protocol::xfixes::ConnectionExt as _;
use x11rb::protocol::xinput::ConnectionExt as _;
use x11rb::protocol::xkb::ConnectionExt as _;
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ClientMessageEvent, ConnectionExt as _, EventMask, MapState, PropMode, Window,
};
use x11rb::reexports::x11rb_protocol::parse_display::parse_display;
use x11rb::reexports::x11rb_protocol::xauth::get_auth;
use x11rb::rust_connection::{DefaultStream, RustConnection};
use x11rb::wrapper::ConnectionExt as _;

use crate::linux::plan::{NetState, Support};
use crate::linux::props::{self, WmState};
use crate::{Error, Rect, Result};

x11rb::atom_manager! {
    pub(crate) Atoms: AtomsCookie {
        UTF8_STRING,
        WM_STATE,
        WM_PROTOCOLS,
        WM_TAKE_FOCUS,
        _MOTIF_WM_HINTS,
        _NET_SUPPORTED,
        _NET_SUPPORTING_WM_CHECK,
        _NET_WM_NAME,
        _NET_CLIENT_LIST,
        _NET_CLIENT_LIST_STACKING,
        _NET_ACTIVE_WINDOW,
        _NET_CURRENT_DESKTOP,
        _NET_SHOWING_DESKTOP,
        _NET_WORKAREA,
        _NET_RESTACK_WINDOW,
        _NET_WM_DESKTOP,
        _NET_WM_PID,
        _NET_WM_STRUT,
        _NET_WM_STRUT_PARTIAL,
        _NET_FRAME_EXTENTS,
        _NET_WM_WINDOW_OPACITY,
        _NET_WM_WINDOW_TYPE,
        _NET_WM_WINDOW_TYPE_DESKTOP,
        _NET_WM_WINDOW_TYPE_DOCK,
        _NET_WM_WINDOW_TYPE_NORMAL,
        _NET_WM_WINDOW_TYPE_DIALOG,
        _NET_WM_STATE,
        _NET_WM_STATE_STICKY,
        _NET_WM_STATE_SKIP_TASKBAR,
        _NET_WM_STATE_SKIP_PAGER,
        _NET_WM_STATE_BELOW,
        _NET_WM_STATE_ABOVE,
        _NET_WM_STATE_MAXIMIZED_VERT,
        _NET_WM_STATE_MAXIMIZED_HORZ,
        _NET_WM_STATE_FULLSCREEN,
        _NET_WM_STATE_HIDDEN,
        _NET_WM_STATE_SHADED,
        _NET_WM_STATE_FOCUSED,
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Ext {
    pub randr: bool,
    pub xinput: bool,
    pub shape: bool,
    pub xfixes: bool,
    pub screensaver: bool,
    pub dpms: bool,
    pub xkb: bool,
}

pub(crate) struct Xc {
    pub conn: RustConnection,
    pub root: Window,
    pub atoms: Atoms,
    pub desk_selection: Atom,
    pub wm_selection: Atom,
    pub cm_selection: Atom,
    pub ext: Ext,
    pub display: String,
    pub remote: bool,
    pub min_keycode: u8,
    pub max_keycode: u8,
    /// `_NET_SUPPORTED` as read for the running window manager, until
    /// [`Xc::forget_supported`]: the library thread drops it when the window
    /// manager, its check window or its list changes.
    supported: Mutex<Option<Vec<Atom>>>,
}

const PROPERTY_LENGTH: u32 = 1 << 20;

static CONNECTION: Mutex<Option<Arc<Xc>>> = Mutex::new(None);

pub(crate) fn get() -> Result<Arc<Xc>> {
    let mut slot = CONNECTION.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(x) = slot.as_ref() {
        return Ok(x.clone());
    }
    let x = Arc::new(Xc::open().ok_or(Error::Unsupported("no X display is reachable"))?);
    *slot = Some(x.clone());
    Ok(x)
}

pub(crate) fn existing() -> Option<Arc<Xc>> {
    CONNECTION.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

pub(crate) fn forget() {
    *CONNECTION.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

fn stream_connect() -> Option<(RustConnection, usize, String, bool)> {
    let display = std::env::var("DISPLAY").ok().filter(|d| !d.is_empty())?;
    let parsed = parse_display(Some(&display)).ok()?;
    let screen = usize::from(parsed.screen);
    let remote = !parsed.host.is_empty();
    let local = parsed.host.is_empty() && matches!(parsed.protocol.as_deref(), None | Some("unix"));
    if local {
        let name = format!("/tmp/.X11-unix/X{}", parsed.display);
        if let Some(conn) = SocketAddr::from_abstract_name(name.as_bytes())
            .ok()
            .and_then(|addr| UnixStream::connect_addr(&addr).ok())
            .and_then(|stream| DefaultStream::from_unix_stream(stream).ok())
            .and_then(|(stream, (family, address))| {
                let (auth_name, auth_data) = get_auth(family, &address, parsed.display)
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                RustConnection::connect_to_stream_with_auth_info(
                    stream, screen, auth_name, auth_data,
                )
                .ok()
            })
        {
            return Some((conn, screen, display, remote));
        }
    }
    let (conn, screen) = RustConnection::connect(Some(&display)).ok()?;
    Some((conn, screen, display, remote))
}

impl Xc {
    fn open() -> Option<Xc> {
        let (conn, screen, display, remote) = stream_connect()?;
        let setup = conn.setup();
        let root = setup.roots.get(screen)?.root;
        let (min_keycode, max_keycode) = (setup.min_keycode, setup.max_keycode);
        let atoms = Atoms::new(&conn).ok()?.reply().ok()?;
        let intern = |name: String| -> Option<Atom> {
            Some(
                conn.intern_atom(false, name.as_bytes())
                    .ok()?
                    .reply()
                    .ok()?
                    .atom,
            )
        };
        let desk_selection = intern(format!("_NET_DESKTOP_MANAGER_S{screen}"))?;
        let wm_selection = intern(format!("WM_S{screen}"))?;
        let cm_selection = intern(format!("_NET_WM_CM_S{screen}"))?;

        let randr = conn
            .randr_query_version(1, 5)
            .ok()
            .and_then(|c| c.reply().ok())
            .is_some_and(|v| (v.major_version, v.minor_version) >= (1, 5));
        let xinput = conn
            .xinput_xi_query_version(2, 1)
            .ok()
            .and_then(|c| c.reply().ok())
            .is_some_and(|v| (v.major_version, v.minor_version) >= (2, 1));
        let shape = conn
            .shape_query_version()
            .ok()
            .and_then(|c| c.reply().ok())
            .is_some();
        let xfixes = conn
            .xfixes_query_version(5, 0)
            .ok()
            .and_then(|c| c.reply().ok())
            .is_some_and(|v| v.major_version >= 2);
        let screensaver = conn
            .screensaver_query_version(1, 1)
            .ok()
            .and_then(|c| c.reply().ok())
            .is_some();
        let dpms = conn
            .dpms_get_version(1, 1)
            .ok()
            .and_then(|c| c.reply().ok())
            .is_some();
        let xkb = conn
            .xkb_use_extension(1, 0)
            .ok()
            .and_then(|c| c.reply().ok())
            .is_some_and(|r| r.supported);

        Some(Xc {
            conn,
            root,
            atoms,
            desk_selection,
            wm_selection,
            cm_selection,
            ext: Ext {
                randr,
                xinput,
                shape,
                xfixes,
                screensaver,
                dpms,
                xkb,
            },
            display,
            remote,
            min_keycode,
            max_keycode,
            supported: Mutex::new(None),
        })
    }

    pub(crate) fn get32(&self, window: Window, property: Atom) -> Option<Vec<u32>> {
        let reply = self
            .conn
            .get_property(false, window, property, AtomEnum::ANY, 0, PROPERTY_LENGTH)
            .ok()?
            .reply()
            .ok()?;
        if reply.type_ == u32::from(AtomEnum::NONE) {
            return None;
        }
        let values = reply.value32()?.collect();
        Some(values)
    }

    pub(crate) fn get_bytes(&self, window: Window, property: Atom) -> Option<Vec<u8>> {
        let reply = self
            .conn
            .get_property(false, window, property, AtomEnum::ANY, 0, PROPERTY_LENGTH)
            .ok()?
            .reply()
            .ok()?;
        if reply.type_ == u32::from(AtomEnum::NONE) {
            return None;
        }
        Some(reply.value)
    }

    pub(crate) fn get_one(&self, window: Window, property: Atom) -> Option<u32> {
        self.get32(window, property)?.first().copied()
    }

    /// Errors (a window destroyed meanwhile) arrive as events and are ignored
    /// there.
    pub(crate) fn set32(
        &self,
        window: Window,
        property: Atom,
        kind: impl Into<Atom>,
        values: &[u32],
    ) {
        let _ =
            self.conn
                .change_property32(PropMode::REPLACE, window, property, kind.into(), values);
    }

    pub(crate) fn set_atoms(&self, window: Window, property: Atom, atoms: &[Atom]) {
        self.set32(window, property, AtomEnum::ATOM, atoms);
    }

    pub(crate) fn delete(&self, window: Window, property: Atom) {
        let _ = self.conn.delete_property(window, property);
    }

    pub(crate) fn restore32(
        &self,
        window: Window,
        property: Atom,
        kind: impl Into<Atom>,
        value: Option<&[u32]>,
    ) {
        match value {
            Some(value) => self.set32(window, property, kind, value),
            None => self.delete(window, property),
        }
    }

    pub(crate) fn root_message(&self, window: Window, kind: Atom, data: [u32; 5]) {
        let event = ClientMessageEvent::new(32, window, kind, data);
        let _ = self.conn.send_event(
            false,
            self.root,
            EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
            event,
        );
    }

    pub(crate) fn flush(&self) {
        let _ = self.conn.flush();
    }

    pub(crate) fn sync(&self) {
        if let Ok(cookie) = self.conn.get_input_focus() {
            let _ = cookie.reply();
        }
    }

    pub(crate) fn wm_state(&self, window: Window) -> WmState {
        props::wm_state(self.get32(window, self.atoms.WM_STATE).as_deref())
    }

    pub(crate) fn viewable(&self, window: Window) -> bool {
        self.conn
            .get_window_attributes(window)
            .ok()
            .and_then(|c| c.reply().ok())
            .is_some_and(|a| a.map_state == MapState::VIEWABLE)
    }

    pub(crate) fn root_rect(&self, window: Window) -> Option<Rect> {
        let geometry = self.conn.get_geometry(window).ok()?;
        let origin = self
            .conn
            .translate_coordinates(window, self.root, 0, 0)
            .ok()?;
        let geometry = geometry.reply().ok()?;
        let origin = origin.reply().ok()?;
        Some(Rect::new(
            i32::from(origin.dst_x),
            i32::from(origin.dst_y),
            i32::from(geometry.width),
            i32::from(geometry.height),
        ))
    }

    pub(crate) fn stacking(&self) -> Vec<Window> {
        self.get32(self.root, self.atoms._NET_CLIENT_LIST_STACKING)
            .unwrap_or_default()
    }

    pub(crate) fn wm_check(&self) -> Option<Window> {
        let check = self.get_one(self.root, self.atoms._NET_SUPPORTING_WM_CHECK)?;
        // The check window must point at itself (EWMH), else it is stale.
        (self.get_one(check, self.atoms._NET_SUPPORTING_WM_CHECK) == Some(check)).then_some(check)
    }

    pub(crate) fn supported(&self) -> Vec<Atom> {
        let mut cached = self.supported.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(supported) = cached.as_ref() {
            return supported.clone();
        }
        let supported = if self.wm_check().is_none() {
            Vec::new()
        } else {
            self.get32(self.root, self.atoms._NET_SUPPORTED)
                .unwrap_or_default()
        };
        *cached = Some(supported.clone());
        supported
    }

    pub(crate) fn forget_supported(&self) {
        *self.supported.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    pub(crate) fn support(&self) -> Support {
        let supported = self.supported();
        let states = crate::linux::plan::ALL_STATES
            .into_iter()
            .filter(|s| supported.contains(&self.state_atom(*s)))
            .collect();
        Support::new(
            supported.contains(&self.atoms._NET_WM_STATE),
            states,
            supported.contains(&self.atoms._NET_WM_DESKTOP),
        )
    }

    pub(crate) fn wm_supports_desktop(&self) -> bool {
        let supported = self.supported();
        supported.contains(&self.atoms._NET_WM_WINDOW_TYPE)
            && supported.contains(&self.atoms._NET_WM_WINDOW_TYPE_DESKTOP)
    }

    pub(crate) fn selection_owner(&self, selection: Atom) -> Window {
        self.conn
            .get_selection_owner(selection)
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|r| r.owner)
            .unwrap_or(0)
    }

    pub(crate) fn atom_name(&self, atom: Atom) -> String {
        self.conn
            .get_atom_name(atom)
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|r| String::from_utf8_lossy(&r.name).into_owned())
            .unwrap_or_else(|| format!("#{atom}"))
    }

    pub(crate) fn state_atom(&self, state: NetState) -> Atom {
        let a = &self.atoms;
        match state {
            NetState::Sticky => a._NET_WM_STATE_STICKY,
            NetState::SkipTaskbar => a._NET_WM_STATE_SKIP_TASKBAR,
            NetState::SkipPager => a._NET_WM_STATE_SKIP_PAGER,
            NetState::Below => a._NET_WM_STATE_BELOW,
            NetState::Above => a._NET_WM_STATE_ABOVE,
            NetState::MaximizedVert => a._NET_WM_STATE_MAXIMIZED_VERT,
            NetState::MaximizedHorz => a._NET_WM_STATE_MAXIMIZED_HORZ,
            NetState::Fullscreen => a._NET_WM_STATE_FULLSCREEN,
            NetState::Hidden => a._NET_WM_STATE_HIDDEN,
            NetState::Shaded => a._NET_WM_STATE_SHADED,
            NetState::Focused => a._NET_WM_STATE_FOCUSED,
        }
    }

    pub(crate) fn net_states(&self, atoms: &[Atom]) -> Vec<NetState> {
        crate::linux::plan::ALL_STATES
            .into_iter()
            .filter(|s| atoms.contains(&self.state_atom(*s)))
            .collect()
    }

    pub(crate) fn state_atoms(&self, states: &[NetState]) -> Vec<Atom> {
        states.iter().map(|s| self.state_atom(*s)).collect()
    }

    pub(crate) fn state_of(&self, window: Window) -> Vec<Atom> {
        self.get32(window, self.atoms._NET_WM_STATE)
            .unwrap_or_default()
    }

    /// Two atoms per message (EWMH: 0 remove, 1 add; source 2 is a pager or
    /// similar tool, which window managers obey).
    pub(crate) fn change_states(&self, window: Window, add: bool, states: &[NetState]) {
        for pair in states.chunks(2) {
            let first = self.state_atom(pair[0]);
            let second = pair.get(1).map(|s| self.state_atom(*s)).unwrap_or(0);
            self.root_message(
                window,
                self.atoms._NET_WM_STATE,
                [u32::from(add), first, second, 2, 0],
            );
        }
    }

    pub(crate) fn wait_until(&self, timeout: Duration, mut done: impl FnMut() -> bool) -> bool {
        let start = Instant::now();
        loop {
            if done() {
                return true;
            }
            if start.elapsed() >= timeout {
                return false;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

pub(crate) fn reply_error(call: &'static str) -> impl Fn(ReplyError) -> Error {
    move |error| match error {
        ReplyError::X11Error(e) if e.error_kind == x11rb::protocol::ErrorKind::Window => {
            Error::InvalidWindow
        }
        ReplyError::X11Error(e) => Error::Os {
            call,
            code: i32::from(e.error_code),
        },
        ReplyError::ConnectionError(_) => Error::Os { call, code: -1 },
    }
}

pub(crate) fn send_error(call: &'static str) -> impl Fn(ConnectionError) -> Error {
    move |_| Error::Os { call, code: -1 }
}
