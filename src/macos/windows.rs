//! Visibility follows Phosphene (`kageroumado/phosphene`,
//! `OcclusionMonitor.swift` and `OcclusionMath.swift`):
//! - only windows of regular, unhidden applications at layers from 0 up to
//!   the pop-up menu layer can cover the desktop; system chrome (the Dock,
//!   Notification Center, the desktop-reveal overlay) belongs to agents and
//!   reports display-sized windows at full alpha, so it never counts;
//! - a display is covered when the union of those windows covers 95% of its
//!   visible frame (one window covering 95% is the special case
//!   [`crate::visibility`] already checks);
//! - a display runs a full-screen app when one layer-0 window covers 99% of
//!   its whole frame, or one window above the menu bar's layer covers 95% of
//!   its visible frame (borderless games).
//!
//! Every rect here is in Quartz points (top-left origin), the units of the
//! window list; visibility never leaves points, so displays of different
//! scales compare exactly.
//!
//! The window list reports `kCGWindowLayer` in the same numbers as the SDK's
//! level constants: an attached window at `kCGDesktopWindowLevel`
//! (`i32::MIN + 25`), Finder's icon window at `kCGDesktopIconWindowLevel`
//! (`i32::MIN + 45`), the menu bar at 24 and pop-up menus at 101.

use super::coords::{screen_for, RectF, Screen};
use crate::input::Under;
use crate::visibility::{Fullscreen, MonitorArea, WindowFacts};
use crate::Rect;

/// `kCGDesktopWindowLevel`: the level an attached wallpaper sits at.
/// `kCGBaseWindowLevel` (`i32::MIN`) plus `kCGNumReservedBaseWindowLevels`
/// (5) is `kCGMinimumWindowLevel`; the desktop level is 20 above it.
pub(crate) const DESKTOP_LEVEL: i64 = i32::MIN as i64 + 25;
/// `kCGDesktopIconWindowLevel`: the level of Finder's desktop icon window,
/// 20 above the desktop level.
pub(crate) const DESKTOP_ICON_LEVEL: i64 = DESKTOP_LEVEL + 20;
/// `kCGMainMenuWindowLevel`.
pub(crate) const MENU_BAR_LAYER: i64 = 24;
/// `kCGPopUpMenuWindowLevel`: windows at or above it are transient chrome.
pub(crate) const POPUP_MENU_LAYER: i64 = 101;

// The SDK's values, checked where the SDK crate exists.
#[cfg(target_os = "macos")]
const _: () = assert!(DESKTOP_LEVEL == objc2_core_graphics::kCGDesktopWindowLevel as i64);
#[cfg(target_os = "macos")]
const _: () = assert!(DESKTOP_ICON_LEVEL == objc2_core_graphics::kCGDesktopIconWindowLevel as i64);
#[cfg(target_os = "macos")]
const _: () = assert!(MENU_BAR_LAYER == objc2_core_graphics::kCGMainMenuWindowLevel as i64);
#[cfg(target_os = "macos")]
const _: () = assert!(POPUP_MENU_LAYER == objc2_core_graphics::kCGPopUpMenuWindowLevel as i64);
const CELL: f64 = 8.0;

/// One entry of `CGWindowListCopyWindowInfo`, reduced to the fields that
/// need no Screen Recording permission.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct ListedWindow {
    pub number: i64,
    pub layer: i64,
    pub bounds: RectF,
    pub pid: i32,
    pub alpha: f64,
    pub owner: String,
}

pub(crate) fn areas(screens: &[Screen]) -> Vec<MonitorArea> {
    screens
        .iter()
        .map(|screen| MonitorArea {
            device: screen.device.clone(),
            rect: screen.frame.rounded(),
            work_area: screen.visible.rounded(),
        })
        .collect()
}

/// Whether a window can cover the desktop: an ordinary layer, a regular
/// unhidden application, a real size, not this process.
fn covering(window: &ListedWindow, regular: bool, host_pid: u32) -> bool {
    (0..POPUP_MENU_LAYER).contains(&window.layer)
        && regular
        && window.bounds.width > 0.0
        && window.bounds.height > 0.0
        && window.alpha > 0.0
        && u32::try_from(window.pid).ok() != Some(host_pid)
}

fn index_of(screens: &[Screen], bounds: RectF) -> Option<usize> {
    let screen = screen_for(screens, bounds)?;
    screens.iter().position(|s| std::ptr::eq(s, screen))
}

/// Whether the union of `windows` covers 95% of `area`, counted on an
/// 8-point grid so overlapping windows are not counted twice.
pub(crate) fn union_covers(area: RectF, windows: &[RectF]) -> bool {
    if !(area.width > 0.0 && area.height > 0.0) {
        return false;
    }
    let cols = (area.width / CELL).ceil() as usize;
    let rows = (area.height / CELL).ceil() as usize;
    let total = cols.saturating_mul(rows);
    if total == 0 || total > 4_000_000 {
        return false;
    }
    let mut grid = vec![false; total];
    let mut covered = 0usize;
    for window in windows {
        let left = window.x.max(area.x);
        let top = window.y.max(area.y);
        let right = window.right().min(area.right());
        let bottom = window.bottom().min(area.bottom());
        if right <= left || bottom <= top {
            continue;
        }
        let first_col = ((left - area.x) / CELL).floor() as usize;
        let last_col = (((right - area.x - 0.01) / CELL).floor() as usize).min(cols - 1);
        let first_row = ((top - area.y) / CELL).floor() as usize;
        let last_row = (((bottom - area.y - 0.01) / CELL).floor() as usize).min(rows - 1);
        for row in first_row..=last_row {
            for col in first_col..=last_col {
                let cell = &mut grid[row * cols + col];
                if !*cell {
                    *cell = true;
                    covered += 1;
                }
            }
        }
        if covered == total {
            return true;
        }
    }
    covered * 100 >= total * 95
}

fn overlap(a: RectF, b: RectF) -> f64 {
    let width = a.right().min(b.right()) - a.x.max(b.x);
    let height = a.bottom().min(b.bottom()) - a.y.max(b.y);
    width.max(0.0) * height.max(0.0)
}

fn full_screen_on(screen: &Screen, window: &ListedWindow) -> bool {
    let full = screen.frame;
    let visible = screen.visible;
    if window.layer == 0 {
        overlap(window.bounds, full) >= full.width * full.height * 0.99
    } else if window.layer > MENU_BAR_LAYER {
        overlap(window.bounds, visible) >= visible.width * visible.height * 0.95
    } else {
        false
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct Scan {
    /// One entry per listed window, plus one display-sized entry for each
    /// display whose visible frame the union of covering windows hides.
    pub facts: Vec<WindowFacts>,
    pub fullscreen: Fullscreen,
    /// The display a full-screen app runs on; the first such display when
    /// several do (the others are covered by the same windows).
    pub foreground_monitor: Option<usize>,
}

/// `regular(pid)` says whether the application of a window is regular and
/// unhidden; `host_pid` is this process.
pub(crate) fn scan(
    windows: &[ListedWindow],
    screens: &[Screen],
    host_pid: u32,
    mut regular: impl FnMut(i32) -> bool,
) -> Scan {
    let mut facts = Vec::with_capacity(windows.len() + screens.len());
    let mut covering_windows = Vec::new();
    for window in windows {
        let is_regular = regular(window.pid);
        let ordinary = (0..POPUP_MENU_LAYER).contains(&window.layer);
        facts.push(WindowFacts {
            rect: window.bounds.rounded(),
            zoomed: false,
            // Listed on screen, on the current Space.
            minimized: false,
            visible: window.bounds.width > 0.0 && window.bounds.height > 0.0,
            cloaked: false,
            auxiliary: !ordinary,
            transparent: window.alpha <= 0.0,
            titled: true,
            shell: !is_regular,
            pid: u32::try_from(window.pid).unwrap_or(0),
            monitor: index_of(screens, window.bounds),
        });
        if covering(window, is_regular, host_pid) {
            covering_windows.push(window);
        }
    }

    let rects: Vec<RectF> = covering_windows.iter().map(|w| w.bounds).collect();
    let mut fullscreen_on = Vec::new();
    for (index, screen) in screens.iter().enumerate() {
        if union_covers(screen.visible, &rects) {
            facts.push(WindowFacts {
                rect: screen.visible.rounded(),
                visible: true,
                titled: true,
                monitor: Some(index),
                ..WindowFacts::default()
            });
        }
        if covering_windows
            .iter()
            .any(|window| full_screen_on(screen, window))
        {
            fullscreen_on.push(index);
        }
    }
    let foreground_monitor = fullscreen_on.first().copied();
    Scan {
        facts,
        fullscreen: if foreground_monitor.is_some() {
            Fullscreen::App
        } else {
            Fullscreen::None
        },
        foreground_monitor,
    }
}

/// Whether Finder draws the desktop: a Finder window at the desktop icon
/// level. Absent when Finder's `CreateDesktop` preference is off, while
/// Finder restarts, or when Finder does not run.
pub(crate) fn finder_desktop(windows: &[ListedWindow]) -> bool {
    windows
        .iter()
        .any(|window| window.owner == "Finder" && window.layer == DESKTOP_ICON_LEVEL)
}

/// The windows at negative layers (the desktop, its icons, the Dock's
/// per-Space wallpapers, attached wallpapers).
pub(crate) fn desktop_layer(windows: &[ListedWindow]) -> impl Iterator<Item = &ListedWindow> {
    windows.iter().filter(|window| window.layer < 0)
}

pub(crate) fn bounds(window: &ListedWindow) -> Rect {
    window.bounds.rounded()
}

/// What is under the cursor for one mouse event, or `None` to drop the
/// event.
///
/// - `field` is the event's `kCGMouseEventWindowUnderMousePointer` (0 when
///   absent): the window the window server routed the event to, recorded
///   with the event, so no query is needed per move.
/// - `hit` is the window number a hit test found, asked only for a press or
///   a scroll that came without the field (see
///   [`super::events::Kind::needs_hit_test`]).
/// - Without either, a move is dropped (the next one corrects hover) and a
///   drag or release goes on as `Other` (the router's capture still routes
///   it to the window its press went to).
/// - `ours` pairs the window numbers of attached windows with their host
///   handles; `layer` looks up a window's layer.
///
/// A window below layer 0 is the desktop: the system wallpaper, Finder's
/// desktop windows and the wallpapers themselves all sit there (attached
/// wallpapers ignore the mouse, so the window under the pointer is
/// normally Finder's). Source: WallpaperMachine
/// (`WebWallpaperMouseForwarder.swift`).
pub(crate) fn under(
    kind: super::events::Kind,
    field: i64,
    hit: Option<i64>,
    ours: &[(i64, isize)],
    mut layer: impl FnMut(i64) -> Option<i64>,
) -> Option<Under> {
    use super::events::Kind;
    let number = if field > 0 {
        field
    } else if let Some(hit) = hit.filter(|hit| *hit > 0) {
        hit
    } else {
        return match kind {
            Kind::Move => None,
            _ => Some(Under::Other),
        };
    };
    if let Some(&(_, hwnd)) = ours.iter().find(|(ours, _)| *ours == number) {
        return Some(Under::Target(hwnd));
    }
    match layer(number) {
        Some(layer) if layer < 0 => Some(Under::Desktop),
        _ => Some(Under::Other),
    }
}

#[cfg(test)]
mod tests {
    use super::super::events::Kind;
    use super::*;
    use crate::input::RawButton;
    use crate::visibility::{self, SessionFacts};
    use crate::Reasons;

    const HOST: u32 = 42;

    fn screens() -> Vec<Screen> {
        vec![
            Screen {
                device: "PRIMARY".into(),
                primary: true,
                frame: RectF::new(0.0, 0.0, 1440.0, 900.0),
                visible: RectF::new(0.0, 25.0, 1440.0, 800.0),
                scale: 2.0,
            },
            Screen {
                device: "SECOND".into(),
                primary: false,
                frame: RectF::new(1440.0, 0.0, 1920.0, 1080.0),
                visible: RectF::new(1440.0, 25.0, 1920.0, 1055.0),
                scale: 1.0,
            },
        ]
    }

    fn app(bounds: RectF) -> ListedWindow {
        ListedWindow {
            number: 7,
            layer: 0,
            bounds,
            pid: 7,
            alpha: 1.0,
            owner: "Safari".into(),
        }
    }

    fn regular(pid: i32) -> bool {
        pid != 99
    }

    fn reasons(windows: &[ListedWindow]) -> Vec<Reasons> {
        let screens = screens();
        let scan = scan(windows, &screens, HOST, regular);
        let session = SessionFacts {
            fullscreen: scan.fullscreen,
            foreground_monitor: scan.foreground_monitor,
            ..SessionFacts::default()
        };
        visibility::decide(&areas(&screens), &scan.facts, &session, HOST)
    }

    #[test]
    fn an_empty_desktop_is_visible() {
        assert_eq!(reasons(&[]), vec![Reasons::NONE; 2]);
    }

    #[test]
    fn one_window_over_the_visible_frame_covers_its_display() {
        let window = app(RectF::new(0.0, 25.0, 1440.0, 800.0));
        assert_eq!(reasons(&[window]), vec![Reasons::COVERED, Reasons::NONE]);
    }

    #[test]
    fn two_windows_side_by_side_cover_together() {
        let left = app(RectF::new(0.0, 25.0, 720.0, 800.0));
        let right = app(RectF::new(720.0, 25.0, 720.0, 800.0));
        assert_eq!(reasons(std::slice::from_ref(&left)), vec![Reasons::NONE; 2]);
        assert_eq!(
            reasons(&[left, right]),
            vec![Reasons::COVERED, Reasons::NONE]
        );
    }

    #[test]
    fn overlapping_windows_are_not_counted_twice() {
        let half = app(RectF::new(0.0, 25.0, 720.0, 800.0));
        assert_eq!(reasons(&[half.clone(), half]), vec![Reasons::NONE; 2]);
    }

    #[test]
    fn chrome_agents_hidden_apps_and_the_host_never_cover() {
        let full = RectF::new(0.0, 0.0, 1440.0, 900.0);
        let cases = [
            (
                "agent",
                ListedWindow {
                    pid: 99,
                    layer: 20,
                    ..app(full)
                },
            ),
            (
                "pop-up layer",
                ListedWindow {
                    layer: POPUP_MENU_LAYER,
                    ..app(full)
                },
            ),
            (
                "desktop layer",
                ListedWindow {
                    layer: DESKTOP_LEVEL,
                    ..app(full)
                },
            ),
            (
                "transparent",
                ListedWindow {
                    alpha: 0.0,
                    ..app(full)
                },
            ),
            (
                "host",
                ListedWindow {
                    pid: HOST as i32,
                    ..app(full)
                },
            ),
        ];
        for (name, window) in cases {
            assert_eq!(reasons(&[window]), vec![Reasons::NONE; 2], "{name}");
        }
    }

    #[test]
    fn a_floating_panel_layer_still_covers() {
        // Layers between 0 and the pop-up menu layer count for coverage.
        let panel = ListedWindow {
            layer: 3,
            ..app(RectF::new(1440.0, 0.0, 1920.0, 1080.0))
        };
        assert_eq!(reasons(&[panel]), vec![Reasons::NONE, Reasons::COVERED]);
    }

    #[test]
    fn a_layer_zero_window_over_the_whole_frame_is_full_screen() {
        let window = app(RectF::new(1440.0, 0.0, 1920.0, 1080.0));
        let all = reasons(&[window]);
        assert!(all[1].contains(Reasons::FULLSCREEN), "{:?}", all[1]);
        assert!(all[1].contains(Reasons::COVERED));
        assert_eq!(all[0], Reasons::NONE);
    }

    #[test]
    fn a_window_over_only_the_visible_frame_is_not_full_screen() {
        let window = app(RectF::new(0.0, 25.0, 1440.0, 800.0));
        assert!(!reasons(&[window])[0].contains(Reasons::FULLSCREEN));
    }

    #[test]
    fn a_borderless_game_above_the_menu_bar_is_full_screen() {
        let game = ListedWindow {
            layer: 26,
            ..app(RectF::new(0.0, 25.0, 1440.0, 800.0))
        };
        assert!(reasons(&[game])[0].contains(Reasons::FULLSCREEN));
        // A display-sized canvas between layer 0 and the menu bar is not.
        let canvas = ListedWindow {
            layer: 3,
            ..app(RectF::new(0.0, 0.0, 1440.0, 900.0))
        };
        assert!(!reasons(&[canvas])[0].contains(Reasons::FULLSCREEN));
    }

    #[test]
    fn facts_carry_the_display_index() {
        let screens = screens();
        let scan = scan(
            &[app(RectF::new(2000.0, 100.0, 100.0, 100.0))],
            &screens,
            HOST,
            regular,
        );
        assert_eq!(scan.facts[0].monitor, Some(1));
        assert_eq!(scan.facts[0].rect, Rect::new(2000, 100, 100, 100));
        assert_eq!(scan.fullscreen, Fullscreen::None);
    }

    #[test]
    fn union_handles_edges_and_empty_areas() {
        let area = RectF::new(0.0, 0.0, 100.0, 100.0);
        assert!(union_covers(area, &[area]));
        assert!(!union_covers(area, &[]));
        assert!(!union_covers(RectF::new(0.0, 0.0, 0.0, 10.0), &[area]));
        // A 160-point square is 20 x 20 cells: 19 full rows are 95%.
        let big = RectF::new(0.0, 0.0, 160.0, 160.0);
        assert!(union_covers(big, &[RectF::new(0.0, 0.0, 160.0, 152.0)]));
        assert!(!union_covers(big, &[RectF::new(0.0, 0.0, 160.0, 144.0)]));
        assert!(!union_covers(area, &[RectF::new(200.0, 0.0, 100.0, 100.0)]));
    }

    #[test]
    fn finder_draws_the_desktop_when_its_icon_window_is_listed() {
        let icons = ListedWindow {
            layer: DESKTOP_ICON_LEVEL,
            owner: "Finder".into(),
            ..app(RectF::new(0.0, 0.0, 1440.0, 900.0))
        };
        assert!(finder_desktop(std::slice::from_ref(&icons)));
        let background = ListedWindow {
            layer: DESKTOP_LEVEL,
            ..icons.clone()
        };
        assert!(!finder_desktop(std::slice::from_ref(&background)));
        let other = ListedWindow {
            owner: "Dock".into(),
            ..icons
        };
        assert!(!finder_desktop(std::slice::from_ref(&other)));
        assert_eq!(
            desktop_layer(&[background, other, app(RectF::default())]).count(),
            2
        );
    }

    #[test]
    fn a_negative_layer_under_the_cursor_is_the_desktop() {
        let ours = [(500, 0xABC)];
        let layers = |number: i64| match number {
            10 => Some(DESKTOP_ICON_LEVEL),
            11 => Some(DESKTOP_LEVEL - 1),
            12 => Some(0),
            _ => None,
        };
        assert_eq!(
            under(Kind::Move, 10, None, &ours, layers),
            Some(Under::Desktop)
        );
        assert_eq!(
            under(Kind::Move, 11, None, &ours, layers),
            Some(Under::Desktop)
        );
        assert_eq!(
            under(Kind::Move, 12, None, &ours, layers),
            Some(Under::Other)
        );
        assert_eq!(
            under(Kind::Move, 13, None, &ours, layers),
            Some(Under::Other)
        );
        assert_eq!(
            under(Kind::Move, 500, None, &ours, layers),
            Some(Under::Target(0xABC))
        );
    }

    #[test]
    fn without_the_field_presses_use_the_hit_test_and_moves_drop() {
        let ours = [];
        let layers = |_| Some(DESKTOP_ICON_LEVEL);
        let down = Kind::Down(RawButton::Left);
        assert_eq!(
            under(down, 0, Some(10), &ours, layers),
            Some(Under::Desktop)
        );
        assert_eq!(
            under(Kind::Scroll, 0, Some(10), &ours, layers),
            Some(Under::Desktop)
        );
        assert_eq!(under(down, 0, None, &ours, layers), Some(Under::Other));
        assert_eq!(under(Kind::Move, 0, None, &ours, layers), None);
        assert_eq!(
            under(Kind::Drag, 0, None, &ours, layers),
            Some(Under::Other)
        );
        assert_eq!(
            under(Kind::Up(RawButton::Left), 0, None, &ours, layers),
            Some(Under::Other)
        );
        assert_eq!(
            under(down, 12, Some(10), &ours, |n| (n == 10).then_some(-5)),
            Some(Under::Other)
        );
    }
}
