use crate::{MonitorVisibility, Reasons, Rect};

pub(crate) const COVER_PERCENT: i64 = 95;

/// Reasons that mean the wallpaper cannot be seen. The others (battery,
/// battery saver, remote session) are reported so hosts can decide what to
/// pause, but the desktop is still on screen.
pub(crate) const HIDING: Reasons = Reasons(
    Reasons::FULLSCREEN.0 | Reasons::COVERED.0 | Reasons::LOCKED.0 | Reasons::DISPLAY_OFF.0,
);

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct WindowFacts {
    pub rect: Rect,
    pub zoomed: bool,
    pub minimized: bool,
    pub visible: bool,
    /// Hidden by the compositor (another virtual desktop, a suspended app).
    pub cloaked: bool,
    pub auxiliary: bool,
    pub transparent: bool,
    pub titled: bool,
    pub shell: bool,
    pub pid: u32,
    pub monitor: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Fullscreen {
    #[default]
    None,
    App,
    /// Presentation mode is on: it applies to every monitor.
    Presentation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SessionFacts {
    pub fullscreen: Fullscreen,
    pub foreground_monitor: Option<usize>,
    pub locked: bool,
    pub display_on: bool,
    pub on_battery: bool,
    pub battery_saver: bool,
    pub remote: bool,
}

impl Default for SessionFacts {
    fn default() -> Self {
        Self {
            fullscreen: Fullscreen::None,
            foreground_monitor: None,
            locked: false,
            display_on: true,
            on_battery: false,
            battery_saver: false,
            remote: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MonitorArea {
    pub device: String,
    pub rect: Rect,
    pub work_area: Rect,
}

pub(crate) fn qualifies(window: &WindowFacts, host_pid: u32) -> bool {
    window.visible
        && !window.cloaked
        && !window.minimized
        && !window.auxiliary
        && !window.transparent
        && window.titled
        && !window.shell
        && window.pid != host_pid
}

fn intersection_area(a: Rect, b: Rect) -> i64 {
    let width = (a.right().min(b.right()) - a.x.max(b.x)).max(0) as i64;
    let height = (a.bottom().min(b.bottom()) - a.y.max(b.y)).max(0) as i64;
    width * height
}

pub(crate) fn covers(window: Rect, area: Rect) -> bool {
    let total = area.width.max(0) as i64 * area.height.max(0) as i64;
    total > 0 && intersection_area(window, area) * 100 >= total * COVER_PERCENT
}

/// Reasons per monitor, in the order of `monitors`.
///
/// A monitor is covered by a qualifying window that is maximised on it, or
/// whose frame covers 95% of its work area (a window stretched over two
/// monitors can cover both).
pub(crate) fn decide(
    monitors: &[MonitorArea],
    windows: &[WindowFacts],
    session: &SessionFacts,
    host_pid: u32,
) -> Vec<Reasons> {
    let mut global = Reasons::NONE;
    if session.locked {
        global = global.union(Reasons::LOCKED);
    }
    if !session.display_on {
        global = global.union(Reasons::DISPLAY_OFF);
    }
    if session.on_battery {
        global = global.union(Reasons::ON_BATTERY);
    }
    if session.battery_saver {
        global = global.union(Reasons::BATTERY_SAVER);
    }
    if session.remote {
        global = global.union(Reasons::REMOTE_SESSION);
    }
    if session.fullscreen == Fullscreen::Presentation
        || (session.fullscreen == Fullscreen::App && session.foreground_monitor.is_none())
    {
        global = global.union(Reasons::FULLSCREEN);
    }

    let qualifying: Vec<&WindowFacts> = windows
        .iter()
        .filter(|window| qualifies(window, host_pid))
        .collect();
    monitors
        .iter()
        .enumerate()
        .map(|(index, monitor)| {
            let mut reasons = global;
            if session.fullscreen == Fullscreen::App && session.foreground_monitor == Some(index) {
                reasons = reasons.union(Reasons::FULLSCREEN);
            }
            let covered = qualifying.iter().any(|window| {
                (window.zoomed && window.monitor == Some(index))
                    || covers(window.rect, monitor.work_area)
            });
            if covered {
                reasons = reasons.union(Reasons::COVERED);
            }
            reasons
        })
        .collect()
}

pub(crate) fn is_visible(reasons: Reasons) -> bool {
    reasons.0 & HIDING.0 == 0
}

pub(crate) fn build(
    monitors: &[MonitorArea],
    reasons: &[Reasons],
    attached: &[(isize, Rect)],
) -> Vec<MonitorVisibility> {
    monitors
        .iter()
        .zip(reasons)
        .map(|(monitor, reasons)| MonitorVisibility {
            monitor: monitor.device.clone(),
            hwnds: attached
                .iter()
                .filter(|(_, rect)| intersection_area(*rect, monitor.rect) > 0)
                .map(|(hwnd, _)| *hwnd)
                .collect(),
            visible: is_visible(*reasons),
            reasons: *reasons,
        })
        .collect()
}

/// Entries to emit: monitors with attached windows whose state differs from
/// the previous tick (a monitor that just gained a window counts as changed).
/// Monitors without attached windows are never emitted: nobody listens there.
pub(crate) fn changes(
    previous: &[MonitorVisibility],
    next: &[MonitorVisibility],
) -> Vec<MonitorVisibility> {
    next.iter()
        .filter(|entry| !entry.hwnds.is_empty())
        .filter(|entry| previous.iter().find(|old| old.monitor == entry.monitor) != Some(*entry))
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOST: u32 = 42;

    fn monitors() -> Vec<MonitorArea> {
        vec![
            MonitorArea {
                device: "DISPLAY1".into(),
                rect: Rect::new(0, 0, 1920, 1080),
                work_area: Rect::new(0, 0, 1920, 1040),
            },
            MonitorArea {
                device: "DISPLAY2".into(),
                rect: Rect::new(-1600, 300, 1600, 900),
                work_area: Rect::new(-1600, 300, 1600, 860),
            },
        ]
    }

    fn app(rect: Rect, monitor: usize) -> WindowFacts {
        WindowFacts {
            rect,
            visible: true,
            titled: true,
            pid: 7,
            monitor: Some(monitor),
            ..WindowFacts::default()
        }
    }

    fn decide_one(window: WindowFacts) -> Vec<Reasons> {
        decide(&monitors(), &[window], &SessionFacts::default(), HOST)
    }

    #[test]
    fn an_empty_desktop_is_visible_everywhere() {
        let reasons = decide(&monitors(), &[], &SessionFacts::default(), HOST);
        assert_eq!(reasons, vec![Reasons::NONE, Reasons::NONE]);
        assert!(reasons.iter().all(|reasons| is_visible(*reasons)));
    }

    #[test]
    fn a_maximised_window_covers_only_its_monitor() {
        let window = WindowFacts {
            zoomed: true,
            ..app(Rect::new(10, 10, 300, 300), 1)
        };
        assert_eq!(decide_one(window), vec![Reasons::NONE, Reasons::COVERED]);
    }

    #[test]
    fn coverage_threshold_is_95_percent_of_the_work_area() {
        // 1920 x 1040 work area: 95% is 1,896,960 px.
        let just_enough = app(Rect::new(0, 0, 1920, 988), 0); // 1,896,960
        let just_short = app(Rect::new(0, 0, 1920, 987), 0); // 1,895,040
        assert_eq!(decide_one(just_enough)[0], Reasons::COVERED);
        assert_eq!(decide_one(just_short)[0], Reasons::NONE);
    }

    #[test]
    fn coverage_is_clipped_to_the_work_area() {
        // A borderless fullscreen window larger than the monitor.
        let window = app(Rect::new(-8, -8, 1936, 1096), 0);
        assert_eq!(decide_one(window), vec![Reasons::COVERED, Reasons::NONE]);
        assert_eq!(
            decide_one(app(Rect::new(1000, 0, 1920, 1040), 0))[0],
            Reasons::NONE
        );
    }

    #[test]
    fn a_window_stretched_over_both_monitors_covers_both() {
        let window = app(Rect::new(-1600, 0, 3520, 1200), 0);
        assert_eq!(decide_one(window), vec![Reasons::COVERED, Reasons::COVERED]);
    }

    #[test]
    fn zoom_without_a_monitor_does_not_cover() {
        let window = WindowFacts {
            zoomed: true,
            monitor: None,
            ..app(Rect::new(0, 0, 10, 10), 0)
        };
        assert_eq!(decide_one(window), vec![Reasons::NONE, Reasons::NONE]);
    }

    #[test]
    fn filtered_windows_never_cover() {
        let full = app(Rect::new(0, 0, 1920, 1080), 0);
        let cases = [
            (
                "hidden",
                WindowFacts {
                    visible: false,
                    ..full.clone()
                },
            ),
            (
                "cloaked",
                WindowFacts {
                    cloaked: true,
                    ..full.clone()
                },
            ),
            (
                "minimised",
                WindowFacts {
                    minimized: true,
                    ..full.clone()
                },
            ),
            (
                "auxiliary",
                WindowFacts {
                    auxiliary: true,
                    ..full.clone()
                },
            ),
            (
                "transparent",
                WindowFacts {
                    transparent: true,
                    ..full.clone()
                },
            ),
            (
                "untitled",
                WindowFacts {
                    titled: false,
                    ..full.clone()
                },
            ),
            (
                "shell",
                WindowFacts {
                    shell: true,
                    ..full.clone()
                },
            ),
            (
                "host",
                WindowFacts {
                    pid: HOST,
                    ..full.clone()
                },
            ),
            (
                "zoomed but cloaked",
                WindowFacts {
                    zoomed: true,
                    cloaked: true,
                    ..full.clone()
                },
            ),
        ];
        for (name, window) in cases {
            assert!(!qualifies(&window, HOST), "{name}");
            assert_eq!(decide_one(window)[0], Reasons::NONE, "{name}");
        }
        assert!(qualifies(&full, HOST));
    }

    #[test]
    fn a_fullscreen_app_marks_the_foreground_monitor() {
        let session = SessionFacts {
            fullscreen: Fullscreen::App,
            foreground_monitor: Some(1),
            ..SessionFacts::default()
        };
        let reasons = decide(&monitors(), &[], &session, HOST);
        assert_eq!(reasons, vec![Reasons::NONE, Reasons::FULLSCREEN]);
        assert!(!is_visible(reasons[1]));
    }

    #[test]
    fn a_fullscreen_app_on_an_unknown_monitor_marks_every_monitor() {
        let session = SessionFacts {
            fullscreen: Fullscreen::App,
            ..SessionFacts::default()
        };
        assert_eq!(
            decide(&monitors(), &[], &session, HOST),
            vec![Reasons::FULLSCREEN; 2]
        );
    }

    #[test]
    fn presentation_mode_marks_every_monitor() {
        let session = SessionFacts {
            fullscreen: Fullscreen::Presentation,
            foreground_monitor: Some(0),
            ..SessionFacts::default()
        };
        assert_eq!(
            decide(&monitors(), &[], &session, HOST),
            vec![Reasons::FULLSCREEN; 2]
        );
    }

    #[test]
    fn session_flags_apply_to_every_monitor() {
        let session = SessionFacts {
            locked: true,
            display_on: false,
            on_battery: true,
            battery_saver: true,
            remote: true,
            ..SessionFacts::default()
        };
        let expected = Reasons::LOCKED
            .union(Reasons::DISPLAY_OFF)
            .union(Reasons::ON_BATTERY)
            .union(Reasons::BATTERY_SAVER)
            .union(Reasons::REMOTE_SESSION);
        assert_eq!(decide(&monitors(), &[], &session, HOST), vec![expected; 2]);
    }

    #[test]
    fn informational_reasons_keep_the_wallpaper_visible() {
        assert!(is_visible(
            Reasons::ON_BATTERY
                .union(Reasons::BATTERY_SAVER)
                .union(Reasons::REMOTE_SESSION)
        ));
        assert!(!is_visible(Reasons::LOCKED));
        assert!(!is_visible(Reasons::DISPLAY_OFF));
        assert!(!is_visible(Reasons::COVERED.union(Reasons::ON_BATTERY)));
        assert!(!is_visible(Reasons::FULLSCREEN));
    }

    #[test]
    fn build_assigns_attached_windows_by_overlap() {
        let reasons = vec![Reasons::COVERED, Reasons::NONE];
        let attached = [
            (1, Rect::new(0, 0, 1920, 1080)),
            (2, Rect::new(-1600, 300, 1600, 900)),
            (3, Rect::new(-1600, 0, 3520, 1200)),
            (4, Rect::new(5000, 5000, 10, 10)),
        ];
        let built = build(&monitors(), &reasons, &attached);
        assert_eq!(built.len(), 2);
        assert_eq!(built[0].monitor, "DISPLAY1");
        assert_eq!(built[0].hwnds, vec![1, 3]);
        assert!(!built[0].visible);
        assert_eq!(built[1].hwnds, vec![2, 3]);
        assert!(built[1].visible);
        assert_eq!(built[1].reasons, Reasons::NONE);
    }

    #[test]
    fn edges_touching_do_not_overlap() {
        let built = build(
            &monitors(),
            &[Reasons::NONE; 2],
            &[(9, Rect::new(-10, 0, 10, 300))],
        );
        assert!(built[0].hwnds.is_empty());
    }

    fn entry(monitor: &str, hwnds: Vec<isize>, reasons: Reasons) -> MonitorVisibility {
        MonitorVisibility {
            monitor: monitor.into(),
            hwnds,
            visible: is_visible(reasons),
            reasons,
        }
    }

    #[test]
    fn changes_reports_only_changed_monitors_with_windows() {
        let before = vec![
            entry("DISPLAY1", vec![1], Reasons::NONE),
            entry("DISPLAY2", vec![], Reasons::NONE),
        ];
        assert!(changes(&before, &before).is_empty());

        let covered = vec![
            entry("DISPLAY1", vec![1], Reasons::COVERED),
            entry("DISPLAY2", vec![], Reasons::COVERED),
        ];
        assert_eq!(changes(&before, &covered), vec![covered[0].clone()]);
    }

    #[test]
    fn changes_reports_a_monitor_that_gained_a_window_and_new_monitors() {
        let before = vec![entry("DISPLAY1", vec![], Reasons::COVERED)];
        let after = vec![
            entry("DISPLAY1", vec![5], Reasons::COVERED),
            entry("DISPLAY3", vec![6], Reasons::NONE),
        ];
        assert_eq!(changes(&before, &after), after);
        assert_eq!(changes(&[], &after), after);
    }

    #[test]
    fn changes_stays_silent_when_the_last_window_leaves() {
        let before = vec![entry("DISPLAY1", vec![5], Reasons::NONE)];
        let after = vec![entry("DISPLAY1", vec![], Reasons::NONE)];
        assert!(changes(&before, &after).is_empty());
    }

    #[test]
    fn covers_handles_empty_areas() {
        assert!(!covers(Rect::new(0, 0, 10, 10), Rect::new(0, 0, 0, 10)));
        assert!(!covers(Rect::new(0, 0, 0, 0), Rect::new(0, 0, 10, 10)));
        assert!(covers(Rect::new(0, 0, 10, 10), Rect::new(0, 0, 10, 10)));
    }
}
