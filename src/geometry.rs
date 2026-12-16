//! Every rect is in physical pixels. Placement uses real monitor rects, never
//! a virtual-screen bounding box read from the OS: monitors at different
//! heights leave dead space in that box.

use crate::{Error, Monitor, MonitorSelector, Placement, Point, Rect};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Insets {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Insets {
    pub(crate) fn between(window: Rect, client: Rect) -> Insets {
        Insets {
            left: client.x - window.x,
            top: client.y - window.y,
            right: window.right() - client.right(),
            bottom: window.bottom() - client.bottom(),
        }
    }
}

pub(crate) fn expand(client: Rect, insets: Insets) -> Rect {
    Rect::new(
        client.x.saturating_sub(insets.left),
        client.y.saturating_sub(insets.top),
        client
            .width
            .saturating_add(insets.left)
            .saturating_add(insets.right),
        client
            .height
            .saturating_add(insets.top)
            .saturating_add(insets.bottom),
    )
}

/// A maximised window's rect moved from the work area it was captured on to
/// the current one: the same frame overhang on every edge.
pub(crate) fn refit_maximized(window: Rect, captured_work: Rect, work: Rect) -> Rect {
    Rect::new(
        work.x
            .saturating_add(window.x.saturating_sub(captured_work.x)),
        work.y
            .saturating_add(window.y.saturating_sub(captured_work.y)),
        work.width
            .saturating_add(window.width.saturating_sub(captured_work.width)),
        work.height
            .saturating_add(window.height.saturating_sub(captured_work.height)),
    )
}

pub(crate) fn to_parent(screen: Rect, origin: Point) -> Rect {
    Rect::new(
        screen.x.saturating_sub(origin.x),
        screen.y.saturating_sub(origin.y),
        screen.width,
        screen.height,
    )
}

#[cfg(test)]
pub(crate) fn to_screen(relative: Rect, origin: Point) -> Rect {
    Rect::new(
        relative.x + origin.x,
        relative.y + origin.y,
        relative.width,
        relative.height,
    )
}

pub(crate) fn intersection(a: Rect, b: Rect) -> Option<Rect> {
    let x = a.x.max(b.x);
    let y = a.y.max(b.y);
    let right = a.right().min(b.right());
    let bottom = a.bottom().min(b.bottom());
    (right > x && bottom > y).then(|| Rect::new(x, y, right - x, bottom - y))
}

pub(crate) fn area(r: Rect) -> i64 {
    i64::from(r.width.max(0)) * i64::from(r.height.max(0))
}

pub(crate) fn bounds(rects: impl IntoIterator<Item = Rect>) -> Option<Rect> {
    rects.into_iter().reduce(|a, b| {
        let x = a.x.min(b.x);
        let y = a.y.min(b.y);
        Rect::new(
            x,
            y,
            a.right().max(b.right()) - x,
            a.bottom().max(b.bottom()) - y,
        )
    })
}

pub(crate) fn scale(dpi: u32) -> f32 {
    if dpi == 0 {
        1.0
    } else {
        dpi as f32 / 96.0
    }
}

/// Stable monitor order for `MonitorSelector::Index`: primary first, then
/// left to right, then top to bottom.
pub(crate) fn order(monitors: &mut [Monitor]) {
    monitors.sort_by_key(|m| (!m.primary, m.rect.x, m.rect.y));
}

pub(crate) fn select<'a>(
    monitors: &'a [Monitor],
    selector: &MonitorSelector,
) -> Option<&'a Monitor> {
    match selector {
        MonitorSelector::Primary => monitors.iter().find(|m| m.primary),
        MonitorSelector::Index(index) => monitors.get(*index),
        MonitorSelector::Device(name) => monitors
            .iter()
            .find(|m| m.device.eq_ignore_ascii_case(name)),
        MonitorSelector::Containing(point) => monitors.iter().find(|m| m.rect.contains(*point)),
    }
}

/// The rect covering every real monitor. Parts of it outside any monitor are
/// never on screen.
pub(crate) fn span(monitors: &[Monitor]) -> Option<Rect> {
    bounds(monitors.iter().map(|m| m.rect))
}

pub(crate) fn monitor_for(monitors: &[Monitor], rect: Rect) -> Option<&Monitor> {
    let best = monitors
        .iter()
        .map(|m| (m, intersection(m.rect, rect).map(area).unwrap_or(0)))
        .filter(|(_, overlap)| *overlap > 0)
        .max_by_key(|(_, overlap)| *overlap)
        .map(|(m, _)| m);
    best.or_else(|| {
        let cx = i64::from(rect.x) + i64::from(rect.width) / 2;
        let cy = i64::from(rect.y) + i64::from(rect.height) / 2;
        monitors.iter().min_by_key(|m| {
            let mx = i64::from(m.rect.x) + i64::from(m.rect.width) / 2;
            let my = i64::from(m.rect.y) + i64::from(m.rect.height) / 2;
            (mx - cx).pow(2) + (my - cy).pow(2)
        })
    })
}

pub(crate) fn target(
    placement: &Placement,
    monitors: &[Monitor],
    keep: Rect,
) -> Result<Rect, Error> {
    let rect = match placement {
        Placement::Keep => keep,
        Placement::Monitor(selector) => {
            select(monitors, selector)
                .ok_or(Error::MonitorNotFound)?
                .rect
        }
        Placement::Span => span(monitors).ok_or(Error::MonitorNotFound)?,
        Placement::Rect(rect) => *rect,
    };
    if rect.width <= 0 || rect.height <= 0 {
        return Err(Error::InvalidArgument(
            "a placement needs a positive width and height",
        ));
    }
    if rect.x.checked_add(rect.width).is_none() || rect.y.checked_add(rect.height).is_none() {
        return Err(Error::InvalidArgument(
            "a placement must fit in screen coordinates",
        ));
    }
    Ok(rect)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn monitor(device: &str, primary: bool, rect: Rect, scale: f32) -> Monitor {
        Monitor {
            device: device.into(),
            primary,
            rect,
            work_area: rect,
            scale,
        }
    }

    /// Primary 1920x1080 at the origin and a second 1280x1024 monitor to its
    /// left and lower, so the bounding box has dead space.
    fn mixed_layout() -> Vec<Monitor> {
        vec![
            monitor(
                "\\\\.\\DISPLAY2",
                false,
                Rect::new(-1280, 200, 1280, 1024),
                1.0,
            ),
            monitor("\\\\.\\DISPLAY1", true, Rect::new(0, 0, 1920, 1080), 1.25),
        ]
    }

    #[test]
    fn parent_relative_round_trip_with_negative_origin() {
        // Progman's client origin is the virtual-screen origin.
        let origin = Point { x: -1280, y: 0 };
        let screen = Rect::new(0, 0, 1920, 1080);
        let relative = to_parent(screen, origin);
        assert_eq!(relative, Rect::new(1280, 0, 1920, 1080));
        assert_eq!(to_screen(relative, origin), screen);
    }

    #[test]
    fn second_monitor_left_and_lower_maps_inside_the_parent() {
        let origin = Point { x: -1280, y: 0 };
        let second = mixed_layout()[0].rect;
        assert_eq!(to_parent(second, origin), Rect::new(0, 200, 1280, 1024));
    }

    #[test]
    fn insets_from_invisible_resize_borders() {
        // tao undecorated + resizable: 8 px left/right/bottom, none on top.
        let window = Rect::new(92, 100, 816, 608);
        let client = Rect::new(100, 100, 800, 600);
        let insets = Insets::between(window, client);
        assert_eq!(
            insets,
            Insets {
                left: 8,
                top: 0,
                right: 8,
                bottom: 8
            }
        );
        assert_eq!(expand(client, insets), window);
    }

    #[test]
    fn expand_without_insets_is_identity() {
        let r = Rect::new(10, 20, 30, 40);
        assert_eq!(expand(r, Insets::default()), r);
    }

    #[test]
    fn select_by_every_selector() {
        let mut monitors = mixed_layout();
        order(&mut monitors);
        assert!(monitors[0].primary, "primary sorts first");
        assert_eq!(
            select(&monitors, &MonitorSelector::Primary).unwrap().device,
            "\\\\.\\DISPLAY1"
        );
        assert_eq!(
            select(&monitors, &MonitorSelector::Index(1))
                .unwrap()
                .device,
            "\\\\.\\DISPLAY2"
        );
        assert!(select(&monitors, &MonitorSelector::Index(2)).is_none());
        let by_name = select(
            &monitors,
            &MonitorSelector::Device("\\\\.\\display2".into()),
        );
        assert_eq!(by_name.unwrap().rect.x, -1280);
        let containing = select(
            &monitors,
            &MonitorSelector::Containing(Point { x: -5, y: 400 }),
        );
        assert_eq!(containing.unwrap().device, "\\\\.\\DISPLAY2");
        assert!(select(
            &monitors,
            &MonitorSelector::Containing(Point { x: -5, y: 10 })
        )
        .is_none());
    }

    #[test]
    fn span_covers_real_monitors() {
        assert_eq!(span(&mixed_layout()), Some(Rect::new(-1280, 0, 3200, 1224)));
        assert_eq!(span(&[]), None);
    }

    #[test]
    fn monitor_for_picks_largest_overlap_then_nearest() {
        let monitors = mixed_layout();
        let mostly_primary = Rect::new(-100, 500, 1000, 200);
        assert!(monitor_for(&monitors, mostly_primary).unwrap().primary);
        let mostly_second = Rect::new(-900, 500, 1000, 200);
        assert!(!monitor_for(&monitors, mostly_second).unwrap().primary);
        // In the dead space above the second monitor: nearest centre wins.
        let dead = Rect::new(-1200, 0, 100, 100);
        assert!(!monitor_for(&monitors, dead).unwrap().primary);
        assert!(monitor_for(&[], dead).is_none());
    }

    #[test]
    fn target_for_each_placement() {
        let monitors = mixed_layout();
        let keep = Rect::new(5, 6, 7, 8);
        assert_eq!(target(&Placement::Keep, &monitors, keep), Ok(keep));
        assert_eq!(
            target(
                &Placement::Monitor(MonitorSelector::Primary),
                &monitors,
                keep
            ),
            Ok(Rect::new(0, 0, 1920, 1080))
        );
        assert_eq!(
            target(
                &Placement::Monitor(MonitorSelector::Index(9)),
                &monitors,
                keep
            ),
            Err(Error::MonitorNotFound)
        );
        assert_eq!(
            target(&Placement::Span, &monitors, keep),
            Ok(Rect::new(-1280, 0, 3200, 1224))
        );
        assert_eq!(
            target(&Placement::Span, &[], keep),
            Err(Error::MonitorNotFound)
        );
        let r = Rect::new(-10, -10, 20, 20);
        assert_eq!(target(&Placement::Rect(r), &monitors, keep), Ok(r));
        assert!(target(&Placement::Rect(Rect::new(0, 0, 0, 10)), &monitors, keep).is_err());
    }

    #[test]
    fn intersection_and_area() {
        let a = Rect::new(0, 0, 10, 10);
        assert_eq!(
            intersection(a, Rect::new(5, 5, 10, 10)),
            Some(Rect::new(5, 5, 5, 5))
        );
        assert_eq!(intersection(a, Rect::new(10, 0, 5, 5)), None);
        assert_eq!(area(Rect::new(0, 0, 1920, 1080)), 2_073_600);
    }

    #[test]
    fn bad_placements_are_invalid_arguments() {
        let keep = Rect::new(0, 0, 10, 10);
        let zero = Placement::Rect(Rect::new(0, 0, 0, 10));
        assert!(matches!(
            target(&zero, &[], keep),
            Err(Error::InvalidArgument(_))
        ));
        let huge = Placement::Rect(Rect::new(i32::MAX - 5, 0, 100, 100));
        assert!(matches!(
            target(&huge, &[], keep),
            Err(Error::InvalidArgument(_))
        ));
        let edge = Rect::new(i32::MIN, 0, 10, 10);
        assert_eq!(
            expand(
                edge,
                Insets {
                    left: 8,
                    top: 0,
                    right: 8,
                    bottom: 8
                }
            )
            .x,
            i32::MIN
        );
    }

    #[test]
    fn a_maximised_rect_follows_its_work_area() {
        // Maximised windows hang their 8 px frame off every edge.
        let work = Rect::new(0, 0, 2560, 1392);
        let window = Rect::new(-8, -8, 2576, 1408);
        assert_eq!(refit_maximized(window, work, work), window);
        let taller = Rect::new(0, 0, 2560, 1440);
        assert_eq!(
            refit_maximized(window, work, taller),
            Rect::new(-8, -8, 2576, 1456)
        );
    }

    #[test]
    fn scale_from_dpi() {
        assert_eq!(scale(96), 1.0);
        assert_eq!(scale(144), 1.5);
        assert_eq!(scale(0), 1.0);
    }
}
