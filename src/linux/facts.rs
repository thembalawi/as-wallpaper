//! X11 has no session-wide "fullscreen app" state like Windows: a window
//! carries `_NET_WM_STATE_FULLSCREEN` itself, so each monitor holding a
//! visible fullscreen window is marked [`Reasons::FULLSCREEN`], and only that
//! monitor.

use crate::visibility::{self, MonitorArea, SessionFacts, WindowFacts};
use crate::{Reasons, Rect};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Kind {
    /// `NORMAL`, `DIALOG`, or no type (EWMH: treat as normal).
    #[default]
    App,
    /// `DESKTOP` or `DOCK`: part of the desktop shell.
    Shell,
    /// Menus, tooltips, toolbars, utilities, splash screens, notifications.
    Auxiliary,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct XWindow {
    pub kind: Kind,
    pub rect: Rect,
    pub viewable: bool,
    /// `_NET_WM_STATE_HIDDEN` or ICCCM iconic.
    pub minimized: bool,
    pub maximized_vert: bool,
    pub maximized_horz: bool,
    pub fullscreen: bool,
    pub on_current_desktop: bool,
    pub opacity: Option<u32>,
    pub pid: u32,
}

/// Below this `_NET_WM_WINDOW_OPACITY` a window is see-through (95%).
const OPAQUE_FROM: u32 = 0xF333_3333;

pub(crate) fn on_current_desktop(desktop: Option<u32>, current: Option<u32>) -> bool {
    match (desktop, current) {
        (None, _) | (_, None) => true,
        (Some(crate::linux::props::ALL_DESKTOPS), _) => true,
        (Some(d), Some(c)) => d == c,
    }
}

fn monitor_of(monitors: &[MonitorArea], rect: Rect) -> Option<usize> {
    monitors
        .iter()
        .enumerate()
        .map(|(i, m)| {
            let overlap = crate::geometry::intersection(m.rect, rect)
                .map(crate::geometry::area)
                .unwrap_or(0);
            (i, overlap)
        })
        .filter(|(_, overlap)| *overlap > 0)
        .max_by_key(|(_, overlap)| *overlap)
        .map(|(i, _)| i)
}

pub(crate) fn to_facts(window: &XWindow, monitors: &[MonitorArea]) -> WindowFacts {
    WindowFacts {
        rect: window.rect,
        zoomed: window.maximized_vert && window.maximized_horz,
        minimized: window.minimized,
        visible: window.viewable,
        cloaked: !window.on_current_desktop,
        auxiliary: window.kind == Kind::Auxiliary,
        transparent: window.opacity.is_some_and(|o| o < OPAQUE_FROM),
        titled: window.kind == Kind::App,
        shell: window.kind == Kind::Shell,
        pid: window.pid,
        monitor: monitor_of(monitors, window.rect),
    }
}

pub(crate) fn decide(
    monitors: &[MonitorArea],
    windows: &[XWindow],
    session: &SessionFacts,
    host_pid: u32,
) -> Vec<Reasons> {
    let facts: Vec<WindowFacts> = windows.iter().map(|w| to_facts(w, monitors)).collect();
    let mut reasons = visibility::decide(monitors, &facts, session, host_pid);
    for (window, fact) in windows.iter().zip(&facts) {
        if !window.fullscreen || !visibility::qualifies(fact, host_pid) {
            continue;
        }
        if let Some(index) = fact.monitor {
            reasons[index] = reasons[index].union(Reasons::FULLSCREEN);
        }
    }
    reasons
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct PowerSupply {
    pub kind: String,
    pub status: String,
    pub online: Option<bool>,
    /// The `scope` file: `Device` for a peripheral's battery (mouse,
    /// headset), which says nothing about the computer.
    pub scope: String,
}

/// True when the computer runs on battery: a system battery discharges, or
/// mains supplies exist and none is online while a system battery exists.
pub(crate) fn on_battery(supplies: &[PowerSupply]) -> bool {
    let batteries: Vec<&PowerSupply> = supplies
        .iter()
        .filter(|s| s.kind == "Battery" && s.scope != "Device")
        .collect();
    if batteries.is_empty() {
        return false;
    }
    if batteries.iter().any(|b| b.status == "Discharging") {
        return true;
    }
    let mains: Vec<&PowerSupply> = supplies.iter().filter(|s| s.kind == "Mains").collect();
    !mains.is_empty() && mains.iter().all(|m| m.online == Some(false))
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOST: u32 = 42;

    fn monitors() -> Vec<MonitorArea> {
        vec![
            MonitorArea {
                device: "L".into(),
                rect: Rect::new(0, 0, 1920, 1080),
                work_area: Rect::new(0, 0, 1920, 1080),
            },
            MonitorArea {
                device: "R".into(),
                rect: Rect::new(1920, 0, 1920, 1080),
                work_area: Rect::new(1920, 30, 1920, 1050),
            },
        ]
    }

    fn app(rect: Rect) -> XWindow {
        XWindow {
            rect,
            viewable: true,
            on_current_desktop: true,
            pid: 7,
            ..XWindow::default()
        }
    }

    #[test]
    fn facts_carry_the_ewmh_meaning() {
        let mut window = app(Rect::new(1920, 0, 1920, 1080));
        window.maximized_vert = true;
        window.maximized_horz = true;
        let facts = to_facts(&window, &monitors());
        assert!(facts.zoomed && facts.visible && facts.titled);
        assert!(!facts.shell && !facts.auxiliary && !facts.cloaked);
        assert_eq!(facts.monitor, Some(1));

        let shell = to_facts(
            &XWindow {
                kind: Kind::Shell,
                ..app(Rect::new(0, 0, 10, 10))
            },
            &monitors(),
        );
        assert!(shell.shell && !shell.titled);

        let half_vert = XWindow {
            maximized_vert: true,
            ..app(Rect::new(0, 0, 10, 10))
        };
        assert!(!to_facts(&half_vert, &monitors()).zoomed);

        let faded = XWindow {
            opacity: Some(0x8000_0000),
            ..app(Rect::new(0, 0, 10, 10))
        };
        assert!(to_facts(&faded, &monitors()).transparent);
        let opaque = XWindow {
            opacity: Some(u32::MAX),
            ..app(Rect::new(0, 0, 10, 10))
        };
        assert!(!to_facts(&opaque, &monitors()).transparent);
        assert_eq!(
            to_facts(&app(Rect::new(-500, 0, 10, 10)), &monitors()).monitor,
            None
        );
    }

    #[test]
    fn workspaces_hide_windows_on_other_desktops() {
        assert!(on_current_desktop(None, Some(1)));
        assert!(on_current_desktop(Some(0xFFFF_FFFF), Some(1)));
        assert!(on_current_desktop(Some(1), Some(1)));
        assert!(!on_current_desktop(Some(0), Some(1)));
        assert!(on_current_desktop(Some(0), None));
    }

    #[test]
    fn fullscreen_marks_only_its_monitor() {
        let mut game = app(Rect::new(1920, 0, 1920, 1080));
        game.fullscreen = true;
        let reasons = decide(&monitors(), &[game], &SessionFacts::default(), HOST);
        assert!(reasons[1].contains(Reasons::FULLSCREEN));
        assert!(reasons[1].contains(Reasons::COVERED));
        assert_eq!(reasons[0], Reasons::NONE);
    }

    #[test]
    fn a_maximised_window_covers_only_its_monitor() {
        let mut editor = app(Rect::new(1920, 30, 1920, 1050));
        editor.maximized_vert = true;
        editor.maximized_horz = true;
        let reasons = decide(&monitors(), &[editor], &SessionFacts::default(), HOST);
        assert_eq!(reasons, vec![Reasons::NONE, Reasons::COVERED]);
    }

    #[test]
    fn hidden_host_and_shell_windows_never_count() {
        let mut minimised = app(Rect::new(0, 0, 1920, 1080));
        minimised.fullscreen = true;
        minimised.minimized = true;
        let mut own = app(Rect::new(0, 0, 1920, 1080));
        own.fullscreen = true;
        own.pid = HOST;
        let mut elsewhere = app(Rect::new(0, 0, 1920, 1080));
        elsewhere.on_current_desktop = false;
        elsewhere.fullscreen = true;
        let desktop = XWindow {
            kind: Kind::Shell,
            ..app(Rect::new(0, 0, 3840, 1080))
        };
        let reasons = decide(
            &monitors(),
            &[minimised, own, elsewhere, desktop],
            &SessionFacts::default(),
            HOST,
        );
        assert_eq!(reasons, vec![Reasons::NONE, Reasons::NONE]);
    }

    fn supply(kind: &str, status: &str, online: Option<bool>) -> PowerSupply {
        PowerSupply {
            kind: kind.into(),
            status: status.into(),
            online,
            scope: String::new(),
        }
    }

    #[test]
    fn battery_is_read_from_system_supplies_only() {
        assert!(!on_battery(&[]));
        assert!(!on_battery(&[supply("Mains", "", Some(false))]));
        assert!(on_battery(&[supply("Battery", "Discharging", None)]));
        assert!(!on_battery(&[
            supply("Battery", "Charging", None),
            supply("Mains", "", Some(true))
        ]));
        assert!(on_battery(&[
            supply("Battery", "Unknown", None),
            supply("Mains", "", Some(false))
        ]));
        let mut mouse = supply("Battery", "Discharging", None);
        mouse.scope = "Device".into();
        assert!(!on_battery(&[mouse, supply("Mains", "", Some(true))]));
    }
}
