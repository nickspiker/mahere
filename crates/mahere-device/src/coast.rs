//! The map after a finger lifts, as ferros's deck moves (owner 2026-12-22: "I'd like the map to behave like the deck, momentum and all"; ferros payloads/map gesture.rs `Speed`, main.rs `coast` and its slip): the last finger's lift flings the map on at the speed it had, under a constant friction; one finger of several lifting leaves the map what it had over the staying finger's own motion (its travel, zoom and turn), halved away.
//! In seconds and pixels, so a frame's length is nothing here.

/// The friction on a fling, pixels a second each second: the deck's pixel a frame each frame at the 60 frames a second its motions were tuned at (60 · 60), so a fling of v pixels a second goes v² / 7200 pixels and stops dead.
pub const FRICTION: f64 = 3600.;
/// The seconds a slip halves in: the deck's eight shown frames on komodo's 120 a second (a fifteenth), as the nearest power of two.
pub const SLIP_HALF: f64 = 1. / ((1 << 4) as f64);
/// Pixels a second under which a motion is at rest: the deck's sixteenth of a pixel a frame at 120 frames a second (7.5).
pub const REST: f64 = (1 << 3) as f64;
/// The seconds without a report after which a finger has stopped: its lift flings nothing.
pub const STILL: f64 = 1. / ((1 << 4) as f64);

/// The samples a speed is taken over.
const SAMPLES: usize = 1 << 2;

/// How fast something went under the fingers (the map's travel on the glass; a pinch's zoom and turn): each sample its change between two touch reports and the seconds between them.
/// At the lift the fastest and the slowest are dropped and the rest averaged (owner 2026-12-22, of the deck: "sampling the last four frames at 120fps and dropping the fast and slowest, then averaging the middle").
#[derive(Clone, Copy)]
pub struct Speed {
    moves: [(f64, f64, f64); SAMPLES],
}

impl Default for Speed {
    fn default() -> Speed {
        Speed::new()
    }
}

impl Speed {
    pub const fn new() -> Speed {
        Speed { moves: [(0., 0., 0.); SAMPLES] }
    }

    /// A sample: (`a`, `b`) changed in `dt` seconds.
    pub fn push(&mut self, a: f64, b: f64, dt: f64) {
        // WHY: two reports read at one time (or a clock that stepped back) say nothing of a speed, and the change over 0 would be a division by 0.
        // PROOF: a sample kept with no time reads as an infinite speed, and the fling leaves the planet.
        if dt <= 0. {
            return;
        }
        self.moves.rotate_left(1);
        self.moves[SAMPLES - 1] = (a, b, dt);
    }

    /// A second's change: the samples kept, each over its own time, without the fastest and the slowest when three or more are kept, averaged.
    pub fn get(&self) -> (f64, f64) {
        let (mut x, mut y, mut n) = (0., 0., 0u32);
        let (mut fast, mut slow) = ((f64::NEG_INFINITY, 0., 0.), (f64::INFINITY, 0., 0.));
        for m in self.moves {
            // A slot nothing was pushed into.
            if m.2 == 0. {
                continue;
            }
            let (vx, vy) = (m.0 / m.2, m.1 / m.2);
            let v = vx * vx + vy * vy;
            if v > fast.0 {
                fast = (v, vx, vy);
            }
            if v < slow.0 {
                slow = (v, vx, vy);
            }
            x += vx;
            y += vy;
            n += 1;
        }
        if n >= 3 {
            x -= fast.1 + slow.1;
            y -= fast.2 + slow.2;
            n -= 2;
        }
        // WHY: nothing kept since the touch began (a tap), and the division would be by 0.
        if n == 0 {
            return (0., 0.);
        }
        (x / n as f64, y / n as f64)
    }
}

/// A fling: its direction on the glass and its speed, pixels a second.
#[derive(Clone, Copy, Debug)]
pub struct Fling {
    pub ux: f64,
    pub uy: f64,
    pub v: f64,
}

impl Fling {
    /// A fling at (`vx`, `vy`) pixels a second; None under [`REST`].
    pub fn new(vx: f64, vy: f64) -> Option<Fling> {
        let v = vx.hypot(vy);
        (v >= REST).then(|| Fling { ux: vx / v, uy: vy / v, v })
    }

    /// `dt` seconds on: how far the map goes (pixels across and down), and whether the fling is over.
    pub fn step(&mut self, dt: f64) -> (f64, f64, bool) {
        let lost = FRICTION * dt;
        // The friction stops it inside this step: what it had left to go, v² over twice the friction.
        let (d, over) = if self.v <= lost { (self.v * self.v / (2. * FRICTION), true) } else { (self.v * dt - 0.5 * lost * dt, false) };
        self.v -= lost;
        (self.ux * d, self.uy * d, over)
    }
}

/// A slip: what the map still has over the staying finger's own motion once another has lifted, a second: pixels across and down, the zoom's natural logarithm and the turn in radians, both about that finger.
#[derive(Clone, Copy, Debug)]
pub struct Slip {
    pub u: (f64, f64),
    pub zoom: f64,
    pub turn: f64,
}

impl Slip {
    /// `dt` seconds on: each part halved every [`SLIP_HALF`], and what it moved meanwhile (pixels across and down, the zoom's logarithm, the turn): the halving's own integral, so the same motion however the frames fall.
    pub fn step(&mut self, dt: f64) -> (f64, f64, f64, f64) {
        let k = (-dt / SLIP_HALF).exp2();
        let went = SLIP_HALF / core::f64::consts::LN_2 * (1. - k);
        let out = (self.u.0 * went, self.u.1 * went, self.zoom * went, self.turn * went);
        self.u = (self.u.0 * k, self.u.1 * k);
        self.zoom *= k;
        self.turn *= k;
        out
    }

    /// Spent: nothing on the glass moves [`REST`] by it, the zoom and turn taken at `reach` pixels from the finger.
    pub fn spent(&self, reach: f64) -> bool {
        self.u.0 * self.u.0 + self.u.1 * self.u.1 + (self.zoom * self.zoom + self.turn * self.turn) * reach * reach < REST * REST
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_speed_is_the_fingers_own() {
        // 1440 pixels a second read from reports 1/240 s apart and from ones three times as far apart: the same.
        let (mut a, mut b) = (Speed::new(), Speed::new());
        for _ in 0..SAMPLES {
            a.push(0., 6., 1. / 240.);
            b.push(0., 18., 3. / 240.);
        }
        assert!((a.get().1 - 1440.).abs() < 1e-9 && (b.get().1 - 1440.).abs() < 1e-9);
        // One far too fast and one too slow among four: both dropped.
        let mut d = Speed::new();
        d.push(12., 0., 0.01);
        d.push(40., 0., 0.01);
        d.push(12., 0., 0.01);
        d.push(1., 0., 0.01);
        assert!((d.get().0 - 1200.).abs() < 1e-9);
        // Nothing kept, and a sample of no time: no speed.
        assert_eq!(Speed::new().get(), (0., 0.));
        let mut e = Speed::new();
        e.push(5., 5., 0.);
        assert_eq!(e.get(), (0., 0.));
    }

    #[test]
    fn a_fling_goes_its_speed_squared_over_twice_the_friction_however_the_frames_fall() {
        for dt in [1. / 120., 1. / 60., 1. / 37., 0.2] {
            let mut f = Fling::new(900., -1200.).unwrap();
            let (mut x, mut y, mut steps) = (0., 0., 0);
            loop {
                let (dx, dy, over) = f.step(dt);
                (x, y) = (x + dx, y + dy);
                steps += 1;
                if over {
                    break;
                }
                assert!(steps < 10_000);
            }
            let reach = 1500. * 1500. / (2. * FRICTION);
            assert!((x.hypot(y) - reach).abs() < 1e-6, "{} against {reach} at {dt}", x.hypot(y));
            assert!((x / y + 0.75).abs() < 1e-9);
        }
        assert!(Fling::new(3., 4.).is_none());
    }

    #[test]
    fn a_slip_halves_and_adds_up_to_the_same_whatever_the_steps() {
        let total = |dt: f64| {
            let mut s = Slip { u: (800., 0.), zoom: 1., turn: -2. };
            let mut sum = (0., 0., 0., 0.);
            let mut t = 0.;
            while t < 2. {
                let d = s.step(dt);
                sum = (sum.0 + d.0, sum.1 + d.1, sum.2 + d.2, sum.3 + d.3);
                t += dt;
            }
            sum
        };
        let (a, b) = (total(1. / 120.), total(1. / 23.));
        // All of it: the speed times the half life over ln 2.
        let whole = 800. * SLIP_HALF / core::f64::consts::LN_2;
        assert!((a.0 - whole).abs() < 1e-6 && (b.0 - whole).abs() < 1e-6, "{} {} {whole}", a.0, b.0);
        assert!((a.3 - b.3).abs() < 1e-9 && (a.2 - b.2).abs() < 1e-9);
        let mut s = Slip { u: (800., 0.), zoom: 0., turn: 0. };
        s.step(SLIP_HALF);
        assert!((s.u.0 - 400.).abs() < 1e-9);
        assert!(!s.spent(600.));
        assert!(Slip { u: (1., 1.), zoom: 0.001, turn: 0. }.spent(600.));
    }
}
