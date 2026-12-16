//! Scroll deltas of an `NSEvent` to wheel units: 120 per notch, positive `y`
//! away from the user (content scrolls toward its top), positive `x` to the
//! right, as [`crate::InputEvent::Wheel`] defines them.
//!
//! - A device without precise deltas (a mouse wheel) reports lines: one line
//!   is one notch, 120 units.
//! - A device with precise deltas (a trackpad, a Magic Mouse) reports points:
//!   [`UNITS_PER_POINT`] keeps the distance a browser scrolls, which on
//!   Windows is about 100 pixels for 120 units.
//! - Fractions are carried to the next event, so a slow trackpad pan of many
//!   sub-unit deltas still scrolls.
//!
//! From Apple's documentation and Chromium's Mac wheel code: `scrollingDeltaY`
//! is positive when the content should move down (the view toward the top),
//! after the user's natural-scrolling choice is applied, so it maps to a
//! positive `y` unchanged; `scrollingDeltaX` is positive when the view should
//! move left, so it is negated.

pub(crate) const UNITS_PER_LINE: f64 = 120.0;

pub(crate) const UNITS_PER_POINT: f64 = 1.2;

#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub(crate) struct Wheel {
    rest_x: f64,
    rest_y: f64,
}

impl Wheel {
    pub(crate) fn feed(&mut self, delta_x: f64, delta_y: f64, precise: bool) -> (i32, i32) {
        let factor = if precise {
            UNITS_PER_POINT
        } else {
            UNITS_PER_LINE
        };
        let x = take(&mut self.rest_x, -delta_x * factor);
        let y = take(&mut self.rest_y, delta_y * factor);
        (x, y)
    }

    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }
}

fn take(rest: &mut f64, units: f64) -> i32 {
    if !units.is_finite() {
        return 0;
    }
    // A change of direction drops a fraction left from the other way.
    if units != 0.0 && rest.signum() != units.signum() {
        *rest = 0.0;
    }
    let total = *rest + units;
    // A sum that should be whole may land a hair below it (0.4 + 0.6).
    let whole = (total + total.signum() * 1e-9).trunc();
    *rest = total - whole;
    whole.clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wheel_notch_is_120_units() {
        let mut wheel = Wheel::default();
        assert_eq!(wheel.feed(0.0, 1.0, false), (0, 120));
        assert_eq!(wheel.feed(0.0, -1.0, false), (0, -120));
        assert_eq!(wheel.feed(0.0, 2.5, false), (0, 300));
    }

    #[test]
    fn horizontal_deltas_are_negated() {
        let mut wheel = Wheel::default();
        assert_eq!(wheel.feed(1.0, 0.0, false), (-120, 0));
        assert_eq!(wheel.feed(-1.0, 0.0, false), (120, 0));
    }

    #[test]
    fn precise_points_keep_the_distance() {
        let mut wheel = Wheel::default();
        assert_eq!(wheel.feed(0.0, 100.0, true), (0, 120));
        assert_eq!(wheel.feed(-10.0, -10.0, true), (12, -12));
    }

    #[test]
    fn small_deltas_accumulate_instead_of_rounding_away() {
        let mut wheel = Wheel::default();
        let mut total = 0;
        for _ in 0..10 {
            total += wheel.feed(0.0, 0.5, true).1;
        }
        assert_eq!(total, 6);
    }

    #[test]
    fn a_change_of_direction_drops_the_old_fraction() {
        let mut wheel = Wheel::default();
        assert_eq!(wheel.feed(0.0, 0.5, true), (0, 0)); // rest 0.6
        assert_eq!(wheel.feed(0.0, -0.5, true), (0, 0)); // rest -0.6, not 0
        assert_eq!(wheel.feed(0.0, -0.5, true), (0, -1));
        wheel.reset();
        assert_eq!(wheel, Wheel::default());
    }

    #[test]
    fn bad_values_scroll_nothing() {
        let mut wheel = Wheel::default();
        assert_eq!(wheel.feed(f64::NAN, f64::INFINITY, true), (0, 0));
        assert_eq!(wheel.feed(0.0, 1e300, false).1, i32::MAX);
    }
}
