//! Rules:
//! - Mouse gate: an event belongs to a wallpaper only when the desktop (or one
//!   of a target window) is under the cursor and the point is inside a target's
//!   screen rect. After a button goes down on a target, moves and the matching
//!   up go to that target until every button is released (capture).
//! - One `MouseLeave` per window when the cursor leaves it or the desktop stops
//!   being under the cursor.
//! - Moves are coalesced to at most one per [`MOVE_INTERVAL_MS`] per window; the
//!   newest position is kept and released by [`Router::flush`].
//! - Coordinates are client coordinates: the screen point minus the target's
//!   rect origin, in physical pixels.
//! - Keyboard: a primary or secondary click that lands on a target with
//!   keyboard input engages it. A click anywhere else, or a switch to a
//!   foreground window that is not the desktop, disengages it. Keys go only to
//!   the engaged target.

use crate::{InputEvent, InputOptions, Modifiers, MouseButton, Point, Rect};

pub(crate) const MOVE_INTERVAL_MS: u32 = 8;

/// How long an engagement may wait for the desktop to become the foreground
/// window before it is dropped. A click on the desktop normally activates it
/// within a few milliseconds.
pub(crate) const ENGAGE_CONFIRM_MS: u32 = 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Target {
    pub hwnd: isize,
    pub rect: Rect,
    pub input: InputOptions,
}

pub(crate) fn wants_mouse(targets: &[Target]) -> bool {
    targets
        .iter()
        .any(|target| target.input.mouse || target.input.keyboard)
}

/// A physical button as the device reports it, before the user's
/// primary/secondary swap is applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RawButton {
    Left,
    Right,
    Middle,
    X1,
    X2,
}

impl RawButton {
    pub(crate) fn logical(self, swapped: bool) -> MouseButton {
        match (self, swapped) {
            (RawButton::Left, false) | (RawButton::Right, true) => MouseButton::Left,
            (RawButton::Right, false) | (RawButton::Left, true) => MouseButton::Right,
            (RawButton::Middle, _) => MouseButton::Middle,
            (RawButton::X1, _) => MouseButton::Back,
            (RawButton::X2, _) => MouseButton::Forward,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MouseAction {
    Move,
    Down(RawButton),
    Up(RawButton),
    /// Wheel units, 120 per notch; positive is away from the user.
    Wheel(i32),
    /// Wheel units, 120 per notch; positive is to the right.
    HorizontalWheel(i32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Under {
    Desktop,
    Target(isize),
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Foreground {
    /// Identity of the foreground top-level window; 0 when there is none
    /// (Windows reports none briefly while activation changes hands).
    pub window: isize,
    pub desktop: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ClickSettings {
    pub time_ms: u32,
    pub width: i32,
    pub height: i32,
    pub swapped: bool,
}

impl Default for ClickSettings {
    fn default() -> Self {
        Self {
            time_ms: 500,
            width: 4,
            height: 4,
            swapped: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct MouseObservation {
    pub point: Point,
    pub time: u32,
    pub action: MouseAction,
    pub under: Under,
    pub foreground: Foreground,
    pub modifiers: Modifiers,
    pub settings: ClickSettings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ModifierKey {
    Shift,
    Control,
    Alt,
    Meta,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct KeyObservation {
    pub vk: u32,
    pub scan: u32,
    pub down: bool,
    pub time: u32,
    pub text: Option<String>,
    pub modifier: Option<ModifierKey>,
    pub modifiers: Modifiers,
    pub foreground: Foreground,
}

pub(crate) type Output = Vec<(isize, InputEvent)>;

#[derive(Debug, Clone, Copy)]
struct Capture {
    hwnd: isize,
    buttons: u8,
    counts: [u32; 5],
}

#[derive(Debug, Clone, Copy)]
struct Engaged {
    hwnd: isize,
    foreground: isize,
    confirmed: bool,
    since: u32,
}

#[derive(Debug, Clone, Copy)]
struct LastDown {
    hwnd: isize,
    button: MouseButton,
    point: Point,
    time: u32,
    count: u32,
}

#[derive(Debug, Clone, Copy)]
struct Moves {
    hwnd: isize,
    last: u32,
    pending: Option<(i32, i32, Modifiers)>,
}

#[derive(Debug, Default)]
pub(crate) struct Router {
    targets: Vec<Target>,
    hover: Option<isize>,
    capture: Option<Capture>,
    engaged: Option<Engaged>,
    last_down: Option<LastDown>,
    moves: Vec<Moves>,
    held: Vec<(u32, u32)>,
}

fn button_index(button: MouseButton) -> usize {
    match button {
        MouseButton::Left => 0,
        MouseButton::Right => 1,
        MouseButton::Middle => 2,
        MouseButton::Back => 3,
        MouseButton::Forward => 4,
    }
}

fn client(point: Point, rect: Rect) -> (i32, i32) {
    (point.x - rect.x, point.y - rect.y)
}

/// Keeps only text a browser would insert: no control characters, nothing
/// typed while Control or Alt alone is held (shortcuts), nothing with Meta.
/// Control and Alt together are AltGr, which types characters on many layouts.
pub(crate) fn typed_text(text: Option<String>, modifiers: Modifiers) -> Option<String> {
    let text = text?;
    if text.is_empty() || text.chars().any(char::is_control) {
        return None;
    }
    if modifiers.meta || modifiers.control != modifiers.alt {
        return None;
    }
    Some(text)
}

impl Router {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn engaged(&self) -> Option<isize> {
        self.engaged.map(|engaged| engaged.hwnd)
    }

    fn target(&self, hwnd: isize) -> Option<&Target> {
        self.targets.iter().find(|target| target.hwnd == hwnd)
    }

    fn mouse_enabled(&self, hwnd: isize) -> bool {
        self.target(hwnd).is_some_and(|target| target.input.mouse)
    }

    pub(crate) fn set_targets(&mut self, targets: Vec<Target>) -> Output {
        let mut out = Output::new();
        self.targets = targets;

        if let Some(capture) = self.capture {
            if !self.mouse_enabled(capture.hwnd) {
                self.capture = None;
            }
        }
        if let Some(hover) = self.hover {
            if !self.mouse_enabled(hover) {
                self.hover = None;
                if self.target(hover).is_some() {
                    out.push((hover, InputEvent::MouseLeave));
                }
            }
        }
        if let Some(engaged) = self.engaged {
            if !self
                .target(engaged.hwnd)
                .is_some_and(|target| target.input.keyboard)
            {
                self.disengage(&mut out);
            }
        }
        if let Some(last) = self.last_down {
            if self.target(last.hwnd).is_none() {
                self.last_down = None;
            }
        }
        let targets = &self.targets;
        self.moves.retain(|moves| {
            targets
                .iter()
                .any(|target| target.hwnd == moves.hwnd && target.input.mouse)
        });
        out
    }

    fn hit(&self, point: Point, under: Under) -> Option<Target> {
        let containing = |target: &&Target| target.rect.contains(point);
        match under {
            Under::Other => None,
            Under::Target(hwnd) => self
                .targets
                .iter()
                .filter(containing)
                .find(|target| target.hwnd == hwnd)
                .or_else(|| self.targets.iter().find(containing))
                .copied(),
            Under::Desktop => self.targets.iter().find(containing).copied(),
        }
    }

    fn disengage(&mut self, out: &mut Output) {
        let Some(engaged) = self.engaged.take() else {
            return;
        };
        // Release keys the page saw go down, so nothing stays stuck after the
        // keyboard stops being observed.
        if self
            .target(engaged.hwnd)
            .is_some_and(|target| target.input.keyboard)
        {
            for (vk, scan) in self.held.drain(..).rev() {
                out.push((
                    engaged.hwnd,
                    InputEvent::Key {
                        vk,
                        scan,
                        down: false,
                        repeat: false,
                        text: None,
                        modifiers: Modifiers::default(),
                    },
                ));
            }
        }
        self.held.clear();
    }

    fn check_foreground(&mut self, foreground: Foreground, time: u32, out: &mut Output) {
        let Some(engaged) = self.engaged.as_mut() else {
            return;
        };
        if foreground.window == 0 {
            return;
        }
        if foreground.desktop {
            engaged.foreground = foreground.window;
            engaged.confirmed = true;
            return;
        }
        let switched = foreground.window != engaged.foreground;
        let unconfirmed =
            !engaged.confirmed && time.wrapping_sub(engaged.since) > ENGAGE_CONFIRM_MS;
        if switched || unconfirmed {
            self.disengage(out);
        }
    }

    fn moves_for(&mut self, hwnd: isize) -> Option<&mut Moves> {
        self.moves.iter_mut().find(|moves| moves.hwnd == hwnd)
    }

    fn drop_pending(&mut self, hwnd: isize) {
        if let Some(moves) = self.moves_for(hwnd) {
            moves.pending = None;
        }
    }

    /// Emits the window's coalesced move now, so it precedes a button or wheel
    /// event in order.
    fn release_pending(&mut self, hwnd: isize, time: u32, out: &mut Output) {
        if let Some(moves) = self.moves_for(hwnd) {
            if let Some((x, y, modifiers)) = moves.pending.take() {
                moves.last = time;
                out.push((hwnd, InputEvent::MouseMove { x, y, modifiers }));
            }
        }
    }

    fn emit_move(
        &mut self,
        hwnd: isize,
        x: i32,
        y: i32,
        modifiers: Modifiers,
        time: u32,
        out: &mut Output,
    ) {
        match self.moves_for(hwnd) {
            Some(moves) if time.wrapping_sub(moves.last) < MOVE_INTERVAL_MS => {
                moves.pending = Some((x, y, modifiers));
            }
            Some(moves) => {
                moves.last = time;
                moves.pending = None;
                out.push((hwnd, InputEvent::MouseMove { x, y, modifiers }));
            }
            None => {
                self.moves.push(Moves {
                    hwnd,
                    last: time,
                    pending: None,
                });
                out.push((hwnd, InputEvent::MouseMove { x, y, modifiers }));
            }
        }
    }

    fn set_hover(&mut self, next: Option<isize>, out: &mut Output) {
        if self.hover == next {
            return;
        }
        if let Some(previous) = self.hover {
            self.drop_pending(previous);
            out.push((previous, InputEvent::MouseLeave));
        }
        self.hover = next;
    }

    pub(crate) fn mouse(&mut self, observation: &MouseObservation) -> Output {
        let mut out = Output::new();
        self.check_foreground(observation.foreground, observation.time, &mut out);
        let hit = self.hit(observation.point, observation.under);
        let mouse_hit = hit.filter(|target| target.input.mouse);

        match observation.action {
            MouseAction::Move => self.on_move(observation, mouse_hit, &mut out),
            MouseAction::Down(raw) => self.on_down(
                observation,
                raw.logical(observation.settings.swapped),
                hit,
                &mut out,
            ),
            MouseAction::Up(raw) => self.on_up(
                observation,
                raw.logical(observation.settings.swapped),
                mouse_hit,
                &mut out,
            ),
            MouseAction::Wheel(delta) => self.on_wheel(observation, 0, delta, mouse_hit, &mut out),
            MouseAction::HorizontalWheel(delta) => {
                self.on_wheel(observation, delta, 0, mouse_hit, &mut out)
            }
        }
        out
    }

    fn on_move(
        &mut self,
        observation: &MouseObservation,
        mouse_hit: Option<Target>,
        out: &mut Output,
    ) {
        let destination = match self.capture {
            Some(capture) => self.target(capture.hwnd).copied(),
            None => mouse_hit,
        };
        self.set_hover(destination.map(|target| target.hwnd), out);
        if let Some(target) = destination {
            let (x, y) = client(observation.point, target.rect);
            self.emit_move(
                target.hwnd,
                x,
                y,
                observation.modifiers,
                observation.time,
                out,
            );
        }
    }

    fn on_down(
        &mut self,
        observation: &MouseObservation,
        button: MouseButton,
        hit: Option<Target>,
        out: &mut Output,
    ) {
        // Keyboard engagement follows where the click lands, not the capture.
        let keyboard_hit = hit
            .filter(|target| target.input.keyboard)
            .map(|target| target.hwnd);
        if self.engaged.is_some() && self.engaged() != keyboard_hit {
            self.disengage(out);
        }
        if self.engaged.is_none() && matches!(button, MouseButton::Left | MouseButton::Right) {
            if let Some(hwnd) = keyboard_hit {
                let foreground = observation.foreground;
                self.engaged = Some(Engaged {
                    hwnd,
                    foreground: foreground.window,
                    confirmed: foreground.desktop,
                    since: observation.time,
                });
                self.held.clear();
            }
        }

        let destination = match self.capture {
            Some(capture) => self.target(capture.hwnd).copied(),
            None => hit.filter(|target| target.input.mouse),
        };
        let Some(target) = destination else {
            return;
        };
        if self.capture.is_none() {
            self.set_hover(Some(target.hwnd), out);
        }

        let count = self.click_count(
            target.hwnd,
            button,
            observation.point,
            observation.time,
            observation.settings,
        );
        let capture = self.capture.get_or_insert(Capture {
            hwnd: target.hwnd,
            buttons: 0,
            counts: [0; 5],
        });
        capture.buttons |= 1 << button_index(button);
        capture.counts[button_index(button)] = count;

        self.release_pending(target.hwnd, observation.time, out);
        let (x, y) = client(observation.point, target.rect);
        out.push((
            target.hwnd,
            InputEvent::MouseDown {
                x,
                y,
                button,
                click_count: count,
                modifiers: observation.modifiers,
            },
        ));
    }

    fn click_count(
        &mut self,
        hwnd: isize,
        button: MouseButton,
        point: Point,
        time: u32,
        settings: ClickSettings,
    ) -> u32 {
        let count = match self.last_down {
            Some(last)
                if last.hwnd == hwnd
                    && last.button == button
                    && time.wrapping_sub(last.time) <= settings.time_ms
                    && (point.x - last.point.x).abs() * 2 <= settings.width
                    && (point.y - last.point.y).abs() * 2 <= settings.height =>
            {
                last.count + 1
            }
            _ => 1,
        };
        self.last_down = Some(LastDown {
            hwnd,
            button,
            point,
            time,
            count,
        });
        count
    }

    fn on_up(
        &mut self,
        observation: &MouseObservation,
        button: MouseButton,
        mouse_hit: Option<Target>,
        out: &mut Output,
    ) {
        // An up is delivered only when its down was.
        let Some(mut capture) = self.capture else {
            return;
        };
        let bit = 1 << button_index(button);
        if capture.buttons & bit == 0 {
            return;
        }
        capture.buttons &= !bit;
        let Some(target) = self.target(capture.hwnd).copied() else {
            self.capture = None;
            return;
        };

        self.release_pending(target.hwnd, observation.time, out);
        let (x, y) = client(observation.point, target.rect);
        out.push((
            target.hwnd,
            InputEvent::MouseUp {
                x,
                y,
                button,
                click_count: capture.counts[button_index(button)],
                modifiers: observation.modifiers,
            },
        ));

        if capture.buttons == 0 {
            self.capture = None;
            self.set_hover(mouse_hit.map(|target| target.hwnd), out);
        } else {
            self.capture = Some(capture);
        }
    }

    fn on_wheel(
        &mut self,
        observation: &MouseObservation,
        delta_x: i32,
        delta_y: i32,
        mouse_hit: Option<Target>,
        out: &mut Output,
    ) {
        let destination = match self.capture {
            Some(capture) => self.target(capture.hwnd).copied(),
            None => mouse_hit,
        };
        let Some(target) = destination else {
            if self.capture.is_none() {
                self.set_hover(None, out);
            }
            return;
        };
        if self.capture.is_none() {
            self.set_hover(Some(target.hwnd), out);
        }
        self.release_pending(target.hwnd, observation.time, out);
        let (x, y) = client(observation.point, target.rect);
        out.push((
            target.hwnd,
            InputEvent::Wheel {
                x,
                y,
                delta_x,
                delta_y,
                modifiers: observation.modifiers,
            },
        ));
    }

    /// Feeds one key observation. Emits only while a window is engaged and
    /// the desktop has confirmed it by becoming the foreground: until then
    /// the keys still belong to the app the user clicked away from.
    pub(crate) fn key(&mut self, observation: KeyObservation) -> Output {
        let mut out = Output::new();
        self.check_foreground(observation.foreground, observation.time, &mut out);
        let Some(engaged) = self.engaged else {
            return out;
        };
        if !engaged.confirmed {
            return out;
        }
        if !self
            .target(engaged.hwnd)
            .is_some_and(|target| target.input.keyboard)
        {
            return out;
        }

        let key = (observation.vk, observation.scan);
        let repeat = if observation.down {
            let repeat = self.held.iter().any(|held| held.0 == observation.vk);
            if !repeat {
                self.held.push(key);
            }
            repeat
        } else {
            // A key pressed before the engagement (or before the desktop
            // confirmed it) went to another app: its release does too.
            if !self.held.iter().any(|held| held.0 == observation.vk) {
                return out;
            }
            self.held.retain(|held| held.0 != observation.vk);
            false
        };

        let mut modifiers = observation.modifiers;
        match observation.modifier {
            Some(ModifierKey::Shift) => modifiers.shift = observation.down,
            Some(ModifierKey::Control) => modifiers.control = observation.down,
            Some(ModifierKey::Alt) => modifiers.alt = observation.down,
            Some(ModifierKey::Meta) => modifiers.meta = observation.down,
            None => {}
        }
        let text = if observation.down {
            typed_text(observation.text, modifiers)
        } else {
            None
        };

        out.push((
            engaged.hwnd,
            InputEvent::Key {
                vk: observation.vk,
                scan: observation.scan,
                down: observation.down,
                repeat,
                text,
                modifiers,
            },
        ));
        out
    }

    pub(crate) fn flush(&mut self, now: u32) -> Output {
        let mut out = Output::new();
        for moves in &mut self.moves {
            if now.wrapping_sub(moves.last) < MOVE_INTERVAL_MS {
                continue;
            }
            if let Some((x, y, modifiers)) = moves.pending.take() {
                moves.last = now;
                out.push((moves.hwnd, InputEvent::MouseMove { x, y, modifiers }));
            }
        }
        out
    }

    pub(crate) fn next_flush(&self, now: u32) -> Option<u32> {
        self.moves
            .iter()
            .filter(|moves| moves.pending.is_some())
            .map(|moves| MOVE_INTERVAL_MS.saturating_sub(now.wrapping_sub(moves.last)))
            .min()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: isize = 0xA;
    const B: isize = 0xB;
    const BOTH: InputOptions = InputOptions {
        mouse: true,
        keyboard: true,
    };
    const MOUSE: InputOptions = InputOptions {
        mouse: true,
        keyboard: false,
    };
    const KEYS: InputOptions = InputOptions {
        mouse: false,
        keyboard: true,
    };
    const DESKTOP: Foreground = Foreground {
        window: 0x100,
        desktop: true,
    };
    const EDITOR: Foreground = Foreground {
        window: 0x200,
        desktop: false,
    };
    const BROWSER: Foreground = Foreground {
        window: 0x300,
        desktop: false,
    };

    /// Two monitors, the second one left of and lower than the primary.
    fn targets(a: InputOptions, b: InputOptions) -> Vec<Target> {
        vec![
            Target {
                hwnd: A,
                rect: Rect::new(0, 0, 1920, 1080),
                input: a,
            },
            Target {
                hwnd: B,
                rect: Rect::new(-1600, 300, 1600, 900),
                input: b,
            },
        ]
    }

    fn router(a: InputOptions, b: InputOptions) -> Router {
        let mut router = Router::new();
        assert!(router.set_targets(targets(a, b)).is_empty());
        router
    }

    fn at(x: i32, y: i32, time: u32, action: MouseAction) -> MouseObservation {
        MouseObservation {
            point: Point { x, y },
            time,
            action,
            under: Under::Desktop,
            foreground: DESKTOP,
            modifiers: Modifiers::default(),
            settings: ClickSettings::default(),
        }
    }

    fn over(mut observation: MouseObservation, under: Under) -> MouseObservation {
        observation.under = under;
        observation
    }

    fn with_foreground(
        mut observation: MouseObservation,
        foreground: Foreground,
    ) -> MouseObservation {
        observation.foreground = foreground;
        observation
    }

    fn key(vk: u32, down: bool, time: u32, text: Option<&str>) -> KeyObservation {
        KeyObservation {
            vk,
            scan: vk + 0x100,
            down,
            time,
            text: text.map(str::to_string),
            modifier: None,
            modifiers: Modifiers::default(),
            foreground: DESKTOP,
        }
    }

    fn mv(x: i32, y: i32) -> InputEvent {
        InputEvent::MouseMove {
            x,
            y,
            modifiers: Modifiers::default(),
        }
    }

    fn down(x: i32, y: i32, button: MouseButton, click_count: u32) -> InputEvent {
        InputEvent::MouseDown {
            x,
            y,
            button,
            click_count,
            modifiers: Modifiers::default(),
        }
    }

    fn up(x: i32, y: i32, button: MouseButton, click_count: u32) -> InputEvent {
        InputEvent::MouseUp {
            x,
            y,
            button,
            click_count,
            modifiers: Modifiers::default(),
        }
    }

    fn click(router: &mut Router, x: i32, y: i32, time: u32) -> Output {
        let mut out = router.mouse(&at(x, y, time, MouseAction::Down(RawButton::Left)));
        out.extend(router.mouse(&at(x, y, time + 1, MouseAction::Up(RawButton::Left))));
        out
    }

    #[test]
    fn wants_mouse_when_any_target_has_mouse_or_keyboard() {
        assert!(!wants_mouse(&[]));
        assert!(!wants_mouse(&targets(
            InputOptions::default(),
            InputOptions::default()
        )));
        assert!(wants_mouse(&targets(MOUSE, InputOptions::default())));
        assert!(wants_mouse(&targets(InputOptions::default(), KEYS)));
    }

    #[test]
    fn move_on_the_desktop_goes_to_the_target_under_the_cursor_in_client_coordinates() {
        let mut router = router(MOUSE, MOUSE);
        assert_eq!(
            router.mouse(&at(100, 200, 0, MouseAction::Move)),
            vec![(A, mv(100, 200))]
        );
        assert_eq!(
            router.mouse(&at(-1500, 400, 20, MouseAction::Move)),
            vec![(A, InputEvent::MouseLeave), (B, mv(100, 100))]
        );
    }

    #[test]
    fn move_over_another_window_is_not_delivered_and_leaves_once() {
        let mut router = router(MOUSE, MOUSE);
        router.mouse(&at(100, 100, 0, MouseAction::Move));
        assert_eq!(
            router.mouse(&over(at(110, 100, 20, MouseAction::Move), Under::Other)),
            vec![(A, InputEvent::MouseLeave)]
        );
        assert!(router
            .mouse(&over(at(120, 100, 40, MouseAction::Move), Under::Other))
            .is_empty());
        assert_eq!(
            router.mouse(&at(130, 100, 60, MouseAction::Move)),
            vec![(A, mv(130, 100))]
        );
    }

    #[test]
    fn move_outside_every_target_rect_leaves() {
        let mut router = router(MOUSE, MOUSE);
        router.mouse(&at(100, 100, 0, MouseAction::Move));
        // Dead space below the second monitor: desktop root, no target rect.
        assert_eq!(
            router.mouse(&at(-100, 1500, 20, MouseAction::Move)),
            vec![(A, InputEvent::MouseLeave)]
        );
    }

    #[test]
    fn under_our_own_window_counts_as_the_desktop() {
        let mut router = router(MOUSE, MOUSE);
        assert_eq!(
            router.mouse(&over(at(5, 6, 0, MouseAction::Move), Under::Target(A))),
            vec![(A, mv(5, 6))]
        );
    }

    #[test]
    fn under_target_prefers_that_target_when_rects_overlap() {
        let mut router = Router::new();
        router.set_targets(vec![
            Target {
                hwnd: A,
                rect: Rect::new(0, 0, 100, 100),
                input: MOUSE,
            },
            Target {
                hwnd: B,
                rect: Rect::new(50, 50, 100, 100),
                input: MOUSE,
            },
        ]);
        assert_eq!(
            router.mouse(&over(at(60, 60, 0, MouseAction::Move), Under::Target(B))),
            vec![(B, mv(10, 10))]
        );
        assert_eq!(
            router.mouse(&at(60, 60, 20, MouseAction::Move)),
            vec![(B, InputEvent::MouseLeave), (A, mv(60, 60))]
        );
    }

    #[test]
    fn targets_without_mouse_input_get_no_mouse_events() {
        let mut router = router(KEYS, MOUSE);
        assert!(router.mouse(&at(100, 100, 0, MouseAction::Move)).is_empty());
        assert!(click(&mut router, 100, 100, 10).is_empty());
        assert!(router
            .mouse(&at(100, 100, 30, MouseAction::Wheel(120)))
            .is_empty());
    }

    #[test]
    fn moves_are_coalesced_per_window_and_flushed_with_the_newest_position() {
        let mut router = router(MOUSE, MOUSE);
        assert_eq!(router.mouse(&at(10, 10, 100, MouseAction::Move)).len(), 1);
        assert!(router.mouse(&at(11, 10, 102, MouseAction::Move)).is_empty());
        assert!(router.mouse(&at(12, 10, 105, MouseAction::Move)).is_empty());
        assert_eq!(router.next_flush(105), Some(3));
        assert!(router.flush(107).is_empty());
        assert_eq!(router.flush(108), vec![(A, mv(12, 10))]);
        assert_eq!(router.next_flush(108), None);
        assert_eq!(
            router.mouse(&at(13, 10, 116, MouseAction::Move)),
            vec![(A, mv(13, 10))]
        );
    }

    #[test]
    fn throttle_is_per_window() {
        let mut router = router(MOUSE, MOUSE);
        router.mouse(&at(10, 10, 100, MouseAction::Move));
        let out = router.mouse(&at(-10, 400, 101, MouseAction::Move));
        assert_eq!(out, vec![(A, InputEvent::MouseLeave), (B, mv(1590, 100))]);
    }

    #[test]
    fn leaving_drops_the_pending_move() {
        let mut router = router(MOUSE, MOUSE);
        router.mouse(&at(10, 10, 100, MouseAction::Move));
        router.mouse(&at(11, 10, 101, MouseAction::Move));
        router.mouse(&over(at(12, 10, 102, MouseAction::Move), Under::Other));
        assert!(router.flush(200).is_empty());
    }

    #[test]
    fn throttle_survives_clock_wrap() {
        let mut router = router(MOUSE, MOUSE);
        router.mouse(&at(10, 10, u32::MAX - 2, MouseAction::Move));
        assert!(router.mouse(&at(11, 10, 2, MouseAction::Move)).is_empty());
        assert_eq!(
            router.mouse(&at(12, 10, 6, MouseAction::Move)),
            vec![(A, mv(12, 10))]
        );
    }

    #[test]
    fn a_pending_move_is_released_before_a_button_event() {
        let mut router = router(MOUSE, MOUSE);
        router.mouse(&at(10, 10, 100, MouseAction::Move));
        router.mouse(&at(20, 20, 101, MouseAction::Move));
        let out = router.mouse(&at(20, 20, 102, MouseAction::Down(RawButton::Left)));
        assert_eq!(
            out,
            vec![(A, mv(20, 20)), (A, down(20, 20, MouseButton::Left, 1))]
        );
    }

    #[test]
    fn click_without_a_previous_move_enters_the_window() {
        let mut router = router(MOUSE, MOUSE);
        router.mouse(&at(-100, 400, 0, MouseAction::Move));
        let out = router.mouse(&at(5, 5, 50, MouseAction::Down(RawButton::Left)));
        assert_eq!(
            out,
            vec![
                (B, InputEvent::MouseLeave),
                (A, down(5, 5, MouseButton::Left, 1))
            ]
        );
    }

    #[test]
    fn capture_keeps_moves_and_the_up_on_the_pressed_window() {
        let mut router = router(MOUSE, MOUSE);
        router.mouse(&at(10, 10, 0, MouseAction::Down(RawButton::Left)));
        // Drag onto the second monitor and over another window: still A, no leave.
        assert_eq!(
            router.mouse(&at(-50, 400, 20, MouseAction::Move)),
            vec![(A, mv(-50, 400))]
        );
        assert_eq!(
            router.mouse(&over(at(-60, 400, 40, MouseAction::Move), Under::Other)),
            vec![(A, mv(-60, 400))]
        );
        // Release over B: up goes to A, then A is left; B is entered on the next move.
        let out = router.mouse(&at(-70, 400, 60, MouseAction::Up(RawButton::Left)));
        assert_eq!(
            out,
            vec![
                (A, up(-70, 400, MouseButton::Left, 1)),
                (A, InputEvent::MouseLeave)
            ]
        );
        assert_eq!(
            router.mouse(&at(-71, 400, 80, MouseAction::Move)),
            vec![(B, mv(1529, 100))]
        );
    }

    #[test]
    fn capture_ends_only_when_every_button_is_released() {
        let mut router = router(MOUSE, MOUSE);
        router.mouse(&at(10, 10, 0, MouseAction::Down(RawButton::Left)));
        router.mouse(&at(10, 10, 1, MouseAction::Down(RawButton::Right)));
        router.mouse(&over(
            at(10, 10, 2, MouseAction::Up(RawButton::Left)),
            Under::Other,
        ));
        assert_eq!(
            router.mouse(&over(at(11, 10, 20, MouseAction::Move), Under::Other)),
            vec![(A, mv(11, 10))]
        );
        let out = router.mouse(&over(
            at(11, 10, 21, MouseAction::Up(RawButton::Right)),
            Under::Other,
        ));
        assert_eq!(
            out,
            vec![
                (A, up(11, 10, MouseButton::Right, 1)),
                (A, InputEvent::MouseLeave)
            ]
        );
    }

    #[test]
    fn up_without_a_delivered_down_is_dropped() {
        let mut router = router(MOUSE, MOUSE);
        // Pressed over another window, released over the wallpaper.
        router.mouse(&over(
            at(10, 10, 0, MouseAction::Down(RawButton::Left)),
            Under::Other,
        ));
        assert!(router
            .mouse(&at(10, 10, 5, MouseAction::Up(RawButton::Left)))
            .is_empty());
    }

    #[test]
    fn down_over_another_window_is_not_delivered() {
        let mut router = router(MOUSE, MOUSE);
        assert!(router
            .mouse(&over(
                at(10, 10, 0, MouseAction::Down(RawButton::Left)),
                Under::Other
            ))
            .is_empty());
    }

    #[test]
    fn swapped_buttons_report_the_logical_button() {
        let mut router = router(MOUSE, MOUSE);
        let mut observation = at(10, 10, 0, MouseAction::Down(RawButton::Left));
        observation.settings.swapped = true;
        assert_eq!(
            router.mouse(&observation),
            vec![(A, down(10, 10, MouseButton::Right, 1))]
        );
        let mut observation = at(10, 10, 1, MouseAction::Up(RawButton::Left));
        observation.settings.swapped = true;
        assert_eq!(
            router.mouse(&observation)[0].1,
            up(10, 10, MouseButton::Right, 1)
        );
    }

    #[test]
    fn every_button_maps() {
        assert_eq!(RawButton::Middle.logical(true), MouseButton::Middle);
        assert_eq!(RawButton::X1.logical(false), MouseButton::Back);
        assert_eq!(RawButton::X2.logical(true), MouseButton::Forward);
        assert_eq!(RawButton::Right.logical(true), MouseButton::Left);
    }

    #[test]
    fn double_and_triple_click_count_within_time_and_distance() {
        let mut router = router(MOUSE, MOUSE);
        let out = click(&mut router, 100, 100, 1000);
        assert_eq!(
            out,
            vec![
                (A, down(100, 100, MouseButton::Left, 1)),
                (A, up(100, 100, MouseButton::Left, 1))
            ]
        );
        let out = click(&mut router, 102, 98, 1300);
        assert_eq!(
            out,
            vec![
                (A, down(102, 98, MouseButton::Left, 2)),
                (A, up(102, 98, MouseButton::Left, 2))
            ]
        );
        assert_eq!(
            click(&mut router, 101, 99, 1790)[0].1,
            down(101, 99, MouseButton::Left, 3)
        );
    }

    #[test]
    fn click_count_resets_on_time_distance_button_or_window() {
        let mut router = router(MOUSE, MOUSE);
        click(&mut router, 100, 100, 0);
        assert_eq!(
            click(&mut router, 100, 100, 501)[0].1,
            down(100, 100, MouseButton::Left, 1),
            "too slow"
        );
        assert_eq!(
            click(&mut router, 103, 100, 600)[0].1,
            down(103, 100, MouseButton::Left, 1),
            "too far"
        );
        router.mouse(&at(103, 100, 700, MouseAction::Down(RawButton::Right)));
        router.mouse(&at(103, 100, 701, MouseAction::Up(RawButton::Right)));
        assert_eq!(
            click(&mut router, 103, 100, 750)[0].1,
            down(103, 100, MouseButton::Left, 1),
            "other button"
        );
        // The first click on B after a click on A starts over.
        let out = click(&mut router, -1, 400, 800);
        assert_eq!(
            out[1].1,
            down(1599, 100, MouseButton::Left, 1),
            "other window"
        );
    }

    #[test]
    fn click_distance_uses_the_system_rectangle() {
        let mut router = router(MOUSE, MOUSE);
        let settings = ClickSettings {
            time_ms: 300,
            width: 10,
            height: 2,
            swapped: false,
        };
        let mut press = |x, y, time| {
            let mut observation = at(x, y, time, MouseAction::Down(RawButton::Left));
            observation.settings = settings;
            let out = router.mouse(&observation);
            let mut observation = at(x, y, time + 1, MouseAction::Up(RawButton::Left));
            observation.settings = settings;
            router.mouse(&observation);
            out.last().cloned().unwrap().1
        };
        press(100, 100, 0);
        assert_eq!(press(105, 101, 100), down(105, 101, MouseButton::Left, 2));
        assert_eq!(press(105, 103, 200), down(105, 103, MouseButton::Left, 1));
    }

    #[test]
    fn wheel_goes_to_the_target_under_the_cursor_with_both_axes() {
        let mut router = router(MOUSE, MOUSE);
        let out = router.mouse(&at(-1000, 500, 0, MouseAction::Wheel(-120)));
        assert_eq!(
            out,
            vec![(
                B,
                InputEvent::Wheel {
                    x: 600,
                    y: 200,
                    delta_x: 0,
                    delta_y: -120,
                    modifiers: Modifiers::default()
                }
            )]
        );
        let out = router.mouse(&at(-1000, 500, 1, MouseAction::HorizontalWheel(60)));
        assert_eq!(
            out[0].1,
            InputEvent::Wheel {
                x: 600,
                y: 200,
                delta_x: 60,
                delta_y: 0,
                modifiers: Modifiers::default()
            }
        );
        assert!(
            router
                .mouse(&over(
                    at(-1000, 500, 2, MouseAction::Wheel(120)),
                    Under::Other
                ))
                .len()
                == 1,
            "leave only"
        );
    }

    #[test]
    fn modifiers_pass_through_on_mouse_events() {
        let mut router = router(MOUSE, MOUSE);
        let mut observation = at(1, 2, 0, MouseAction::Down(RawButton::Middle));
        observation.modifiers = Modifiers {
            shift: true,
            control: true,
            alt: false,
            meta: false,
        };
        let out = router.mouse(&observation);
        assert_eq!(
            out[0].1,
            InputEvent::MouseDown {
                x: 1,
                y: 2,
                button: MouseButton::Middle,
                click_count: 1,
                modifiers: observation.modifiers
            }
        );
    }

    #[test]
    fn mouse_events_need_no_desktop_foreground() {
        let mut router = router(MOUSE, MOUSE);
        let out = router.mouse(&with_foreground(at(1, 1, 0, MouseAction::Move), EDITOR));
        assert_eq!(out, vec![(A, mv(1, 1))]);
    }

    #[test]
    fn keys_are_dropped_until_a_click_engages() {
        let mut router = router(BOTH, BOTH);
        assert!(router.key(key(0x41, true, 0, Some("a"))).is_empty());
        assert_eq!(router.engaged(), None);
        click(&mut router, 10, 10, 10);
        assert_eq!(router.engaged(), Some(A));
        let out = router.key(key(0x41, true, 20, Some("a")));
        assert_eq!(
            out,
            vec![(
                A,
                InputEvent::Key {
                    vk: 0x41,
                    scan: 0x141,
                    down: true,
                    repeat: false,
                    text: Some("a".into()),
                    modifiers: Modifiers::default()
                }
            )]
        );
    }

    #[test]
    fn right_click_engages_but_middle_and_side_buttons_do_not() {
        let mut router = router(BOTH, BOTH);
        router.mouse(&at(10, 10, 0, MouseAction::Down(RawButton::Middle)));
        router.mouse(&at(10, 10, 1, MouseAction::Up(RawButton::Middle)));
        router.mouse(&at(10, 10, 2, MouseAction::Down(RawButton::X1)));
        router.mouse(&at(10, 10, 3, MouseAction::Up(RawButton::X1)));
        assert_eq!(router.engaged(), None);
        router.mouse(&at(10, 10, 4, MouseAction::Down(RawButton::Right)));
        assert_eq!(router.engaged(), Some(A));
    }

    #[test]
    fn keyboard_only_targets_engage_without_receiving_mouse_events() {
        let mut router = router(KEYS, MOUSE);
        assert!(click(&mut router, 10, 10, 0).is_empty());
        assert_eq!(router.engaged(), Some(A));
        assert_eq!(router.key(key(0x41, true, 5, Some("a"))).len(), 1);
    }

    #[test]
    fn mouse_only_targets_never_engage() {
        let mut router = router(MOUSE, MOUSE);
        click(&mut router, 10, 10, 0);
        assert_eq!(router.engaged(), None);
        assert!(router.key(key(0x41, true, 5, Some("a"))).is_empty());
    }

    #[test]
    fn a_click_elsewhere_disengages_and_releases_held_keys() {
        let mut router = router(BOTH, MOUSE);
        click(&mut router, 10, 10, 0);
        router.key(key(0x10, true, 5, None));
        router.key(key(0x41, true, 6, Some("A")));
        let out = router.mouse(&over(
            at(10, 10, 50, MouseAction::Down(RawButton::Left)),
            Under::Other,
        ));
        assert_eq!(router.engaged(), None);
        let released: Vec<_> = out
            .iter()
            .map(|(hwnd, event)| match event {
                InputEvent::Key {
                    vk, down: false, ..
                } => (*hwnd, *vk),
                other => panic!("unexpected {other:?}"),
            })
            .collect();
        assert_eq!(released, vec![(A, 0x41), (A, 0x10)]);
        assert!(router.key(key(0x42, true, 60, Some("b"))).is_empty());
    }

    #[test]
    fn a_click_on_another_wallpaper_moves_the_engagement() {
        let mut router = router(BOTH, BOTH);
        click(&mut router, 10, 10, 0);
        click(&mut router, -10, 400, 50);
        assert_eq!(router.engaged(), Some(B));
    }

    #[test]
    fn a_click_on_a_mouse_only_wallpaper_disengages() {
        let mut router = router(BOTH, MOUSE);
        click(&mut router, 10, 10, 0);
        click(&mut router, -10, 400, 50);
        assert_eq!(router.engaged(), None);
    }

    #[test]
    fn a_second_click_on_the_engaged_wallpaper_keeps_it() {
        let mut router = router(BOTH, BOTH);
        click(&mut router, 10, 10, 0);
        click(&mut router, 500, 500, 600);
        assert_eq!(router.engaged(), Some(A));
    }

    #[test]
    fn switching_to_an_application_disengages() {
        let mut router = router(BOTH, BOTH);
        click(&mut router, 10, 10, 0);
        router.key(key(0x41, true, 5, Some("a")));
        let mut typed = key(0x42, true, 10, Some("b"));
        typed.foreground = EDITOR;
        let out = router.key(typed);
        assert_eq!(router.engaged(), None);
        // The held key is released; the new key is not delivered.
        assert_eq!(out.len(), 1);
        assert!(matches!(
            out[0].1,
            InputEvent::Key {
                vk: 0x41,
                down: false,
                ..
            }
        ));
    }

    #[test]
    fn a_foreground_change_seen_on_a_mouse_move_disengages() {
        let mut router = router(BOTH, BOTH);
        click(&mut router, 10, 10, 0);
        router.mouse(&with_foreground(at(10, 10, 20, MouseAction::Move), EDITOR));
        assert_eq!(router.engaged(), None);
    }

    #[test]
    fn clicking_while_an_app_is_foreground_waits_for_the_desktop_to_activate() {
        let mut router = router(BOTH, BOTH);
        // The hook sees the click before Windows activates the desktop.
        router.mouse(&with_foreground(
            at(10, 10, 0, MouseAction::Down(RawButton::Left)),
            BROWSER,
        ));
        router.mouse(&with_foreground(
            at(10, 10, 5, MouseAction::Up(RawButton::Left)),
            BROWSER,
        ));
        assert_eq!(router.engaged(), Some(A));
        let mut typed = key(0x41, true, 8, Some("a"));
        typed.foreground = BROWSER;
        assert!(
            router.key(typed).is_empty(),
            "not forwarded before the desktop activates"
        );
        assert_eq!(
            router.engaged(),
            Some(A),
            "same foreground as at the click: still engaged"
        );
        router.mouse(&at(10, 10, 20, MouseAction::Move));
        let mut typed = key(0x42, true, 30, Some("b"));
        typed.foreground = BROWSER;
        router.key(typed);
        assert_eq!(
            router.engaged(),
            None,
            "desktop was active, then the browser came back"
        );
    }

    #[test]
    fn an_engagement_the_desktop_never_confirms_expires() {
        let mut router = router(BOTH, BOTH);
        router.mouse(&with_foreground(
            at(10, 10, 0, MouseAction::Down(RawButton::Left)),
            BROWSER,
        ));
        let mut typed = key(0x41, true, ENGAGE_CONFIRM_MS, Some("a"));
        typed.foreground = BROWSER;
        assert!(
            router.key(typed.clone()).is_empty(),
            "keys before the desktop confirms belong to the browser"
        );
        typed.time = ENGAGE_CONFIRM_MS + 1;
        typed.down = false;
        router.key(typed);
        assert_eq!(router.engaged(), None);
    }

    #[test]
    fn a_key_pressed_before_the_desktop_confirms_is_not_released_to_the_wallpaper() {
        let mut router = router(BOTH, BOTH);
        router.mouse(&with_foreground(
            at(10, 10, 0, MouseAction::Down(RawButton::Left)),
            BROWSER,
        ));
        let mut down = key(0x41, true, 5, Some("a"));
        down.foreground = BROWSER;
        assert!(router.key(down).is_empty(), "the press went to the browser");
        // The desktop activates, then the key comes up.
        assert!(
            router.key(key(0x41, false, 20, None)).is_empty(),
            "no release without its press"
        );
        assert_eq!(router.engaged(), Some(A));
        assert_eq!(router.key(key(0x42, true, 30, Some("b"))).len(), 1);
        assert_eq!(router.key(key(0x42, false, 40, None)).len(), 1);
    }

    #[test]
    fn no_foreground_window_is_ignored() {
        let mut router = router(BOTH, BOTH);
        click(&mut router, 10, 10, 0);
        let mut typed = key(0x41, true, 5000, Some("a"));
        typed.foreground = Foreground::default();
        assert_eq!(router.key(typed).len(), 1);
        assert_eq!(router.engaged(), Some(A));
    }

    #[test]
    fn repeats_are_marked_and_ups_carry_no_text() {
        let mut router = router(BOTH, BOTH);
        click(&mut router, 10, 10, 0);
        router.key(key(0x41, true, 5, Some("a")));
        let out = router.key(key(0x41, true, 40, Some("a")));
        assert!(
            matches!(&out[0].1, InputEvent::Key { repeat: true, text: Some(text), .. } if text == "a")
        );
        let out = router.key(key(0x41, false, 50, Some("a")));
        assert!(matches!(
            &out[0].1,
            InputEvent::Key {
                down: false,
                repeat: false,
                text: None,
                ..
            }
        ));
        let out = router.key(key(0x41, true, 60, Some("a")));
        assert!(matches!(&out[0].1, InputEvent::Key { repeat: false, .. }));
    }

    #[test]
    fn a_modifier_key_reports_its_own_state() {
        let mut router = router(BOTH, BOTH);
        click(&mut router, 10, 10, 0);
        let mut shift = key(0xA0, true, 5, None);
        shift.modifier = Some(ModifierKey::Shift);
        let out = router.key(shift.clone());
        assert!(matches!(
            out[0].1,
            InputEvent::Key {
                modifiers: Modifiers { shift: true, .. },
                ..
            }
        ));
        shift.down = false;
        shift.modifiers.shift = true;
        let out = router.key(shift);
        assert!(matches!(
            out[0].1,
            InputEvent::Key {
                modifiers: Modifiers { shift: false, .. },
                ..
            }
        ));
    }

    #[test]
    fn typed_text_filters_shortcuts_and_control_characters() {
        let none = Modifiers::default();
        let ctrl = Modifiers {
            control: true,
            ..none
        };
        let alt = Modifiers { alt: true, ..none };
        let alt_gr = Modifiers {
            control: true,
            alt: true,
            ..none
        };
        let meta = Modifiers { meta: true, ..none };
        let shift = Modifiers {
            shift: true,
            ..none
        };
        assert_eq!(typed_text(Some("A".into()), shift), Some("A".into()));
        assert_eq!(typed_text(Some("é".into()), none), Some("é".into()));
        assert_eq!(typed_text(Some("€".into()), alt_gr), Some("€".into()));
        assert_eq!(typed_text(Some("a".into()), ctrl), None);
        assert_eq!(typed_text(Some("a".into()), alt), None);
        assert_eq!(typed_text(Some("a".into()), meta), None);
        assert_eq!(typed_text(Some("\u{1}".into()), none), None);
        assert_eq!(typed_text(Some("\r".into()), none), None);
        assert_eq!(typed_text(Some(String::new()), none), None);
        assert_eq!(typed_text(None, none), None);
    }

    #[test]
    fn removing_the_hovered_target_drops_hover_silently() {
        let mut router = router(MOUSE, MOUSE);
        router.mouse(&at(10, 10, 0, MouseAction::Move));
        let remaining = vec![targets(MOUSE, MOUSE)[1]];
        assert!(router.set_targets(remaining).is_empty());
        assert!(router.mouse(&at(11, 10, 20, MouseAction::Move)).is_empty());
    }

    #[test]
    fn turning_mouse_off_on_the_hovered_target_leaves_it() {
        let mut router = router(MOUSE, MOUSE);
        router.mouse(&at(10, 10, 0, MouseAction::Move));
        router.mouse(&at(10, 10, 1, MouseAction::Down(RawButton::Left)));
        assert_eq!(
            router.set_targets(targets(KEYS, MOUSE)),
            vec![(A, InputEvent::MouseLeave)]
        );
        assert!(router
            .mouse(&at(11, 10, 20, MouseAction::Up(RawButton::Left)))
            .is_empty());
    }

    #[test]
    fn turning_keyboard_off_on_the_engaged_target_disengages_and_releases_keys() {
        let mut router = router(BOTH, BOTH);
        click(&mut router, 10, 10, 0);
        router.key(key(0x41, true, 5, Some("a")));
        let out = router.set_targets(targets(BOTH, BOTH));
        assert!(out.is_empty(), "same options keep the engagement");
        let out = router.set_targets(targets(MOUSE, BOTH));
        assert_eq!(router.engaged(), None);
        assert!(
            out.is_empty(),
            "the target no longer takes keys, so nothing is sent"
        );
    }

    #[test]
    fn detaching_the_engaged_target_disengages() {
        let mut router = router(BOTH, BOTH);
        click(&mut router, 10, 10, 0);
        assert!(router.set_targets(Vec::new()).is_empty());
        assert_eq!(router.engaged(), None);
    }

    #[test]
    fn moved_targets_use_their_new_rect() {
        let mut router = router(MOUSE, MOUSE);
        router.mouse(&at(10, 10, 0, MouseAction::Move));
        let mut moved = targets(MOUSE, MOUSE);
        moved[0].rect = Rect::new(5, 5, 100, 100);
        router.set_targets(moved);
        assert_eq!(
            router.mouse(&at(10, 10, 20, MouseAction::Move)),
            vec![(A, mv(5, 5))]
        );
    }
}
