//! Sources: ICCCM 2.0 (`WM_STATE`, `WM_HINTS`, `WM_NORMAL_HINTS`), EWMH 1.5
//! (`_NET_WM_STRUT_PARTIAL`, `_NET_WORKAREA`), Motif `MwmUtil.h`
//! (`_MOTIF_WM_HINTS`), Xft (`Xft.dpi` in `RESOURCE_MANAGER`).

use crate::Rect;

/// `_MOTIF_WM_HINTS` with only the decorations field set, to none:
/// flags = `MWM_HINTS_DECORATIONS`, functions, decorations = 0, input mode,
/// status.
pub(crate) const MOTIF_UNDECORATED: [u32; 5] = [2, 0, 0, 0, 0];

pub(crate) const ALL_DESKTOPS: u32 = 0xFFFF_FFFF;

/// Whether a managed window with `_NET_WM_DESKTOP` `desktop` sits on a
/// workspace that is not shown, `_NET_CURRENT_DESKTOP` `current`: a window
/// manager unmaps such a window and keeps `WM_STATE` normal (xfwm4). Not one
/// on every workspace, on the shown one, or under a window manager that
/// names no shown workspace: an unmapped window there was hidden.
pub(crate) fn on_hidden_desktop(desktop: Option<u32>, current: Option<u32>) -> bool {
    match (desktop, current) {
        (Some(d), Some(c)) => d != ALL_DESKTOPS && d != c,
        _ => false,
    }
}

pub(crate) fn motif_undecorated(value: Option<&[u32]>) -> bool {
    matches!(value, Some(v) if v.len() >= 3 && v[0] & 2 != 0 && v[2] == 0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WmState {
    Withdrawn,
    Normal,
    Iconic,
}

/// A missing property means the window is withdrawn (or was never managed).
pub(crate) fn wm_state(value: Option<&[u32]>) -> WmState {
    match value.and_then(|v| v.first()) {
        Some(1) => WmState::Normal,
        Some(3) => WmState::Iconic,
        _ => WmState::Withdrawn,
    }
}

const US_POSITION: u32 = 1;
const US_SIZE: u32 = 2;
const P_POSITION: u32 = 4;
const P_SIZE: u32 = 8;
const P_MIN_SIZE: u32 = 16;
const P_MAX_SIZE: u32 = 32;

/// `WM_NORMAL_HINTS` that ask the window manager to place the window at
/// `rect` exactly: user-specified position and size, the obsolete x/y/w/h
/// fields filled, a minimum size no larger and a maximum size no smaller
/// than the rect. Other fields of the original are kept.
pub(crate) fn placed_normal_hints(original: Option<&[u32]>, rect: Rect) -> Vec<u32> {
    let mut hints = vec![0u32; 18];
    if let Some(original) = original {
        for (slot, value) in hints.iter_mut().zip(original) {
            *slot = *value;
        }
    }
    hints[0] |= US_POSITION | US_SIZE | P_POSITION | P_SIZE;
    hints[1] = rect.x as u32;
    hints[2] = rect.y as u32;
    hints[3] = rect.width as u32;
    hints[4] = rect.height as u32;
    let (width, height) = (rect.width.max(1) as u32, rect.height.max(1) as u32);
    if hints[0] & P_MIN_SIZE != 0 {
        hints[5] = hints[5].min(width);
        hints[6] = hints[6].min(height);
    }
    if hints[0] & P_MAX_SIZE != 0 {
        hints[7] = hints[7].max(width);
        hints[8] = hints[8].max(height);
    }
    hints
}

const INPUT_HINT: u32 = 1;

/// `WM_HINTS` with the input field set to false: the window manager never
/// gives the window the keyboard focus (ICCCM "No Input" once
/// `WM_TAKE_FOCUS` is also gone). Other fields of the original are kept.
pub(crate) fn hints_without_focus(original: Option<&[u32]>) -> Vec<u32> {
    let mut hints = vec![0u32; 9];
    if let Some(original) = original {
        for (slot, value) in hints.iter_mut().zip(original) {
            *slot = *value;
        }
    }
    hints[0] |= INPUT_HINT;
    hints[1] = 0;
    hints
}

pub(crate) fn refuses_focus(hints: Option<&[u32]>) -> bool {
    matches!(hints, Some(h) if h.len() >= 2 && h[0] & INPUT_HINT != 0 && h[1] == 0)
}

pub(crate) fn protocols_without(protocols: &[u32], atom: u32) -> Vec<u32> {
    protocols.iter().copied().filter(|p| *p != atom).collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Edge {
    Left,
    Right,
    Top,
    Bottom,
}

/// `_NET_WM_STRUT_PARTIAL` has 12 values, `_NET_WM_STRUT` 4 (the whole edge).
/// The values come from any client: every size and range is clamped to the
/// screen, so nothing overflows and every rect lies on the screen.
pub(crate) fn strut_rects(value: &[u32], screen: (i32, i32)) -> Vec<(Edge, Rect)> {
    let (width, height) = (i64::from(screen.0.max(0)), i64::from(screen.1.max(0)));
    if value.len() < 4 || width == 0 || height == 0 {
        return Vec::new();
    }
    // Start and end (inclusive) along each edge: left, right, top, bottom.
    let along = [height, height, width, width];
    let range = |edge: usize| -> (i64, i64) {
        let last = along[edge] - 1;
        if value.len() >= 12 {
            let start = i64::from(value[4 + 2 * edge]).min(last);
            let end = i64::from(value[5 + 2 * edge]).min(last);
            (start, end)
        } else {
            (0, last)
        }
    };
    // Thickness, at most the screen across that edge.
    let across = [width, width, height, height];
    let size = |edge: usize| i64::from(value[edge]).min(across[edge]);
    let fit = |v: i64| v.clamp(0, i64::from(i32::MAX)) as i32;
    let mut rects = Vec::new();
    for (edge, kind) in [Edge::Left, Edge::Right, Edge::Top, Edge::Bottom]
        .into_iter()
        .enumerate()
    {
        let thickness = size(edge);
        let (start, end) = range(edge);
        let span = end - start + 1;
        if thickness <= 0 || span <= 0 {
            continue;
        }
        let rect = match kind {
            Edge::Left => Rect::new(0, fit(start), fit(thickness), fit(span)),
            Edge::Right => Rect::new(
                fit(width - thickness),
                fit(start),
                fit(thickness),
                fit(span),
            ),
            Edge::Top => Rect::new(fit(start), 0, fit(span), fit(thickness)),
            Edge::Bottom => Rect::new(
                fit(start),
                fit(height - thickness),
                fit(span),
                fit(thickness),
            ),
        };
        rects.push((kind, rect));
    }
    rects
}

/// Intersected with `_NET_WORKAREA` when that leaves something.
pub(crate) fn work_area(monitor: Rect, struts: &[(Edge, Rect)], workarea: Option<Rect>) -> Rect {
    let (mut left, mut top, mut right, mut bottom) =
        (monitor.x, monitor.y, monitor.right(), monitor.bottom());
    for (edge, strut) in struts {
        let Some(overlap) = crate::geometry::intersection(monitor, *strut) else {
            continue;
        };
        match edge {
            Edge::Left => left = left.max(overlap.right()),
            Edge::Right => right = right.min(overlap.x),
            Edge::Top => top = top.max(overlap.bottom()),
            Edge::Bottom => bottom = bottom.min(overlap.y),
        }
    }
    let area = if right > left && bottom > top {
        Rect::new(left, top, right - left, bottom - top)
    } else {
        monitor
    };
    workarea
        .and_then(|w| crate::geometry::intersection(area, w))
        .unwrap_or(area)
}

/// The `_NET_WORKAREA` entry of the current desktop (four values per
/// desktop: x, y, width, height).
pub(crate) fn workarea(value: &[u32], current_desktop: u32) -> Option<Rect> {
    let chunk = value.chunks_exact(4).nth(current_desktop as usize)?;
    let rect = Rect::new(
        chunk[0] as i32,
        chunk[1] as i32,
        chunk[2] as i32,
        chunk[3] as i32,
    );
    (rect.width > 0 && rect.height > 0).then_some(rect)
}

pub(crate) fn xft_dpi(resources: &str) -> Option<u32> {
    resources.lines().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        if key.trim() != "Xft.dpi" {
            return None;
        }
        let dpi: f32 = value.trim().parse().ok()?;
        (dpi > 0.0 && dpi < 10_000.0).then(|| dpi.round() as u32)
    })
}

pub(crate) fn wm_class(bytes: &[u8]) -> (String, String) {
    let mut parts = bytes
        .split(|b| *b == 0)
        .map(|part| String::from_utf8_lossy(part).into_owned());
    let instance = parts.next().unwrap_or_default();
    let class = parts.next().unwrap_or_default();
    (instance, class)
}

/// Frame extents above this are not a frame: X geometry is 16-bit, so no
/// real border is wider than this.
const MAX_EXTENT: u32 = u16::MAX as u32;

/// `_NET_FRAME_EXTENTS` is left, right, top, bottom. The extents come from any
/// client: each is clamped to 65535 and the sums saturate, so nothing
/// overflows.
pub(crate) fn frame_rect(client: Rect, extents: Option<&[u32]>) -> Rect {
    match extents {
        Some(e) if e.len() >= 4 => {
            let extent = |i: usize| e[i].min(MAX_EXTENT) as i32;
            let (l, r, t, b) = (extent(0), extent(1), extent(2), extent(3));
            Rect::new(
                client.x.saturating_sub(l),
                client.y.saturating_sub(t),
                client.width.saturating_add(l).saturating_add(r),
                client.height.saturating_add(t).saturating_add(b),
            )
        }
        _ => client,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn motif_hints_read_the_decorations_field() {
        assert!(motif_undecorated(Some(&MOTIF_UNDECORATED)));
        assert!(!motif_undecorated(Some(&[2, 0, 1, 0, 0])));
        assert!(!motif_undecorated(Some(&[1, 0, 0, 0, 0])));
        assert!(!motif_undecorated(None));
    }

    #[test]
    fn only_another_workspace_than_the_shown_one_is_hidden() {
        assert!(on_hidden_desktop(Some(1), Some(0)));
        assert!(!on_hidden_desktop(Some(0), Some(0)));
        assert!(!on_hidden_desktop(Some(ALL_DESKTOPS), Some(0)));
        assert!(!on_hidden_desktop(Some(1), None));
        assert!(!on_hidden_desktop(None, Some(0)));
    }

    #[test]
    fn wm_state_decodes_icccm_values() {
        assert_eq!(wm_state(Some(&[1, 0])), WmState::Normal);
        assert_eq!(wm_state(Some(&[3, 0])), WmState::Iconic);
        assert_eq!(wm_state(Some(&[0, 0])), WmState::Withdrawn);
        assert_eq!(wm_state(None), WmState::Withdrawn);
    }

    #[test]
    fn placed_hints_keep_other_fields_and_fit_the_size_limits() {
        let mut original = vec![0u32; 18];
        original[0] = P_MIN_SIZE | P_MAX_SIZE | 64; // 64: resize increments
        original[5] = 800;
        original[6] = 600;
        original[7] = 1000;
        original[8] = 700;
        original[9] = 5;
        let hints = placed_normal_hints(Some(&original), Rect::new(1920, -5, 1920, 1080));
        assert_eq!(hints.len(), 18);
        assert_eq!(
            hints[0],
            P_MIN_SIZE | P_MAX_SIZE | 64 | US_POSITION | US_SIZE | P_POSITION | P_SIZE
        );
        assert_eq!(&hints[1..5], &[1920, (-5i32) as u32, 1920, 1080]);
        assert_eq!(&hints[5..9], &[800, 600, 1920, 1080]);
        assert_eq!(hints[9], 5);

        let small = placed_normal_hints(Some(&original), Rect::new(0, 0, 640, 480));
        assert_eq!(&small[5..9], &[640, 480, 1000, 700]);

        let none = placed_normal_hints(None, Rect::new(1, 2, 3, 4));
        assert_eq!(none[0], US_POSITION | US_SIZE | P_POSITION | P_SIZE);
        assert_eq!(&none[1..5], &[1, 2, 3, 4]);
    }

    #[test]
    fn focus_hints_set_input_false_and_keep_the_rest() {
        let hints = hints_without_focus(Some(&[4 | 1, 1, 0, 7]));
        assert_eq!(&hints[..4], &[5, 0, 0, 7]);
        assert_eq!(hints.len(), 9);
        assert!(refuses_focus(Some(&hints)));
        assert!(!refuses_focus(Some(&[1, 1])));
        assert!(!refuses_focus(Some(&[0, 0])));
        assert!(!refuses_focus(None));
        assert_eq!(protocols_without(&[10, 11, 12], 11), vec![10, 12]);
    }

    #[test]
    fn struts_become_rects_along_their_edges() {
        // A 30 px top panel spanning the left monitor of a 3840x1080 screen.
        let partial = [0, 0, 30, 0, 0, 0, 0, 0, 0, 1919, 0, 0];
        assert_eq!(
            strut_rects(&partial, (3840, 1080)),
            vec![(Edge::Top, Rect::new(0, 0, 1920, 30))]
        );
        assert_eq!(
            strut_rects(&[0, 40, 0, 0], (3840, 1080)),
            vec![(Edge::Right, Rect::new(3800, 0, 40, 1080))]
        );
        assert_eq!(
            strut_rects(&[0, 0, 0, 24], (1920, 1080)),
            vec![(Edge::Bottom, Rect::new(0, 1056, 1920, 24))]
        );
        assert!(strut_rects(&[1, 2], (100, 100)).is_empty());
    }

    #[test]
    fn extreme_struts_are_clamped_to_the_screen() {
        let screen = (3840, 1080);
        let on_screen = |r: &Rect| {
            r.x >= 0
                && r.y >= 0
                && r.width > 0
                && r.height > 0
                && r.right() <= 3840
                && r.bottom() <= 1080
        };
        // Every value at its maximum: whole edges, no panic, on the screen.
        let max = [u32::MAX; 12];
        let rects = strut_rects(&max, screen);
        assert_eq!(rects.len(), 4);
        assert!(rects.iter().all(|(_, r)| on_screen(r)), "{rects:?}");
        assert_eq!(rects[0], (Edge::Left, Rect::new(0, 1079, 3840, 1)));
        // A start past the end and an end before the start: nothing.
        let backwards = [10, 0, 0, 0, u32::MAX, 0, 0, 0, 0, 0, 0, 0];
        assert!(strut_rects(&backwards, screen).is_empty());
        // Ranges reaching to the last pixel, an i32::MIN look-alike start.
        let wide = [0, 0, 30, 0, 0, 0, 0, 0, 0x8000_0000, u32::MAX, 0, 0];
        let rects = strut_rects(&wide, screen);
        assert!(rects.iter().all(|(_, r)| on_screen(r)), "{rects:?}");
        // The legacy form with sizes beyond the screen.
        let legacy = strut_rects(&[u32::MAX, u32::MAX, u32::MAX, u32::MAX], screen);
        assert_eq!(legacy.len(), 4);
        assert!(legacy.iter().all(|(_, r)| on_screen(r)), "{legacy:?}");
        assert_eq!(legacy[1], (Edge::Right, Rect::new(0, 0, 3840, 1080)));
        assert!(strut_rects(&max, (0, 0)).is_empty());
    }

    #[test]
    fn work_area_subtracts_only_struts_on_that_monitor() {
        let left = Rect::new(0, 0, 1920, 1080);
        let right = Rect::new(1920, 0, 1920, 1080);
        let struts = vec![
            (Edge::Top, Rect::new(0, 0, 1920, 30)),
            (Edge::Left, Rect::new(0, 0, 48, 1080)),
        ];
        assert_eq!(
            work_area(left, &struts, None),
            Rect::new(48, 30, 1872, 1050)
        );
        assert_eq!(work_area(right, &struts, None), right);
        let dock = vec![(Edge::Right, Rect::new(3790, 100, 50, 800))];
        assert_eq!(
            work_area(right, &dock, None),
            Rect::new(1920, 0, 1870, 1080)
        );
    }

    #[test]
    fn work_area_is_intersected_with_net_workarea() {
        let monitor = Rect::new(0, 0, 1920, 1080);
        assert_eq!(
            work_area(monitor, &[], Some(Rect::new(0, 30, 3840, 1050))),
            Rect::new(0, 30, 1920, 1050)
        );
        assert_eq!(
            work_area(monitor, &[], Some(Rect::new(2000, 0, 100, 100))),
            monitor
        );
    }

    #[test]
    fn workarea_picks_the_current_desktop() {
        let value = [0, 0, 100, 100, 0, 30, 3840, 1050];
        assert_eq!(workarea(&value, 1), Some(Rect::new(0, 30, 3840, 1050)));
        assert_eq!(workarea(&value, 0), Some(Rect::new(0, 0, 100, 100)));
        assert_eq!(workarea(&value, 2), None);
        assert_eq!(workarea(&[0, 0, 0, 0], 0), None);
    }

    #[test]
    fn xft_dpi_is_read_and_rounded() {
        let resources = "Xcursor.size:\t24\nXft.dpi:\t144\nXft.antialias:\t1\n";
        assert_eq!(xft_dpi(resources), Some(144));
        assert_eq!(xft_dpi("Xft.dpi: 120.6\n"), Some(121));
        assert_eq!(xft_dpi("Xft.antialias: 1\n"), None);
        assert_eq!(xft_dpi("Xft.dpi: none\n"), None);
    }

    #[test]
    fn wm_class_splits_instance_and_class() {
        assert_eq!(
            wm_class(b"xfdesktop\0Xfdesktop\0"),
            ("xfdesktop".to_string(), "Xfdesktop".to_string())
        );
        assert_eq!(wm_class(b""), (String::new(), String::new()));
    }

    #[test]
    fn frame_rect_adds_the_extents() {
        let client = Rect::new(100, 130, 800, 600);
        assert_eq!(
            frame_rect(client, Some(&[2, 2, 28, 2])),
            Rect::new(98, 102, 804, 630)
        );
        assert_eq!(frame_rect(client, None), client);
    }

    #[test]
    fn extreme_frame_extents_never_overflow() {
        let client = Rect::new(100, 130, 800, 600);
        let frame = frame_rect(client, Some(&[u32::MAX; 4]));
        assert_eq!(
            frame,
            Rect::new(100 - 65535, 130 - 65535, 800 + 131_070, 600 + 131_070)
        );
        let edge = Rect::new(i32::MIN + 1, i32::MAX - 1, i32::MAX, i32::MAX);
        let frame = frame_rect(edge, Some(&[0x8000_0000, 0x8000_0000, 7, 7]));
        assert_eq!(frame, Rect::new(i32::MIN, i32::MAX - 8, i32::MAX, i32::MAX));
    }
}
