//! The wheel where one turn is one step and not a distance.
use std::time::{Duration, Instant};

/// What Windows reports for one notch of an ordinary wheel.
const NOTCH: i32 = 120;
/// After this long without a word the fingers have left the touchpad.
const REST: Duration = Duration::from_millis(150);

#[derive(Default)]
pub struct Steps {
    /// Parts of a notch not used yet.
    turned: i32,
    /// The way of the step this swipe has made already.
    done: i32,
    at: Option<Instant>,
    /// The fastest part of this swipe, the slowest one since it began to run out, and how many faster ones came after that.
    peak: i32,
    low: Option<i32>,
    again: u8,
}

impl Steps {
    /// How many steps up, or down if less than 0. Every notch of a wheel is one. What comes in smaller parts (`fine`), as from a
    /// touchpad, goes on after the fingers have left it, so a whole swipe is only one. It is over when it gets faster
    /// again after it has run out by half: nothing but fingers can do that.
    pub fn turn(&mut self, delta: i32, fine: bool, now: Instant) -> i32 {
        let rested = self.at.replace(now).is_none_or(|t| now.saturating_duration_since(t) >= REST);
        if !fine {
            (self.turned, self.done) = (0, 0);
            return delta / NOTCH;
        }
        if rested || self.done == -delta.signum() || self.pushed(delta.abs()) {
            (self.done, self.peak, self.low, self.again) = (0, 0, None, 0);
        }
        if rested || self.turned.signum() == -delta.signum() {
            self.turned = 0;
        }
        if self.done != 0 {
            return 0;
        }
        self.turned += delta;
        if self.turned.abs() < NOTCH {
            return 0;
        }
        self.turned = 0;
        self.done = delta.signum();
        self.done
    }
    /// Whether the fingers are at it again before the last swipe has run out.
    fn pushed(&mut self, by: i32) -> bool {
        self.peak = self.peak.max(by);
        // A single one can be several that arrive together.
        self.again = if self.low.is_some_and(|l| by >= l * 2) { self.again + 1 } else { 0 };
        if by * 2 <= self.peak {
            self.low = Some(self.low.map_or(by, |l| l.min(by)).max(1));
        }
        self.again > 1
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn every_notch_is_a_step() {
        let (mut w, t) = (Steps::default(), Instant::now());
        assert_eq!([-120, -120, 120, 240].map(|d| w.turn(d, false, t)), [-1, -1, 1, 2]);
    }
    #[test]
    fn a_swipe_is_one_step_however_long() {
        let (mut w, t) = (Steps::default(), Instant::now());
        let at = |i: u64| t + Duration::from_millis(i * 10);
        assert_eq!((0..60).map(|i| w.turn(-30, true, at(i))).sum::<i32>(), -1);
        // The other way counts at once, the same way after a rest.
        assert_eq!((60..70).map(|i| w.turn(30, true, at(i))).sum::<i32>(), 1);
        assert_eq!((90..100).map(|i| w.turn(30, true, at(i))).sum::<i32>(), 1);
        // Several parts that arrive as one are no more than the swipe they belong to.
        assert_eq!(w.turn(360, true, at(100)), 0);
    }
    #[test]
    fn a_second_swipe_need_not_wait_for_the_first_to_run_out() {
        let (mut w, t) = (Steps::default(), Instant::now());
        let swipe = [10, 30, 60, 70, 60, 50, 40, 30, 22, 16, 12, 9, 7];
        let mut go = |all: &[i32], from: u64| all.iter().enumerate().map(|(i, d)| w.turn(-d, true, t + Duration::from_millis(from + i as u64 * 10))).sum::<i32>();
        assert_eq!(go(&swipe, 0), -1);
        assert_eq!(go(&swipe, 130), -1);
        assert_eq!(go(&[5, 4, 3, 2, 1, 1, 1], 260), 0);
    }
    #[test]
    fn a_touch_is_not_a_step_yet() {
        let (mut w, t) = (Steps::default(), Instant::now());
        for i in 0..20 {
            assert_eq!(w.turn(40, true, t + REST * i), 0);
        }
    }
}
