//! Three spaces meet here:
//! - Cocoa: `NSWindow` and `NSScreen` frames in points, origin at the
//!   bottom-left of the primary display (the one holding the menu bar,
//!   `NSScreen.screens[0]`), `y` growing upward.
//! - Quartz: `CGEvent` locations and window-list bounds in points, origin at
//!   the top-left of the primary display, `y` growing downward.
//! - The crate's [`Rect`]: tao's convention, Quartz points times the backing
//!   scale of the display that holds the thing (a monitor, or the monitor
//!   holding most of a window), so `y` grows downward and a monitor's
//!   physical size is its pixel size.
//!
//! [`flip`] turns Cocoa into Quartz and back (it is its own inverse); the
//! rest works in Quartz points.

use crate::geometry;
use crate::input::Under;
use crate::{Error, Monitor, Placement, Point, Rect};

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct RectF {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl RectF {
    pub(crate) const fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub(crate) fn right(&self) -> f64 {
        self.x + self.width
    }

    pub(crate) fn bottom(&self) -> f64 {
        self.y + self.height
    }

    pub(crate) fn contains(&self, x: f64, y: f64) -> bool {
        x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }

    /// Equal within half a point on every edge: frames read back from AppKit
    /// are rounded to the backing grid.
    pub(crate) fn close_to(&self, other: &RectF) -> bool {
        (self.x - other.x).abs() <= 0.5
            && (self.y - other.y).abs() <= 0.5
            && (self.width - other.width).abs() <= 0.5
            && (self.height - other.height).abs() <= 0.5
    }

    fn area_with(&self, other: &RectF) -> f64 {
        let width = self.right().min(other.right()) - self.x.max(other.x);
        let height = self.bottom().min(other.bottom()) - self.y.max(other.y);
        width.max(0.0) * height.max(0.0)
    }

    pub(crate) fn rounded(&self) -> Rect {
        let x = round(self.x);
        let y = round(self.y);
        Rect::new(
            x,
            y,
            round(self.right()).saturating_sub(x),
            round(self.bottom()).saturating_sub(y),
        )
    }
}

fn round(value: f64) -> i32 {
    // `as` saturates and maps NaN to 0.
    value.round() as i32
}

pub(crate) fn flip(rect: RectF, primary_height: f64) -> RectF {
    RectF::new(
        rect.x,
        primary_height - rect.y - rect.height,
        rect.width,
        rect.height,
    )
}

pub(crate) fn to_physical(rect: RectF, scale: f64) -> Rect {
    let scaled = RectF::new(
        rect.x * scale,
        rect.y * scale,
        rect.width * scale,
        rect.height * scale,
    );
    scaled.rounded()
}

pub(crate) fn to_points(rect: Rect, scale: f64) -> RectF {
    let scale = if scale > 0.0 { scale } else { 1.0 };
    RectF::new(
        f64::from(rect.x) / scale,
        f64::from(rect.y) / scale,
        f64::from(rect.width) / scale,
        f64::from(rect.height) / scale,
    )
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Screen {
    pub device: String,
    pub primary: bool,
    pub frame: RectF,
    pub visible: RectF,
    pub scale: f64,
}

fn scale_or_one(scale: f64) -> f64 {
    if scale > 0.0 && scale.is_finite() {
        scale
    } else {
        1.0
    }
}

pub(crate) fn monitors(screens: &[Screen]) -> Vec<Monitor> {
    let mut monitors: Vec<Monitor> = screens
        .iter()
        .map(|screen| {
            let scale = scale_or_one(screen.scale);
            Monitor {
                device: screen.device.clone(),
                primary: screen.primary,
                rect: to_physical(screen.frame, scale),
                work_area: to_physical(screen.visible, scale),
                scale: scale as f32,
            }
        })
        .collect();
    geometry::order(&mut monitors);
    monitors
}

/// The display holding most of `rect` (the nearest one when it is on none).
pub(crate) fn screen_for(screens: &[Screen], rect: RectF) -> Option<&Screen> {
    let best = screens
        .iter()
        .map(|screen| (screen, screen.frame.area_with(&rect)))
        .filter(|(_, overlap)| *overlap > 0.0)
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(screen, _)| screen);
    best.or_else(|| {
        let cx = rect.x + rect.width / 2.0;
        let cy = rect.y + rect.height / 2.0;
        screens.iter().min_by(|a, b| {
            let distance = |s: &Screen| {
                let mx = s.frame.x + s.frame.width / 2.0;
                let my = s.frame.y + s.frame.height / 2.0;
                (mx - cx).powi(2) + (my - cy).powi(2)
            };
            distance(a).total_cmp(&distance(b))
        })
    })
}

pub(crate) fn placed(screens: &[Screen], frame: RectF) -> (Rect, f32, Option<String>) {
    match screen_for(screens, frame) {
        Some(screen) => {
            let scale = scale_or_one(screen.scale);
            (
                to_physical(frame, scale),
                scale as f32,
                Some(screen.device.clone()),
            )
        }
        None => (to_physical(frame, 1.0), 1.0, None),
    }
}

/// `keep` is the window's content rect, used by [`Placement::Keep`].
/// `separate_spaces` is the "Displays have separate Spaces" setting: a window
/// cannot span displays while it is on with more than one display.
pub(crate) fn target(
    placement: &Placement,
    screens: &[Screen],
    keep: RectF,
    separate_spaces: bool,
) -> Result<RectF, Error> {
    let monitors = monitors(screens);
    let frame = match placement {
        Placement::Keep => keep,
        Placement::Monitor(selector) => {
            let monitor = geometry::select(&monitors, selector).ok_or(Error::MonitorNotFound)?;
            screens
                .iter()
                .find(|screen| screen.device == monitor.device)
                .ok_or(Error::MonitorNotFound)?
                .frame
        }
        Placement::Span => {
            if separate_spaces && screens.len() > 1 {
                return Err(Error::Unsupported(
                    "a window cannot span displays while \"Displays have separate Spaces\" is on",
                ));
            }
            span(screens).ok_or(Error::MonitorNotFound)?
        }
        Placement::Rect(rect) => {
            // Checks size and range in the crate's units first.
            geometry::target(placement, &monitors, *rect)?;
            let scale = geometry::monitor_for(&monitors, *rect)
                .map(|m| f64::from(m.scale))
                .unwrap_or(1.0);
            to_points(*rect, scale)
        }
    };
    if !(frame.width >= 1.0 && frame.height >= 1.0) {
        return Err(Error::InvalidArgument(
            "a placement needs a positive width and height",
        ));
    }
    Ok(frame)
}

pub(crate) fn span(screens: &[Screen]) -> Option<RectF> {
    screens.iter().map(|s| s.frame).reduce(|a, b| {
        let x = a.x.min(b.x);
        let y = a.y.min(b.y);
        RectF::new(
            x,
            y,
            a.right().max(b.right()) - x,
            a.bottom().max(b.bottom()) - y,
        )
    })
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Mirrored {
    pub hwnd: isize,
    pub frame: RectF,
    pub rect: Rect,
    pub scale: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Routed {
    /// Never [`Under::Desktop`]: `Target` or `Other`.
    pub under: Under,
    pub point: Point,
    /// The scale `point` was taken at; the double-click square is sized
    /// with it.
    pub scale: f64,
}

/// Decides in points where a mouse event at Quartz `(x, y)` falls, before
/// the router sees it.
///
/// The router finds a target by testing a physical point against physical
/// rects, and each window's rect is in its own display's scale: with
/// displays of different scales, a Retina window's rect can contain a
/// point that lies on the other display. So the window is chosen here, in
/// points, and the router is told `Target(hwnd)` or `Other`, never
/// `Desktop`:
/// - `Desktop` or `Target` becomes `Target` of the window whose frame holds
///   the point (the named one first), else `Other`; `Other` stays.
/// - The point is scaled by the window the router's capture holds while a
///   button is down (`captured`), so a drag's client coordinates stay in
///   that window's pixels wherever the cursor goes; else by the window
///   under the cursor; else by the display under it.
/// - The target's point is kept inside its rect, so rounding at its edge
///   cannot hand the event to another window. When the capture belongs to
///   another window and the point, scaled for that one, misses the target's
///   rect, the target becomes `Other`.
pub(crate) fn route(
    under: Under,
    x: f64,
    y: f64,
    captured: Option<isize>,
    windows: &[Mirrored],
    screens: &[Screen],
) -> Routed {
    let holds = |window: &&Mirrored| window.frame.contains(x, y);
    let hit = match under {
        Under::Other => None,
        Under::Target(hwnd) => windows
            .iter()
            .filter(holds)
            .find(|window| window.hwnd == hwnd)
            .or_else(|| windows.iter().find(holds)),
        Under::Desktop => windows.iter().find(holds),
    };
    let captured = captured.and_then(|hwnd| windows.iter().find(|window| window.hwnd == hwnd));
    let scale = captured
        .or(hit)
        .map(|window| window.scale)
        .or_else(|| {
            screens
                .iter()
                .find(|screen| screen.frame.contains(x, y))
                .map(|screen| screen.scale)
        })
        .map(scale_or_one)
        .unwrap_or(1.0);
    let mut point = Point {
        x: round(x * scale),
        y: round(y * scale),
    };
    let under = match hit {
        Some(window) if captured.is_none_or(|held| held.hwnd == window.hwnd) => {
            point = inside(point, window.rect);
            Under::Target(window.hwnd)
        }
        Some(window) if window.rect.contains(point) => Under::Target(window.hwnd),
        _ => Under::Other,
    };
    Routed {
        under,
        point,
        scale,
    }
}

fn inside(point: Point, rect: Rect) -> Point {
    let last_x = rect.right().saturating_sub(1).max(rect.x);
    let last_y = rect.bottom().saturating_sub(1).max(rect.y);
    Point {
        x: point.x.clamp(rect.x, last_x),
        y: point.y.clamp(rect.y, last_y),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MonitorSelector;

    /// A 1440x900 Retina primary and a 1920x1080 display at scale 1 to its
    /// right, 200 points lower (Quartz y grows downward).
    fn screens() -> Vec<Screen> {
        vec![
            Screen {
                device: "SECOND".into(),
                primary: false,
                frame: RectF::new(1440.0, 200.0, 1920.0, 1080.0),
                visible: RectF::new(1440.0, 200.0, 1920.0, 1080.0),
                scale: 1.0,
            },
            Screen {
                device: "PRIMARY".into(),
                primary: true,
                frame: RectF::new(0.0, 0.0, 1440.0, 900.0),
                visible: RectF::new(0.0, 25.0, 1440.0, 800.0),
                scale: 2.0,
            },
        ]
    }

    #[test]
    fn flip_is_its_own_inverse() {
        let cocoa = RectF::new(10.0, 100.0, 300.0, 200.0);
        let quartz = flip(cocoa, 900.0);
        assert_eq!(quartz, RectF::new(10.0, 600.0, 300.0, 200.0));
        assert_eq!(flip(quartz, 900.0), cocoa);
    }

    #[test]
    fn a_display_above_the_primary_has_a_negative_quartz_y() {
        let cocoa = RectF::new(0.0, 900.0, 1920.0, 1080.0);
        assert_eq!(flip(cocoa, 900.0).y, -1080.0);
    }

    #[test]
    fn physical_units_follow_the_scale() {
        let frame = RectF::new(0.0, 25.0, 1440.0, 800.0);
        assert_eq!(to_physical(frame, 2.0), Rect::new(0, 50, 2880, 1600));
        assert_eq!(to_points(Rect::new(0, 50, 2880, 1600), 2.0), frame);
        assert_eq!(
            to_points(Rect::new(4, 4, 8, 8), 0.0),
            RectF::new(4.0, 4.0, 8.0, 8.0)
        );
    }

    #[test]
    fn half_points_round_to_whole_pixels() {
        let frame = RectF::new(0.25, 0.75, 10.5, 10.25);
        assert_eq!(to_physical(frame, 2.0), Rect::new(1, 2, 21, 20));
    }

    #[test]
    fn monitors_are_physical_and_primary_first() {
        let monitors = monitors(&screens());
        assert_eq!(monitors[0].device, "PRIMARY");
        assert_eq!(monitors[0].rect, Rect::new(0, 0, 2880, 1800));
        assert_eq!(monitors[0].work_area, Rect::new(0, 50, 2880, 1600));
        assert_eq!(monitors[0].scale, 2.0);
        assert_eq!(monitors[1].rect, Rect::new(1440, 200, 1920, 1080));
    }

    #[test]
    fn a_window_takes_the_scale_of_the_display_holding_most_of_it() {
        let screens = screens();
        let (rect, scale, device) = placed(&screens, RectF::new(100.0, 100.0, 400.0, 300.0));
        assert_eq!((rect, scale), (Rect::new(200, 200, 800, 600), 2.0));
        assert_eq!(device.as_deref(), Some("PRIMARY"));
        let (rect, scale, device) = placed(&screens, RectF::new(1400.0, 300.0, 400.0, 300.0));
        assert_eq!((rect, scale), (Rect::new(1400, 300, 400, 300), 1.0));
        assert_eq!(device.as_deref(), Some("SECOND"));
        let (_, _, device) = placed(&screens, RectF::new(5000.0, 300.0, 10.0, 10.0));
        assert_eq!(device.as_deref(), Some("SECOND"));
        assert_eq!(placed(&[], RectF::new(0.0, 0.0, 1.0, 1.0)).2, None);
    }

    #[test]
    fn placement_targets_in_points() {
        let screens = screens();
        let keep = RectF::new(5.0, 6.0, 7.0, 8.0);
        assert_eq!(target(&Placement::Keep, &screens, keep, false), Ok(keep));
        assert_eq!(
            target(
                &Placement::Monitor(MonitorSelector::Primary),
                &screens,
                keep,
                false
            ),
            Ok(RectF::new(0.0, 0.0, 1440.0, 900.0))
        );
        assert_eq!(
            target(
                &Placement::Monitor(MonitorSelector::Index(1)),
                &screens,
                keep,
                false
            ),
            Ok(RectF::new(1440.0, 200.0, 1920.0, 1080.0))
        );
        assert_eq!(
            target(
                &Placement::Monitor(MonitorSelector::Device("nope".into())),
                &screens,
                keep,
                false
            ),
            Err(Error::MonitorNotFound)
        );
        // Containing takes a point in the crate's units: physical pixels.
        assert_eq!(
            target(
                &Placement::Monitor(MonitorSelector::Containing(Point { x: 2000, y: 1500 })),
                &screens,
                keep,
                false
            ),
            Ok(RectF::new(0.0, 0.0, 1440.0, 900.0))
        );
    }

    #[test]
    fn span_covers_the_displays_unless_spaces_are_separate() {
        let screens = screens();
        let keep = RectF::new(0.0, 0.0, 1.0, 1.0);
        assert_eq!(
            target(&Placement::Span, &screens, keep, false),
            Ok(RectF::new(0.0, 0.0, 3360.0, 1280.0))
        );
        assert!(matches!(
            target(&Placement::Span, &screens, keep, true),
            Err(Error::Unsupported(_))
        ));
        assert!(target(&Placement::Span, &screens[1..], keep, true).is_ok());
        assert_eq!(
            target(&Placement::Span, &[], keep, false),
            Err(Error::MonitorNotFound)
        );
    }

    #[test]
    fn an_explicit_rect_converts_at_its_monitor_scale() {
        let screens = screens();
        let keep = RectF::default();
        let rect = Placement::Rect(Rect::new(200, 100, 800, 600));
        assert_eq!(
            target(&rect, &screens, keep, false),
            Ok(RectF::new(100.0, 50.0, 400.0, 300.0))
        );
        let zero = Placement::Rect(Rect::new(0, 0, 0, 10));
        assert!(matches!(
            target(&zero, &screens, keep, false),
            Err(Error::InvalidArgument(_))
        ));
        let empty_keep = RectF::new(0.0, 0.0, 0.0, 100.0);
        assert!(target(&Placement::Keep, &screens, empty_keep, false).is_err());
    }

    const A: isize = 0xA0;
    const B: isize = 0xB0;

    fn wallpapers(screens: &[Screen]) -> Vec<Mirrored> {
        [(A, "PRIMARY"), (B, "SECOND")]
            .iter()
            .map(|(hwnd, device)| {
                let frame = screens.iter().find(|s| s.device == *device).unwrap().frame;
                let (rect, scale, _) = placed(screens, frame);
                Mirrored {
                    hwnd: *hwnd,
                    frame,
                    rect,
                    scale: f64::from(scale),
                }
            })
            .collect()
    }

    fn router(windows: &[Mirrored]) -> crate::input::Router {
        let mut router = crate::input::Router::new();
        let input = crate::InputOptions {
            mouse: true,
            keyboard: false,
        };
        let targets = windows
            .iter()
            .map(|w| crate::input::Target {
                hwnd: w.hwnd,
                rect: w.rect,
                input,
            })
            .collect();
        let _ = router.set_targets(targets);
        router
    }

    fn observe(
        router: &mut crate::input::Router,
        routed: &Routed,
        action: crate::input::MouseAction,
        time: u32,
    ) -> crate::input::Output {
        router.mouse(&crate::input::MouseObservation {
            point: routed.point,
            time,
            action,
            under: routed.under,
            foreground: crate::input::Foreground::default(),
            modifiers: crate::Modifiers::default(),
            settings: crate::input::ClickSettings {
                time_ms: 500,
                width: 4,
                height: 4,
                swapped: false,
            },
        })
    }

    #[test]
    fn the_wallpaper_under_the_cursor_is_chosen_in_points() {
        let screens = screens();
        let windows = wallpapers(&screens);
        assert_eq!(windows[0].rect, Rect::new(0, 0, 2880, 1800));
        assert_eq!(windows[1].rect, Rect::new(1440, 200, 1920, 1080));

        // On the scale-1 display: its wallpaper, though the Retina
        // wallpaper's physical rect also holds the physical point.
        let routed = route(Under::Desktop, 2000.0, 500.0, None, &windows, &screens);
        assert_eq!(routed.under, Under::Target(B));
        assert_eq!(routed.point, Point { x: 2000, y: 500 });
        assert_eq!(routed.scale, 1.0);
        assert!(windows[0].rect.contains(routed.point));
        let mut router = router(&windows);
        let out = observe(&mut router, &routed, crate::input::MouseAction::Move, 0);
        assert!(
            !out.is_empty() && out.iter().all(|(hwnd, _)| *hwnd == B),
            "{out:?}"
        );

        // Told `Desktop`, the router alone would pick the Retina wallpaper.
        let raw = Routed {
            under: Under::Desktop,
            ..routed
        };
        let mut alone = self::router(&windows);
        let out = observe(&mut alone, &raw, crate::input::MouseAction::Move, 0);
        assert_eq!(out.first().map(|(hwnd, _)| *hwnd), Some(A));

        let routed = route(Under::Desktop, 500.0, 300.0, None, &windows, &screens);
        assert_eq!(routed.under, Under::Target(A));
        assert_eq!(routed.point, Point { x: 1000, y: 600 });
        // A named window that does not hold the point gives way to one that
        // does.
        let routed = route(Under::Target(B), 500.0, 300.0, None, &windows, &screens);
        assert_eq!(routed.under, Under::Target(A));
    }

    #[test]
    fn rounding_at_an_edge_never_leaves_the_target() {
        let screens = screens();
        let windows = wallpapers(&screens);
        // 1439.9 points is pixel 2879.8, which rounds onto the right edge.
        let routed = route(Under::Desktop, 1439.9, 10.0, None, &windows, &screens);
        assert_eq!(routed.under, Under::Target(A));
        assert_eq!(routed.point, Point { x: 2879, y: 20 });
        assert!(windows[0].rect.contains(routed.point));
    }

    #[test]
    fn off_the_wallpapers_the_router_is_told_other() {
        let screens = screens();
        let windows = wallpapers(&screens);
        let routed = route(Under::Desktop, 100.0, 950.0, None, &windows, &screens);
        assert_eq!(routed.under, Under::Other);
        assert_eq!(routed.point, Point { x: 100, y: 950 });
        let routed = route(Under::Other, 2000.0, 500.0, None, &windows, &screens);
        assert_eq!(routed.under, Under::Other);
        assert_eq!(routed.point, Point { x: 2000, y: 500 });
        let routed = route(Under::Desktop, 2000.0, 500.0, None, &windows[..1], &screens);
        assert_eq!(routed.under, Under::Other);
    }

    #[test]
    fn a_drag_keeps_the_captured_windows_scale() {
        use super::super::events::Held;
        use crate::input::{MouseAction, RawButton};
        use crate::InputEvent;

        let screens = screens();
        let windows = wallpapers(&screens);
        let mut router = router(&windows);
        let mut held = Held::default();

        let down = route(
            Under::Desktop,
            500.0,
            500.0,
            held.hwnd(),
            &windows,
            &screens,
        );
        let out = observe(&mut router, &down, MouseAction::Down(RawButton::Left), 0);
        held.note(&out);
        assert_eq!(held.hwnd(), Some(A));

        // The cursor crosses onto the scale-1 display: still A's pixels.
        let drag = route(
            Under::Desktop,
            2000.0,
            500.0,
            held.hwnd(),
            &windows,
            &screens,
        );
        assert_eq!(drag.point, Point { x: 4000, y: 1000 });
        assert_eq!(drag.scale, 2.0);
        assert_eq!(drag.under, Under::Other);
        let out = observe(&mut router, &drag, MouseAction::Move, 100);
        held.note(&out);
        let moved = out.iter().find_map(|(hwnd, event)| match event {
            InputEvent::MouseMove { x, y, .. } => Some((*hwnd, *x, *y)),
            _ => None,
        });
        assert_eq!(moved, Some((A, 4000, 1000)));

        let up = route(
            Under::Desktop,
            2000.0,
            500.0,
            held.hwnd(),
            &windows,
            &screens,
        );
        let out = observe(&mut router, &up, MouseAction::Up(RawButton::Left), 200);
        held.note(&out);
        assert!(out.iter().any(
            |(hwnd, event)| *hwnd == A && matches!(event, InputEvent::MouseUp { x: 4000, .. })
        ));
        assert_eq!(held.hwnd(), None);

        let next = route(
            Under::Desktop,
            2000.0,
            500.0,
            held.hwnd(),
            &windows,
            &screens,
        );
        assert_eq!(
            (next.under, next.point),
            (Under::Target(B), Point { x: 2000, y: 500 })
        );
    }

    #[test]
    fn rect_helpers() {
        let a = RectF::new(0.0, 0.0, 10.0, 10.0);
        assert!(a.contains(0.0, 9.9) && !a.contains(10.0, 0.0));
        assert!(a.close_to(&RectF::new(0.4, -0.5, 10.5, 9.5)));
        assert!(!a.close_to(&RectF::new(1.0, 0.0, 10.0, 10.0)));
        assert_eq!(a.area_with(&RectF::new(5.0, 5.0, 10.0, 10.0)), 25.0);
        assert_eq!(
            RectF::new(0.4, 0.6, 9.2, 9.0).rounded(),
            Rect::new(0, 1, 10, 9)
        );
    }
}
