//! Raw events carry the physical button number, before the pointer mapping:
//! buttons 1-3 are left, middle, right, 4-7 the wheel (up, down, left,
//! right; only the press counts), 8 and 9 back and forward. The user's
//! primary/secondary swap comes from `GetPointerMapping` and is applied by
//! [`crate::input::RawButton::logical`].

use crate::input::{Foreground, MouseAction, RawButton, Under};
use crate::Modifiers;

/// One wheel notch in the units of [`MouseAction::Wheel`].
const NOTCH: i32 = 120;

pub(crate) fn button_action(detail: u32, press: bool) -> Option<MouseAction> {
    let button = match detail {
        1 => RawButton::Left,
        2 => RawButton::Middle,
        3 => RawButton::Right,
        8 => RawButton::X1,
        9 => RawButton::X2,
        4..=7 if press => {
            return Some(match detail {
                4 => MouseAction::Wheel(NOTCH),
                5 => MouseAction::Wheel(-NOTCH),
                6 => MouseAction::HorizontalWheel(-NOTCH),
                _ => MouseAction::HorizontalWheel(NOTCH),
            })
        }
        _ => return None,
    };
    Some(if press {
        MouseAction::Down(button)
    } else {
        MouseAction::Up(button)
    })
}

pub(crate) fn buttons_swapped(map: &[u8]) -> bool {
    map.len() >= 3 && map[0] == 3 && map[2] == 1
}

const SHIFT: u16 = 1 << 0;
const CONTROL: u16 = 1 << 2;
const MOD1: u16 = 1 << 3;
const MOD4: u16 = 1 << 6;

/// Modifiers from a core state mask (`QueryPointer`, XKB state), with the
/// usual assignment: Mod1 is Alt, Mod4 is Super.
pub(crate) fn modifiers(mask: u16) -> Modifiers {
    Modifiers {
        shift: mask & SHIFT != 0,
        control: mask & CONTROL != 0,
        alt: mask & MOD1 != 0,
        meta: mask & MOD4 != 0,
    }
}

/// How far behind its read the time of a raw event may be put.
pub(crate) const STAMP_SLACK_MS: u32 = 100;

/// The time of a raw input event on the library's clock (milliseconds,
/// wrapping): `server` is its X server timestamp, `read_at` the library's
/// clock when the reader thread read it, `last` the server time and the
/// stamp of the raw event before. The gap between two events follows their
/// server times, so two clicks read in one batch keep the time between them;
/// a stamp is never later than its read, never more than [`STAMP_SLACK_MS`]
/// before it and never before the stamp before it, so a server clock that
/// drifts or jumps cannot carry stamps away from the library's clock, which
/// the router's other timers use.
pub(crate) fn stamp(last: Option<(u32, u32)>, server: u32, read_at: u32) -> u32 {
    let Some((last_server, last_stamp)) = last else {
        return read_at;
    };
    let predicted = last_stamp.wrapping_add(server.wrapping_sub(last_server));
    let floor = read_at.wrapping_sub(last_stamp).min(STAMP_SLACK_MS);
    let behind = read_at.wrapping_sub(predicted) as i32;
    if behind < 0 {
        read_at
    } else if behind as u32 > floor {
        read_at.wrapping_sub(floor)
    } else {
        predicted
    }
}

/// An event carries the number of the last request of this connection the
/// server had handled when it made the event (the low 16 bits). Wrapping, so
/// it holds within 32767 requests of each other.
pub(crate) fn from_request(sequence: u16, request: u16) -> bool {
    sequence.wrapping_sub(request) as i16 >= 0
}

/// `client` is the client window of the top-level `QueryPointer` reported
/// (`None` over the bare root window).
pub(crate) fn under(client: Option<u32>, targets: &[u32], desks: &[u32]) -> Under {
    match client {
        None => Under::Desktop,
        Some(window) if targets.contains(&window) => Under::Target(window as isize),
        Some(window) if desks.contains(&window) => Under::Desktop,
        Some(_) => Under::Other,
    }
}

/// No active window (after a click on the bare root window) counts as the
/// desktop, under the root window's ID, so an engagement can be confirmed.
pub(crate) fn foreground(active: u32, root: u32, targets: &[u32], desks: &[u32]) -> Foreground {
    if active == 0 {
        return Foreground {
            window: root as isize,
            desktop: true,
        };
    }
    Foreground {
        window: active as isize,
        desktop: targets.contains(&active) || desks.contains(&active),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buttons_and_wheel_decode() {
        assert_eq!(
            button_action(1, true),
            Some(MouseAction::Down(RawButton::Left))
        );
        assert_eq!(
            button_action(3, false),
            Some(MouseAction::Up(RawButton::Right))
        );
        assert_eq!(
            button_action(2, true),
            Some(MouseAction::Down(RawButton::Middle))
        );
        assert_eq!(
            button_action(8, true),
            Some(MouseAction::Down(RawButton::X1))
        );
        assert_eq!(
            button_action(9, false),
            Some(MouseAction::Up(RawButton::X2))
        );
        assert_eq!(button_action(4, true), Some(MouseAction::Wheel(120)));
        assert_eq!(button_action(5, true), Some(MouseAction::Wheel(-120)));
        assert_eq!(
            button_action(6, true),
            Some(MouseAction::HorizontalWheel(-120))
        );
        assert_eq!(
            button_action(7, true),
            Some(MouseAction::HorizontalWheel(120))
        );
        assert_eq!(button_action(4, false), None);
        assert_eq!(button_action(10, true), None);
    }

    #[test]
    fn the_pointer_mapping_tells_a_swap() {
        assert!(!buttons_swapped(&[1, 2, 3, 4, 5]));
        assert!(buttons_swapped(&[3, 2, 1, 4, 5]));
        assert!(!buttons_swapped(&[]));
    }

    #[test]
    fn modifiers_follow_the_core_mask() {
        assert_eq!(modifiers(0), Modifiers::default());
        let all = modifiers(SHIFT | CONTROL | MOD1 | MOD4 | 2 | 0x10);
        assert!(all.shift && all.control && all.alt && all.meta);
        assert!(modifiers(CONTROL).control && !modifiers(CONTROL).shift);
    }

    #[test]
    fn stamps_keep_the_server_gaps_within_the_slack() {
        assert_eq!(stamp(None, 5_000, 70), 70);
        assert_eq!(stamp(Some((5_000, 70)), 5_040, 110), 110);
        // Two clicks 30 ms apart read in one batch 50 ms later: 30 ms apart.
        let first = stamp(Some((5_000, 70)), 5_050, 170);
        assert_eq!(first, 120);
        assert_eq!(stamp(Some((5_050, first)), 5_080, 171), 150);
        assert_eq!(stamp(Some((5_000, 70)), 5_500, 200), 200);
        // Never more than the slack before it: a server clock that lags.
        assert_eq!(stamp(Some((5_000, 70)), 5_001, 1_000), 900);
        // A server time that went back: not before the stamp before.
        assert_eq!(stamp(Some((5_000, 70)), 10, 80), 70);
        assert_eq!(stamp(Some((u32::MAX - 10, 100)), 9, 120), 120);
        assert_eq!(stamp(Some((100, u32::MAX - 5)), 120, 14), 14);
        assert_eq!(stamp(Some((100, u32::MAX - 5)), 110, 14), 4);
    }

    #[test]
    fn an_event_counts_from_its_request_on() {
        assert!(from_request(100, 100));
        assert!(from_request(130, 100));
        assert!(!from_request(99, 100));
        assert!(from_request(3, u16::MAX - 2));
        assert!(!from_request(u16::MAX - 2, 3));
    }

    #[test]
    fn under_maps_clients_to_the_router_view() {
        assert_eq!(under(None, &[5], &[9]), Under::Desktop);
        assert_eq!(under(Some(5), &[5], &[9]), Under::Target(5));
        assert_eq!(under(Some(9), &[5], &[9]), Under::Desktop);
        assert_eq!(under(Some(7), &[5], &[9]), Under::Other);
    }

    #[test]
    fn foreground_counts_the_desktop_and_targets() {
        assert_eq!(
            foreground(0, 1, &[5], &[9]),
            Foreground {
                window: 1,
                desktop: true
            }
        );
        assert!(foreground(9, 1, &[5], &[9]).desktop);
        assert!(foreground(5, 1, &[5], &[9]).desktop);
        assert_eq!(
            foreground(7, 1, &[5], &[9]),
            Foreground {
                window: 7,
                desktop: false
            }
        );
    }
}
