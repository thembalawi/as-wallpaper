//! xfdesktop's window is opaque (depth 24); a desktop-type window with
//! `_NET_WM_STATE_BELOW` stays above it through click-through, an xfdesktop
//! restart and a window manager replace. DING's windows (GNOME) are
//! transparent (depth 32) desktop-type windows: `BELOW` would lift the
//! wallpaper above them (Mutter's bottom layer is above its desktop layer), so
//! the wallpaper goes without `BELOW` and is restacked below them. GTK's own
//! hide/show drops `BELOW`; the guard puts it back.
//!
//! Every state asked for is one the window manager lists in
//! `_NET_SUPPORTED` ([`Support`]): one it does not list it drops again at
//! once (openbox lists no `STICKY`), and a guard that demanded it would
//! fight until it stops. "On every workspace" is also `_NET_WM_DESKTOP`
//! `0xFFFFFFFF`, written before the map, which is what remains where
//! `STICKY` is not listed.

use crate::{Icons, Rect};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum NetState {
    Sticky,
    SkipTaskbar,
    SkipPager,
    Below,
    Above,
    MaximizedVert,
    MaximizedHorz,
    Fullscreen,
    Hidden,
    Shaded,
    Focused,
}

pub(crate) const ALL_STATES: [NetState; 11] = [
    NetState::Sticky,
    NetState::SkipTaskbar,
    NetState::SkipPager,
    NetState::Below,
    NetState::Above,
    NetState::MaximizedVert,
    NetState::MaximizedHorz,
    NetState::Fullscreen,
    NetState::Hidden,
    NetState::Shaded,
    NetState::Focused,
];

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Support {
    states: Vec<NetState>,
    desktop: bool,
}

impl Support {
    pub(crate) fn new(wm_state: bool, states: Vec<NetState>, desktop: bool) -> Self {
        Support {
            states: if wm_state { states } else { Vec::new() },
            desktop,
        }
    }

    pub(crate) fn has(&self, state: NetState) -> bool {
        self.states.contains(&state)
    }

    pub(crate) fn desktop(&self) -> bool {
        self.desktop
    }

    pub(crate) fn states(&self) -> &[NetState] {
        &self.states
    }

    fn only(&self, states: impl IntoIterator<Item = NetState>) -> Vec<NetState> {
        states.into_iter().filter(|s| self.has(*s)).collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Desk {
    None,
    /// An opaque window (depth 24, e.g. xfdesktop): a wallpaper above it
    /// covers its icons, one below it is hidden by it.
    Opaque,
    /// A transparent window (depth 32, e.g. DING): a wallpaper below it
    /// shows through around the icons.
    Transparent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DeskWindow {
    pub id: u32,
    pub depth: u8,
}

/// Any transparent desktop window makes it [`Desk::Transparent`] (the icons
/// are drawn there).
pub(crate) fn desk(windows: &[DeskWindow]) -> Desk {
    if windows.is_empty() {
        Desk::None
    } else if windows.iter().any(|w| w.depth == 32) {
        Desk::Transparent
    } else {
        Desk::Opaque
    }
}

/// xfwm4 writes `_NET_CLIENT_LIST_STACKING` only once the stacking first
/// changes, so right after a session starts xfdesktop's window is in
/// `_NET_CLIENT_LIST` alone.
pub(crate) fn desk_candidates(stacking: &[u32], clients: &[u32], ours: &[u32]) -> Vec<u32> {
    let mut candidates: Vec<u32> = Vec::with_capacity(stacking.len().max(clients.len()));
    for w in stacking.iter().chain(clients) {
        if !ours.contains(w) && !candidates.contains(w) {
            candidates.push(*w);
        }
    }
    candidates
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stack {
    Free,
    AboveDesk,
    BelowDesk,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Plan {
    pub below: bool,
    pub stack: Stack,
    pub icons: Icons,
}

pub(crate) fn plan(desk: Desk) -> Plan {
    match desk {
        // BELOW without a desktop manager keeps the window above one that
        // starts later (xfdesktop's new window would cover it otherwise).
        Desk::None => Plan {
            below: true,
            stack: Stack::Free,
            icons: Icons::Absent,
        },
        Desk::Opaque => Plan {
            below: true,
            stack: Stack::AboveDesk,
            icons: Icons::Covered,
        },
        Desk::Transparent => Plan {
            below: false,
            stack: Stack::BelowDesk,
            icons: Icons::Above,
        },
    }
}

/// The icons when the stacking the plan asks for could not be reached: a
/// wallpaper that stays above a transparent desktop window covers its icons.
pub(crate) fn icons_after_stacking(plan: Plan, stacked: bool) -> Icons {
    match (plan.stack, stacked) {
        (Stack::BelowDesk, false) => Icons::Covered,
        _ => plan.icons,
    }
}

pub(crate) fn attached_states(below: bool, support: &Support) -> Vec<NetState> {
    let mut states = vec![NetState::Sticky, NetState::SkipTaskbar, NetState::SkipPager];
    if below {
        states.push(NetState::Below);
    }
    support.only(states)
}

pub(crate) fn forbidden_states(below: bool) -> Vec<NetState> {
    let mut states = vec![
        NetState::Above,
        NetState::MaximizedVert,
        NetState::MaximizedHorz,
        NetState::Fullscreen,
        NetState::Hidden,
        NetState::Shaded,
    ];
    if !below {
        states.push(NetState::Below);
    }
    states
}

/// Only states the window manager lists count: it cannot hold the others, so
/// asking for them would be a fight it always wins. States outside both lists
/// (e.g. `_NET_WM_STATE_FOCUSED`, which the window manager owns) are left
/// alone.
pub(crate) fn state_fixes(
    current: &[NetState],
    below: bool,
    support: &Support,
) -> (Vec<NetState>, Vec<NetState>) {
    let add = attached_states(below, support)
        .into_iter()
        .filter(|s| !current.contains(s))
        .collect();
    let remove = support
        .only(forbidden_states(below))
        .into_iter()
        .filter(|s| current.contains(s))
        .collect();
    (add, remove)
}

pub(crate) fn attached_state_list(
    current: &[NetState],
    below: bool,
    support: &Support,
) -> Vec<NetState> {
    let forbidden = forbidden_states(below);
    let mut list: Vec<NetState> = current
        .iter()
        .copied()
        .filter(|s| !forbidden.contains(s) && *s != NetState::Focused)
        .collect();
    for state in attached_states(below, support) {
        if !list.contains(&state) {
            list.push(state);
        }
    }
    list
}

/// A window manager that does not list `_NET_WM_DESKTOP` never acts on it.
pub(crate) fn desktop_ok(desktop: Option<u32>, support: &Support) -> bool {
    !support.desktop || desktop == Some(crate::linux::props::ALL_DESKTOPS)
}

pub(crate) fn pin_states(support: &Support) -> Vec<NetState> {
    support.only([NetState::Above, NetState::Sticky])
}

/// A pin puts the window on every workspace through `_NET_WM_DESKTOP` where
/// the window manager lists that but no `STICKY` (openbox).
pub(crate) fn pin_moves_desktop(support: &Support) -> bool {
    !support.has(NetState::Sticky) && support.desktop
}

/// The workspace a pin that moves the window to every workspace takes it
/// back to on unpin: the one it was on, or the current one when it had
/// none; `None` when it was on every workspace already (nothing to undo).
pub(crate) fn pin_moved_from(window: Option<u32>, current: Option<u32>) -> Option<u32> {
    match window {
        Some(crate::linux::props::ALL_DESKTOPS) => None,
        Some(desktop) => Some(desktop),
        None => Some(current.unwrap_or(0)),
    }
}

pub(crate) fn restored_state_list(
    original: &[NetState],
    pinned: bool,
    support: &Support,
) -> Vec<NetState> {
    let mut list: Vec<NetState> = original
        .iter()
        .copied()
        .filter(|s| !matches!(s, NetState::Focused | NetState::Hidden))
        .collect();
    if pinned {
        for state in pin_states(support) {
            if !list.contains(&state) {
                list.push(state);
            }
        }
    }
    list
}

/// Only states it lists, and never the ones it owns (`FOCUSED`, `HIDDEN`). A
/// window manager that mapped the window late may have dropped the restored
/// states, or added its own (xfwm4 maximises a window as large as the
/// monitor).
pub(crate) fn restore_fixes(
    current: &[NetState],
    wanted: &[NetState],
    support: &Support,
) -> (Vec<NetState>, Vec<NetState>) {
    let owned = |s: &NetState| matches!(s, NetState::Focused | NetState::Hidden);
    let add = support.only(
        wanted
            .iter()
            .copied()
            .filter(|s| !owned(s) && !current.contains(s)),
    );
    let remove = support.only(
        current
            .iter()
            .copied()
            .filter(|s| !owned(s) && !wanted.contains(s)),
    );
    (add, remove)
}

/// The most map requests [`PendingMaps`] keeps; past it the oldest goes, so
/// the mark clears early rather than never.
const MAPS_KEPT: usize = 8;

/// The maps of one window the library asked for that the window manager has
/// not shown yet: the low 16 bits of each `MapWindow` request's sequence
/// number, oldest first. Each map asked for while the window manager stalls
/// follows a withdraw, so the window manager, once back, shows the window for
/// each request whose withdraw it honours, a `MapNotify` each, in order: a
/// `MapNotify` read from the oldest request on is that request's, and the
/// mark clears with the `MapNotify` of the latest request. A `MapNotify` made
/// before a request was handled is older than it and does not count
/// ([`crate::linux::raw::from_request`]).
///
/// Seeing the window shown settles the maps when one was asked for at a time.
/// With one asked for on top of another, a sighting settles them only once a
/// `MapNotify` from the latest request on has come: the window manager may
/// show the window for the first map while it still holds the withdraw and the
/// map of the second (openbox). After such a `MapNotify` (which may be the
/// first map's, when the server handled both requests before the window
/// manager got to them), a sighting settles every map left: a window manager
/// that ignored the second withdraw (xfwm4 may) finds the window shown at its
/// map and sends no `MapNotify` for it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct PendingMaps {
    requests: Vec<u16>,
    stacked: bool,
    latest_seen: bool,
}

impl PendingMaps {
    pub(crate) fn ask(&mut self, request: u16) {
        if !self.requests.is_empty() {
            self.stacked = true;
        }
        self.latest_seen = false;
        if self.requests.len() >= MAPS_KEPT {
            self.requests.remove(0);
        }
        self.requests.push(request);
    }

    pub(crate) fn map_notify(&mut self, sequence: u16) -> bool {
        let from = |request: Option<&u16>| {
            request.is_some_and(|r| crate::linux::raw::from_request(sequence, *r))
        };
        if !from(self.requests.first()) {
            return false;
        }
        self.latest_seen |= from(self.requests.last());
        self.requests.remove(0);
        if self.requests.is_empty() {
            *self = PendingMaps::default();
        }
        self.requests.is_empty()
    }

    pub(crate) fn seen_since_latest(&self) -> bool {
        self.requests.is_empty() || self.latest_seen
    }

    pub(crate) fn settled_by_sight(&self) -> bool {
        self.requests.is_empty() || !self.stacked || self.latest_seen
    }

    pub(crate) fn shown(&mut self) -> bool {
        if self.settled_by_sight() {
            *self = PendingMaps::default();
        }
        self.requests.is_empty()
    }

    pub(crate) fn pending(&self) -> bool {
        !self.requests.is_empty()
    }
}

/// What the library sees of a window whose restore the window manager stalled
/// past `detach` ([`late_settle`]): the window manager maps it later, at the
/// size it had attached, and xfwm4 maximises a window that large.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LateMap {
    pub exists: bool,
    pub attached: bool,
    /// The host changed it through the library after the `detach` (a `set_level`
    /// that changed it, [`LevelStep::changes`]; a failed call, or one that
    /// changes nothing, does not count).
    pub touched: bool,
    pub shown: bool,
    pub rect: Option<Rect>,
    pub attached_rect: Rect,
    pub original_rect: Rect,
    pub maximised: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Leave {
    Gone,
    Reattached,
    Touched,
    NotShown,
    Settled,
    Moved,
}

/// Put its restored states and rect back only while it looks as the late map
/// left it (at the attached rect, or maximised by the window manager), and
/// leave it as it is otherwise.
pub(crate) fn late_settle(m: &LateMap) -> Result<(), Leave> {
    if !m.exists {
        return Err(Leave::Gone);
    }
    if m.attached {
        return Err(Leave::Reattached);
    }
    if m.touched {
        return Err(Leave::Touched);
    }
    if !m.shown {
        return Err(Leave::NotShown);
    }
    if m.maximised || m.rect == Some(m.attached_rect) {
        return Ok(());
    }
    if m.rect == Some(m.original_rect) {
        return Err(Leave::Settled);
    }
    Err(Leave::Moved)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LateStep {
    Settle,
    Wait,
    Leave(Leave),
}

/// [`late_settle`], keeping the record of a window not shown yet while its
/// deadline is ahead: the window manager may still be stalled, or show it for
/// an earlier map while it holds a later one.
pub(crate) fn late_step(m: &LateMap, before_deadline: bool) -> LateStep {
    match late_settle(m) {
        Ok(()) => LateStep::Settle,
        Err(Leave::NotShown) if before_deadline => LateStep::Wait,
        Err(leave) => LateStep::Leave(leave),
    }
}

/// Keyed by the window and the generation of its settling record: a timer set
/// for an earlier record of the same window (detached late, attached and
/// detached late again) is dropped when the new record's comes, and one left
/// over is ignored by the settle, which finds another generation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SettleTimers<T> {
    timers: Vec<(isize, u64, T)>,
}

impl<T> Default for SettleTimers<T> {
    fn default() -> Self {
        SettleTimers { timers: Vec::new() }
    }
}

impl<T: Copy + Ord> SettleTimers<T> {
    pub(crate) fn plan(&mut self, window: isize, generation: u64, at: T) {
        match self.timers.iter_mut().find(|(w, _, _)| *w == window) {
            Some(timer) if timer.1 == generation => timer.2 = timer.2.min(at),
            Some(timer) => *timer = (window, generation, at),
            None => self.timers.push((window, generation, at)),
        }
    }

    pub(crate) fn remove(&mut self, window: isize) {
        self.timers.retain(|(w, _, _)| *w != window);
    }

    pub(crate) fn next(&self) -> Option<T> {
        self.timers.iter().map(|(_, _, at)| *at).min()
    }

    pub(crate) fn take_due(&mut self, now: T) -> Vec<(isize, u64)> {
        let due = self
            .timers
            .iter()
            .filter(|(_, _, at)| *at <= now)
            .map(|(w, generation, _)| (*w, *generation))
            .collect();
        self.timers.retain(|(_, _, at)| *at > now);
        due
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LevelStep {
    Attached { changed: bool },
    Pin,
    Unpin,
    Nothing,
}

impl LevelStep {
    /// A window `detach` restored late is the host's from then on.
    pub(crate) fn changes(self) -> bool {
        !matches!(
            self,
            LevelStep::Nothing | LevelStep::Attached { changed: false }
        )
    }
}

pub(crate) fn level_step(entry: Option<(bool, crate::Level)>, pinned: bool) -> LevelStep {
    use crate::Level;
    let wanted = if pinned { Level::Pinned } else { Level::Normal };
    match entry {
        Some((true, level)) => LevelStep::Attached {
            changed: level != wanted,
        },
        Some((false, Level::Pinned)) if pinned => LevelStep::Nothing,
        Some(_) if !pinned => LevelStep::Unpin,
        _ if pinned => LevelStep::Pin,
        _ => LevelStep::Nothing,
    }
}

pub(crate) fn maximised_late(remove: &[NetState]) -> bool {
    remove
        .iter()
        .any(|s| matches!(s, NetState::MaximizedVert | NetState::MaximizedHorz))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Restack {
    /// `_NET_RESTACK_WINDOW` client message (only when the window manager
    /// lists it in `_NET_SUPPORTED`).
    Message,
    /// A synthetic `ConfigureRequest` sent to the root window (ICCCM 4.1.5).
    Configure,
    /// Unmap, wait for withdrawal and map again: the window manager puts a
    /// newly mapped window on top of its layer (xfwm4 restacks desktop-type
    /// windows only this way).
    Remap,
    /// Activate the desktop manager's windows, bottom to top, as a pager
    /// would: the window manager raises each in its layer, which keeps
    /// their order and puts them all above ours (xfwm4 lifts desktop-type
    /// windows only by a map or an activation). The focus then goes back
    /// to the window that had it.
    RaiseDesks,
}

/// Tried in order, for one of our windows (always of type `DESKTOP`). A remap
/// only lifts our window, so it is tried to go above; raising the desk windows
/// only lowers it relative to them, so it is tried to go below. The synthetic
/// `ConfigureRequest` is tried only next to `_NET_RESTACK_WINDOW`: a window
/// manager without that message (xfwm4) ignores every restack request for a
/// desktop-type window, so the request would only cost its timeout.
pub(crate) fn restack_steps(net_restack: bool, stack: Stack) -> Vec<Restack> {
    let mut steps = Vec::new();
    if stack == Stack::Free {
        return steps;
    }
    if net_restack {
        steps.push(Restack::Message);
        steps.push(Restack::Configure);
    }
    steps.push(match stack {
        Stack::AboveDesk => Restack::Remap,
        _ => Restack::RaiseDesks,
    });
    steps
}

/// `left`: what is left of the change's waits; `each`: the cap of one wait;
/// `check`: the longest a restack request is given; `margin`: kept for the
/// round trips between the waits. A [`Restack::Remap`] withdraws and maps the
/// window, two waits of up to `each`: when the chain has one and `left` covers
/// them and the margin, the steps before it share only the rest, so the remap
/// always gets its two waits; otherwise every step shares `left` less the
/// margin (the remap is then skipped and the chain cut short). The remap's own
/// check after its map takes what is left then, up to `check` and `each`.
pub(crate) fn chain_waits(
    steps: &[Restack],
    left: u32,
    each: u32,
    check: u32,
    margin: u32,
) -> Vec<u32> {
    let cap = check.min(each);
    let remap_needs = each.saturating_mul(2).saturating_add(margin);
    let pool = if steps.contains(&Restack::Remap) && left >= remap_needs {
        left - remap_needs
    } else {
        left.saturating_sub(margin)
    };
    let others = steps.iter().filter(|s| **s != Restack::Remap).count() as u32;
    let share = pool.checked_div(others).unwrap_or(0).min(cap);
    steps
        .iter()
        .map(|s| if *s == Restack::Remap { cap } else { share })
        .collect()
}

pub(crate) fn remap_fits(left: u32, each: u32) -> bool {
    left >= each.saturating_mul(2)
}

/// The second in a row counts as failed, so the stacking check does not retry
/// it until the desktop changes.
pub(crate) fn chain_cut(cut: u8) -> (u8, bool) {
    let cut = cut.saturating_add(1);
    (cut, cut >= 2)
}

/// Activating those again would only move the focus once more.
pub(crate) fn focus_after_raise(active: u32, ours: &[u32], desks: &[u32]) -> Option<u32> {
    (active != 0 && !ours.contains(&active) && !desks.contains(&active)).then_some(active)
}

/// The top desk window to go above, the bottom one to go below. `stacking` is
/// `_NET_CLIENT_LIST_STACKING`, bottom to top.
pub(crate) fn restack_sibling(
    stacking: &[u32],
    desks: &[u32],
    stack: Stack,
) -> Option<(u32, bool)> {
    let mut in_order = stacking.iter().copied().filter(|w| desks.contains(w));
    match stack {
        Stack::Free => None,
        Stack::AboveDesk => in_order.next_back().map(|w| (w, true)),
        Stack::BelowDesk => in_order.next().map(|w| (w, false)),
    }
}

/// A window or desk missing from the list (not mapped yet) counts as fine:
/// nothing can be fixed now.
pub(crate) fn stack_ok(stacking: &[u32], window: u32, desks: &[u32], stack: Stack) -> bool {
    let Some(index) = stacking.iter().position(|w| *w == window) else {
        return true;
    };
    let desk_indexes: Vec<usize> = stacking
        .iter()
        .enumerate()
        .filter(|(_, w)| desks.contains(w))
        .map(|(i, _)| i)
        .collect();
    match (stack, desk_indexes.first(), desk_indexes.last()) {
        (Stack::Free, _, _) | (_, None, _) | (_, _, None) => true,
        (Stack::AboveDesk, _, Some(top)) => index > *top,
        (Stack::BelowDesk, Some(bottom), _) => index < *bottom,
    }
}

pub(crate) fn reattached(owners_changed: bool, old: Icons, new: Icons) -> bool {
    owners_changed || old != new
}

/// At most `limit` uses per `window_ms`, so the guard never fights a client or
/// window manager that keeps undoing a fix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Budget {
    limit: u8,
    window_ms: u32,
    start: u32,
    used: u8,
}

impl Budget {
    pub(crate) const fn new(limit: u8, window_ms: u32) -> Self {
        Budget {
            limit,
            window_ms,
            start: 0,
            used: 0,
        }
    }

    pub(crate) fn take(&mut self, now: u32) -> bool {
        if self.used == 0 || now.wrapping_sub(self.start) >= self.window_ms {
            self.start = now;
            self.used = 0;
        }
        if self.used >= self.limit {
            return false;
        }
        self.used += 1;
        true
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Take {
    Granted,
    Refused,
    Stopped,
}

const EXHAUSTED_IN_A_ROW: u8 = 2;

/// A stop once the budget ran out in two windows in a row, so a window manager
/// or client that rewrites the window every time is not fought forever (each
/// fight is a visible flicker). Two windows are in a row when the second
/// starts less than `window_ms` after the first ended. After the stop every
/// take is refused until [`Fixes::resume`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Fixes {
    budget: Budget,
    exhausted: bool,
    streak: u8,
    stopped: bool,
}

impl Fixes {
    pub(crate) const fn new(limit: u8, window_ms: u32) -> Self {
        Fixes {
            budget: Budget::new(limit, window_ms),
            exhausted: false,
            streak: 0,
            stopped: false,
        }
    }

    pub(crate) fn take(&mut self, now: u32) -> Take {
        if self.stopped {
            return Take::Refused;
        }
        let b = &mut self.budget;
        let elapsed = now.wrapping_sub(b.start);
        if b.used == 0 || elapsed >= b.window_ms {
            // A new window: the streak goes on only when the last one ran
            // out and this one follows it directly.
            let in_a_row = self.exhausted && elapsed < b.window_ms.saturating_mul(2);
            if !in_a_row {
                self.streak = 0;
            }
            self.exhausted = false;
            b.start = now;
            b.used = 0;
        }
        if b.used < b.limit {
            b.used += 1;
            return Take::Granted;
        }
        if !self.exhausted {
            self.exhausted = true;
            self.streak = self.streak.saturating_add(1);
            if self.streak >= EXHAUSTED_IN_A_ROW {
                self.stopped = true;
                return Take::Stopped;
            }
        }
        Take::Refused
    }

    /// Milliseconds from `now` until the current budget window ends (at
    /// least 1): after a [`Take::Refused`] the guard looks again then, so a
    /// client that undoes each fix once, and then waits, either loses or
    /// exhausts the next window too and stops the guard.
    pub(crate) fn retry_in(&self, now: u32) -> u32 {
        let elapsed = now.wrapping_sub(self.budget.start);
        self.budget.window_ms.saturating_sub(elapsed).max(1)
    }

    pub(crate) fn stopped(&self) -> bool {
        self.stopped
    }

    pub(crate) fn resume(&mut self) {
        *self = Fixes::new(self.budget.limit, self.budget.window_ms);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::linux::props::ALL_DESKTOPS;

    fn w(id: u32, depth: u8) -> DeskWindow {
        DeskWindow { id, depth }
    }

    #[test]
    fn desk_candidates_add_clients_missing_from_the_stacking() {
        // xfwm4 before its first restack: no stacking list yet.
        assert_eq!(desk_candidates(&[], &[7, 9], &[9]), vec![7]);
        assert_eq!(desk_candidates(&[3, 1], &[1, 2, 3], &[]), vec![3, 1, 2]);
        assert_eq!(desk_candidates(&[3, 1], &[1, 3], &[1]), vec![3]);
    }

    #[test]
    fn the_desk_follows_the_depth_of_its_windows() {
        assert_eq!(desk(&[]), Desk::None);
        assert_eq!(desk(&[w(1, 24)]), Desk::Opaque);
        assert_eq!(desk(&[w(1, 32), w(2, 32)]), Desk::Transparent);
        assert_eq!(desk(&[w(1, 24), w(2, 32)]), Desk::Transparent);
    }

    #[test]
    fn plans_follow_the_spikes() {
        assert_eq!(
            plan(Desk::Opaque),
            Plan {
                below: true,
                stack: Stack::AboveDesk,
                icons: Icons::Covered
            }
        );
        assert_eq!(
            plan(Desk::Transparent),
            Plan {
                below: false,
                stack: Stack::BelowDesk,
                icons: Icons::Above
            }
        );
        assert_eq!(
            plan(Desk::None),
            Plan {
                below: true,
                stack: Stack::Free,
                icons: Icons::Absent
            }
        );
    }

    #[test]
    fn a_failed_restack_below_icons_covers_them() {
        let transparent = plan(Desk::Transparent);
        assert_eq!(icons_after_stacking(transparent, true), Icons::Above);
        assert_eq!(icons_after_stacking(transparent, false), Icons::Covered);
        let opaque = plan(Desk::Opaque);
        assert_eq!(icons_after_stacking(opaque, false), Icons::Covered);
        assert_eq!(icons_after_stacking(plan(Desk::None), false), Icons::Absent);
    }

    fn xfwm4() -> Support {
        Support::new(true, ALL_STATES.to_vec(), true)
    }

    /// What openbox lists: every state used here but `STICKY` and `FOCUSED`.
    fn openbox() -> Support {
        let states = ALL_STATES
            .into_iter()
            .filter(|s| !matches!(s, NetState::Sticky | NetState::Focused))
            .collect();
        Support::new(true, states, true)
    }

    fn minimal() -> Support {
        Support::new(false, Vec::new(), false)
    }

    #[test]
    fn support_needs_net_wm_state_itself() {
        let unlisted = Support::new(false, vec![NetState::Sticky], true);
        assert!(!unlisted.has(NetState::Sticky));
        assert!(unlisted.desktop());
        assert!(xfwm4().has(NetState::Sticky));
        assert!(!openbox().has(NetState::Sticky));
        assert!(openbox().has(NetState::Below));
    }

    #[test]
    fn attached_states_are_only_the_listed_ones() {
        use NetState::*;
        assert_eq!(
            attached_states(true, &xfwm4()),
            vec![Sticky, SkipTaskbar, SkipPager, Below]
        );
        assert_eq!(
            attached_states(false, &xfwm4()),
            vec![Sticky, SkipTaskbar, SkipPager]
        );
        assert_eq!(
            attached_states(true, &openbox()),
            vec![SkipTaskbar, SkipPager, Below]
        );
        assert!(attached_states(true, &minimal()).is_empty());
    }

    #[test]
    fn state_fixes_add_required_and_remove_forbidden_only() {
        use NetState::*;
        let gtk_after_show = [Sticky, SkipTaskbar, SkipPager, Focused];
        assert_eq!(
            state_fixes(&gtk_after_show, true, &xfwm4()),
            (vec![Below], Vec::new())
        );
        assert_eq!(
            state_fixes(&[Sticky, Below, Above, MaximizedVert], false, &xfwm4()),
            (
                vec![SkipTaskbar, SkipPager],
                vec![Above, MaximizedVert, Below]
            )
        );
        let attached = attached_states(true, &xfwm4());
        assert_eq!(
            state_fixes(&attached, true, &xfwm4()),
            (Vec::new(), Vec::new())
        );
    }

    #[test]
    fn state_fixes_never_ask_for_an_unlisted_state() {
        use NetState::*;
        // openbox drops `STICKY` at once: an attached window without it is
        // as attached as it gets there.
        let openbox_attached = [SkipTaskbar, SkipPager, Below];
        assert_eq!(
            state_fixes(&openbox_attached, true, &openbox()),
            (Vec::new(), Vec::new())
        );
        assert_eq!(
            state_fixes(&[Above], true, &openbox()),
            (vec![SkipTaskbar, SkipPager, Below], vec![Above])
        );
        assert_eq!(
            state_fixes(&[Above, Fullscreen], true, &minimal()),
            (Vec::new(), Vec::new())
        );
    }

    #[test]
    fn the_attached_list_keeps_harmless_states_and_drops_the_rest() {
        use NetState::*;
        assert_eq!(
            attached_state_list(
                &[MaximizedVert, MaximizedHorz, Focused, SkipPager],
                true,
                &xfwm4()
            ),
            vec![SkipPager, Sticky, SkipTaskbar, Below]
        );
        assert_eq!(
            attached_state_list(&[Below], false, &xfwm4()),
            vec![Sticky, SkipTaskbar, SkipPager]
        );
        assert_eq!(
            attached_state_list(&[MaximizedVert], true, &openbox()),
            vec![SkipTaskbar, SkipPager, Below]
        );
        assert_eq!(
            attached_state_list(&[Above, SkipPager], true, &minimal()),
            vec![SkipPager]
        );
    }

    #[test]
    fn the_workspace_is_checked_only_where_it_is_listed() {
        for support in [xfwm4(), openbox()] {
            assert!(desktop_ok(Some(ALL_DESKTOPS), &support));
            assert!(!desktop_ok(Some(0), &support));
            assert!(!desktop_ok(None, &support));
        }
        assert!(desktop_ok(Some(0), &minimal()));
        assert!(desktop_ok(None, &minimal()));
    }

    #[test]
    fn a_pin_uses_sticky_where_listed_and_the_workspace_otherwise() {
        use NetState::*;
        assert_eq!(pin_states(&xfwm4()), vec![Above, Sticky]);
        assert!(!pin_moves_desktop(&xfwm4()));
        assert_eq!(pin_states(&openbox()), vec![Above]);
        assert!(pin_moves_desktop(&openbox()));
        assert!(pin_states(&minimal()).is_empty());
        assert!(!pin_moves_desktop(&minimal()), "nothing listed to do it");
        assert_eq!(pin_moved_from(Some(2), Some(1)), Some(2));
        assert_eq!(pin_moved_from(Some(ALL_DESKTOPS), Some(1)), None);
        assert_eq!(pin_moved_from(None, Some(1)), Some(1));
        assert_eq!(pin_moved_from(None, None), Some(0));
    }

    #[test]
    fn the_restored_list_drops_wm_states_and_adds_the_pin() {
        use NetState::*;
        assert_eq!(
            restored_state_list(
                &[MaximizedVert, MaximizedHorz, Focused, Hidden],
                false,
                &xfwm4()
            ),
            vec![MaximizedVert, MaximizedHorz]
        );
        assert_eq!(
            restored_state_list(&[Sticky], true, &xfwm4()),
            vec![Sticky, Above]
        );
        assert_eq!(restored_state_list(&[], true, &openbox()), vec![Above]);
        assert!(restored_state_list(&[], true, &minimal()).is_empty());
    }

    #[test]
    fn a_late_map_is_settled_to_the_restored_states() {
        use NetState::*;
        // xfwm4 mapped the restored window maximised: undo that only.
        assert_eq!(
            restore_fixes(&[MaximizedHorz, MaximizedVert, Focused], &[], &xfwm4()),
            (Vec::new(), vec![MaximizedHorz, MaximizedVert])
        );
        assert_eq!(
            restore_fixes(&[], &[MaximizedVert, Above], &xfwm4()),
            (vec![MaximizedVert, Above], Vec::new())
        );
        assert_eq!(
            restore_fixes(&[Hidden], &[Sticky, Above], &openbox()),
            (vec![Above], Vec::new())
        );
        assert_eq!(
            restore_fixes(&[Above], &[Above], &xfwm4()),
            (Vec::new(), Vec::new())
        );
        assert_eq!(
            restore_fixes(&[Fullscreen], &[], &minimal()),
            (Vec::new(), Vec::new())
        );
    }

    #[test]
    fn one_map_clears_with_its_own_map_notify() {
        let mut maps = PendingMaps::default();
        assert!(!maps.pending());
        assert!(!maps.map_notify(5), "nothing asked for");
        maps.ask(100);
        assert!(maps.pending());
        assert!(!maps.seen_since_latest(), "not shown yet");
        assert!(maps.settled_by_sight(), "one at a time");
        // A `MapNotify` made before the request was handled: an older map.
        assert!(!maps.map_notify(99));
        assert!(maps.pending());
        assert!(maps.map_notify(100));
        assert!(!maps.pending());
        assert!(maps.seen_since_latest());
        assert!(!maps.map_notify(130));
        maps.ask(200);
        assert!(maps.map_notify(260));
        assert!(!maps.pending());
    }

    #[test]
    fn a_second_map_waits_for_its_own_map_notify() {
        // Two remaps in a row under a stall: both requests handled by the
        // server before the window manager is back, so both `MapNotify`s
        // carry a number past the second request.
        let mut maps = PendingMaps::default();
        maps.ask(100);
        maps.ask(140);
        assert!(!maps.settled_by_sight());
        assert!(!maps.map_notify(150), "the first map's MapNotify");
        assert!(maps.pending(), "the second map is still held");
        assert!(maps.map_notify(150));
        assert!(!maps.pending());
        // A `MapNotify` older than the second request: the second stays
        // held, and a sighting does not settle it.
        maps.ask(300);
        maps.ask(340);
        assert!(!maps.map_notify(310));
        assert!(maps.pending());
        assert!(!maps.seen_since_latest());
        assert!(!maps.settled_by_sight());
        assert!(!maps.shown(), "shown by the first map only");
        assert!(maps.pending());
        assert!(maps.map_notify(340));
        assert!(!maps.pending());
    }

    #[test]
    fn a_sighting_settles_a_map_whose_withdraw_was_ignored() {
        // xfwm4 ignored the second withdraw: one `MapNotify`, from the
        // latest request on, for two maps. The window shown then settles
        // the second.
        let mut maps = PendingMaps::default();
        maps.ask(263);
        maps.ask(1011);
        assert!(!maps.seen_since_latest());
        assert!(!maps.map_notify(1269));
        assert!(maps.pending());
        assert!(maps.seen_since_latest());
        assert!(maps.settled_by_sight());
        assert!(maps.shown());
        assert!(!maps.pending());
    }

    #[test]
    fn map_sequences_wrap_at_16_bits() {
        let mut maps = PendingMaps::default();
        maps.ask(u16::MAX - 1);
        assert!(!maps.map_notify(u16::MAX - 2));
        assert!(maps.map_notify(2), "past the wrap");
        maps.ask(u16::MAX);
        maps.ask(3);
        assert!(!maps.map_notify(1));
        assert!(maps.pending());
        assert!(!maps.settled_by_sight(), "before the second request");
        assert!(maps.map_notify(3));
        assert!(!maps.pending());
        maps.ask(u16::MAX - 3);
        maps.ask(u16::MAX);
        assert!(!maps.map_notify(4));
        assert!(maps.settled_by_sight());
    }

    #[test]
    fn seeing_the_window_shown_settles_only_one_map_at_a_time() {
        let mut one = PendingMaps::default();
        one.ask(10);
        assert!(one.settled_by_sight());
        assert!(one.shown());
        assert!(!one.pending());
        // Shown by the first of two maps: the second is still held.
        let mut two = PendingMaps::default();
        two.ask(10);
        two.ask(20);
        assert!(!two.settled_by_sight());
        assert!(!two.shown());
        assert!(two.pending());
        assert!(!two.map_notify(15));
        assert!(!two.shown());
        assert!(two.map_notify(25));
        two.ask(30);
        assert!(!two.seen_since_latest());
        assert!(two.settled_by_sight());
        assert!(two.shown());
    }

    #[test]
    fn pending_maps_keep_the_latest_requests() {
        let mut maps = PendingMaps::default();
        for request in 0..20u16 {
            maps.ask(request);
        }
        let notified = (0..MAPS_KEPT).filter(|_| maps.map_notify(19)).count();
        assert_eq!(notified, 1);
        assert!(!maps.pending());
        for request in 0..20u16 {
            maps.ask(request);
        }
        assert!(!maps.map_notify(13));
        assert!(!maps.settled_by_sight());
    }

    fn late(rect: Rect) -> LateMap {
        LateMap {
            exists: true,
            attached: false,
            touched: false,
            shown: true,
            rect: Some(rect),
            attached_rect: Rect::new(0, 0, 1920, 1080),
            original_rect: Rect::new(105, 129, 300, 200),
            maximised: false,
        }
    }

    #[test]
    fn a_late_map_is_settled_only_as_it_left_the_window() {
        let attached = Rect::new(0, 0, 1920, 1080);
        let maximised = Rect::new(0, 24, 1920, 1056);
        // At the attached size (openbox), or maximised there (xfwm4).
        assert_eq!(late_settle(&late(attached)), Ok(()));
        assert_eq!(
            late_settle(&LateMap {
                maximised: true,
                ..late(maximised)
            }),
            Ok(())
        );
        assert_eq!(
            late_settle(&late(Rect::new(105, 129, 300, 200))),
            Err(Leave::Settled)
        );
        assert_eq!(
            late_settle(&late(Rect::new(400, 300, 640, 480))),
            Err(Leave::Moved)
        );
        assert_eq!(late_settle(&late(maximised)), Err(Leave::Moved));
    }

    #[test]
    fn a_late_map_is_left_alone_after_the_host_or_a_hide() {
        let attached = Rect::new(0, 0, 1920, 1080);
        let cases = [
            (
                LateMap {
                    exists: false,
                    ..late(attached)
                },
                Leave::Gone,
            ),
            (
                LateMap {
                    attached: true,
                    ..late(attached)
                },
                Leave::Reattached,
            ),
            (
                LateMap {
                    touched: true,
                    maximised: true,
                    ..late(attached)
                },
                Leave::Touched,
            ),
            (
                LateMap {
                    shown: false,
                    maximised: true,
                    ..late(attached)
                },
                Leave::NotShown,
            ),
            (
                LateMap {
                    shown: false,
                    rect: None,
                    ..late(attached)
                },
                Leave::NotShown,
            ),
        ];
        for (facts, leave) in cases {
            assert_eq!(late_settle(&facts), Err(leave), "{facts:?}");
        }
    }

    #[test]
    fn a_late_map_not_shown_yet_waits_until_the_deadline() {
        let attached = Rect::new(0, 0, 1920, 1080);
        let hidden = LateMap {
            shown: false,
            ..late(attached)
        };
        // The window manager still stalls, or showed it for an earlier map
        // while it holds a later one: keep the record.
        assert_eq!(late_step(&hidden, true), LateStep::Wait);
        assert_eq!(late_step(&hidden, false), LateStep::Leave(Leave::NotShown));
        assert_eq!(late_step(&late(attached), true), LateStep::Settle);
        assert_eq!(late_step(&late(attached), false), LateStep::Settle);
        for facts in [
            LateMap {
                exists: false,
                ..hidden
            },
            LateMap {
                attached: true,
                ..hidden
            },
            LateMap {
                touched: true,
                ..hidden
            },
        ] {
            assert!(
                matches!(late_step(&facts, true), LateStep::Leave(_)),
                "{facts:?}"
            );
        }
        assert_eq!(
            late_step(&late(Rect::new(400, 300, 640, 480)), true),
            LateStep::Leave(Leave::Moved)
        );
    }

    #[test]
    fn settle_timers_follow_the_latest_record_of_a_window() {
        let mut timers = SettleTimers::default();
        assert_eq!(timers.next(), None);
        timers.plan(7, 1, 10_000u32);
        timers.plan(7, 1, 300);
        timers.plan(7, 1, 900);
        assert_eq!(timers.next(), Some(300));
        // A new record of the same window replaces the old one's timer,
        // even when that one was due sooner.
        timers.plan(7, 2, 5_000);
        assert_eq!(timers.next(), Some(5_000));
        timers.plan(9, 4, 1_000);
        assert_eq!(timers.take_due(999), Vec::new());
        assert_eq!(timers.take_due(1_000), vec![(9, 4)]);
        assert_eq!(timers.take_due(1_000), Vec::new());
        assert_eq!(timers.take_due(6_000), vec![(7, 2)]);
        assert_eq!(timers.next(), None);
        timers.plan(3, 1, 50);
        timers.remove(3);
        assert_eq!(timers.next(), None);
    }

    #[test]
    fn set_level_changes_a_window_only_when_its_level_differs() {
        use crate::Level::{Normal, Pinned};
        use LevelStep::*;
        // Not managed: unpinning changes nothing (a window detached late
        // keeps its settle), pinning pins.
        assert_eq!(level_step(None, false), Nothing);
        assert_eq!(level_step(None, true), Pin);
        assert_eq!(level_step(Some((false, Pinned)), true), Nothing);
        assert_eq!(level_step(Some((false, Pinned)), false), Unpin);
        assert_eq!(
            level_step(Some((true, Normal)), false),
            Attached { changed: false }
        );
        assert_eq!(
            level_step(Some((true, Normal)), true),
            Attached { changed: true }
        );
        assert_eq!(
            level_step(Some((true, Pinned)), false),
            Attached { changed: true }
        );
        assert!(!Nothing.changes());
        assert!(!Attached { changed: false }.changes());
        assert!(Attached { changed: true }.changes());
        assert!(Pin.changes() && Unpin.changes());
    }

    #[test]
    fn only_an_unwanted_maximised_state_counts() {
        use NetState::*;
        let (_, remove) = restore_fixes(&[MaximizedHorz, MaximizedVert, Focused], &[], &xfwm4());
        assert!(maximised_late(&remove));
        let wanted = [MaximizedHorz, MaximizedVert];
        let (_, remove) = restore_fixes(&[MaximizedHorz, MaximizedVert], &wanted, &xfwm4());
        assert!(!maximised_late(&remove));
        assert!(!maximised_late(&[Above, Fullscreen]));
    }

    #[test]
    fn the_restack_chain_depends_on_support_and_direction() {
        use Restack::*;
        assert_eq!(
            restack_steps(true, Stack::BelowDesk),
            vec![Message, Configure, RaiseDesks]
        );
        assert_eq!(
            restack_steps(true, Stack::AboveDesk),
            vec![Message, Configure, Remap]
        );
        // Without `_NET_RESTACK_WINDOW` (xfwm4) a configure request never
        // moves a desktop-type window: only the last resort is left.
        assert_eq!(restack_steps(false, Stack::AboveDesk), vec![Remap]);
        assert_eq!(restack_steps(false, Stack::BelowDesk), vec![RaiseDesks]);
        assert!(restack_steps(true, Stack::Free).is_empty());
        assert!(restack_steps(false, Stack::Free).is_empty());
    }

    /// The library thread repair's numbers (`attach.rs`): 1 s in all, 250 ms each,
    /// 300 ms per restack request, a 50 ms margin.
    fn repair(steps: &[Restack], left: u32) -> Vec<u32> {
        chain_waits(steps, left, 250, 300, 50)
    }

    #[test]
    fn a_remap_always_keeps_its_two_waits() {
        use Restack::*;
        // _NET_RESTACK_WINDOW listed, above the desk: the two requests share
        // what the remap leaves (1000 - 2 * 250 - 50).
        let chain = [Message, Configure, Remap];
        assert_eq!(repair(&chain, 1000), vec![225, 225, 250]);
        for left in [550, 600, 700, 800, 1000] {
            let waits = repair(&chain, left);
            let before: u32 = waits[..2].iter().sum();
            assert!(remap_fits(left - before - 50, 250), "{left}: {waits:?}");
        }
        // Too little left for the remap: the requests share it all, and
        // the remap does not fit.
        assert_eq!(repair(&chain, 500), vec![225, 225, 250]);
        assert_eq!(repair(&chain, 300), vec![125, 125, 250]);
        assert!(!remap_fits(300 - 250 - 50, 250));
    }

    #[test]
    fn chains_of_one_to_three_steps_share_the_waits() {
        use Restack::*;
        assert_eq!(repair(&[Remap], 1000), vec![250]);
        assert_eq!(repair(&[RaiseDesks], 1000), vec![250]);
        assert_eq!(repair(&[RaiseDesks], 120), vec![70]);
        assert_eq!(repair(&[RaiseDesks], 30), vec![0]);
        assert_eq!(repair(&[Message, Remap], 1000), vec![250, 250]);
        assert_eq!(repair(&[Message, Remap], 700), vec![150, 250]);
        assert_eq!(repair(&[Message, RaiseDesks], 450), vec![200, 200]);
        assert_eq!(
            repair(&[Message, Configure, RaiseDesks], 1000),
            vec![250, 250, 250]
        );
        assert_eq!(
            repair(&[Message, Configure, RaiseDesks], 650),
            vec![200, 200, 200]
        );
        assert!(repair(&[], 1000).is_empty());
        // A host call: 1 s per wait, 3 s in all.
        assert_eq!(
            chain_waits(&[Message, Configure, Remap], 3000, 1000, 300, 50),
            vec![300, 300, 300]
        );
    }

    #[test]
    fn a_second_chain_cut_short_in_a_row_fails() {
        assert_eq!(chain_cut(0), (1, false));
        assert_eq!(chain_cut(1), (2, true));
        assert_eq!(chain_cut(u8::MAX), (u8::MAX, true));
    }

    #[test]
    fn the_focus_goes_back_only_to_a_foreign_window() {
        let (ours, desks) = ([5, 6], [9]);
        assert_eq!(focus_after_raise(7, &ours, &desks), Some(7));
        assert_eq!(focus_after_raise(0, &ours, &desks), None);
        assert_eq!(focus_after_raise(5, &ours, &desks), None);
        assert_eq!(focus_after_raise(9, &ours, &desks), None);
    }

    #[test]
    fn the_sibling_is_the_top_or_bottom_desk_window() {
        let stacking = [5, 10, 7, 11, 9];
        let desks = [10, 11];
        assert_eq!(
            restack_sibling(&stacking, &desks, Stack::AboveDesk),
            Some((11, true))
        );
        assert_eq!(
            restack_sibling(&stacking, &desks, Stack::BelowDesk),
            Some((10, false))
        );
        assert_eq!(restack_sibling(&stacking, &[], Stack::BelowDesk), None);
        assert_eq!(restack_sibling(&stacking, &desks, Stack::Free), None);
    }

    #[test]
    fn stacking_is_checked_against_every_desk_window() {
        let stacking = [10, 20, 11, 30];
        let desks = [10, 11];
        assert!(stack_ok(&stacking, 30, &desks, Stack::AboveDesk));
        assert!(!stack_ok(&stacking, 20, &desks, Stack::AboveDesk));
        assert!(!stack_ok(&stacking, 20, &desks, Stack::BelowDesk));
        assert!(stack_ok(&[5, 10, 11], 5, &desks, Stack::BelowDesk));
        assert!(stack_ok(&stacking, 99, &desks, Stack::AboveDesk));
        assert!(stack_ok(&stacking, 20, &[], Stack::BelowDesk));
        assert!(stack_ok(&stacking, 20, &desks, Stack::Free));
    }

    #[test]
    fn reattached_is_reported_on_owner_or_icon_changes() {
        assert!(reattached(true, Icons::Covered, Icons::Covered));
        assert!(reattached(false, Icons::Covered, Icons::Absent));
        assert!(!reattached(false, Icons::Above, Icons::Above));
    }

    #[test]
    fn the_budget_refills_after_its_window() {
        let mut budget = Budget::new(2, 1000);
        assert!(budget.take(100));
        assert!(budget.take(200));
        assert!(!budget.take(900));
        assert!(budget.take(1100));
        let mut wrap = Budget::new(1, 1000);
        assert!(wrap.take(u32::MAX - 10));
        assert!(!wrap.take(u32::MAX));
        assert!(wrap.take(995));
    }

    /// Takes as a window manager that undoes every fix at once would cause:
    /// one every `step` ms from `from` until `to`.
    fn fight(fixes: &mut Fixes, from: u32, to: u32, step: u32) -> Vec<Take> {
        (from..to)
            .step_by(step as usize)
            .map(|t| fixes.take(t))
            .collect()
    }

    #[test]
    fn the_guard_stops_after_two_exhausted_windows_in_a_row() {
        let mut fixes = Fixes::new(10, 2000);
        let first = fight(&mut fixes, 0, 2000, 20);
        assert_eq!(
            first.iter().filter(|t| **t == Take::Granted).count(),
            10,
            "ten fixes in the first window"
        );
        assert!(!first.contains(&Take::Stopped), "one window is not a stop");
        assert!(!fixes.stopped());
        let second = fight(&mut fixes, 2000, 4000, 20);
        assert_eq!(second.iter().filter(|t| **t == Take::Granted).count(), 10);
        assert_eq!(
            second.iter().filter(|t| **t == Take::Stopped).count(),
            1,
            "reported once"
        );
        assert!(fixes.stopped());
        assert!(fight(&mut fixes, 4000, 20_000, 20)
            .iter()
            .all(|t| *t == Take::Refused));
    }

    #[test]
    fn a_pause_between_exhausted_windows_resets_the_streak() {
        let mut fixes = Fixes::new(2, 1000);
        assert_eq!(fight(&mut fixes, 0, 400, 100)[2], Take::Refused);
        assert_eq!(fixes.take(2500), Take::Granted);
        assert_eq!(fixes.take(2600), Take::Granted);
        assert_eq!(fixes.take(2700), Take::Refused);
        assert!(!fixes.stopped());
        assert_eq!(fixes.take(3600), Take::Granted);
        assert_eq!(fixes.take(3700), Take::Granted);
        assert_eq!(fixes.take(3800), Take::Stopped);
        assert_eq!(fixes.take(3900), Take::Refused);
    }

    #[test]
    fn a_window_within_its_budget_never_counts() {
        let mut fixes = Fixes::new(10, 2000);
        for window in 0..20u32 {
            for i in 0..9 {
                assert_eq!(fixes.take(window * 2000 + i * 10), Take::Granted);
            }
        }
        assert!(!fixes.stopped());
    }

    #[test]
    fn a_refused_fix_is_tried_again_when_its_window_ends() {
        let mut fixes = Fixes::new(2, 1000);
        let first = fight(&mut fixes, 100, 400, 100);
        assert_eq!(first, vec![Take::Granted, Take::Granted, Take::Refused]);
        assert_eq!(fixes.retry_in(300), 800);
        // The retry at the end of the window opens the next one, in a row:
        // a client that undoes each fix once stops the guard there.
        let at = 300 + fixes.retry_in(300);
        assert_eq!(fixes.take(at), Take::Granted);
        assert_eq!(fixes.take(at + 10), Take::Granted);
        assert_eq!(fixes.take(at + 20), Take::Stopped);
        assert_eq!(fixes.retry_in(u32::MAX), 1, "never zero");
    }

    #[test]
    fn resume_starts_the_guard_over() {
        let mut fixes = Fixes::new(1, 1000);
        fixes.take(0);
        fixes.take(10);
        fixes.take(1000);
        assert_eq!(fixes.take(1010), Take::Stopped);
        fixes.resume();
        assert!(!fixes.stopped());
        assert_eq!(fixes.take(1020), Take::Granted);
        assert_eq!(fixes.take(1030), Take::Refused);
        assert!(!fixes.stopped());
        let mut wrap = Fixes::new(1, 1000);
        wrap.take(u32::MAX - 5);
        assert_eq!(wrap.take(u32::MAX), Take::Refused);
        wrap.take(995);
        assert_eq!(wrap.take(996), Take::Stopped);
    }
}
