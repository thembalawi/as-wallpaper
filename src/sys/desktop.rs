//! The desktop layer: a snapshot of explorer's window tree as plain structs,
//! pure discovery over it, and the attach, reconcile and detach steps that
//! run on the host window's own thread.
//!
//! Raised desktop (Windows 11 24H2 and later): Progman has
//! `WS_EX_NOREDIRECTIONBITMAP`; its children are `SHELLDLL_DefView` (icons)
//! and a `WorkerW` (wallpaper) that must stay the last child. A wallpaper
//! window becomes a layered child of Progman directly below DefView.
//!
//! Classic desktop: a top-level window other than Progman holds DefView; the
//! next top-level `WorkerW` after it in z-order is the wallpaper layer, and a
//! wallpaper window becomes its child.

use windows::core::w;
use windows::Win32::Foundation::{COLORREF, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, PostMessageW, SetLayeredWindowAttributes, SetParent, SetWindowLongPtrW,
    SetWindowPlacement, SetWindowPos, GWLP_HWNDPARENT, HWND_BOTTOM, HWND_NOTOPMOST, HWND_TOPMOST,
    LWA_ALPHA, SET_WINDOW_POS_FLAGS, SWP_ASYNCWINDOWPOS, SWP_FRAMECHANGED, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SW_HIDE, SW_SHOWNOACTIVATE, WS_CAPTION, WS_CHILD,
    WS_DISABLED, WS_EX_APPWINDOW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_WINDOWEDGE, WS_MAXIMIZE, WS_MINIMIZE, WS_POPUP,
    WS_THICKFRAME, WS_VISIBLE,
};

use super::registry::{self, Original};
use super::{agent, dump, owner, shell, win};
use crate::geometry::{self, Insets};
use crate::{Attached, Cause, DesktopMode, Error, Event, Level, Monitor, Placement, Rect, Result};

const DEFVIEW: &str = "SHELLDLL_DefView";
const WORKERW: &str = "WorkerW";
const PROGMAN: &str = "Progman";

#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct Node {
    pub hwnd: isize,
    pub class: String,
    pub style: u32,
    pub ex_style: u32,
    pub visible: bool,
    pub rect: Rect,
    /// Filled only by a full capture (for the dump).
    pub children: Vec<Node>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct TopLevel {
    pub node: Node,
    pub defview: Option<isize>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct Snapshot {
    pub progman: Option<Node>,
    pub progman_children: Vec<Node>,
    /// Empty after a cheap capture on a raised desktop, where they play no part.
    pub top_level: Vec<TopLevel>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Layer {
    pub mode: DesktopMode,
    pub progman: isize,
    pub defview: isize,
    pub parent: isize,
    pub insert_after: Option<isize>,
    pub workerw: Option<isize>,
    pub workerw_misordered: bool,
}

impl Layer {
    pub(crate) fn ready(&self) -> bool {
        match self.mode {
            DesktopMode::Raised => self.defview != 0 && self.workerw.is_some(),
            DesktopMode::Classic => self.parent != 0 && self.defview != 0,
            DesktopMode::DesktopType | DesktopMode::DesktopLevel => false,
        }
    }

    /// An attached window can be kept in place (a raised window survives a
    /// missing WorkerW; a classic one cannot outlive its parent).
    pub(crate) fn usable(&self) -> bool {
        match self.mode {
            DesktopMode::Raised => self.defview != 0,
            DesktopMode::Classic => self.parent != 0,
            DesktopMode::DesktopType | DesktopMode::DesktopLevel => false,
        }
    }
}

/// Detects the raised desktop by Progman's `WS_EX_NOREDIRECTIONBITMAP`, never
/// by build number.
pub(crate) fn discover(snapshot: &Snapshot) -> Option<Layer> {
    let progman = snapshot.progman.as_ref()?;
    if progman.ex_style & WS_EX_NOREDIRECTIONBITMAP.0 != 0 {
        let children = &snapshot.progman_children;
        let defview = children
            .iter()
            .find(|c| c.class == DEFVIEW)
            .map(|c| c.hwnd)
            .unwrap_or(0);
        // Never a top-level WorkerW here: many hidden ones exist.
        let workerw = children.iter().find(|c| c.class == WORKERW).map(|c| c.hwnd);
        let workerw_misordered =
            workerw.is_some_and(|w| children.last().map(|c| c.hwnd) != Some(w));
        return Some(Layer {
            mode: DesktopMode::Raised,
            progman: progman.hwnd,
            defview,
            parent: progman.hwnd,
            insert_after: (defview != 0).then_some(defview),
            workerw,
            workerw_misordered,
        });
    }
    let top = &snapshot.top_level;
    let holder = top
        .iter()
        .position(|t| t.defview.is_some() && t.node.class != PROGMAN);
    let (defview, workerw) = match holder {
        Some(index) => (
            top[index].defview.unwrap_or(0),
            top[index + 1..]
                .iter()
                .find(|t| t.node.class == WORKERW)
                .map(|t| t.node.hwnd),
        ),
        // Not split yet: DefView still sits in Progman.
        None => {
            let in_children = snapshot
                .progman_children
                .iter()
                .find(|c| c.class == DEFVIEW);
            (in_children.map(|c| c.hwnd).unwrap_or(0), None)
        }
    };
    Some(Layer {
        mode: DesktopMode::Classic,
        progman: progman.hwnd,
        defview,
        parent: workerw.unwrap_or(0),
        insert_after: None,
        workerw,
        workerw_misordered: false,
    })
}

/// Raised z-order rule: `window` is below DefView and above the WorkerW.
pub(crate) fn zorder_ok(
    children: &[isize],
    defview: isize,
    window: isize,
    workerw: Option<isize>,
) -> bool {
    let index = |h: isize| children.iter().position(|c| *c == h);
    let (Some(d), Some(i)) = (index(defview), index(window)) else {
        return false;
    };
    match workerw.map(index) {
        Some(Some(w)) => d < i && i < w,
        Some(None) | None => d < i,
    }
}

/// The window style while attached: a child without frame or caption, never
/// maximised or minimised (a child keeps those bits and resizes oddly).
pub(crate) fn attached_style(style: u32) -> u32 {
    (style | WS_CHILD.0)
        & !(WS_POPUP.0 | WS_CAPTION.0 | WS_THICKFRAME.0 | WS_MAXIMIZE.0 | WS_MINIMIZE.0)
}

/// Whether a restored window is topmost: pinned now, or made topmost by the
/// host itself before this library touched it. A topmost bit the library
/// added for `Level::Pinned` never outlives the pin.
pub(crate) fn restore_topmost(pinned: bool, host_topmost: bool) -> bool {
    pinned || host_topmost
}

pub(crate) fn unpin_clears_topmost(before: Level, host_topmost: bool) -> bool {
    before == Level::Pinned && !host_topmost
}

/// Whether the host made the window topmost itself, judged at attach: an
/// earlier pin recorded it in the entry; otherwise the current style says.
pub(crate) fn host_topmost(pinned_entry: Option<bool>, ex_style: u32) -> bool {
    pinned_entry.unwrap_or(ex_style & WS_EX_TOPMOST.0 != 0)
}

/// The extended style while attached. Raised children must be layered.
pub(crate) fn attached_ex_style(ex_style: u32, mode: DesktopMode) -> u32 {
    let ex = (ex_style | WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0)
        & !(WS_EX_APPWINDOW.0 | WS_EX_WINDOWEDGE.0);
    match mode {
        DesktopMode::Raised => ex | WS_EX_LAYERED.0,
        DesktopMode::Classic | DesktopMode::DesktopType | DesktopMode::DesktopLevel => ex,
    }
}

/// The style to restore on detach: the original, keeping the host's current
/// visible and enabled state.
pub(crate) fn restored_style(original: u32, current: u32) -> u32 {
    let live = WS_VISIBLE.0 | WS_DISABLED.0;
    (original & !live) | (current & live)
}

fn node(hwnd: isize, deep: bool) -> Node {
    Node {
        hwnd,
        class: win::class_name(hwnd),
        style: win::style(hwnd),
        ex_style: win::ex_style(hwnd),
        visible: win::visible(hwnd),
        rect: win::window_rect(hwnd),
        children: if deep {
            win::children(hwnd)
                .into_iter()
                .map(|c| node(c, false))
                .collect()
        } else {
            Vec::new()
        },
    }
}

unsafe extern "system" fn collect_top_level(
    hwnd: windows::Win32::Foundation::HWND,
    out: LPARAM,
) -> windows::core::BOOL {
    let out = &mut *(out.0 as *mut Vec<isize>);
    out.push(win::raw(hwnd));
    windows::core::BOOL(1)
}

/// Reads only window data that needs no message to explorer, so it is safe on
/// the library's thread. `full` also captures grandchildren and, on a raised
/// desktop, the top-level WorkerW windows.
pub(crate) fn capture(full: bool) -> Snapshot {
    let mut snapshot = Snapshot::default();
    let progman = win::find_window(w!("Progman"));
    if progman != 0 {
        let root = node(progman, false);
        snapshot.progman_children = win::children(progman)
            .into_iter()
            .map(|c| node(c, full))
            .collect();
        snapshot.progman = Some(root);
    }
    let raised = snapshot
        .progman
        .as_ref()
        .is_some_and(|p| p.ex_style & WS_EX_NOREDIRECTIONBITMAP.0 != 0);
    if full || !raised {
        let mut all: Vec<isize> = Vec::new();
        unsafe {
            let _ = EnumWindows(
                Some(collect_top_level),
                LPARAM(&mut all as *mut Vec<isize> as isize),
            );
        }
        for hwnd in all {
            let class = win::class_name(hwnd);
            if class == WORKERW || class == PROGMAN {
                let defview = win::find_child(hwnd, w!("SHELLDLL_DefView"));
                snapshot.top_level.push(TopLevel {
                    node: node(hwnd, false),
                    defview: (defview != 0).then_some(defview),
                });
            }
        }
    }
    snapshot
}

pub(crate) fn current_layer() -> Option<Layer> {
    discover(&capture(false))
}

/// Asks Progman to create the wallpaper layer. Only when it is missing:
/// sent while the layer exists, it can rebuild it and destroy the managed windows.
pub(crate) fn request_layer(progman: isize) {
    if progman != 0 {
        unsafe {
            let _ = PostMessageW(Some(win::hwnd(progman)), 0x052C, WPARAM(0xD), LPARAM(1));
        }
    }
}

/// Asynchronous: the WorkerW belongs to explorer.
pub(crate) fn fix_workerw(layer: &Layer) {
    if let (DesktopMode::Raised, true, Some(workerw)) =
        (layer.mode, layer.workerw_misordered, layer.workerw)
    {
        unsafe {
            let _ = SetWindowPos(
                win::hwnd(workerw),
                Some(HWND_BOTTOM),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
            );
        }
    }
}

/// Reads only, so it is safe on the library's thread; a failure leads to a
/// posted reconcile.
pub(crate) fn verify(snapshot: &Snapshot, layer: &Layer, hwnd: isize, rect: Rect) -> bool {
    if !layer.usable() || win::parent(hwnd) != layer.parent || win::style(hwnd) & WS_CHILD.0 == 0 {
        return false;
    }
    if layer.mode == DesktopMode::Raised {
        let children: Vec<isize> = snapshot.progman_children.iter().map(|c| c.hwnd).collect();
        if !zorder_ok(&children, layer.defview, hwnd, layer.workerw) {
            return false;
        }
    }
    win::client_rect(hwnd) == rect
}

pub(crate) fn capture_original(hwnd: isize) -> Original {
    let style = win::style(hwnd);
    let top_level = style & WS_CHILD.0 == 0;
    Original {
        style,
        ex_style: win::ex_style(hwnd),
        parent: if top_level { 0 } else { win::parent(hwnd) },
        owner: if top_level { win::owner_of(hwnd) } else { 0 },
        maximized: if top_level && style & WS_MAXIMIZE.0 != 0 {
            win::placement(hwnd)
        } else {
            None
        },
        maximized_work: geometry::monitor_for(&win::monitors(), win::window_rect(hwnd))
            .map(|m| m.work_area)
            .unwrap_or_default(),
        window: win::window_rect(hwnd),
        client: win::client_rect(hwnd),
    }
}

pub(crate) fn monitor_info(monitors: &[Monitor], rect: Rect) -> (f32, Option<String>) {
    match geometry::monitor_for(monitors, rect) {
        Some(m) => (m.scale, Some(m.device.clone())),
        None => (1.0, None),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Applied {
    pub reparented: bool,
    pub restyled: bool,
    pub rect: Rect,
    pub scale: f32,
    pub monitor: Option<String>,
}

fn position(
    hwnd: isize,
    layer: &Layer,
    relative: Option<Rect>,
    extra: SET_WINDOW_POS_FLAGS,
) -> Result<()> {
    let mut flags = SWP_NOACTIVATE | extra;
    let insert = match layer.insert_after {
        Some(after) => Some(win::hwnd(after)),
        None => {
            flags |= SWP_NOZORDER;
            None
        }
    };
    let r = relative.unwrap_or_default();
    if relative.is_none() {
        flags |= SWP_NOMOVE | SWP_NOSIZE;
    }
    unsafe { SetWindowPos(win::hwnd(hwnd), insert, r.x, r.y, r.width, r.height, flags) }
        .map_err(|e| win::os("SetWindowPos", e))
}

/// Brings a window to the attached state for `layer`: styles, parent,
/// z-order, position. Idempotent: does nothing when all already match.
/// Runs on the window's own thread. With `strict`, a placement that matches
/// no monitor is an error; otherwise the window keeps its position.
pub(crate) fn apply(
    hwnd: isize,
    layer: &Layer,
    placement: &Placement,
    original: &Original,
    strict: bool,
) -> Result<Applied> {
    let before_style = win::style(hwnd);
    let before_ex = win::ex_style(hwnd);
    let want_style = attached_style(before_style);
    let want_ex = attached_ex_style(before_ex, layer.mode);
    let restyled = want_style != before_style || want_ex != before_ex;
    // Styles before SetParent: some engines fail to become layered after it.
    if want_style != before_style {
        win::set_style(hwnd, want_style);
    }
    if want_ex != before_ex {
        win::set_ex_style(hwnd, want_ex);
    }
    // A window the host made layered (software rendering) keeps its own
    // attributes; one the crate made layered needs alpha 255 to show anything.
    let we_layer = original.ex_style & WS_EX_LAYERED.0 == 0 && before_ex & WS_EX_LAYERED.0 == 0;
    if layer.mode == DesktopMode::Raised && we_layer {
        unsafe { SetLayeredWindowAttributes(win::hwnd(hwnd), COLORREF(0), 255, LWA_ALPHA) }
            .map_err(|e| win::os("SetLayeredWindowAttributes", e))?;
    }
    let reparented = win::parent(hwnd) != layer.parent;
    if reparented {
        unsafe { SetParent(win::hwnd(hwnd), Some(win::hwnd(layer.parent))) }
            .map_err(|e| win::os("SetParent", e))?;
    }

    let monitors = win::monitors();
    let target = match geometry::target(placement, &monitors, original.client) {
        Ok(rect) => Some(rect),
        Err(error) if strict => return Err(error),
        Err(_) => None,
    };
    let order_ok = match layer.mode {
        DesktopMode::Raised => zorder_ok(
            &win::children(layer.parent),
            layer.defview,
            hwnd,
            layer.workerw,
        ),
        DesktopMode::Classic | DesktopMode::DesktopType | DesktopMode::DesktopLevel => true,
    };
    let frame = if restyled {
        SWP_FRAMECHANGED
    } else {
        SET_WINDOW_POS_FLAGS(0)
    };
    match target {
        Some(target) => {
            let insets = Insets::between(win::window_rect(hwnd), win::client_rect(hwnd));
            let want = geometry::expand(target, insets);
            if want != win::window_rect(hwnd) || !order_ok || restyled || reparented {
                let origin = win::client_origin(layer.parent);
                position(hwnd, layer, Some(geometry::to_parent(want, origin)), frame)?;
                // The frame change can alter the insets; correct once.
                let after = Insets::between(win::window_rect(hwnd), win::client_rect(hwnd));
                if after != insets {
                    let relative = geometry::to_parent(geometry::expand(target, after), origin);
                    let no_order = Layer {
                        insert_after: None,
                        ..*layer
                    };
                    position(hwnd, &no_order, Some(relative), SET_WINDOW_POS_FLAGS(0))?;
                }
            }
        }
        None if !order_ok || restyled || reparented => position(hwnd, layer, None, frame)?,
        None => {}
    }
    if workerw_misordered(layer) {
        // Explorer's window: the library thread moves it, never this thread,
        // which shares explorer's input queue after SetParent.
        owner::send(owner::Command::FixLayer);
    }

    let rect = win::client_rect(hwnd);
    let (scale, monitor) = monitor_info(&monitors, rect);
    Ok(Applied {
        reparented,
        restyled,
        rect,
        scale,
        monitor,
    })
}

fn workerw_misordered(layer: &Layer) -> bool {
    match (layer.mode, layer.workerw) {
        (DesktopMode::Raised, Some(workerw)) => {
            win::children(layer.parent).last() != Some(&workerw)
        }
        _ => false,
    }
}

/// Window thread only, with the registry entry already marked not attached so
/// the agent no longer guards the styles. Never activates the window. A
/// maximised window comes back maximised, visible or hidden, with its
/// restore-down size.
pub(crate) fn restore(hwnd: isize, original: &Original, topmost: bool) {
    let target = win::hwnd(hwnd);
    let parent = (original.parent != 0).then(|| win::hwnd(original.parent));
    unsafe {
        let _ = SetParent(target, parent);
    }
    let style = restored_style(original.style, win::style(hwnd));
    // Maximised: first the restore-down rect through the placement, then the
    // maximise bit and rect below. SW_SHOWMAXIMIZED would activate.
    win::set_style(
        hwnd,
        if original.maximized.is_some() {
            style & !WS_MAXIMIZE.0
        } else {
            style
        },
    );
    let was_topmost =
        win::ex_style(hwnd) & WS_EX_TOPMOST.0 != 0 || original.ex_style & WS_EX_TOPMOST.0 != 0;
    win::set_ex_style(hwnd, original.ex_style & !WS_EX_TOPMOST.0);
    if original.parent == 0 && original.owner != 0 && win::is_window(original.owner) {
        unsafe {
            SetWindowLongPtrW(target, GWLP_HWNDPARENT, original.owner);
        }
    }
    let insert = if topmost {
        Some(HWND_TOPMOST)
    } else if was_topmost {
        Some(HWND_NOTOPMOST)
    } else {
        None
    };
    let mut flags = SWP_NOACTIVATE | SWP_FRAMECHANGED;
    if insert.is_none() {
        flags |= SWP_NOZORDER;
    }
    if let (Some(mut placement), 0) = (original.maximized, original.parent) {
        placement.showCmd = if win::visible(hwnd) {
            SW_SHOWNOACTIVATE.0 as u32
        } else {
            SW_HIDE.0 as u32
        };
        unsafe {
            let _ = SetWindowPlacement(target, &placement);
        }
        win::set_style(hwnd, win::style(hwnd) | WS_MAXIMIZE.0);
    }
    let rect = if original.parent != 0 {
        geometry::to_parent(original.window, win::client_origin(original.parent))
    } else if original.maximized.is_some() {
        // The monitors may have changed while attached: fit the current
        // work area of the monitor the window was maximised on.
        match geometry::monitor_for(&win::monitors(), original.window) {
            Some(m) if original.maximized_work.width > 0 => {
                geometry::refit_maximized(original.window, original.maximized_work, m.work_area)
            }
            _ => original.window,
        }
    } else {
        original.window
    };
    unsafe {
        let _ = SetWindowPos(
            target,
            insert,
            rect.x,
            rect.y,
            rect.width,
            rect.height,
            flags,
        );
    }
}

fn restore_entry(hwnd: isize, original: &Original) {
    let (pinned, host) = registry::with(hwnd, |e| (e.state.level == Level::Pinned, e.was_topmost))
        .unwrap_or((false, false));
    restore(hwnd, original, restore_topmost(pinned, host));
}

fn info(mode: DesktopMode, applied: &Applied) -> Attached {
    Attached {
        mode,
        rect: applied.rect,
        scale: applied.scale,
        monitor: applied.monitor.clone(),
        pending: false,
        icons: crate::Icons::Above,
    }
}

fn record(hwnd: isize, layer: &Layer) {
    let shell_pid = win::thread_of(layer.parent).1;
    registry::update(hwnd, |e| {
        e.mode = Some(layer.mode);
        e.parent = layer.parent;
        e.shell_pid = shell_pid;
        e.insert_after = layer.insert_after.unwrap_or(0);
    });
}

fn store(hwnd: isize, applied: &Applied) {
    registry::update(hwnd, |e| {
        e.state.rect = applied.rect;
        e.state.scale = applied.scale;
        e.state.monitor = applied.monitor.clone();
    });
}

/// Drops the entry after a failed or finished attach, unless a level still
/// needs the agent. Window thread only (removes the subclass).
pub(crate) fn release(hwnd: isize) {
    let keep = registry::with(hwnd, |e| e.state.level != Level::Normal).unwrap_or(false);
    if keep {
        registry::update(hwnd, |e| {
            e.state.attached = false;
            e.state.pending = false;
            e.original = None;
            e.mode = None;
            e.parent = 0;
            e.insert_after = 0;
            e.retries = 0;
            e.reconcile_posted = None;
        });
    } else {
        registry::remove(hwnd);
        agent::remove(hwnd);
    }
}

pub(crate) fn attach(
    hwnd: isize,
    placement: Placement,
    input: crate::InputOptions,
) -> Result<Attached> {
    let _dpi = win::DpiScope::new();
    if let Some(entry) = registry::get(hwnd).filter(|e| e.state.attached || e.state.pending) {
        return reattach(hwnd, entry, placement, input);
    }
    if win::is_iconic(hwnd) {
        return Err(Error::InvalidArgument(
            "the window is minimised: restore it before attaching",
        ));
    }
    let original = capture_original(hwnd);
    let monitors = win::monitors();
    geometry::target(&placement, &monitors, original.client)?;
    let (scale, monitor) = monitor_info(&monitors, original.client);
    let existing = registry::get(hwnd);
    let pinned_entry = existing
        .as_ref()
        .filter(|e| e.state.level == Level::Pinned)
        .map(|e| e.was_topmost);
    let mut entry = registry::new_entry(
        existing.as_ref().map(|e| e.state.level).unwrap_or_default(),
        original.client,
        scale,
        monitor.clone(),
    );
    entry.state.placement = placement.clone();
    entry.state.input = input;
    entry.original = Some(original);
    entry.was_topmost = host_topmost(pinned_entry, original.ex_style);
    registry::insert(hwnd, entry);
    if let Err(error) = agent::install(hwnd) {
        release(hwnd);
        return Err(error);
    }
    owner::enable_recovery();

    let layer = current_layer();
    match layer {
        Some(layer) if layer.ready() => {
            record(hwnd, &layer);
            registry::update(hwnd, |e| e.state.attached = true);
            match apply(hwnd, &layer, &placement, &original, true) {
                Ok(applied) => {
                    store(hwnd, &applied);
                    let attached = info(layer.mode, &applied);
                    registry::emit(Event::Attached {
                        hwnd,
                        info: attached.clone(),
                    });
                    owner::send(owner::Command::Refresh);
                    Ok(attached)
                }
                Err(error) => {
                    registry::update(hwnd, |e| e.state.attached = false);
                    restore_entry(hwnd, &original);
                    release(hwnd);
                    Err(error)
                }
            }
        }
        other => {
            let mode = other.map(|l| l.mode).unwrap_or(owner::last_mode());
            if let Some(layer) = other.filter(|l| l.workerw.is_none()) {
                request_layer(layer.progman);
            }
            registry::update(hwnd, |e| {
                e.state.pending = true;
                e.mode = Some(mode);
            });
            owner::send(owner::Command::Pending);
            Ok(Attached {
                mode,
                rect: original.client,
                scale,
                monitor,
                pending: true,
                icons: crate::Icons::Above,
            })
        }
    }
}

fn reattach(
    hwnd: isize,
    entry: registry::Entry,
    placement: Placement,
    input: crate::InputOptions,
) -> Result<Attached> {
    let original = entry.original.ok_or(Error::NotAttached)?;
    geometry::target(&placement, &win::monitors(), original.client)?;
    registry::update(hwnd, |e| {
        e.state.placement = placement;
        e.state.input = input;
    });
    owner::send(owner::Command::Refresh);
    if entry.state.pending {
        let mode = entry.mode.unwrap_or(owner::last_mode());
        let s = entry.state;
        return Ok(Attached {
            mode,
            rect: s.rect,
            scale: s.scale,
            monitor: s.monitor,
            pending: true,
            icons: crate::Icons::Above,
        });
    }
    reconcile(hwnd, None);
    let entry = registry::get(hwnd).ok_or(Error::NotAttached)?;
    let s = entry.state;
    if !s.attached {
        return Err(Error::DesktopNotFound);
    }
    let mode = entry.mode.unwrap_or(owner::last_mode());
    Ok(Attached {
        mode,
        rect: s.rect,
        scale: s.scale,
        monitor: s.monitor,
        pending: false,
        icons: crate::Icons::Above,
    })
}

/// Idempotent. Window thread only: the agent calls it for
/// `AsWallpaperReconcile`, and `set_placement` calls it directly on the
/// window's thread. `cause` is `None` for a placement change or a pending
/// attach completing.
pub(crate) fn reconcile(hwnd: isize, cause: Option<Cause>) {
    let Some(entry) = registry::get(hwnd) else {
        agent::remove(hwnd);
        return;
    };
    registry::update(hwnd, |e| e.reconcile_posted = None);
    if !entry.state.attached && !entry.state.pending {
        if entry.state.level == Level::Normal {
            release(hwnd);
        }
        return;
    }
    if cause.is_some() && !owner::recovery_enabled() {
        return;
    }
    let Some(original) = entry.original else {
        return;
    };
    let _dpi = win::DpiScope::new();
    let Some(layer) = current_layer() else {
        return;
    };
    owner::note_mode(layer.mode);

    if entry.state.pending {
        if !layer.ready() {
            return;
        }
        // Check-and-set: the library's thread may have failed this attach since the
        // entry was read; then it already sent AttachFailed.
        let claimed = registry::modify(hwnd, |e| {
            let claimed = e.state.pending;
            if claimed {
                e.state.attached = true;
                e.state.pending = false;
                e.retries = 0;
            }
            claimed
        })
        .unwrap_or(false);
        if !claimed {
            return;
        }
        record(hwnd, &layer);
        match apply(hwnd, &layer, &entry.state.placement, &original, true) {
            Ok(applied) => {
                store(hwnd, &applied);
                registry::emit(Event::Attached {
                    hwnd,
                    info: info(layer.mode, &applied),
                });
                owner::send(owner::Command::Refresh);
            }
            Err(error) => {
                registry::update(hwnd, |e| e.state.attached = false);
                restore_entry(hwnd, &original);
                release(hwnd);
                registry::emit(Event::AttachFailed {
                    hwnd,
                    error,
                    dump: dump::dump(),
                });
            }
        }
        return;
    }

    if !layer.usable() {
        return;
    }
    record(hwnd, &layer);
    if let Ok(applied) = apply(hwnd, &layer, &entry.state.placement, &original, false) {
        store(hwnd, &applied);
        if let (true, Some(cause)) = (applied.reparented || applied.restyled, cause) {
            registry::emit(Event::Reattached { hwnd, cause });
        }
        let s = &entry.state;
        if applied.rect != s.rect || applied.scale != s.scale || applied.monitor != s.monitor {
            registry::emit(Event::Geometry {
                hwnd,
                rect: applied.rect,
                scale: applied.scale,
                monitor: applied.monitor,
            });
        }
    }
}

pub(crate) fn detach(hwnd: isize) -> Result<()> {
    let entry = registry::get(hwnd)
        .filter(|e| e.state.attached || e.state.pending)
        .ok_or(Error::NotAttached)?;
    let _dpi = win::DpiScope::new();
    registry::update(hwnd, |e| {
        e.state.attached = false;
        e.state.pending = false;
    });
    if entry.state.attached {
        if let Some(original) = entry.original {
            restore_entry(hwnd, &original);
        }
        let _ = shell::repaint();
    }
    release(hwnd);
    owner::send(owner::Command::Refresh);
    registry::emit(Event::Detached { hwnd });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROGMAN_RAISED_EX: u32 = 0x0020_0000 | 0x0000_0080; // NOREDIRECTIONBITMAP | TOOLWINDOW
    const PROGMAN_CLASSIC_EX: u32 = 0x0000_0080;

    fn n(hwnd: isize, class: &str) -> Node {
        Node {
            hwnd,
            class: class.into(),
            visible: true,
            ..Default::default()
        }
    }

    fn top(hwnd: isize, class: &str, defview: Option<isize>) -> TopLevel {
        TopLevel {
            node: n(hwnd, class),
            defview,
        }
    }

    /// Raised desktop (Windows 11 24H2 and later): Progman holds DefView then
    /// WorkerW, and many hidden 136x39 top-level WorkerW windows exist.
    fn raised(children: Vec<Node>) -> Snapshot {
        let mut top_level = vec![top(0x100, PROGMAN, Some(0x110))];
        for i in 0..12 {
            let mut t = top(0x500 + i, WORKERW, None);
            t.node.visible = false;
            t.node.rect = Rect::new(0, 0, 136, 39);
            top_level.push(t);
        }
        Snapshot {
            progman: Some(Node {
                ex_style: PROGMAN_RAISED_EX,
                ..n(0x100, PROGMAN)
            }),
            progman_children: children,
            top_level,
        }
    }

    #[test]
    fn raised_layout_targets_progman_below_defview() {
        let snap = raised(vec![n(0x110, DEFVIEW), n(0x120, WORKERW)]);
        let layer = discover(&snap).unwrap();
        assert_eq!(layer.mode, DesktopMode::Raised);
        assert_eq!(layer.parent, 0x100);
        assert_eq!(layer.defview, 0x110);
        assert_eq!(layer.insert_after, Some(0x110));
        assert_eq!(layer.workerw, Some(0x120), "never a top-level WorkerW");
        assert!(!layer.workerw_misordered);
        assert!(layer.ready() && layer.usable());
    }

    #[test]
    fn raised_with_our_window_in_place() {
        let snap = raised(vec![
            n(0x110, DEFVIEW),
            n(0x900, "Chrome_WidgetWin_1"),
            n(0x120, WORKERW),
        ]);
        let layer = discover(&snap).unwrap();
        assert!(!layer.workerw_misordered);
        let ids: Vec<isize> = snap.progman_children.iter().map(|c| c.hwnd).collect();
        assert!(zorder_ok(&ids, layer.defview, 0x900, layer.workerw));
    }

    #[test]
    fn raised_wrong_zorder_is_detected() {
        let snap = raised(vec![n(0x110, DEFVIEW), n(0x120, WORKERW), n(0x900, "Ours")]);
        let layer = discover(&snap).unwrap();
        assert!(layer.workerw_misordered);
        let ids: Vec<isize> = snap.progman_children.iter().map(|c| c.hwnd).collect();
        assert!(!zorder_ok(&ids, layer.defview, 0x900, layer.workerw));
        assert!(!zorder_ok(
            &[0x900, 0x110, 0x120],
            0x110,
            0x900,
            Some(0x120)
        ));
        assert!(!zorder_ok(&ids, 0x110, 0x999, Some(0x120)));
    }

    #[test]
    fn raised_missing_workerw_is_not_ready_but_usable() {
        let snap = raised(vec![n(0x110, DEFVIEW)]);
        let layer = discover(&snap).unwrap();
        assert_eq!(layer.workerw, None);
        assert!(!layer.ready());
        assert!(layer.usable());
        assert!(zorder_ok(&[0x110, 0x900], 0x110, 0x900, None));
    }

    #[test]
    fn raised_missing_defview_is_unusable() {
        let snap = raised(vec![n(0x120, WORKERW)]);
        let layer = discover(&snap).unwrap();
        assert!(!layer.ready() && !layer.usable());
        assert_eq!(layer.insert_after, None);
    }

    /// Windows 10 22H2 after the split: a WorkerW holds DefView, the next
    /// top-level WorkerW is the wallpaper, Progman is empty at the bottom.
    #[test]
    fn classic_layout_targets_next_workerw() {
        let snap = Snapshot {
            progman: Some(Node {
                ex_style: PROGMAN_CLASSIC_EX,
                ..n(0x100, PROGMAN)
            }),
            progman_children: vec![],
            top_level: vec![
                top(0x300, WORKERW, None),
                top(0x200, WORKERW, Some(0x210)),
                top(0x220, WORKERW, None),
                top(0x100, PROGMAN, None),
            ],
        };
        let layer = discover(&snap).unwrap();
        assert_eq!(layer.mode, DesktopMode::Classic);
        assert_eq!(layer.defview, 0x210);
        assert_eq!(
            layer.parent, 0x220,
            "the WorkerW after the DefView holder, not the one before"
        );
        assert_eq!(layer.insert_after, None);
        assert!(layer.ready());
    }

    #[test]
    fn classic_before_split_is_missing() {
        let snap = Snapshot {
            progman: Some(Node {
                ex_style: PROGMAN_CLASSIC_EX,
                ..n(0x100, PROGMAN)
            }),
            progman_children: vec![n(0x110, DEFVIEW)],
            top_level: vec![top(0x300, WORKERW, None), top(0x100, PROGMAN, Some(0x110))],
        };
        let layer = discover(&snap).unwrap();
        assert_eq!(layer.mode, DesktopMode::Classic);
        assert_eq!(layer.defview, 0x110);
        assert_eq!(layer.parent, 0);
        assert!(!layer.ready() && !layer.usable());
    }

    #[test]
    fn no_progman_means_no_desktop() {
        assert_eq!(discover(&Snapshot::default()), None);
    }

    #[test]
    fn style_masks() {
        let popup = WS_POPUP.0 | WS_VISIBLE.0 | WS_CAPTION.0 | WS_THICKFRAME.0;
        let style = attached_style(popup);
        assert_eq!(style, WS_CHILD.0 | WS_VISIBLE.0);
        let ex = attached_ex_style(WS_EX_APPWINDOW.0 | WS_EX_WINDOWEDGE.0, DesktopMode::Raised);
        assert_eq!(
            ex,
            WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0 | WS_EX_LAYERED.0
        );
        let ex = attached_ex_style(WS_EX_APPWINDOW.0, DesktopMode::Classic);
        assert_eq!(ex, WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0);
        assert_eq!(attached_style(style), style, "idempotent");
    }

    #[test]
    fn attached_style_drops_maximise_and_minimise() {
        let style = attached_style(WS_POPUP.0 | WS_VISIBLE.0 | WS_MAXIMIZE.0 | WS_MINIMIZE.0);
        assert_eq!(style, WS_CHILD.0 | WS_VISIBLE.0);
    }

    #[test]
    fn a_pin_never_leaves_the_window_topmost_after_restore() {
        // Pinned, attached, set back to Normal, detached: the topmost bit the
        // pin added is in the captured style but must not come back.
        let pinned_style = WS_EX_TOPMOST.0;
        let host = host_topmost(Some(false), pinned_style);
        assert!(!host);
        assert!(!restore_topmost(false, host));
        assert!(restore_topmost(true, host));
    }

    #[test]
    fn unpinning_clears_only_the_topmost_bit_the_pin_added() {
        assert!(unpin_clears_topmost(Level::Pinned, false));
        assert!(!unpin_clears_topmost(Level::Pinned, true));
        assert!(!unpin_clears_topmost(Level::Normal, false));
    }

    #[test]
    fn a_host_topmost_window_stays_topmost() {
        let host = host_topmost(None, WS_EX_TOPMOST.0);
        assert!(host && restore_topmost(false, host));
        let host = host_topmost(Some(true), WS_EX_TOPMOST.0);
        assert!(restore_topmost(false, host));
        assert!(!restore_topmost(false, host_topmost(None, 0)));
    }

    #[test]
    fn restore_keeps_live_visibility() {
        let original = WS_POPUP.0 | WS_VISIBLE.0 | WS_CAPTION.0;
        assert_eq!(
            restored_style(original, WS_CHILD.0),
            WS_POPUP.0 | WS_CAPTION.0
        );
        assert_eq!(
            restored_style(original, WS_CHILD.0 | WS_VISIBLE.0),
            original
        );
    }
}
