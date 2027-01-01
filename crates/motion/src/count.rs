//! How far something is, for the eye: it is heard of in steps, and shown as one even movement.
use crate::Spring;
use std::time::Instant;

/// How it follows while more is to come, and how it runs to the end.
const FOLLOW: Spring = Spring::new(5.0, 1.0);
const FINISH: Spring = Spring::new(9.0, 1.0);

/// Percent that count up. Between two reports it goes on as fast as it has been going, but never far past what is known, so
/// it comes to a stop when nothing arrives any more. It never goes back.
#[derive(Clone, Debug)]
pub struct Count {
    real: f32,
    heard: Instant,
    /// Percent per second.
    speed: f32,
    done: bool,
    shown: f32,
    going: f32,
    at: Instant,
}
impl Count {
    pub fn new(now: Instant) -> Count {
        Count { real: 0.0, heard: now, speed: 0.0, done: false, shown: 0.0, going: 0.0, at: now }
    }
    /// So much is done. That is all there is at 100 only after `finish`.
    pub fn report(&mut self, now: Instant, percent: f32) {
        self.go(now);
        let passed = now.saturating_duration_since(self.heard).as_secs_f32();
        let more = percent - self.real;
        if more > 0.0 && passed > 0.0 {
            let fresh = more / passed;
            self.speed = if self.speed == 0.0 { fresh } else { self.speed + (fresh - self.speed) * 0.35 };
        }
        (self.real, self.heard) = (self.real.max(percent.min(99.0)), now);
    }
    pub fn finish(&mut self, now: Instant) {
        self.go(now);
        self.done = true;
    }
    /// Where it is heading at that moment.
    fn target(&self, now: Instant) -> f32 {
        if self.done {
            return 100.0;
        }
        let passed = now.saturating_duration_since(self.heard).as_secs_f32();
        // Until the next report, and a little longer.
        let ahead = (self.speed * 0.4).clamp(3.0, 10.0);
        // A spring is late by this much behind what moves evenly.
        let late = if self.speed * passed < ahead { self.speed * 2.0 / FOLLOW.omega } else { 0.0 };
        (self.real + (self.speed * passed).min(ahead) + late).min(99.0)
    }
    /// Go on to this moment. What is shown then.
    pub fn go(&mut self, now: Instant) -> f32 {
        let t = now.saturating_duration_since(self.at).as_secs_f32();
        if t > 0.0 {
            let on = if self.done { FINISH } else { FOLLOW };
            let (x, v) = on.sample(self.shown, self.going, self.target(now), t);
            let end = if self.done { 100.0 } else { 99.0 };
            (self.shown, self.going, self.at) = (x.clamp(self.shown, end), v.max(0.0), now);
            if self.done && self.shown > 99.6 {
                (self.shown, self.going) = (100.0, 0.0);
            }
        }
        self.shown
    }
    /// Without any movement: where it really is.
    pub fn jump(&mut self, now: Instant) {
        (self.shown, self.going, self.at) = (if self.done { 100.0 } else { self.real.max(self.shown) }, 0.0, now);
    }
    /// Percent, with everything between two numbers.
    pub fn shown(&self) -> f32 {
        self.shown
    }
    pub fn number(&self) -> u8 {
        self.shown as u8
    }
    /// Percent per second, as it looks.
    pub fn pace(&self) -> f32 {
        self.going
    }
    /// Is there nothing more to come?
    pub fn rests(&self) -> bool {
        self.done && self.shown >= 100.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// What is shown every 10 ms while a report comes every `every` ms, at `speed` percent per second, until `until` ms.
    fn run(c: &mut Count, from: Instant, every: u64, speed: f32, until: u64) -> Vec<f32> {
        (1..=until / 10)
            .map(|i| {
                let (ms, now) = (i * 10, from + Duration::from_millis(i * 10));
                if ms.is_multiple_of(every) {
                    c.report(now, (speed * ms as f32 / 1000.0).floor());
                }
                c.go(now)
            })
            .collect()
    }
    #[test]
    fn steps_become_one_even_movement() {
        for speed in [2.0, 8.0, 25.0] {
            let now = Instant::now();
            let all = run(&mut Count::new(now), now, 250, speed, 3500);
            assert!(all.is_sorted(), "it never goes back");
            let steps: Vec<f32> = all.windows(2).map(|w| w[1] - w[0]).collect();
            assert!(steps.iter().all(|s| *s < speed * 0.01 * 2.5 + 0.02), "{speed}: no jump");
            let end = all.last().unwrap() - speed * 3.5;
            assert!(end.abs() < 4.0, "{speed}: {end} off");
        }
    }
    #[test]
    fn it_stops_when_nothing_arrives_and_goes_on_later() {
        let now = Instant::now();
        let mut c = Count::new(now);
        run(&mut c, now, 250, 10.0, 4000);
        let later = |s| now + Duration::from_secs(s);
        let (a, b) = (c.go(later(20)), c.go(later(60)));
        assert!(a < 46.0 && b - a < 0.1, "{a} {b}");
        c.report(later(60), 50.0);
        assert!(c.go(later(62)) > 49.0);
    }
    #[test]
    fn the_end_is_reached_soon_and_only_when_it_is_the_end() {
        let now = Instant::now();
        let at = |ms| now + Duration::from_millis(ms);
        let mut c = Count::new(now);
        c.report(at(100), 100.0);
        assert!(c.go(at(60_000)) <= 99.0 && !c.rests());
        // One so small that nothing was heard of it before.
        let mut c = Count::new(now);
        c.finish(at(50));
        assert!((1..120).map(|i| c.go(at(50 + i * 10))).is_sorted());
        assert!(c.rests() && c.number() == 100);
        let mut c = Count::new(now);
        c.report(at(100), 40.0);
        c.jump(at(100));
        assert_eq!(c.number(), 40);
    }
}
