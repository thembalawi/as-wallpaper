//! Mirrored input, for attached windows with [`crate::Icons::Above`]: the
//! desktop's transparent icon window takes the pointer, so the core watches
//! XInput 2.1 raw events on the root window (they arrive whatever window or
//! grab has the pointer), asks `QueryPointer` where the pointer is and what is
//! under it, and feeds the pure [`Router`]. Keys are selected only while a
//! window is engaged. Never selects `ButtonPress` on the root window, which
//! would take the desktop's clicks.
//!
//! The reader thread stamps each raw button and key as it reads it
//! ([`Stamper`]): its time, and for a button where the pointer is and what is
//! under it, for a key the modifiers, each asked of the server right then. The
//! library thread may handle the event later (it waits while it runs a
//! repair) and reports it with what the stamp says, so a delayed click keeps
//! its place and the time between two clicks. Raw events carry no position, so
//! a pointer that moves between a press and that read (the reader's wake-up
//! and one round trip) gives the press the place it moved to. Raw motion is
//! not stamped: a late move reports where the pointer is when it is handled,
//! and the hover a late move would only replay is dropped; a motion before a
//! button is reported at the button's stamped place.
//!
//! [`Mirror`]: library thread only. [`Stamper`]: reader thread only.

use std::collections::HashMap;

use x11rb::protocol::xinput::{self, ConnectionExt as _};
use x11rb::protocol::xkb::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{ConnectionExt as _, Window};
use x11rb::protocol::Event as XEvent;

use super::conn::Xc;
use super::registry;
use crate::input::{
    self, ClickSettings, KeyObservation, MouseAction, MouseObservation, Output, Router, Target,
};
use crate::linux::keysym::{self, Level};
use crate::linux::props::WmState;
use crate::linux::raw;
use crate::{Event, Point};

/// GTK's defaults (`gtk-double-click-time`, `gtk-double-click-distance`):
/// X11 itself has no double-click setting.
const CLICK_TIME_MS: u32 = 400;
const CLICK_DISTANCE: i32 = 5;

struct Keymap {
    min: u8,
    per: usize,
    syms: Vec<u32>,
}

pub(crate) struct Mirror {
    router: Router,
    targets: Vec<Target>,
    desks: Vec<Window>,
    active: Window,
    selected: u32,
    motion: bool,
    swapped: bool,
    keymap: Option<Keymap>,
    clients: HashMap<Window, Window>,
}

#[derive(Debug, Clone, Copy)]
struct PointerAt {
    point: Point,
    child: Window,
    mask: u16,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Stamp {
    time: u32,
    pointer: Option<PointerAt>,
    keys: Option<(u16, u8)>,
}

#[derive(Default)]
pub(crate) struct Stamper {
    last: Option<(u32, u32)>,
}

impl Stamper {
    /// Asks the server for the pointer (a button that means something) or the
    /// modifiers (a key): a round trip in the reader thread, never a lock.
    pub(crate) fn stamp(&mut self, x: &Xc, event: &XEvent, read_at: u32) -> Option<Stamp> {
        let (server, button) = match event {
            XEvent::XinputRawButtonPress(e) => (e.time, Some((e.detail, true))),
            XEvent::XinputRawButtonRelease(e) => (e.time, Some((e.detail, false))),
            XEvent::XinputRawKeyPress(e) | XEvent::XinputRawKeyRelease(e) => (e.time, None),
            _ => return None,
        };
        let time = raw::stamp(self.last, server, read_at);
        self.last = Some((server, time));
        let (pointer, keys) = match button {
            Some((detail, press)) => {
                let pointer = raw::button_action(detail, press)
                    .is_some()
                    .then(|| query_pointer(x))
                    .flatten();
                (pointer, None)
            }
            None => (None, Some(key_state(x))),
        };
        Some(Stamp {
            time,
            pointer,
            keys,
        })
    }
}

fn query_pointer(x: &Xc) -> Option<PointerAt> {
    let reply = x.conn.query_pointer(x.root).ok()?.reply().ok()?;
    Some(PointerAt {
        point: Point {
            x: i32::from(reply.root_x),
            y: i32::from(reply.root_y),
        },
        child: reply.child,
        mask: u16::from(reply.mask),
    })
}

fn key_state(x: &Xc) -> (u16, u8) {
    if x.ext.xkb {
        x.conn
            .xkb_get_state(xkb::ID::USE_CORE_KBD.into())
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|r| (u16::from(r.mods), u8::from(r.group)))
            .unwrap_or((0, 0))
    } else {
        (query_pointer(x).map(|p| p.mask).unwrap_or(0), 0)
    }
}

fn emit(out: Output) {
    for (hwnd, event) in out {
        registry::emit(Event::Input { hwnd, event });
    }
}

impl Mirror {
    pub(crate) fn new() -> Self {
        Mirror {
            router: Router::new(),
            targets: Vec::new(),
            desks: Vec::new(),
            active: 0,
            selected: 0,
            motion: false,
            swapped: false,
            keymap: None,
            clients: HashMap::new(),
        }
    }

    pub(crate) fn set_desks(&mut self, desks: Vec<Window>) {
        self.desks = desks;
        self.clients.clear();
    }

    pub(crate) fn set_active(&mut self, active: Window) {
        self.active = active;
    }

    pub(crate) fn refresh(&mut self, x: &Xc) {
        self.targets = registry::mirrored_targets();
        emit(self.router.set_targets(self.targets.clone()));
        self.swapped = x
            .conn
            .get_pointer_mapping()
            .ok()
            .and_then(|c| c.reply().ok())
            .is_some_and(|r| raw::buttons_swapped(&r.map));
        self.select(x);
    }

    fn target_ids(&self) -> Vec<Window> {
        self.targets.iter().map(|t| t.hwnd as Window).collect()
    }

    fn select(&mut self, x: &Xc) {
        if !x.ext.xinput {
            return;
        }
        let mut mask = 0u32;
        if input::wants_mouse(&self.targets) {
            mask |= u32::from(
                xinput::XIEventMask::RAW_MOTION
                    | xinput::XIEventMask::RAW_BUTTON_PRESS
                    | xinput::XIEventMask::RAW_BUTTON_RELEASE,
            );
        }
        if self.router.engaged().is_some() {
            mask |= u32::from(
                xinput::XIEventMask::RAW_KEY_PRESS | xinput::XIEventMask::RAW_KEY_RELEASE,
            );
        }
        if mask == self.selected {
            return;
        }
        let masks = [xinput::EventMask {
            deviceid: xinput::Device::ALL_MASTER.into(),
            mask: vec![xinput::XIEventMask::from(mask)],
        }];
        let _ = x.conn.xinput_xi_select_events(x.root, &masks);
        x.flush();
        self.selected = mask;
    }

    pub(crate) fn event(&mut self, x: &Xc, event: &XEvent, stamp: Option<Stamp>, now: u32) -> bool {
        match event {
            XEvent::XinputRawMotion(_) => self.motion = true,
            XEvent::XinputRawButtonPress(e) => self.button(x, e.detail, true, stamp, now),
            XEvent::XinputRawButtonRelease(e) => self.button(x, e.detail, false, stamp, now),
            XEvent::XinputRawKeyPress(e) => self.key(x, e.detail, true, stamp, now),
            XEvent::XinputRawKeyRelease(e) => self.key(x, e.detail, false, stamp, now),
            XEvent::MappingNotify(_) => {
                self.keymap = None;
                self.refresh(x);
            }
            _ => return false,
        }
        true
    }

    /// The client window of a top-level window: itself when it has
    /// `WM_STATE`, else the child that has it (a window manager's frame).
    fn client_of(&mut self, x: &Xc, top: Window) -> Window {
        if let Some(client) = self.clients.get(&top) {
            return *client;
        }
        let client = find_client(x, top, 2).unwrap_or(top);
        self.clients.insert(top, client);
        client
    }

    fn observe(&mut self, x: &Xc, action: MouseAction, pointer: Option<PointerAt>, time: u32) {
        let Some(pointer) = pointer.or_else(|| query_pointer(x)) else {
            return;
        };
        let client = (pointer.child != 0).then(|| self.client_of(x, pointer.child));
        let under = raw::under(client, &self.target_ids(), &self.desks);
        let engaged = self.router.engaged();
        let observation = MouseObservation {
            point: pointer.point,
            time,
            action,
            under,
            foreground: raw::foreground(self.active, x.root, &self.target_ids(), &self.desks),
            modifiers: raw::modifiers(pointer.mask),
            settings: ClickSettings {
                time_ms: CLICK_TIME_MS,
                width: CLICK_DISTANCE * 2,
                height: CLICK_DISTANCE * 2,
                swapped: self.swapped,
            },
        };
        emit(self.router.mouse(&observation));
        if engaged.is_none() && self.router.engaged().is_some() {
            // A new engagement: read the keymap fresh for its keys.
            self.keymap = None;
        }
        self.select(x);
    }

    pub(crate) fn flush_motion(&mut self, x: &Xc, now: u32) {
        if std::mem::take(&mut self.motion) {
            self.observe(x, MouseAction::Move, None, now);
        }
    }

    fn button(&mut self, x: &Xc, detail: u32, press: bool, stamp: Option<Stamp>, now: u32) {
        let Some(action) = raw::button_action(detail, press) else {
            return;
        };
        let time = stamp.map_or(now, |s| s.time);
        let pointer = stamp.and_then(|s| s.pointer).or_else(|| query_pointer(x));
        if std::mem::take(&mut self.motion) {
            self.observe(x, MouseAction::Move, pointer, time);
        }
        self.observe(x, action, pointer, time);
    }

    fn syms(&mut self, x: &Xc, keycode: u8) -> Vec<u32> {
        if self.keymap.is_none() {
            let count = x
                .max_keycode
                .saturating_sub(x.min_keycode)
                .saturating_add(1);
            self.keymap = x
                .conn
                .get_keyboard_mapping(x.min_keycode, count)
                .ok()
                .and_then(|c| c.reply().ok())
                .map(|r| Keymap {
                    min: x.min_keycode,
                    per: usize::from(r.keysyms_per_keycode),
                    syms: r.keysyms,
                });
        }
        let Some(map) = &self.keymap else {
            return Vec::new();
        };
        let Some(index) = keycode.checked_sub(map.min) else {
            return Vec::new();
        };
        let start = usize::from(index) * map.per;
        map.syms
            .get(start..start + map.per)
            .map(<[u32]>::to_vec)
            .unwrap_or_default()
    }

    fn key(&mut self, x: &Xc, detail: u32, down: bool, stamp: Option<Stamp>, now: u32) {
        if self.router.engaged().is_none() {
            return;
        }
        let Ok(keycode) = u8::try_from(detail) else {
            return;
        };
        let (mods, group) = stamp.and_then(|s| s.keys).unwrap_or_else(|| key_state(x));
        let now = stamp.map_or(now, |s| s.time);
        let syms = self.syms(x, keycode);
        let level = Level {
            group,
            shift: mods & 0x01 != 0,
            caps: mods & 0x02 != 0,
            num_lock: mods & 0x10 != 0,
            level3: mods & 0x80 != 0,
        };
        let chosen = keysym::pick(&syms, level);
        let base = keysym::base(&syms, group);
        let observation = KeyObservation {
            vk: keysym::vk(keycode, base, chosen),
            scan: keysym::scan(keycode),
            down,
            time: now,
            text: keysym::char_of(chosen).map(String::from),
            modifier: keysym::modifier_of(base),
            modifiers: raw::modifiers(mods),
            foreground: raw::foreground(self.active, x.root, &self.target_ids(), &self.desks),
        };
        emit(self.router.key(observation));
        self.select(x);
    }

    pub(crate) fn flush(&mut self, now: u32) {
        emit(self.router.flush(now));
    }

    pub(crate) fn next_flush(&self, now: u32) -> Option<u32> {
        self.router.next_flush(now)
    }
}

fn find_client(x: &Xc, window: Window, depth: u8) -> Option<Window> {
    if x.get32(window, x.atoms.WM_STATE).is_some() && x.wm_state(window) != WmState::Withdrawn {
        return Some(window);
    }
    if depth == 0 {
        return None;
    }
    let tree = x.conn.query_tree(window).ok()?.reply().ok()?;
    tree.children
        .iter()
        .rev()
        .find_map(|child| find_client(x, *child, depth - 1))
}
