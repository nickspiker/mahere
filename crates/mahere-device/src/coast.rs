//! The map after a finger lifts, as ferros's deck moves (owner 2026-12-22: "I'd like the map to behave like the deck, momentum and all"; ferros 5e6f0c63 payloads/map gesture.rs `Speed` and `Ghost`, main.rs `plane_follow`): a finger that lifts goes on from where it left at the speed it had, slowed by a constant friction toward the speed of the fingers still down (toward rest with none), and the map follows the fingers down and the ones going on alike.
//! In seconds and pixels, so a frame's length is nothing here.

/// The friction on a fling, pixels a second each second: the deck's pixel a frame each frame at the 60 frames a second its motions were tuned at (60 · 60), so a fling of v pixels a second goes v² / 7200 pixels and stops dead.
pub const FRICTION: f64 = 3600.;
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

/// A finger that lifted from the map, going on (the deck's rule, ferros 5e6f0c63 gesture.rs `Ghost`; owner 2026-12-22: "the finger motion continues and subtracts one pixel per frame from the velocity (or adds, if it's negative)"; "if the first finger is moving at ten ... and the other is at fifteen, it goes 14,13,12,11,10,10,10,10 upon second finger up"; of the deck with it, "it's perfect"): where it is on the glass and how fast it goes, pixels and pixels a second.
/// The map follows it with the fingers still down as if it were one of them ([`fit`]), so the move, the zoom and the turn they were making together carry on and die away together; with none down it is the fling.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Ghost {
    pub x: f64,
    pub y: f64,
    pub vx: f64,
    pub vy: f64,
}

impl Ghost {
    /// `dt` seconds on: its speed brought toward (`ax`, `ay`), the speed of the fingers still down (nought with none), by [`FRICTION`], and moved as that slowing carries it (the friction's own integral, so the same reach however the frames fall). Whether it still goes its own way: false once it goes as they do, when it is one finger with them and no more use.
    pub fn step(&mut self, ax: f64, ay: f64, dt: f64) -> bool {
        let (dx, dy) = (self.vx - ax, self.vy - ay);
        let m = dx.hypot(dy);
        let cut = FRICTION * dt;
        // WHY: friction ends at the fingers' own speed; past it the ghost would be pushed the other way and never settle.
        // PROOF: at 630 against 600 with a step's friction of 60, the step without this leaves it at 570, then 630 again, for good.
        let own = m > cut;
        // What it goes over the fingers' own travel: its speed over theirs falling by the friction for `t` seconds, the whole step or until it is theirs.
        if m > 0. {
            let t = if own { dt } else { m / FRICTION };
            let over = (m * t - 0.5 * FRICTION * t * t) / m;
            self.x += dx * over;
            self.y += dy * over;
        }
        self.x += ax * dt;
        self.y += ay * dt;
        (self.vx, self.vy) = if own { (ax + dx * (m - cut) / m, ay + dy * (m - cut) / m) } else { (ax, ay) };
        own
    }
}

/// The best-fit move, zoom and turn that takes the points `before` to `after` (the same point at the same place in both; fingers down and ghosts alike), as the deck's `fit`: the centroid before and after, the points' mean distance from it after over before, and the turn in radians (the way the screen's y runs: a positive turn takes the x axis toward the y axis).
/// None while the points stand within [`CLOSE`] pixels of their centroid either time, where their spread says nothing of a zoom or a turn; fewer than two points have no fit.
pub fn fit(before: &[(f64, f64)], after: &[(f64, f64)]) -> Option<((f64, f64), (f64, f64), f64, f64)> {
    let n = before.len() as f64;
    let mid = |ps: &[(f64, f64)]| {
        let s = ps.iter().fold((0., 0.), |s, p| (s.0 + p.0, s.1 + p.1));
        (s.0 / n, s.1 / n)
    };
    let (c0, c1) = (mid(before), mid(after));
    let (mut far0, mut far1, mut dot, mut cross) = (0., 0., 0., 0.);
    for (p, q) in before.iter().zip(after) {
        let (a, b) = ((p.0 - c0.0, p.1 - c0.1), (q.0 - c1.0, q.1 - c1.1));
        far0 += a.0.hypot(a.1);
        far1 += b.0.hypot(b.1);
        dot += a.0 * b.0 + a.1 * b.1;
        cross += a.0 * b.1 - a.1 * b.0;
    }
    // WHY: the ratio divides by the spread before, and points on one spot have none (0 / 0); PROOF: the deck holds the plane the same way under eight pixels between two fingers, closer than a hand puts them.
    if before.len() < 2 || far0 <= CLOSE * n || far1 <= CLOSE * n {
        return None;
    }
    Some((c0, c1, far1 / far0, cross.atan2(dot)))
}

/// The mean distance from their centroid under which several points have no spread to zoom or turn by: the deck's eight pixels between two fingers, four from the point between them.
pub const CLOSE: f64 = (1 << 2) as f64;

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
    fn a_ghost_comes_to_the_fingers_speed_by_the_friction_and_stays() {
        // The owner's numbers, a frame of the deck's 60 a second: fifteen pixels a frame toward ten, a pixel a frame each frame.
        let (f, dt) = (60., 1. / 60.);
        let mut g = Ghost { x: 0., y: 0., vx: 15. * f, vy: 0. };
        let mut seen = Vec::new();
        let mut own = Vec::new();
        for _ in 0..8 {
            own.push(g.step(10. * f, 0., dt));
            seen.push((g.vx / f).round() as i64);
        }
        assert_eq!(seen, [14, 13, 12, 11, 10, 10, 10, 10]);
        assert_eq!(own, [true, true, true, true, false, false, false, false]);
        // With none down it is a fling: v² over twice the friction, however the frames fall.
        for dt in [1. / 120., 1. / 60., 1. / 37.] {
            let mut g = Ghost { x: 0., y: 0., vx: 900., vy: -1200. };
            let mut steps = 0;
            while g.step(0., 0., dt) {
                steps += 1;
                assert!(steps < 10_000);
            }
            let reach = 1500. * 1500. / (2. * FRICTION);
            assert!((g.x.hypot(g.y) - reach).abs() < 1e-6, "{} against {reach} at {dt}", g.x.hypot(g.y));
            assert!((g.x / g.y + 0.75).abs() < 1e-9);
        }
    }

    #[test]
    fn points_fit_as_one_move_zoom_and_turn() {
        let a = [(300., 600.), (900., 600.), (600., 1200.)];
        // Moved as one: the centroid's travel, no zoom, no turn.
        let b = a.map(|(x, y)| (x + 33., y - 57.));
        let (c0, c1, k, t) = fit(&a, &b).unwrap();
        assert!((c1.0 - c0.0 - 33.).abs() < 1e-9 && (c1.1 - c0.1 + 57.).abs() < 1e-9);
        assert!((k - 1.).abs() < 1e-12 && t.abs() < 1e-12);
        // Twice as far about the centroid (600, 800), and a quarter turn about it.
        let (_, _, k, t) = fit(&a, &a.map(|(x, y)| (2. * x - 600., 2. * y - 800.))).unwrap();
        assert!((k - 2.).abs() < 1e-12 && t.abs() < 1e-12);
        let (_, _, k, t) = fit(&a, &a.map(|(x, y)| (600. - (y - 800.), 800. + (x - 600.)))).unwrap();
        assert!((k - 1.).abs() < 1e-12 && (t - core::f64::consts::FRAC_PI_2).abs() < 1e-12);
        // One point, and two on a spot: no fit.
        assert!(fit(&[(1., 2.)], &[(3., 4.)]).is_none());
        assert!(fit(&[(10., 10.), (12., 10.)], &[(10., 10.), (300., 10.)]).is_none());
    }
}
