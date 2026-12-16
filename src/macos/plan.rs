//! An attached window has the level exactly `kCGDesktopWindowLevel`, one above
//! the Dock's per-Space wallpaper windows and below Finder's icons; the
//! collection behavior exactly `canJoinAllSpaces | stationary | ignoresCycle`
//! (on every Space like the system wallpaper, untouched by Mission Control and
//! Show Desktop, out of the window cycle); a borderless style mask, no shadow
//! and the full frame of its placement; `ignoresMouseEvents` true while Finder
//! draws the desktop (the icons are above and input is mirrored), else
//! `!input.mouse` (the window is the desktop and takes input natively).
//!
//! A pinned window keeps its own style and frame: the floating level plus
//! `canJoinAllSpaces | stationary`, so it stays on top on every Space and
//! through Show Desktop.
//!
//! Dropping `moveToActiveSpace`, `managed` and `transient` is enough for AppKit
//! to accept the joined behavior of a pinned window. Only AppKit's full-screen
//! transition may set or clear the full-screen style bit; writing it with
//! `setStyleMask:` breaks the window.

use super::coords::RectF;
use super::windows::DESKTOP_LEVEL;
use crate::{Icons, InputOptions};

pub(crate) const FLOATING_LEVEL: i64 = 3;

pub(crate) const CAN_JOIN_ALL_SPACES: u64 = 1 << 0;
pub(crate) const MOVE_TO_ACTIVE_SPACE: u64 = 1 << 1;
pub(crate) const MANAGED: u64 = 1 << 2;
pub(crate) const TRANSIENT: u64 = 1 << 3;
pub(crate) const STATIONARY: u64 = 1 << 4;
pub(crate) const IGNORES_CYCLE: u64 = 1 << 6;

pub(crate) const ATTACHED_BEHAVIOR: u64 = CAN_JOIN_ALL_SPACES | STATIONARY | IGNORES_CYCLE;

pub(crate) const BORDERLESS: u64 = 0;

/// `NSWindowStyleMaskFullScreen`: AppKit sets it while a window is in its
/// own full-screen Space. Only AppKit's full-screen transition may change
/// it; writing it with `setStyleMask:` breaks the window.
pub(crate) const FULL_SCREEN: u64 = 1 << 14;

#[cfg(target_os = "macos")]
const _: () = {
    use objc2_app_kit::{NSWindowCollectionBehavior as B, NSWindowStyleMask as S};
    assert!(FLOATING_LEVEL == objc2_core_graphics::kCGFloatingWindowLevel as i64);
    assert!(CAN_JOIN_ALL_SPACES == B::CanJoinAllSpaces.0 as u64);
    assert!(MOVE_TO_ACTIVE_SPACE == B::MoveToActiveSpace.0 as u64);
    assert!(MANAGED == B::Managed.0 as u64);
    assert!(TRANSIENT == B::Transient.0 as u64);
    assert!(STATIONARY == B::Stationary.0 as u64);
    assert!(IGNORES_CYCLE == B::IgnoresCycle.0 as u64);
    assert!(BORDERLESS == S::Borderless.0 as u64);
    assert!(FULL_SCREEN == S::FullScreen.0 as u64);
};

pub(crate) fn full_screen(style: u64) -> bool {
    style & FULL_SCREEN != 0
}

/// Its own, without the bits that contradict joining every Space, plus
/// `canJoinAllSpaces | stationary`.
pub(crate) fn pinned_behavior(original: u64) -> u64 {
    (original & !(MOVE_TO_ACTIVE_SPACE | MANAGED | TRANSIENT)) | CAN_JOIN_ALL_SPACES | STATIONARY
}

pub(crate) fn icons(finder_desktop: bool) -> Icons {
    if finder_desktop {
        Icons::Above
    } else {
        Icons::Absent
    }
}

/// The stored icons code meaning "no scan since the last attach": the
/// icons are then read live.
pub(crate) const ICONS_UNKNOWN: u8 = 0;

pub(crate) fn icons_code(icons: Icons) -> u8 {
    if icons == Icons::Above {
        1
    } else {
        2
    }
}

pub(crate) fn icons_from_code(code: u8) -> Option<Icons> {
    match code {
        1 => Some(Icons::Above),
        2 => Some(Icons::Absent),
        _ => None,
    }
}

pub(crate) fn mirrored(icons: Icons) -> bool {
    icons == Icons::Above
}

pub(crate) fn ignores_mouse(icons: Icons, input: InputOptions) -> bool {
    mirrored(icons) || !input.mouse
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Look {
    pub level: i64,
    pub behavior: u64,
    pub ignores_mouse: bool,
    pub style: u64,
    pub shadow: bool,
    pub frame: RectF,
}

pub(crate) fn attached(icons: Icons, input: InputOptions, frame: RectF) -> Look {
    Look {
        level: DESKTOP_LEVEL,
        behavior: ATTACHED_BEHAVIOR,
        ignores_mouse: ignores_mouse(icons, input),
        style: BORDERLESS,
        shadow: false,
        frame,
    }
}

/// How a window looked before attach, as detach writes it back: the same,
/// without the full-screen bit (attach refuses a full-screen window, and
/// that bit is never written).
pub(crate) fn restored(original: &Look) -> Look {
    Look {
        style: original.style & !FULL_SCREEN,
        ..*original
    }
}

pub(crate) type Stance = (i64, u64);

pub(crate) fn pinned_stance(before: Stance) -> Stance {
    (FLOATING_LEVEL, pinned_behavior(before.1))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AfterDetach {
    pub stance: Option<Stance>,
    /// `Some` while the window stays pinned: its level and behavior from
    /// before the pin, which a later [`crate::Level::Normal`] writes back.
    pub pin_original: Option<Stance>,
}

/// The level and behavior detach leaves. `original` is the stance saved at
/// attach, `pin_original` the one saved when the window was pinned before
/// it was attached, `pinned` whether it is pinned now.
///
/// The stance from before any pin wins: when the window was pinned before
/// attach, the stance saved at attach is already the pinned one. A pinned
/// window stays pinned over that stance; a normal one gets it back.
pub(crate) fn after_detach(
    original: Option<Stance>,
    pin_original: Option<Stance>,
    pinned: bool,
) -> AfterDetach {
    let own = pin_original.or(original);
    if pinned {
        let before = own.unwrap_or((0, 0));
        AfterDetach {
            stance: Some(pinned_stance(before)),
            pin_original: Some(before),
        }
    } else {
        AfterDetach {
            stance: own,
            pin_original: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Repairs {
    pub level: bool,
    pub behavior: bool,
    pub mouse: bool,
    pub style: bool,
    pub shadow: bool,
    pub frame: bool,
}

impl Repairs {
    /// Anything other than the frame is wrong: the host or the system
    /// rewrote the window (tao's always-on-top and all-workspaces setters,
    /// Electron's `addChildWindow`, a Space switch).
    pub(crate) fn look(&self) -> bool {
        self.level || self.behavior || self.mouse || self.style || self.shadow
    }

    pub(crate) fn any(&self) -> bool {
        self.look() || self.frame
    }

    pub(crate) fn names(&self) -> String {
        [
            (self.level, "level"),
            (self.behavior, "behavior"),
            (self.mouse, "mouse"),
            (self.style, "style"),
            (self.shadow, "shadow"),
            (self.frame, "frame"),
        ]
        .iter()
        .filter(|(set, _)| *set)
        .map(|(_, name)| *name)
        .collect::<Vec<_>>()
        .join("+")
    }
}

/// [`crate::Event::Reattached`] is sent for at most this many identical
/// repairs of one window in a row. Past it the reconcile keeps repairing
/// silently (a host that rewrites the window on a timer would otherwise
/// flood the sink) and the desktop dump shows the streak.
pub(crate) const REPORTED_REPEATS: u32 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Streak {
    pub repairs: Repairs,
    pub count: u32,
}

impl Streak {
    pub(crate) fn silenced(&self) -> bool {
        self.count > REPORTED_REPEATS
    }
}

pub(crate) fn streak(previous: Option<Streak>, repairs: &Repairs) -> Option<Streak> {
    if !repairs.any() {
        return None;
    }
    let count = match previous {
        Some(previous) if previous.repairs == *repairs => previous.count.saturating_add(1),
        _ => 1,
    };
    Some(Streak {
        repairs: *repairs,
        count,
    })
}

pub(crate) fn repairs(observed: &Look, expected: &Look) -> Repairs {
    Repairs {
        level: observed.level != expected.level,
        behavior: observed.behavior != expected.behavior,
        mouse: observed.ignores_mouse != expected.ignores_mouse,
        style: observed.style != expected.style,
        shadow: observed.shadow != expected.shadow,
        frame: !observed.frame.close_to(&expected.frame),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Outcome {
    pub reattached: bool,
    pub geometry: bool,
}

/// What to report after a reconcile. A frame that differs only because the
/// placement now resolves elsewhere (the displays changed) is a geometry
/// change, not a repair; a frame the host moved while the placement stayed
/// is a repair.
pub(crate) fn outcome(repairs: &Repairs, icons_changed: bool, placed_changed: bool) -> Outcome {
    Outcome {
        reattached: repairs.look() || icons_changed || (repairs.frame && !placed_changed),
        geometry: placed_changed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MOUSE: InputOptions = InputOptions {
        mouse: true,
        keyboard: false,
    };
    const NONE: InputOptions = InputOptions {
        mouse: false,
        keyboard: false,
    };

    fn frame() -> RectF {
        RectF::new(0.0, 0.0, 1440.0, 900.0)
    }

    #[test]
    fn an_attached_window_sits_at_the_desktop_level_on_every_space() {
        let look = attached(Icons::Above, MOUSE, frame());
        // kCGMinimumWindowLevel (i32::MIN + 5) + 20; the icons 20 above.
        assert_eq!(look.level, i32::MIN as i64 + 25);
        assert_eq!(
            super::super::windows::DESKTOP_ICON_LEVEL,
            i32::MIN as i64 + 45
        );
        assert_eq!(look.behavior, 0b101_0001);
        assert_eq!((look.style, look.shadow), (0, false));
        assert_eq!(look.frame, frame());
    }

    #[test]
    fn the_mouse_passes_through_while_finder_draws_the_icons() {
        assert!(ignores_mouse(Icons::Above, MOUSE));
        assert!(ignores_mouse(Icons::Above, NONE));
        assert!(!ignores_mouse(Icons::Absent, MOUSE));
        assert!(ignores_mouse(Icons::Absent, NONE));
        assert!(!ignores_mouse(Icons::Covered, MOUSE));
    }

    #[test]
    fn icons_follow_finders_desktop() {
        assert_eq!(icons(true), Icons::Above);
        assert_eq!(icons(false), Icons::Absent);
        assert!(mirrored(Icons::Above));
        assert!(!mirrored(Icons::Absent) && !mirrored(Icons::Covered));
    }

    #[test]
    fn pinning_joins_every_space_and_keeps_other_bits() {
        let full_screen_primary = 1 << 7;
        assert_eq!(
            pinned_behavior(MOVE_TO_ACTIVE_SPACE | MANAGED | full_screen_primary),
            CAN_JOIN_ALL_SPACES | STATIONARY | full_screen_primary
        );
        assert_eq!(pinned_behavior(0), CAN_JOIN_ALL_SPACES | STATIONARY);
    }

    #[test]
    fn repairs_name_each_rewritten_property() {
        let expected = attached(Icons::Above, MOUSE, frame());
        assert_eq!(repairs(&expected, &expected), Repairs::default());
        assert!(!repairs(&expected, &expected).any());

        // tao's always-on-bottom setter rewrote level and behavior.
        let rewritten = Look {
            level: -1,
            behavior: 0,
            ..expected
        };
        let found = repairs(&rewritten, &expected);
        assert!(found.level && found.behavior && found.look());
        assert!(!found.frame);

        let nudged = Look {
            frame: RectF::new(0.5, -0.5, 1440.0, 900.0),
            ..expected
        };
        assert!(!repairs(&nudged, &expected).any());
        let moved = Look {
            frame: RectF::new(10.0, 0.0, 1440.0, 900.0),
            ..expected
        };
        let found = repairs(&moved, &expected);
        assert!(found.frame && !found.look() && found.any());
    }

    #[test]
    fn a_display_change_reports_geometry_not_a_repair() {
        let frame_only = Repairs {
            frame: true,
            ..Repairs::default()
        };
        assert_eq!(
            outcome(&frame_only, false, true),
            Outcome {
                reattached: false,
                geometry: true
            }
        );
        assert_eq!(
            outcome(&frame_only, false, false),
            Outcome {
                reattached: true,
                geometry: false
            }
        );
        let level = Repairs {
            level: true,
            ..Repairs::default()
        };
        assert!(outcome(&level, false, true).reattached);
        assert!(outcome(&Repairs::default(), true, false).reattached);
        assert_eq!(
            outcome(&Repairs::default(), false, false),
            Outcome::default()
        );
    }

    #[test]
    fn a_full_screen_window_is_restored_without_the_full_screen_bit() {
        let titled_resizable = 0b1001;
        assert!(full_screen(titled_resizable | FULL_SCREEN));
        assert!(!full_screen(titled_resizable));
        let original = Look {
            style: titled_resizable | FULL_SCREEN,
            ..attached(Icons::Absent, NONE, frame())
        };
        let back = restored(&original);
        assert_eq!(back.style, titled_resizable);
        assert_eq!(
            Look {
                style: original.style,
                ..back
            },
            original
        );
        let plain = Look {
            style: titled_resizable,
            ..original
        };
        assert_eq!(restored(&plain), plain);
    }

    #[test]
    fn identical_repairs_are_reported_three_times_then_silenced() {
        let level = Repairs {
            level: true,
            ..Repairs::default()
        };
        let mut streak = None;
        for check in 1..=REPORTED_REPEATS {
            streak = super::streak(streak, &level);
            let current = streak.expect("a repair starts a streak");
            assert_eq!(current.count, check);
            assert!(!current.silenced(), "check {check}");
        }
        streak = super::streak(streak, &level);
        assert!(streak.is_some_and(|s| s.silenced() && s.count == 4));

        let frame = Repairs {
            frame: true,
            ..Repairs::default()
        };
        assert_eq!(super::streak(streak, &frame).map(|s| s.count), Some(1));
        assert_eq!(super::streak(streak, &Repairs::default()), None);
    }

    #[test]
    fn repair_names_join_the_set_properties() {
        assert_eq!(Repairs::default().names(), "");
        let both = Repairs {
            level: true,
            frame: true,
            ..Repairs::default()
        };
        assert_eq!(both.names(), "level+frame");
    }

    #[test]
    fn an_unknown_icons_code_reads_live() {
        assert_eq!(icons_from_code(ICONS_UNKNOWN), None);
        for icons in [Icons::Above, Icons::Absent] {
            assert_ne!(icons_code(icons), ICONS_UNKNOWN);
            assert_eq!(icons_from_code(icons_code(icons)), Some(icons));
        }
    }

    /// The window's own stance: the normal level, moved to the active Space.
    const OWN: Stance = (0, MANAGED | MOVE_TO_ACTIVE_SPACE);

    #[test]
    fn detach_after_attach_gives_the_own_stance_back() {
        // attach -> detach: attach saved the own stance.
        assert_eq!(
            after_detach(Some(OWN), None, false),
            AfterDetach {
                stance: Some(OWN),
                pin_original: None
            }
        );
    }

    #[test]
    fn detach_keeps_a_pin_made_before_attach() {
        // pin -> attach -> detach: the pin saved the own stance, attach saved
        // the pinned one.
        assert_eq!(
            after_detach(Some(pinned_stance(OWN)), Some(OWN), true),
            AfterDetach {
                stance: Some((FLOATING_LEVEL, CAN_JOIN_ALL_SPACES | STATIONARY)),
                pin_original: Some(OWN)
            }
        );
    }

    #[test]
    fn detach_pins_a_window_pinned_while_attached() {
        // attach -> pin -> detach: only attach saved a stance, the own one.
        assert_eq!(
            after_detach(Some(OWN), None, true),
            AfterDetach {
                stance: Some(pinned_stance(OWN)),
                pin_original: Some(OWN)
            }
        );
    }

    #[test]
    fn detach_after_pin_and_normal_while_attached_gives_the_own_stance_back() {
        // attach -> pin -> Normal -> detach: both level calls only changed
        // the stored level.
        assert_eq!(
            after_detach(Some(OWN), None, false),
            AfterDetach {
                stance: Some(OWN),
                pin_original: None
            }
        );
    }

    #[test]
    fn detach_after_normal_unpins_a_window_pinned_before_attach() {
        // pin -> attach -> Normal -> detach: the stance saved at attach is
        // the pinned one, so the one from before the pin wins.
        assert_eq!(
            after_detach(Some(pinned_stance(OWN)), Some(OWN), false),
            AfterDetach {
                stance: Some(OWN),
                pin_original: None
            }
        );
    }
}
