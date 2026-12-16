use crate::input::{MouseAction, RawButton};
use crate::{InputEvent, MouseButton};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Move,
    Drag,
    Down(RawButton),
    Up(RawButton),
    Scroll,
    KeyDown,
    KeyUp,
    Flags,
}

impl Kind {
    pub(crate) fn mouse_action(self) -> Option<MouseAction> {
        match self {
            Kind::Move | Kind::Drag => Some(MouseAction::Move),
            Kind::Down(button) => Some(MouseAction::Down(button)),
            Kind::Up(button) => Some(MouseAction::Up(button)),
            Kind::Scroll | Kind::KeyDown | Kind::KeyUp | Kind::Flags => None,
        }
    }

    pub(crate) fn needs_hit_test(self) -> bool {
        matches!(self, Kind::Down(_) | Kind::Scroll)
    }
}

pub(crate) mod types {
    pub(crate) const LEFT_MOUSE_DOWN: u64 = 1;
    pub(crate) const LEFT_MOUSE_UP: u64 = 2;
    pub(crate) const RIGHT_MOUSE_DOWN: u64 = 3;
    pub(crate) const RIGHT_MOUSE_UP: u64 = 4;
    pub(crate) const MOUSE_MOVED: u64 = 5;
    pub(crate) const LEFT_MOUSE_DRAGGED: u64 = 6;
    pub(crate) const RIGHT_MOUSE_DRAGGED: u64 = 7;
    pub(crate) const KEY_DOWN: u64 = 10;
    pub(crate) const KEY_UP: u64 = 11;
    pub(crate) const FLAGS_CHANGED: u64 = 12;
    pub(crate) const SCROLL_WHEEL: u64 = 22;
    pub(crate) const OTHER_MOUSE_DOWN: u64 = 25;
    pub(crate) const OTHER_MOUSE_UP: u64 = 26;
    pub(crate) const OTHER_MOUSE_DRAGGED: u64 = 27;
}

/// `NSEvent.buttonNumber` to a physical button: 0 left, 1 right, 2 middle,
/// 3 back, 4 forward. AppKit already applies the primary-button setting, so
/// the router is told the buttons are not swapped.
pub(crate) fn button(number: i64) -> Option<RawButton> {
    Some(match number {
        0 => RawButton::Left,
        1 => RawButton::Right,
        2 => RawButton::Middle,
        3 => RawButton::X1,
        4 => RawButton::X2,
        _ => return None,
    })
}

pub(crate) fn kind(event_type: u64, button_number: i64) -> Option<Kind> {
    use types::*;
    Some(match event_type {
        MOUSE_MOVED => Kind::Move,
        LEFT_MOUSE_DRAGGED | RIGHT_MOUSE_DRAGGED | OTHER_MOUSE_DRAGGED => Kind::Drag,
        LEFT_MOUSE_DOWN => Kind::Down(RawButton::Left),
        RIGHT_MOUSE_DOWN => Kind::Down(RawButton::Right),
        OTHER_MOUSE_DOWN => Kind::Down(button(button_number)?),
        LEFT_MOUSE_UP => Kind::Up(RawButton::Left),
        RIGHT_MOUSE_UP => Kind::Up(RawButton::Right),
        OTHER_MOUSE_UP => Kind::Up(button(button_number)?),
        SCROLL_WHEEL => Kind::Scroll,
        KEY_DOWN => Kind::KeyDown,
        KEY_UP => Kind::KeyUp,
        FLAGS_CHANGED => Kind::Flags,
        _ => return None,
    })
}

pub(crate) fn millis(seconds: f64) -> u32 {
    if seconds.is_finite() && seconds > 0.0 {
        (seconds * 1000.0).round().min(f64::from(u32::MAX)) as u32
    } else {
        0
    }
}

/// The router keeps its own capture private; [`super::coords::route`] needs
/// this mirror to scale a drag by the captured window's display.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Held {
    window: Option<(isize, u8)>,
}

fn bit(button: MouseButton) -> u8 {
    match button {
        MouseButton::Left => 1,
        MouseButton::Right => 1 << 1,
        MouseButton::Middle => 1 << 2,
        MouseButton::Back => 1 << 3,
        MouseButton::Forward => 1 << 4,
    }
}

impl Held {
    pub(crate) fn hwnd(&self) -> Option<isize> {
        self.window.map(|(hwnd, _)| hwnd)
    }

    pub(crate) fn note(&mut self, output: &[(isize, InputEvent)]) {
        for (hwnd, event) in output {
            match event {
                InputEvent::MouseDown { button, .. } => {
                    let buttons = match self.window {
                        Some((held, buttons)) if held == *hwnd => buttons,
                        _ => 0,
                    };
                    self.window = Some((*hwnd, buttons | bit(*button)));
                }
                InputEvent::MouseUp { button, .. } => {
                    if let Some((held, buttons)) = self.window {
                        if held == *hwnd {
                            let buttons = buttons & !bit(*button);
                            self.window = (buttons != 0).then_some((held, buttons));
                        }
                    }
                }
                _ => {}
            }
        }
    }

    pub(crate) fn keep(&mut self, takes_mouse: impl Fn(isize) -> bool) {
        if self.hwnd().is_some_and(|hwnd| !takes_mouse(hwnd)) {
            self.window = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::types::*;
    use super::*;

    #[test]
    fn mouse_types_map_to_router_actions() {
        assert_eq!(kind(MOUSE_MOVED, 0), Some(Kind::Move));
        assert_eq!(kind(LEFT_MOUSE_DRAGGED, 0), Some(Kind::Drag));
        assert_eq!(kind(OTHER_MOUSE_DRAGGED, 2), Some(Kind::Drag));
        assert_eq!(Kind::Drag.mouse_action(), Some(MouseAction::Move));
        assert_eq!(kind(LEFT_MOUSE_DOWN, 0), Some(Kind::Down(RawButton::Left)));
        assert_eq!(kind(RIGHT_MOUSE_UP, 1), Some(Kind::Up(RawButton::Right)));
        assert_eq!(
            kind(OTHER_MOUSE_DOWN, 2),
            Some(Kind::Down(RawButton::Middle))
        );
        assert_eq!(kind(OTHER_MOUSE_UP, 3), Some(Kind::Up(RawButton::X1)));
        assert_eq!(kind(OTHER_MOUSE_DOWN, 4), Some(Kind::Down(RawButton::X2)));
        assert_eq!(kind(OTHER_MOUSE_DOWN, 7), None);
        assert_eq!(kind(SCROLL_WHEEL, 0), Some(Kind::Scroll));
        assert_eq!(kind(9, 0), None);
    }

    #[test]
    fn key_types_are_kept_apart() {
        assert_eq!(kind(KEY_DOWN, 0), Some(Kind::KeyDown));
        assert_eq!(kind(KEY_UP, 0), Some(Kind::KeyUp));
        assert_eq!(kind(FLAGS_CHANGED, 0), Some(Kind::Flags));
        assert_eq!(Kind::KeyDown.mouse_action(), None);
    }

    #[test]
    fn only_presses_and_scrolls_ask_for_a_hit_test() {
        assert!(Kind::Down(RawButton::Left).needs_hit_test());
        assert!(Kind::Scroll.needs_hit_test());
        assert!(!Kind::Move.needs_hit_test());
        assert!(!Kind::Drag.needs_hit_test());
        assert!(!Kind::Up(RawButton::Left).needs_hit_test());
        assert_eq!(
            Kind::Up(RawButton::Middle).mouse_action(),
            Some(MouseAction::Up(RawButton::Middle))
        );
    }

    #[test]
    fn seconds_to_router_milliseconds() {
        assert_eq!(millis(0.5), 500);
        assert_eq!(millis(-1.0), 0);
        assert_eq!(millis(f64::NAN), 0);
        assert_eq!(millis(1e12), u32::MAX);
    }

    fn press(hwnd: isize, button: MouseButton, down: bool) -> (isize, InputEvent) {
        let modifiers = crate::Modifiers::default();
        let event = if down {
            InputEvent::MouseDown {
                x: 0,
                y: 0,
                button,
                click_count: 1,
                modifiers,
            }
        } else {
            InputEvent::MouseUp {
                x: 0,
                y: 0,
                button,
                click_count: 1,
                modifiers,
            }
        };
        (hwnd, event)
    }

    #[test]
    fn the_capture_lasts_until_every_button_is_up() {
        let mut held = Held::default();
        held.note(&[press(7, MouseButton::Left, true)]);
        assert_eq!(held.hwnd(), Some(7));
        held.note(&[press(7, MouseButton::Right, true)]);
        held.note(&[press(7, MouseButton::Left, false)]);
        assert_eq!(held.hwnd(), Some(7));
        held.note(&[press(8, MouseButton::Right, false)]);
        held.note(&[press(7, MouseButton::Middle, false)]);
        assert_eq!(held.hwnd(), Some(7));
        held.note(&[press(7, MouseButton::Right, false)]);
        assert_eq!(held.hwnd(), None);
    }

    #[test]
    fn the_capture_ends_with_its_window() {
        let mut held = Held::default();
        held.note(&[press(7, MouseButton::Left, true)]);
        held.keep(|hwnd| hwnd == 7);
        assert_eq!(held.hwnd(), Some(7));
        held.keep(|_| false);
        assert_eq!(held.hwnd(), None);
    }
}
