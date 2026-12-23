//! Mahere's face on ferros (owner 2026-11-24, choosing from the circle proposal: "search, layers, locate, compass is good"; the scale on the arc, "between 1/2 and 1/4-ish of screen width"; the readout in the bottom cap; the arc pages ferros only; the recording ring; the bloom), in Photon's ferros language (photon src/ui/safe_layout.rs, render.rs draw_title_arc), everything inside the safe circle:
//! - The orb at the circle's top opens the root menu, the pages as names down the circle's axis. Back goes from a page to the root, from the root to the map ("Back is back, the orb is settings", owner 2026-07-04).
//! - Four beads on the arc through the orb, true circles with marks and no words (owner 2026-11-18): search and layers left of it, locate and the compass right.
//! - A page's title turns along the circle under the orb; a swipe brings the next page, following the finger, and on release snaps by half the remaining distance a frame, floored, one page at most (owner 2026-11-18, 2026-11-08).
//! - The scale is a stretch of an arc concentric with the circle, above the helm.
//! - A tap's readout fills the circle's bottom cap.
//! - The tool bead at the circle's foot blooms its tools along two arcs above it: the tap tools nearer, the ink tools beyond.
//! - While a track records, a ring round the orb fills with the hour's minutes, its distance and time under it.
//! Every shape is drawn from its distance to the pixel (a logistic edge, C∞) and composited under what is already painted, as fluor composites; sizes are in Photon's unit, the span over 32 at the app's scale.

use super::*;
use fluor::BlendMode;
use fluor::pixel::Blend;

/// The root menu's pages, in its order, and their names.
const ROOT: [(Page, &str); 8] = [(Page::Layers, "Layers"), (Page::Themes, "Theme"), (Page::Areas, "Areas"), (Page::Tracks, "Tracks"), (Page::Search, "Search"), (Page::Here, "Here"), (Page::Updates, "Updates"), (Page::Device, "Device")];

/// The pages a swipe turns through: the root's but the search, which takes the keyboard and so is opened, never passed through.
const RING: [Page; 7] = [Page::Layers, Page::Themes, Page::Areas, Page::Tracks, Page::Here, Page::Updates, Page::Device];

fn name_of(p: Page) -> &'static str {
    ROOT.iter().find(|(q, _)| *q == p).map_or("", |(_, n)| n)
}

/// What a bead in the bottom cap does.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum CapAct {
    Copy,
    Route,
    Close,
}

/// The circle's state and the places its last layout and paint found.
#[derive(Default)]
pub(crate) struct Round {
    /// The boxes a paint of the circle's screen drew in, one a group of what it drew (the orb, its ring and words, the beads, the tool, the scale or the cap): [`Panel::painted`].
    cuts: Vec<mahere_engine::PixelBox>,
    /// The open page's offset while a swipe turns it, pixels (left negative): the finger's while it is down, the snap's after.
    pub turn: f32,
    /// The page a released turn lands on, relative to the open one: -1, 0 or +1.
    settle: i32,
    /// Where a press on a page's body went down, for a swipe to measure from.
    pub(crate) press: Option<(f32, f32)>,
    /// A press on a page's body waiting for its lift: a tap there when the finger lifts where it went down, nothing when it moved first (owner 2026-11-29: "Once the finger moves, the tap should cancel the menu item or whatever it was on. Only upon release should it trigger and only if it didn't move, otherwise swipe").
    pub(crate) deferred: Option<(f32, f32)>,
    /// A press on a name on the ring, waiting for its lift as [`Self::deferred`] does: where, and the page it turns to.
    ring_tap: Option<(f32, f32, i32)>,
    /// The press became a swipe: the body follows the finger and takes no taps.
    turning: bool,
    /// The tool bead's tools are out.
    pub bloom: bool,
    /// Photon's unit: the span over 32 at the app's scale.
    u: f32,
    /// The beads beside the orb: search, layers, locate, the compass.
    beads: [(f32, f32, f32); 4],
    /// The tool bead at the circle's foot, and its bloom's beads.
    tool: (f32, f32, f32),
    /// Where the last paint drew it: raised above the cap while a readout shows.
    tool_drawn: (f32, f32, f32),
    bloom_beads: Vec<(f32, f32, f32, Pick)>,
    /// The split (owner 2026-11-25: "the top half is the map and the bottom half is the rotating menu and settings circle"): the line at the circle's centre the open pages lie under, the radius of the ring of their names along the circle's foot, and the lowest row of a page's body, over the ring.
    split: f32,
    ring_r: f32,
    body_floor: f32,
    /// The names on the ring a tap goes to: centre, half width, how many pages from the open one.
    ring_hits: Vec<(f32, f32, f32, i32)>,
    /// A list page's scroll in the split's body, how far it can go, and a vertical drag's: whether one is under way and the scroll it began at.
    scroll: f32,
    extent: f32,
    scrolling: bool,
    scroll_from: f32,
    /// The title's height on the arc, the pages' body top, and the lowest row a full-width row keeps its corners inside the circle.
    title_y: f32,
    body_top: f32,
    floor: f32,
    /// A row's side margin.
    margin: f32,
    /// The bottom cap's top while a readout shows, and its beads.
    cap_top: Option<f32>,
    cap_beads: Vec<(f32, f32, f32, CapAct)>,
    /// The tapped place, for the cap's beads.
    cap_at: (f64, f64),
}

/// A smooth cap (Photon safe_layout::soft_cap, ferros WINDOWS.md "Deck's turn"): `z` itself while well under `limit`, bending to `limit` with no kink.
fn soft_cap(z: f32, limit: f32) -> f32 {
    z / (1. + (z / limit).powi(8)).powf(1. / 8.)
}

/// How much of a pixel a shape covers, its centre `d` pixels outside the shape's edge (negative inside): a logistic, half at the edge, about a pixel wide, C∞.
pub(crate) fn cover(d: f32) -> f32 {
    1. / (1. + (4. * d).exp())
}

/// A colour at a fraction of its coverage: its opacity and darkness together, as fluor's layers hold them.
pub(crate) fn part(c: u32, k: f32) -> u32 {
    let b = |s: u32| ((((c >> s) & 0xFF) as f32 * k) as u32) << s;
    b(24) | b(16) | b(8) | b(0)
}

/// A shape under what is painted: `dist` the signed distance from a pixel's centre to its edge, over the box `[x0, y0, x1, y1]` it can reach.
fn shape(canvas: &mut Canvas, bx: [f32; 4], colour: u32, dist: impl Fn(f32, f32) -> f32) {
    let (w, h) = (canvas.width, canvas.height);
    // WHY: a shape near the frame's edge reaches past it (a bead at 400 %, the cap's arc); PROOF: an unclipped box indexes outside the buffer; the cast of a negative bound would wrap.
    let x0 = bx[0].floor().max(0.) as usize;
    let y0 = bx[1].floor().max(0.) as usize;
    let x1 = (bx[2].ceil().max(0.) as usize).min(w);
    let y1 = (bx[3].ceil().max(0.) as usize).min(h);
    canvas.damage.add_bounds(x0, y0, x1, y1);
    for y in y0..y1 {
        for x in x0..x1 {
            let d = dist(x as f32 + 0.5, y as f32 + 0.5);
            // Two pixels out the logistic is under a byte's step, two in it is a byte's whole: nothing to work out either way.
            if d > 2. {
                continue;
            }
            let k = if d < -2. { 1. } else { cover(d) };
            let i = y * w + x;
            canvas.pixels[i] = canvas.pixels[i].under(part(colour, k), BlendMode::Normal);
        }
    }
}

/// The bottom cap's ground: inside `c`, below `top`, row by row, the circle's distance worked out only near its edge on each row (the cap is a third of a million pixels on the Pro; every one of them through the distance was most of a frame).
fn cap_ground(canvas: &mut Canvas, c: SafeCircle, top: f32, colour: u32) {
    let (w, h) = (canvas.width, canvas.height);
    // WHY: the cap's top is laid out from the circle's foot and may sit above the frame's top on a short frame; PROOF: a negative row would wrap in the cast.
    let y0 = (top - 2.).floor().max(0.) as usize;
    // The rows' widest reach, the circle's width and the edge's pixels, for the damage (the left edge past the frame's casts to 0, the cast saturating).
    // WHY the min: the circle is wider than the frame on a phone; PROOF: the damage clears rows of the buffer by it, and a right edge past the frame would run into the next row and past the buffer's end.
    canvas.damage.add_bounds((c.cx - c.r - 3.).floor() as usize, y0, ((c.cx + c.r + 3.).ceil() as usize).min(w), h);
    for y in y0..h {
        let py = y as f32 + 0.5;
        let dy = py - c.cy;
        let inside = c.r * c.r - dy * dy;
        if inside <= 0. {
            continue;
        }
        let half = inside.sqrt();
        let along = cover(top - py);
        // The row's span and a few pixels each side for the edge, on the frame.
        let (lo, hi) = (c.cx - half - 3., c.cx + half + 3.);
        let x0 = lo.floor().max(0.) as usize;
        let x1 = (hi.ceil().max(0.) as usize).min(w);
        for x in x0..x1 {
            let px = x as f32 + 0.5;
            let edge = (px - lo).min(hi - px);
            let k = if edge > 6. { along } else { along.min(cover((px - c.cx).hypot(dy) - c.r)) };
            if k * 256. < 1. {
                continue;
            }
            let i = y * w + x;
            canvas.pixels[i] = canvas.pixels[i].under(part(colour, k), BlendMode::Normal);
        }
    }
}

fn disc(canvas: &mut Canvas, x: f32, y: f32, r: f32, colour: u32) {
    band(canvas, x, y, 0., r, colour);
}

fn ring(canvas: &mut Canvas, x: f32, y: f32, r: f32, half: f32, colour: u32) {
    band(canvas, x, y, r - half, r + half, colour);
}

/// The radii `a` to `b` about `(x, y)` under what is painted (`a` 0: a disc), its edges the logistic across a pixel as [`shape`]'s: each pixel's radius compared squared, its root taken only within two pixels of an edge (the beads' discs and rings were a root a pixel of their boxes, a tenth of the circle's paint, 2026-12-22).
/// A row's whole runs, a pixel in from where the squared test says whole so no rounding moves a pixel across, go under at once ([`Pixel::under_chunk_const`], eight lanes); its hole's inside is passed over; the pixels left take the test (the closed circle's paint 2.1 ms to 1.2 on one desktop core at the Pro's size, the pixels the same, 2026-12-22).
fn band(canvas: &mut Canvas, x: f32, y: f32, a: f32, b: f32, colour: u32) {
    let (w, h) = (canvas.width, canvas.height);
    let o = b + 2.;
    // WHY: as [`shape`]'s: a bead near the frame's edge reaches past it; PROOF: an unclipped box indexes outside the buffer; the cast of a negative bound would wrap.
    let x0 = (x - o).floor().max(0.) as usize;
    let y0 = (y - o).floor().max(0.) as usize;
    let x1 = ((x + o).ceil().max(0.) as usize).min(w);
    let y1 = ((y + o).ceil().max(0.) as usize).min(h);
    canvas.damage.add_bounds(x0, y0, x1, y1);
    let hole = a > 0.;
    // Past two pixels outside either edge nothing is drawn, past two inside it is drawn whole (the logistic under a byte's step either way); the inner edge's limits only where there is a hole.
    let out = (b + 2.) * (b + 2.);
    let in_skip = if a > 2. { (a - 2.) * (a - 2.) } else { -1. };
    let whole_lo = if hole { (a + 2.) * (a + 2.) } else { -1. };
    let whole_hi = if b > 2. { (b - 2.) * (b - 2.) } else { -1. };
    let each = |px: usize, dy: f32| -> Option<f32> {
        let dx = px as f32 + 0.5 - x;
        let q = dx * dx + dy * dy;
        if q >= out || (hole && q <= in_skip) {
            return None;
        }
        if q > whole_lo && q < whole_hi {
            return Some(1.);
        }
        let rho = q.sqrt();
        // The distance to the band: past its outer edge, or (with a hole) inside its inner one.
        let d = if hole { (a - rho).max(rho - b) } else { rho - b };
        if d > 2. {
            return None;
        }
        Some(if d < -2. { 1. } else { cover(d) })
    };
    for py in y0..y1 {
        let dy = py as f32 + 0.5 - y;
        let dy2 = dy * dy;
        // The row's runs by |dx|: whole between `lo` and `hi`, passed over below `skip` (each a pixel inside what the test says).
        let reach = |r2: f32| if r2 > dy2 { (r2 - dy2).sqrt() } else { -1. };
        let hi = reach(whole_hi) - 1.;
        let lo = if hole && whole_lo > dy2 { reach(whole_lo) + 1. } else { -1. };
        let skip = if hole { reach(in_skip) - 1. } else { -1. };
        // Past `far` either side nothing is drawn: the row scanned only within it.
        let far = reach(out) + 1.;
        if far <= 0. {
            continue;
        }
        // WHY the bounds: as the runs' below.
        let xs = ((x - 0.5 - far).ceil().max(x0 as f32) as usize).min(x1);
        let xe = (((x - 0.5 + far).floor() + 1.).max(0.) as usize).min(x1);
        // Left to right in dx: (from, to, whole); one whose from passes its to is none.
        let none = (1., -1., false);
        let runs = if lo < 0. {
            [(-hi, hi, true), none, none]
        } else if hi > lo {
            [(-hi, -lo, true), (-skip, skip, false), (lo, hi, true)]
        } else {
            [(-skip, skip, false), none, none]
        };
        let row = &mut canvas.pixels[py * w..(py + 1) * w];
        let mut px = xs;
        for (l, r, whole) in runs {
            if l > r {
                continue;
            }
            // WHY the bounds: a run's ends come from the circle's own reach and may pass the box at the frame's edge; PROOF: the row's slice ends at the frame, and a run past the box would index past it or draw outside the damage named.
            let s = ((x - 0.5 + l).ceil().max(px as f32) as usize).min(xe);
            let e = (((x - 0.5 + r).floor() + 1.).max(0.) as usize).min(xe);
            if s >= e {
                continue;
            }
            for q in px..s {
                if let Some(k) = each(q, dy) {
                    row[q] = row[q].under(part(colour, k), BlendMode::Normal);
                }
            }
            if whole {
                <u32 as fluor::pixel::Pixel>::under_chunk_const(&mut row[s..e], colour);
            }
            px = e;
        }
        for q in px..xe {
            if let Some(k) = each(q, dy) {
                row[q] = row[q].under(part(colour, k), BlendMode::Normal);
            }
        }
    }
}

/// An ellipse about `c` of radii `rad` under what is painted, over the box `bx`: its distance the normalised radius's past 1, times `u` (as the scale's ground was drawn through [`shape`]), compared squared so the root is taken only within two pixels of its edge (the ground's box is a seventh of a million pixels at the Pro's size, 2026-12-22).
fn ellipse(canvas: &mut Canvas, bx: [f32; 4], c: (f32, f32), rad: (f32, f32), u: f32, colour: u32) {
    let (w, h) = (canvas.width, canvas.height);
    // WHY: as [`shape`]'s: the ground reaches past the frame's edge at a large interface; PROOF: an unclipped box indexes outside the buffer; the cast of a negative bound would wrap.
    let x0 = bx[0].floor().max(0.) as usize;
    let y0 = bx[1].floor().max(0.) as usize;
    let x1 = (bx[2].ceil().max(0.) as usize).min(w);
    let y1 = (bx[3].ceil().max(0.) as usize).min(h);
    canvas.damage.add_bounds(x0, y0, x1, y1);
    // Two pixels either side of the edge, as normalised radii squared: past the outer nothing, inside the inner the whole colour.
    let (outer, inner) = ((1. + 2. / u) * (1. + 2. / u), if u > 2. { (1. - 2. / u) * (1. - 2. / u) } else { -1. });
    let (kx, ky) = (1. / rad.0, 1. / rad.1);
    for py in y0..y1 {
        let dy = (py as f32 + 0.5 - c.1) * ky;
        let dy2 = dy * dy;
        // The row's reach and its whole run in pixels either side of the centre, the run a pixel inside what the test says (as [`band`]'s).
        let reach = |r2: f32| if r2 > dy2 { (r2 - dy2).sqrt() * rad.0 } else { -1. };
        let far = reach(outer) + 1.;
        if far <= 0. {
            continue;
        }
        let whole = reach(inner) - 1.;
        // WHY the bounds: the reach comes from the ellipse's own radii and may pass the box at the frame's edge; PROOF: the row's slice ends at the frame, and a run past the box would index past it or draw outside the damage named.
        let at = |d: f32| (c.0 - 0.5 + d).ceil().max(x0 as f32).min(x1 as f32) as usize;
        let till = |d: f32| ((c.0 - 0.5 + d).floor() + 1.).max(x0 as f32).min(x1 as f32) as usize;
        let (xs, xe) = (at(-far), till(far));
        let (s, e) = if whole > 0. { (at(-whole), till(whole)) } else { (xe, xe) };
        let row = &mut canvas.pixels[py * w..(py + 1) * w];
        let mut edge = |px: usize| {
            let dx = (px as f32 + 0.5 - c.0) * kx;
            let q = dx * dx + dy * dy;
            if q > outer {
                return;
            }
            let k = if q < inner { 1. } else { cover((q.sqrt() - 1.) * u) };
            row[px] = row[px].under(part(colour, k), BlendMode::Normal);
        };
        for px in xs..s.max(xs) {
            edge(px);
        }
        for px in e.max(s).max(xs)..xe {
            edge(px);
        }
        if s < e {
            <u32 as fluor::pixel::Pixel>::under_chunk_const(&mut row[s..e], colour);
        }
    }
}

/// A line with round ends from `a` to `b`, `half` its half width.
fn capsule(canvas: &mut Canvas, a: (f32, f32), b: (f32, f32), half: f32, colour: u32) {
    let o = half + 2.;
    let bx = [a.0.min(b.0) - o, a.1.min(b.1) - o, a.0.max(b.0) + o, a.1.max(b.1) + o];
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len2 = dx * dx + dy * dy;
    shape(canvas, bx, colour, |px, py| {
        let t = if len2 > 0. { (((px - a.0) * dx + (py - a.1) * dy) / len2).clamp(0., 1.) } else { 0. };
        (px - a.0 - dx * t).hypot(py - a.1 - dy * t) - half
    });
}

/// A convex polygon, its corners in either turn: the farthest of its edges' half planes.
fn polygon(canvas: &mut Canvas, pts: &[(f32, f32)], colour: u32) {
    let n = pts.len();
    let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    let (mut cx, mut cy) = (0., 0.);
    for p in pts {
        (x0, y0, x1, y1) = (x0.min(p.0), y0.min(p.1), x1.max(p.0), y1.max(p.1));
        cx += p.0 / n as f32;
        cy += p.1 / n as f32;
    }
    // Each edge's outward normal: the side away from the centroid.
    let edges: Vec<(f32, f32, f32)> = (0..n)
        .map(|i| {
            let (a, b) = (pts[i], pts[(i + 1) % n]);
            let (mut nx, mut ny) = (b.1 - a.1, a.0 - b.0);
            let l = nx.hypot(ny);
            (nx, ny) = (nx / l, ny / l);
            if (cx - a.0) * nx + (cy - a.1) * ny > 0. {
                (nx, ny) = (-nx, -ny);
            }
            (nx, ny, -(a.0 * nx + a.1 * ny))
        })
        .collect();
    shape(canvas, [x0 - 2., y0 - 2., x1 + 2., y1 + 2.], colour, |px, py| edges.iter().map(|&(nx, ny, c)| px * nx + py * ny + c).fold(f32::MIN, f32::max));
}

/// An arc of the circle about `(x, y)` with radius `r`, from the angle `mid - spread` to `mid + spread` (radians, clockwise from up), round ended.
#[allow(clippy::too_many_arguments)]
fn arc(canvas: &mut Canvas, x: f32, y: f32, r: f32, mid: f32, spread: f32, half: f32, colour: u32) {
    let at = |a: f32| (x + r * a.sin(), y - r * a.cos());
    let (e0, e1) = (at(mid - spread), at(mid + spread));
    // The box the arc itself spans (its points every 1/32 of the sweep, a chord's sag apart at most), not the whole circle's: the scale's arc is a sliver of a radius bigger than the frame.
    let o = half + 2. + r * (spread / 32.).powi(2);
    let mut bx = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
    for k in 0..=32 {
        let p = at(mid - spread + 2. * spread * k as f32 / 32.);
        bx = [bx[0].min(p.0 - o), bx[1].min(p.1 - o), bx[2].max(p.0 + o), bx[3].max(p.1 + o)];
    }
    shape(canvas, bx, colour, |px, py| {
        let a = (px - x).atan2(y - py);
        let off = (a - mid + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI;
        if off.abs() <= spread {
            ((px - x).hypot(py - y) - r).abs() - half
        } else {
            (px - e0.0).hypot(py - e0.1).min((px - e1.0).hypot(py - e1.1)) - half
        }
    });
}

/// What a bead shows.
#[derive(Clone, Copy)]
enum Mark {
    Search,
    Layers,
    Locate,
    /// The compass: the map's bearing, radians.
    Compass(f32),
    Tool(Pick),
    Cap(CapAct),
}

/// A bead's mark, drawn in `ink` inside a bead of radius `r` at `(x, y)`; the pen's colour for its own bead.
fn mark(canvas: &mut Canvas, text: &mut TextRenderer, m: Mark, x: f32, y: f32, r: f32, ink: u32, pen: u32) {
    let s = r * 0.5;
    let t = (r * 0.075).max(1.);
    match m {
        Mark::Search | Mark::Tool(Pick::Search) => {
            ring(canvas, x - s * 0.2, y - s * 0.2, s * 0.55, t, ink);
            capsule(canvas, (x + s * 0.2, y + s * 0.2), (x + s * 0.75, y + s * 0.75), t * 1.3, ink);
        }
        Mark::Layers => {
            // Two sheets: the top one whole, the edge of the one under it.
            let (hw, hh) = (s * 0.85, s * 0.42);
            let top = y - s * 0.25;
            for (a, b) in [((x - hw, top), (x, top - hh)), ((x, top - hh), (x + hw, top)), ((x + hw, top), (x, top + hh)), ((x, top + hh), (x - hw, top))] {
                capsule(canvas, a, b, t, ink);
            }
            let low = top + s * 0.55;
            capsule(canvas, (x - hw, low), (x, low + hh), t, ink);
            capsule(canvas, (x, low + hh), (x + hw, low), t, ink);
        }
        Mark::Locate => {
            disc(canvas, x, y, t * 1.6, ink);
            ring(canvas, x, y, s * 0.55, t, ink);
            for (dx, dy) in [(1., 0.), (-1., 0.), (0., 1.), (0., -1.)] {
                capsule(canvas, (x + dx * s * 0.7, y + dy * s * 0.7), (x + dx * s * 1.05, y + dy * s * 1.05), t, ink);
            }
        }
        Mark::Compass(b) => {
            // North on the screen is (-sin B, -cos B): its half of the needle in the north colour.
            let (nx, ny) = (-b.sin(), -b.cos());
            let (px, py) = (-ny, nx);
            let (tip, base) = (s * 1.25, s * 0.32);
            polygon(canvas, &[(x + nx * tip, y + ny * tip), (x + px * base, y + py * base), (x - px * base, y - py * base)], NORTH);
            polygon(canvas, &[(x - nx * tip, y - ny * tip), (x + px * base, y + py * base), (x - px * base, y - py * base)], ink);
        }
        Mark::Tool(p) => match p {
            Pick::Info => {
                text.draw_text_center(canvas, "i", x, y, &TextStyle::new(r * 1.1, ink).weight(700), None, None);
            }
            Pick::Ruler => {
                let (a, b) = ((x - s * 0.95, y + s * 0.45), (x + s * 0.95, y - s * 0.45));
                for k in 1..4 {
                    let f = k as f32 / 4.;
                    let (mx, my) = (a.0 + (b.0 - a.0) * f, a.1 + (b.1 - a.1) * f);
                    capsule(canvas, (mx, my), (mx - s * 0.17, my - s * 0.36), t * 0.8, ink);
                }
                capsule(canvas, a, b, t * 1.2, ink);
            }
            Pick::Directions => {
                capsule(canvas, (x - s * 0.7, y + s * 0.6), (x + s * 0.7, y - s * 0.6), t * 0.8, ink);
                disc(canvas, x - s * 0.7, y + s * 0.6, s * 0.28, ink);
                ring(canvas, x + s * 0.7, y - s * 0.6, s * 0.28, t, ink);
            }
            Pick::Navigate => {
                polygon(canvas, &[(x, y - s), (x + s * 0.7, y + s * 0.85), (x - s * 0.7, y + s * 0.85)], ink);
            }
            Pick::Pen => {
                capsule(canvas, (x - s * 0.35, y + s * 0.35), (x + s * 0.75, y - s * 0.75), t * 1.9, ink);
                polygon(canvas, &[(x - s * 0.85, y + s * 0.85), (x - s * 0.52, y + s * 0.18), (x - s * 0.18, y + s * 0.52)], ink);
            }
            Pick::Eraser => {
                let (c, sn) = (std::f32::consts::FRAC_1_SQRT_2, std::f32::consts::FRAC_1_SQRT_2);
                let rot = |dx: f32, dy: f32| (x + dx * c - dy * sn, y + dx * sn + dy * c);
                polygon(canvas, &[rot(-s * 0.9, -s * 0.42), rot(s * 0.9, -s * 0.42), rot(s * 0.9, s * 0.42), rot(-s * 0.9, s * 0.42)], ink);
            }
            Pick::Select => {
                // A dashed square: each side two dashes.
                let e = s * 0.8;
                for (a, b) in [((-e, -e), (e, -e)), ((e, -e), (e, e)), ((e, e), (-e, e)), ((-e, e), (-e, -e))] {
                    let lerp = |f: f32| (x + a.0 + (b.0 - a.0) * f, y + a.1 + (b.1 - a.1) * f);
                    capsule(canvas, lerp(0.), lerp(0.3), t, ink);
                    capsule(canvas, lerp(0.7), lerp(1.), t, ink);
                }
            }
            Pick::PenColour => disc(canvas, x, y, s * 0.8, pen),
            Pick::ClearInk | Pick::ClearSel => {
                capsule(canvas, (x - s * 0.6, y - s * 0.6), (x + s * 0.6, y + s * 0.6), t * 1.2, ink);
                capsule(canvas, (x - s * 0.6, y + s * 0.6), (x + s * 0.6, y - s * 0.6), t * 1.2, ink);
            }
            Pick::Search => {}
        },
        Mark::Cap(CapAct::Copy) => {
            // Two sheets, the front one whole.
            let e = s * 0.55;
            for (ox, oy) in [(s * 0.22, s * 0.22)] {
                let (cx, cy) = (x + ox, y + oy);
                for (a, b) in [((-e, -e), (e, -e)), ((e, -e), (e, e)), ((e, e), (-e, e)), ((-e, e), (-e, -e))] {
                    capsule(canvas, (cx + a.0, cy + a.1), (cx + b.0, cy + b.1), t, ink);
                }
            }
            let (cx, cy) = (x - s * 0.22, y - s * 0.22);
            capsule(canvas, (cx - e, cy + e * 0.5), (cx - e, cy - e), t, ink);
            capsule(canvas, (cx - e, cy - e), (cx + e * 0.5, cy - e), t, ink);
        }
        Mark::Cap(CapAct::Route) => {
            capsule(canvas, (x - s * 0.8, y), (x + s * 0.5, y), t * 1.2, ink);
            polygon(canvas, &[(x + s * 0.9, y), (x + s * 0.3, y - s * 0.5), (x + s * 0.3, y + s * 0.5)], ink);
        }
        Mark::Cap(CapAct::Close) => {
            capsule(canvas, (x - s * 0.55, y - s * 0.55), (x + s * 0.55, y + s * 0.55), t * 1.2, ink);
            capsule(canvas, (x - s * 0.55, y + s * 0.55), (x + s * 0.55, y - s * 0.55), t * 1.2, ink);
        }
    }
}

/// The compass needle's north half.
const NORTH: u32 = ink(0xE0_6A_3C, 255);
/// The recording ring.
const RECORD: u32 = ink(0xD2_4A_3C, 255);

/// A bead: its mark, then a thin rim, then its ground (topmost first). Lit, its ground is the accent.
#[allow(clippy::too_many_arguments)]
fn bead(canvas: &mut Canvas, text: &mut TextRenderer, m: Mark, (x, y, r): (f32, f32, f32), lit: bool, dim: bool, pen: u32) {
    let ink = if dim { hue::readout_dim() } else { hue::text() };
    mark(canvas, text, m, x, y, r, ink, pen);
    ring(canvas, x, y, r - r * 0.03, r * 0.03, part(hue::readout_dim(), 0.5));
    disc(canvas, x, y, r, if lit { hue::slider_fill() } else { hue::gear_bg() });
}

/// A line of text centred at `(x, y)`, turned by `theta` (radians, clockwise) about that point: drawn upright into a scratch buffer, then sampled turned (bilinear on fluor's opacity and darkness, both linear in coverage), at `fade` of its strength, under what is painted.
#[allow(clippy::too_many_arguments)]
fn turned_text(canvas: &mut Canvas, text: &mut TextRenderer, s: &str, x: f32, y: f32, theta: f32, style: &TextStyle, size: f32, fade: f32) {
    let tw = text.measure_text(s, style);
    let (sw, sh) = ((tw + size * 2.) as usize, (size * 2.) as usize);
    if sw == 0 || sh == 0 {
        return;
    }
    let mut scratch = vec![0u32; sw * sh];
    {
        let mut damage = Damage::new();
        let mut c = Canvas::new(&mut scratch, sw, sh, &mut damage);
        text.draw_text_center(&mut c, s, sw as f32 * 0.5, sh as f32 * 0.5, style, None, None);
    }
    let (sn, cs) = theta.sin_cos();
    let reach = (sw as f32).hypot(sh as f32) * 0.5 + 2.;
    let (w, h) = (canvas.width, canvas.height);
    // WHY: a title near a page's edge mid-turn reaches off the frame; PROOF: an unclipped box indexes outside the buffer.
    let (x0, y0) = ((x - reach).floor().max(0.) as usize, (y - reach).floor().max(0.) as usize);
    let (x1, y1) = (((x + reach).ceil().max(0.) as usize).min(w), ((y + reach).ceil().max(0.) as usize).min(h));
    canvas.damage.add_bounds(x0, y0, x1, y1);
    let sample = |sx: f32, sy: f32| -> [f32; 4] {
        // The scratch is read where it is: outside it, nothing.
        let (fx, fy) = (sx - 0.5, sy - 0.5);
        let (ix, iy) = (fx.floor(), fy.floor());
        let (ax, ay) = (fx - ix, fy - iy);
        let mut out = [0f32; 4];
        for (dx, dy, k) in [(0., 0., (1. - ax) * (1. - ay)), (1., 0., ax * (1. - ay)), (0., 1., (1. - ax) * ay), (1., 1., ax * ay)] {
            let (px, py) = (ix + dx, iy + dy);
            if px < 0. || py < 0. || px >= sw as f32 || py >= sh as f32 {
                continue;
            }
            let p = scratch[py as usize * sw + px as usize];
            for (c, o) in out.iter_mut().enumerate() {
                *o += ((p >> (24 - 8 * c)) & 0xFF) as f32 * k;
            }
        }
        out
    };
    for py in y0..y1 {
        for px in x0..x1 {
            let (vx, vy) = (px as f32 + 0.5 - x, py as f32 + 0.5 - y);
            // The point upright: turned back by theta.
            let (ux, uy) = (vx * cs + vy * sn, -vx * sn + vy * cs);
            let v = sample(ux + sw as f32 * 0.5, uy + sh as f32 * 0.5);
            if v[0] * fade < 1. {
                continue;
            }
            let b = |c: usize, s: u32| ((v[c] * fade) as u32) << s;
            let i = py * w + px;
            canvas.pixels[i] = canvas.pixels[i].under(b(0, 24) | b(1, 16) | b(2, 8) | b(3, 0), BlendMode::Normal);
        }
    }
}

/// A style shrunk, smoothly, so `s` fits `width`.
fn fitted(text: &mut TextRenderer, s: &str, size: f32, colour: u32, width: f32, weight: u16) -> TextStyle<'static> {
    let natural = text.measure_text(s, &TextStyle::new(size, colour).weight(weight));
    let fit = if natural > 0. { soft_cap(size, size * width / natural) } else { size };
    TextStyle::new(fit, colour).weight(weight)
}

impl Panel {
    fn circle(&self) -> SafeCircle {
        self.safe.expect("the circle's layout runs only with a safe circle")
    }

    /// The circle's places for a `w` × `h` frame (`span` its harmonic mean): the orb (in [`Self::gear`]), the beads, the title and body of a page, the floor, the tool bead; and the Layers page's tree in the body.
    pub(super) fn layout_round(&mut self, c: SafeCircle, w: f32, _h: f32, span: f32) {
        let font = self.font;
        // The unit capped softly, as Photon caps it (OrbLayout::compute): the orb and two beads a side with their gaps, 2 + 2 · (3/8 + 2) units from the orb's centre to the outer bead's edge, held under three eighths of the width, so at 400 % the orb and the beads shrink together, with no kink where the cap takes over.
        let u = soft_cap(span / 32. * self.ru, w * (3. / 8.) / (2. + 2. * (3. / 8. + 2.)));
        let orb_r = 2. * u;
        let orb_y = c.top_at(c.cx) + u * 0.5 + orb_r;
        self.gear = (c.cx, orb_y, orb_r);
        // The beads on the arc through the orb's centre, concentric with the circle (Photon's OrbLayout): each a chord from the orb, the orb's radius, a gap and the beads between.
        let arc_r = c.cy - orb_y;
        let gap = u * (3. / 8.);
        let (d1, d2) = (orb_r + gap + u, orb_r + gap + u + 2. * u + gap);
        let at = |d: f32, side: f32| {
            let t = 2. * (d / (2. * arc_r)).asin() * side;
            (c.cx + arc_r * t.sin(), c.cy - arc_r * t.cos(), u)
        };
        self.round.beads = [at(d2, -1.), at(d1, -1.), at(d1, 1.), at(d2, 1.)];
        self.round.u = u;
        let m = font * 0.8;
        self.round.margin = m;
        self.round.floor = c.bottom_at(m).min(c.bottom_at(w - m)) - u / 4.;
        self.round.title_y = orb_y + orb_r + font * 1.1;
        // The split at the circle's centre, the ring of names a unit inside the circle's foot; the search keeps the whole screen (its keyboard takes the foot).
        self.round.split = c.cy;
        self.round.ring_r = c.r - u * 1.05;
        let search = self.page() == Page::Search;
        self.round.body_top = if search { self.round.title_y + font * 1.3 } else { c.cy + font * 0.7 };
        // Over the ring where its neighbours' names rise toward the sides (a page a third of the width along it, and a quarter more), less a line.
        let rise = (w * (3. / 8.) / self.round.ring_r * 1.25).cos();
        self.round.body_floor = if search { self.round.floor } else { c.cy + self.round.ring_r * rise - font * 1.2 };
        // The foot: the scale's arc lowest, its words over it, the tool bead over them.
        let foot = c.cy + c.r - u * 1.25;
        self.round.tool = (c.cx, foot - u * 3.3, u * 0.9);
        // A page's body: a column the frame's width less the margins, moved by the turn.
        let dx = self.round.turn;
        self.panel_w = w + dx;
        let row = font * 1.6;
        let body_top = self.round.body_top;
        // A page's own title row: under the arc's title for a page opened from another (it goes back), hidden above the body for a page the root opens (the arc names it).
        let nested = self.stack.len() > 1;
        self.page_gear = (c.cx, if nested { body_top - font * 0.9 } else { body_top - row * 1.2 - font * 0.9 }, 0.);
        self.layers_band = (body_top, self.round.body_floor);
        self.theme_row = (m + dx + font * 0.8, -1.0e6, row * 0.5);
        self.layout_layers(m + dx, w - 2. * m, body_top + font * 0.3 - self.layers_scroll, false);
    }

    /// Whether the circle is turning a page or its snap is still settling: the host keeps drawing frames while it is.
    pub fn animating(&self) -> bool {
        self.round.turning || self.round.turn != 0. || self.round.settle != 0
    }

    /// One frame of a released turn's snap: half the distance left, floored (owner 2026-11-18); at rest, the page it landed on is the open one.
    pub(super) fn step_turn(&mut self, w: usize) {
        let r = &mut self.round;
        if r.turning || (r.turn == 0. && r.settle == 0) {
            return;
        }
        let target = -(r.settle as f32) * w as f32;
        let left = target - r.turn;
        if left.abs() >= 1. {
            r.turn = target - (left / 2.).trunc();
            self.dirty = true;
            return;
        }
        if r.settle != 0 {
            let at = RING.iter().position(|p| *p == self.stack[0]).unwrap_or(0) as i32;
            self.stack = vec![RING[(at + r.settle).rem_euclid(RING.len() as i32) as usize]];
            self.layers_scroll = 0.;
            r.scroll = 0.;
            self.sliders.clear();
        }
        r.turn = 0.;
        r.settle = 0;
        self.dirty = true;
    }

    /// The screen the circle's controls covered at its last paint, for the labeller to leave clear.
    pub(super) fn round_keep_out(&self) -> Vec<[f32; 4]> {
        let (w, h) = (self.w as f32, self.h as f32);
        if self.open && self.page() == Page::Search {
            return vec![[0., 0., w, h]];
        }
        let (gx, gy, gr) = self.gear;
        let u = self.round.u;
        let mut out = vec![[gx - gr, gy - gr, gx + gr, gy + gr + u * 1.6]];
        for &(x, y, r) in self.round.beads.iter() {
            out.push([x - r, y - r, x + r, y + r]);
        }
        // Split, the map keeps the top half: the names leave the pages' half clear.
        if self.open {
            out.push([0., self.round.split, w, h]);
            return out;
        }
        let (tx, ty, tr) = self.round.tool_drawn;
        out.push([tx - tr, ty - tr, tx + tr, ty + tr]);
        for &(x, y, r, _) in &self.round.bloom_beads {
            out.push([x - r, y - r, x + r, y + r]);
        }
        match self.round.cap_top {
            Some(t) => out.push([0., t, w, h]),
            None => out.push([w * 0.25, h - u * 2.4, w * 0.75, h]),
        }
        out
    }

    /// Paint the circle's screen: the orb, then the map's controls, the root menu or a page.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn paint_round(&mut self, mask: LayerMask, ctl: Controls, r: &Readouts, measure: Option<&MeasureView>, themes: &[Theme], _areas: &AreasView, orb: Option<&dyn Fn(usize) -> Option<Vec<[u8; 4]>>>) -> &[u32] {
        // The orb first: its pixels are set, not composited, so nothing may be under them yet.
        self.paint_orb(orb, false);
        let (w, h) = (self.w, self.h);
        // The orb's square, with the two pixels of its edge and of the gear's disc drawn where it has no image (the left and top edges past the frame cast to 0, the cast saturating).
        // WHY the mins: the orb sits near the frame's top and may reach past an edge at a large interface; PROOF: the box clears and sums rows of the buffer by it, and an edge past the frame would run into the next row or past the end.
        let (gx, gy, gr) = self.gear;
        self.round.cuts.clear();
        self.round.cuts.push(mahere_engine::PixelBox { x0: (gx - gr - 2.).floor() as usize, y0: (gy - gr - 2.).floor() as usize, x1: ((gx + gr + 2.).ceil() as usize).min(w), y1: ((gy + gr + 2.).ceil() as usize).min(h) });
        let mut buf = std::mem::take(&mut self.buf);
        let mut damage = Damage::new();
        let mut canvas = Canvas::new(&mut buf, w, h, &mut damage);
        self.copy_btns.clear();
        self.pills.begin();
        self.strip_close = None;
        self.card_top = None;
        self.route_pills.clear();
        self.search_rows.clear();
        self.search_acts.clear();
        self.search_field = None;
        self.notice_btn = None;
        self.locate_btn = None;
        self.tool_btn = None;
        self.round.ring_hits.clear();
        self.round.bloom_beads.clear();
        self.round.cap_beads.clear();
        self.round.cap_top = None;
        self.paint_loading(&mut canvas);
        self.cut(&mut canvas);
        self.paint_recording(&mut canvas, &ctl);
        self.cut(&mut canvas);
        if !self.open {
            self.paint_round_map(&mut canvas, &ctl, r, measure);
        } else if self.page() == Page::Search {
            self.paint_round_page(&mut canvas, mask, ctl, r, themes);
        } else {
            self.paint_split(&mut canvas, mask, ctl, r, themes);
        }
        self.cut(&mut canvas);
        drop(canvas);
        self.buf = buf;
        self.painted = Some((w, h, mahere_engine::PixelBox::merged(std::mem::take(&mut self.round.cuts))));
        &self.buf
    }

    /// What the canvas was drawn in since the last cut, a box of its own; the damage begun again.
    fn cut(&mut self, canvas: &mut Canvas) {
        let b = canvas.damage.bbox();
        if !b.is_empty() {
            self.round.cuts.push(mahere_engine::PixelBox { x0: b.x0, y0: b.y0, x1: b.x1, y1: b.y1 });
        }
        canvas.damage.clear();
    }

    /// While a track records: a ring round the orb filling with the hour's minutes (full at the hour, empty again after), and the distance and time under the orb.
    fn paint_recording(&mut self, canvas: &mut Canvas, ctl: &Controls) {
        if !ctl.record {
            return;
        }
        let (gx, gy, gr) = self.gear;
        let u = self.round.u;
        let (rr, half) = (gr + u * 0.28, u * 0.07);
        let line = match &self.tracks.live {
            Some(n) if n.fixes > 0 => format!("{} \u{b7} {}", length_text(n.metres), duration_text(n.seconds)),
            _ => "waiting for a fix".to_string(),
        };
        let secs = self.tracks.live.as_ref().map_or(0., |n| n.seconds);
        let f = (secs.rem_euclid(3600.) / 3600.) as f32;
        let y = gy + gr + u * 1.9;
        let style = fitted(&mut self.text, &line, self.font * 0.8, hue::text(), u * 4., 600);
        // With a page open its title is there: the ring alone then.
        if !self.open {
            self.text.draw_text_center(canvas, &line, gx, y, &style, None, None);
        }
        if f > 0. {
            arc(canvas, gx, gy, rr, f * std::f32::consts::PI, f * std::f32::consts::PI, half, RECORD);
        }
        ring(canvas, gx, gy, rr, half, part(RECORD, 0.3));
    }

    /// The map's controls: the bloom, the tool bead, the beads, and the readout in the bottom cap or the scale on its arc.
    fn paint_round_map(&mut self, canvas: &mut Canvas, ctl: &Controls, r: &Readouts, measure: Option<&MeasureView>) {
        let c = self.circle();
        let u = self.round.u;
        let pen = pen_swatch(ctl.pen_rgba);
        let current = Pick::current(ctl);
        let (tx, ty, tr) = self.round.tool;
        // The readout raises the tool bead above the cap.
        let cap = measure.map(|m| self.cap_height(m));
        let ty = match cap {
            Some(hh) => ty.min(c.cy + c.r - u * 1.3 - hh - tr - u * 0.4),
            None => ty,
        };
        self.round.tool_drawn = (tx, ty, tr);
        if self.round.bloom {
            // The tap tools on an arc nearer the bead, the ink tools beyond, each fanned over the upper half.
            let inner = [Pick::Info, Pick::Ruler, Pick::Directions, Pick::Navigate];
            let mut outer = vec![Pick::Pen, Pick::Eraser, Pick::Select];
            match current {
                Pick::Pen => outer.push(Pick::PenColour),
                Pick::Eraser => outer.push(Pick::ClearInk),
                Pick::Select => outer.push(Pick::ClearSel),
                _ => {}
            }
            let br = u * 0.75;
            for (picks, rad, spread) in [(&inner[..], u * 2.7, 1.05f32), (&outer[..], u * 4.7, 1.1f32)] {
                let n = picks.len();
                for (i, &p) in picks.iter().enumerate() {
                    let a = if n > 1 { -spread + 2. * spread * i as f32 / (n - 1) as f32 } else { 0. };
                    self.round.bloom_beads.push((tx + rad * a.sin(), ty - rad * a.cos(), br, p));
                }
            }
            let beads = self.round.bloom_beads.clone();
            for (x, y, br, p) in beads {
                bead(canvas, &mut self.text, Mark::Tool(p), (x, y, br), p == current, false, pen);
            }
        }
        bead(canvas, &mut self.text, Mark::Tool(current), (tx, ty, tr), current != Pick::Info, false, pen);
        self.cut(canvas);
        let marks = [Mark::Search, Mark::Layers, Mark::Locate, Mark::Compass(r.heading_deg.to_radians() as f32)];
        for (k, m) in marks.into_iter().enumerate() {
            bead(canvas, &mut self.text, m, self.round.beads[k], false, k == 2 && !r.has_fix, pen);
        }
        self.cut(canvas);
        match measure {
            Some(m) => self.paint_cap(canvas, ctl, m),
            None => self.paint_scale_arc(canvas, r),
        }
    }

    /// The bottom cap's height for a readout: its lines and its row of beads.
    fn cap_height(&self, m: &MeasureView) -> f32 {
        let (font, u) = (self.font, self.round.u);
        let lines = if m.route {
            1 + m.info.len().min(ROUTE_LINES)
        } else if m.ruler {
            2 + m.info.len()
        } else {
            m.info.len() + 2
        };
        lines as f32 * font * 1.1 + font * 0.6 + u * 1.6
    }

    /// What a tap found, in the circle's bottom cap (the region under a chord, its lower edge the circle): the lines centred, each fitted to the chord at its height, a row of beads under them (copy the place, route there, close), then the cap's ground.
    fn paint_cap(&mut self, canvas: &mut Canvas, ctl: &Controls, m: &MeasureView) {
        let c = self.circle();
        let (font, u) = (self.font, self.round.u);
        let bead_y = c.cy + c.r - u * 1.3;
        let top = bead_y - self.cap_height(m) + u * 0.6;
        self.round.cap_top = Some(top);
        self.card_top = Some(top);
        self.round.cap_at = m.target;
        let mut y = top + font * 0.9;
        let line = |panel: &mut Panel, canvas: &mut Canvas, y: &mut f32, s: &str, size: f32, colour: u32, weight: u16, copy: Option<String>| panel.cap_line(canvas, y, s, size, colour, weight, copy);
        if m.route {
            // The way of travel, and for directions the swap, on the cap's first row.
            let (pw, ph) = (font * 3.4, font * 1.25);
            let row_w = pw * 3. + font * 0.7 + if ctl.route == 1 { pw + font * 0.4 } else { 0. };
            let x0 = c.cx - row_w * 0.5;
            self.travel.set_font_size(font * 0.8);
            self.travel.set_selected(ctl.travel.max(1) as usize - 1);
            self.travel.set_rect(x0, y - ph * 0.5, pw * 3. + font * 0.7, ph);
            self.travel.render_content_into(canvas, &mut self.text, None, None);
            if ctl.route == 1 {
                let r = (x0 + pw * 3. + font * 1.1, y - ph * 0.5, pw, ph);
                self.pills.draw(canvas, &mut self.text, r, "Swap", false, font * 0.8, None);
                self.route_pills.push((r, 4));
            }
            y += font * 1.4;
            for (k, l) in m.info.iter().take(ROUTE_LINES).enumerate() {
                let (size, colour) = if k == 0 { (font * 0.95, hue::text()) } else { (font * 0.8, hue::readout()) };
                line(self, canvas, &mut y, l, size, colour, 400, None);
            }
        } else if m.ruler {
            let dist = length_text(m.distance_m);
            line(self, canvas, &mut y, &format!("{dist}   {}\u{b0}", m.bearing_deg.round() as i64), font * 0.95, hue::text(), 600, None);
            let e = |v: Option<f32>| v.map_or("\u{2014}".to_string(), |e| format!("{} m", e.round() as i64));
            let rise = match (m.elev_origin, m.elev_target) {
                (Some(a), Some(b)) => format!("   {:+} m", (b - a).round() as i64),
                _ => String::new(),
            };
            line(self, canvas, &mut y, &format!("{} \u{2192} {}{rise}", e(m.elev_origin), e(m.elev_target)), font * 0.8, hue::readout(), 400, None);
            for l in &m.info {
                line(self, canvas, &mut y, l, font * 0.8, hue::readout(), 400, None);
            }
        } else {
            // What is there, the first line strongest; the place in degrees and as its words, each a tap to copy.
            for (k, l) in m.info.iter().enumerate() {
                let (size, colour, weight) = if k == 0 { (font * 1.05, hue::text(), 600) } else { (font * 0.8, hue::readout(), 400) };
                line(self, canvas, &mut y, l, size, colour, weight, None);
            }
            let (lat, lon) = m.target;
            line(self, canvas, &mut y, &degrees_text(lat, lon), font * 0.8, hue::readout(), 400, Some(format!("{lat:.6}, {lon:.6}")));
            let words = vsf::types::WorldCoord::from_lat_lon(lat, lon).to_words();
            line(self, canvas, &mut y, &words, font * 0.8, hue::readout_dim(), 400, Some(words.clone()));
        }
        // The beads, centred under the lines.
        let br = u * 0.65;
        let step = br * 2. + u * 0.5;
        let acts = [CapAct::Copy, CapAct::Route, CapAct::Close];
        for (k, a) in acts.into_iter().enumerate() {
            let x = c.cx + (k as f32 - 1.) * step;
            self.round.cap_beads.push((x, bead_y, br, a));
            bead(canvas, &mut self.text, Mark::Cap(a), (x, bead_y, br), false, false, 0);
        }
        // The cap's ground: inside the circle, below its top.
        cap_ground(canvas, c, top, hue::panel_bg());
    }

    /// One line of the cap at `*y`, centred, fitted to the circle's chord there less the margins; with `copy` a tap on it copies that. `*y` moves to the next line.
    #[allow(clippy::too_many_arguments)]
    fn cap_line(&mut self, canvas: &mut Canvas, y: &mut f32, s: &str, size: f32, colour: u32, weight: u16, copy: Option<String>) {
        let c = self.circle();
        let w = self.w as f32;
        // WHY: the chord's half is a root of r² − dy², negative under no line the cap lays (all inside the circle), but its edge rows at the circle's foot round to it; PROOF: a NaN width would size the text NaN.
        let half = (c.r * c.r - (*y - c.cy) * (*y - c.cy)).max(0.).sqrt();
        let chord = (2. * half).min(w) - 2. * self.round.margin;
        let style = fitted(&mut self.text, s, size, colour, chord, weight);
        let tw = self.text.measure_text(s, &style);
        self.text.draw_text_center(canvas, s, c.cx, *y, &style, None, None);
        if let Some(what) = copy {
            self.copy_btns.push(((c.cx - tw * 0.5, *y - size * 0.6, tw, size * 1.2), what));
        }
        *y += self.font * 1.1;
    }

    /// The scale: a stretch of an arc concentric with the circle above the helm, a round distance (1, 2, 3 or 5 of a power of ten metres) as long as it is, chosen to keep it between a quarter and a half of the width; its length over it, the contour interval over that.
    fn paint_scale_arc(&mut self, canvas: &mut Canvas, r: &Readouts) {
        if !(r.m_per_px > 0.) {
            return;
        }
        let c = self.circle();
        let (font, u, w) = (self.font, self.round.u, self.w as f64);
        let rad = c.r - u * 1.25;
        // The candidates around three eighths of the width; the one nearest it, as a ratio.
        let aim = w * 0.375 * r.m_per_px;
        let p = 10f64.powf(aim.log10().floor());
        let mut best = (f64::MAX, 0.);
        for scale in [p * 0.1, p, p * 10.] {
            for k in [1., 2., 3., 5.] {
                let d = scale * k;
                let off = (d / aim).ln().abs();
                if off < best.0 {
                    best = (off, d);
                }
            }
        }
        let d = best.1;
        let len = (d / r.m_per_px) as f32;
        let spread = len * 0.5 / rad;
        arc(canvas, c.cx, c.cy, rad, std::f32::consts::PI, spread, (u * 0.07).max(1.), hue::text());
        let low = c.cy + rad;
        self.text.draw_text_center(canvas, &length_text(d), c.cx, low - u * 0.78, &TextStyle::new(font * 0.85, hue::text()).weight(600), None, None);
        if let Some(cm) = r.contour_major_m {
            self.text.draw_text_center(canvas, &format!("contours {}", interval_text(cm)), c.cx, low - u * 1.5, &TextStyle::new(font * 0.65, hue::readout()), None, None);
        }
        // A soft ground under the words and the arc, so they read over any map.
        ellipse(canvas, [c.cx as f32 - len * 0.6 - u, low - u * 2.1, c.cx + len * 0.6 + u, low + u], (c.cx, low - u * 0.75), (len * 0.55 + u * 0.5, u * 1.15), u, part(hue::panel_bg(), 0.55));
    }

    /// The split: the map's beads over the top half as when it is shut; under the line, the open page's names on a ring along the circle's foot (the open one at the bottom, the neighbours turning in along it as a swipe turns the page, faded as cos² of their distance), the page's body above them (the neighbour's beside it while turning), and the half's own ground, opaque: the map is the top half's, not under the settings.
    fn paint_split(&mut self, canvas: &mut Canvas, mask: LayerMask, ctl: Controls, r: &Readouts, themes: &[Theme]) {
        let c = self.circle();
        let (font, w, u) = (self.font, self.w as f32, self.round.u);
        let marks = [Mark::Search, Mark::Layers, Mark::Locate, Mark::Compass(r.heading_deg.to_radians() as f32)];
        for (k, m) in marks.into_iter().enumerate() {
            bead(canvas, &mut self.text, m, self.round.beads[k], k == 1, k == 2 && !r.has_fix, 0);
        }
        let open = self.stack[0];
        let at = RING.iter().position(|p| *p == open).unwrap_or(0) as i32;
        let n = RING.len() as i32;
        // The names a third of the width apart along the ring, the open one at its foot (half a turn from the top); a page left of it is a turn back.
        let ring_r = self.round.ring_r;
        let step = w * (3. / 8.) / ring_r;
        let turned = -self.round.turn / w;
        for k in -2i32..=2 {
            let o = k as f32 - turned;
            if o.abs() >= 2.5 {
                continue;
            }
            let p = RING[(at + k).rem_euclid(n) as usize];
            let name = name_of(p);
            let a = (std::f32::consts::PI * o / 5.).cos().powi(2);
            let phi = std::f32::consts::PI - o * step;
            let (x, y) = (c.cx + ring_r * phi.sin(), c.cy - ring_r * phi.cos());
            let size = font * (1. + 0.25 * a);
            let style = fitted(&mut self.text, name, size, hue::text(), w * 0.3, if k == 0 { 700 } else { 600 });
            turned_text(canvas, &mut self.text, name, x, y, phi - std::f32::consts::PI, &style, size, a);
            if k != 0 && o.abs() < 1.6 {
                let half = self.text.measure_text(name, &style) * 0.5 + font * 0.5;
                self.round.ring_hits.push((x, y, half, k));
            }
        }
        // A mark over the open name: a short arc of the ring's own, a unit long.
        arc(canvas, c.cx, c.cy, ring_r - font * 1.15, std::f32::consts::PI, u * 0.5 / ring_r, (u * 0.05).max(1.), part(hue::text(), 0.5));
        // The ring's band hides whatever a body runs into it: the half's ground from the body's floor down, then the body over the rest.
        let ground = (hue::panel_bg() & 0x00FF_FFFF) | 0xFF00_0000;
        let (w_px, h_px) = (self.w as isize, self.h as isize);
        // The full width: below the circle's foot the corners are the helm's, which floats over the frame, and a list running long would show there.
        paint::fill_rect(canvas, 0, self.round.body_floor as isize, w_px, h_px - self.round.body_floor as isize, ground, None, None);
        let dx = self.round.turn;
        if dx != 0. {
            let k = if dx < 0. { 1 } else { -1 };
            let p = RING[(at + k).rem_euclid(n) as usize];
            let ndx = dx + if dx < 0. { w } else { -w };
            self.paint_body(canvas, p, ndx, mask, ctl, r, themes);
        }
        let p = self.page();
        if p == Page::Layers && dx != 0. {
            let m = self.round.margin;
            self.layout_layers(m + dx, w - 2. * m, self.round.body_top + font * 0.3 - self.layers_scroll, false);
        }
        self.paint_body(canvas, p, dx, mask, ctl, r, themes);
        paint::fill_rect(canvas, 0, self.round.split as isize, w_px, h_px - self.round.split as isize, ground, None, None);
    }

    /// A page: its title on the arc (the neighbours' fading in as a swipe turns), its body and the neighbour's while turning, the map dimmed under it all.
    fn paint_round_page(&mut self, canvas: &mut Canvas, mask: LayerMask, ctl: Controls, r: &Readouts, themes: &[Theme]) {
        let c = self.circle();
        let (font, w, h) = (self.font, self.w as f32, self.h as f32);
        let open = self.stack[0];
        let at = RING.iter().position(|p| *p == open);
        // The titles: each a page's width of arc apart, faded as cos² of its offset (gone, with no slope, half a page out).
        let arc_r = c.cy - self.round.title_y;
        let step = w / arc_r;
        let turned = -self.round.turn / w;
        for k in -1i32..=1 {
            let o = k as f32 - turned;
            if o.abs() >= 0.5 {
                continue;
            }
            let p = match at {
                Some(i) => RING[(i as i32 + k).rem_euclid(RING.len() as i32) as usize],
                None if k == 0 => open,
                None => continue,
            };
            let name = name_of(p);
            let a = (std::f32::consts::PI * o).cos().powi(2);
            let theta = o * step;
            let (x, y) = (c.cx + arc_r * theta.sin(), c.cy - arc_r * theta.cos());
            let style = fitted(&mut self.text, name, font * 1.35, hue::text(), w * 0.75, 700);
            turned_text(canvas, &mut self.text, name, x, y, theta, &style, font * 1.35, a);
        }
        // The neighbour coming in, then the open page (its rows the ones taps find).
        let dx = self.round.turn;
        if dx != 0. {
            if let Some(i) = at {
                let k = if dx < 0. { 1 } else { -1 };
                let p = RING[(i as i32 + k).rem_euclid(RING.len() as i32) as usize];
                let ndx = dx + if dx < 0. { w } else { -w };
                self.paint_body(canvas, p, ndx, mask, ctl, r, themes);
            }
        }
        let p = self.page();
        if p == Page::Layers && dx != 0. {
            // Laid out again at its own offset, after a neighbour's layout borrowed the tree.
            let m = self.round.margin;
            self.layout_layers(m + dx, w - 2. * m, self.round.body_top + font * 0.3 - self.layers_scroll, false);
        }
        self.paint_body(canvas, p, dx, mask, ctl, r, themes);
        paint::fill_rect(canvas, 0, 0, w as isize, h as isize, hue::panel_bg(), None, None);
    }

    /// One page's body in the column moved by `dx`.
    #[allow(clippy::too_many_arguments)]
    fn paint_body(&mut self, canvas: &mut Canvas, p: Page, dx: f32, mask: LayerMask, ctl: Controls, r: &Readouts, themes: &[Theme]) {
        let (font, w, h) = (self.font, self.w as f32, self.h);
        let m = self.round.margin;
        let (ox, cw) = (m + dx, w - 2. * m);
        // The pages of a list longer than the body scroll in it, clipped to it (the split's half holds about a dozen rows).
        let scrolls = matches!(p, Page::Themes | Page::Areas | Page::Tracks);
        let scroll = if scrolls && p == self.page() { self.round.scroll } else { 0. };
        let gear = (self.page_gear.0, self.page_gear.1 - scroll, self.page_gear.2);
        // WHY: the body's top and floor are laid out from the circle and sit inside the frame on every screen it has; PROOF: a negative bound would wrap in the cast to the clip's rows.
        let clip = Some(paint::Clip::new(0, self.round.body_top.max(0.) as usize, self.w, self.round.body_floor.max(0.) as usize));
        let current = themes.get(ctl.theme);
        match p {
            Page::Layers => {
                if dx != 0. && self.page() != Page::Layers {
                    self.layout_layers(ox, cw, self.round.body_top + font * 0.3, false);
                }
                self.paint_layers(canvas, mask, ctl, r, themes, false);
            }
            Page::Themes => self.theme_rows = Self::paint_themes(canvas, &mut self.text, &mut self.pills, &mut self.theme_list, font, ox, cw, gear, themes, ctl.theme, false, clip),
            Page::Edit => {
                if let Some(t) = current {
                    let (rows, extent) = Self::paint_edit(canvas, &mut self.text, font, ox, cw, gear, h, t, self.edit_scroll);
                    self.edit_rows = rows;
                    self.edit_extent = extent;
                }
            }
            Page::Field(f) => Self::paint_field(canvas, &mut self.text, font, ox, cw, gear, f, &mut self.sliders, self.field_vals, current),
            Page::Pen => Self::paint_pen(canvas, &mut self.text, font, ox, cw, gear, &mut self.sliders, self.field_vals, if self.colour_of_track { "Track colour" } else { "Pen colour" }),
            Page::Areas => self.area_rows = Self::paint_areas(canvas, &mut self.text, &mut self.pills, &mut self.area_list, font, ox, cw, gear, &self.areas, false, clip),
            Page::Area(i) => self.area_rows = Self::paint_area(canvas, &mut self.text, &mut self.pills, font, ox, cw, gear, &self.areas, i, &mut self.sliders, self.field_vals[0] as u8),
            Page::Tracks => self.track_rows = Self::paint_tracks(canvas, &mut self.text, &mut self.track_list, font, ox, cw, gear, &self.tracks, ctl.record, false, clip),
            Page::Track(i) => self.track_rows = Self::paint_track(canvas, &mut self.text, &mut self.pills, font, ox, cw, gear, &self.tracks, i),
            Page::Updates => self.update_rows = Self::paint_updates(canvas, &mut self.text, &mut self.pills, &mut self.auto_check, font, ox, cw, gear, &self.updates, false),
            Page::Search => {
                let (fx, fy, fw, fh) = (ox + font * 0.9, self.round.body_top + font * 0.6, cw - font * 1.8, font * 1.7);
                let hits = &mut self.hits;
                let tb = self.search_box.get_or_insert_with(|| Textbox::new(hits, fx + fw * 0.5, fy + fh * 0.5, fw, fh, font));
                tb.set_rect(fx + fw * 0.5, fy + fh * 0.5, fw, fh);
                tb.set_font_size(font, &mut self.text);
                if tb.chars.iter().collect::<String>() != self.query {
                    tb.set_text(&self.query, &mut self.text);
                }
                tb.set_focused(true);
                let search_gear = (gear.0, self.round.body_top - font * 0.9 - font * 1.6 * 1.3 - font * 0.6 + font * 0.6, 0.);
                let card = Self::paint_search_page(canvas, &mut self.text, &mut self.pills, &mut self.search_list, tb, font, ox, cw, self.round.floor as usize, search_gear, &self.found, self.picked, self.search_pending, self.query.trim().is_empty(), false);
                self.search_field = Some(card.field);
                self.search_rows = card.rows;
                self.search_acts = card.acts;
            }
            Page::Here => {
                self.paint_readouts(canvas, ox + font * 0.9, ox + cw - font * 0.9, self.round.body_top + font * 0.6, r);
            }
            Page::Device => {
                self.cache_max = r.cache_max;
                self.slider = (ox + font * 0.9, self.round.body_top + font * 2.0, cw - font * 1.8);
                Self::paint_slider(canvas, &mut self.text, font, self.slider, &ctl, r);
                let small = TextStyle::new(font * 0.82, hue::readout());
                let dim = TextStyle::new(font * 0.72, hue::readout_dim());
                let mut y = self.slider.1 + font * 1.6;
                for (label, value) in [("scale", format!("{:.2} m/px", r.m_per_px)), ("frame", format!("{:.1} ms  \u{b7}  {} cells", r.frame_ms, r.resident))] {
                    self.text.draw_text_left(canvas, label, ox + font * 0.9, y, &dim, None, None);
                    self.text.draw_text_right(canvas, &value, ox + cw - font * 0.9, y, &small, None, None);
                    y += font * 1.15;
                }
            }
        }
        // How far the open list runs past the floor: its last row's foot, as it would sit unscrolled; none when it fits (a scroll has nothing to move).
        if scrolls && p == self.page() {
            let last = match p {
                Page::Themes => self.theme_rows.last().map(|r| r.0 + r.1),
                Page::Areas => self.area_rows.last().map(|r| r.0 + r.1),
                _ => self.track_rows.last().map(|r| r.0 + r.1),
            };
            self.round.extent = last.map_or(0., |y| (y + font * 0.5 + scroll - self.round.body_floor).max(0.));
        }
    }

    /// A tap on the circle's screen: Some(taken) when the circle answered it, None for a page's body, which the pages' own taps answer.
    pub(super) fn tap_round(&mut self, x: f32, y: f32, ctl: &mut Controls) -> Option<bool> {
        let near = |(bx, by, br): (f32, f32, f32), k: f32| (x - bx).powi(2) + (y - by).powi(2) <= (br * k).powi(2);
        // A turn in flight takes no taps.
        if self.animating() {
            return Some(true);
        }
        self.round.press = None;
        if self.round.bloom {
            self.round.bloom = false;
            self.dirty = true;
            if let Some(&(_, _, _, p)) = self.round.bloom_beads.iter().find(|&&(bx, by, br, _)| near((bx, by, br), 1.15)) {
                self.pick(p, ctl);
            }
            return Some(true);
        }
        if near(self.gear, 1.1) {
            if self.open {
                self.close();
            } else {
                if self.page() == Page::Search {
                    self.pop();
                }
                self.open = true;
            }
            self.dirty = true;
            return Some(true);
        }
        // The beads, the map's half's whether the pages are open under it or not.
        if !self.open || self.page() != Page::Search {
            for (k, &b) in self.round.beads.iter().enumerate() {
                if !near(b, 1.15) {
                    continue;
                }
                match k {
                    0 => self.open_page(Page::Search, ctl),
                    1 => self.open_page(Page::Layers, ctl),
                    2 => ctl.locate = true,
                    _ => ctl.north = true,
                }
                self.dirty = true;
                return Some(true);
            }
        }
        if !self.open {
            if near(self.round.tool_drawn, 1.15) {
                self.round.bloom = true;
                self.dirty = true;
                return Some(true);
            }
            if let Some(&(_, _, _, a)) = self.round.cap_beads.iter().find(|&&(bx, by, br, _)| near((bx, by, br), 1.15)) {
                let (lat, lon) = self.round.cap_at;
                match a {
                    CapAct::Copy => self.copied = Some(format!("{lat:.6}, {lon:.6}")),
                    // A route to the readout's point: navigation, which the host turns to directions from where the readout measured when there is no fix ([`mahere_engine::MapCore::route_to`]).
                    CapAct::Route => {
                        self.search_act = Some(SearchAct::Route(lat, lon));
                        ctl.route = 2;
                        if ctl.travel == 0 {
                            ctl.travel = 1;
                        }
                    }
                    CapAct::Close => self.clear_measure = true,
                }
                self.dirty = true;
                return Some(true);
            }
            if let Some((_, what)) = self.copy_btns.iter().find(|(r, _)| x >= r.0 && x <= r.0 + r.2 && y >= r.1 && y <= r.1 + r.3) {
                self.copied = Some(what.clone());
                return Some(true);
            }
            if let Some(&(_, b)) = self.route_pills.iter().find(|(r, _)| x >= r.0 && x <= r.0 + r.2 && y >= r.1 && y <= r.1 + r.3) {
                if b == 4 {
                    self.swap = true;
                }
                self.dirty = true;
                return Some(true);
            }
            if self.round.cap_top.is_some() && self.travel.click_at(x, y) {
                if let Some(i) = self.travel.take_change() {
                    ctl.travel = i as u8 + 1;
                }
                self.dirty = true;
                return Some(true);
            }
            // The cap is the readout's, not the map's.
            return Some(self.round.cap_top.is_some_and(|t| y >= t));
        }
        if self.page() == Page::Search {
            // Its title on the arc closes it; the rest is the search's.
            if y < self.round.body_top {
                self.close();
                self.dirty = true;
                return Some(true);
            }
            return None;
        }
        // The split: the top half is the map's.
        if y < self.round.split {
            return Some(false);
        }
        // A name on the ring turns to its page when the finger lifts there without having moved; a press there can start a swipe as the body's does (2026-11-29: a left swipe begun on the names turned a page on the press and swiped too, two pages drawn over each other).
        if let Some(&(_, _, _, k)) = self.round.ring_hits.iter().find(|&&(hx, hy, half, _)| (x - hx).abs() <= half && (y - hy).abs() <= self.font) {
            self.round.press = Some((x, y));
            self.round.ring_tap = Some((x, y, k));
            return Some(true);
        }
        if y < self.round.body_top {
            return Some(true);
        }
        // The body is the page's, and a press there may become a swipe.
        self.round.press = Some((x, y));
        None
    }

    /// Whether a touch at `(x, y)` is the map's while the pages are open: the split's top half (the beads and the orb answer before it).
    pub fn map_takes(&self, _x: f32, y: f32) -> bool {
        self.round_on() && self.open && self.page() != Page::Search && y < self.round.split
    }

    /// Open `p` as a page of its own (from the root or a bead), its search under way when it is the search.
    fn open_page(&mut self, p: Page, ctl: &mut Controls) {
        if self.page() == Page::Search && p != Page::Search {
            self.pop();
        }
        self.open = true;
        self.stack = vec![p];
        self.layers_scroll = 0.;
        self.round.scroll = 0.;
        self.sliders.clear();
        if p == Page::Search {
            ctl.tool = 0;
            ctl.ruler = false;
            ctl.search = true;
        }
    }

    /// A move while pressed on a page's body: a sideways move turns the page (Some(true)); None leaves it to the page.
    pub(super) fn drag_round(&mut self, x: f32, y: f32) -> Option<bool> {
        // A press waiting for its lift is let go once the finger moves (a third of the lettering's size, a finger's tremble kept).
        if self.round.deferred.is_some_and(|(tx, ty)| (x - tx).hypot(y - ty) > self.font / 3.) {
            self.round.deferred = None;
        }
        if self.round.ring_tap.is_some_and(|(tx, ty, _)| (x - tx).hypot(y - ty) > self.font / 3.) {
            self.round.ring_tap = None;
        }
        let (px, py) = self.round.press?;
        if !self.open || self.stack.len() != 1 || self.page() == Page::Search {
            return None;
        }
        let (dx, dy) = (x - px, y - py);
        // A list page's vertical drag scrolls it, within its run past the floor (the list's own ends: a scroll past them shows nothing).
        if self.round.scrolling {
            self.round.scroll = (self.round.scroll_from - dy).clamp(0., self.round.extent);
            self.dirty = true;
            return Some(true);
        }
        if !self.round.turning {
            let lists = matches!(self.page(), Page::Themes | Page::Areas | Page::Tracks);
            if lists && dy.abs() >= self.font * 0.6 && dy.abs() > dx.abs() {
                self.round.scrolling = true;
                self.round.scroll_from = self.round.scroll;
                return Some(true);
            }
            if dx.abs() < self.font * 0.6 || dx.abs() < 2. * dy.abs() {
                return None;
            }
            // A swipe: what the press began on the page is let go.
            self.round.turning = true;
            self.layers_press = None;
            self.press = None;
            self.held = None;
            self.slider_held = false;
        }
        self.round.turn = dx;
        self.dirty = true;
        Some(true)
    }

    /// The finger lifted: a turn past a sixth of the width settles on the next page that way, a shorter one back where it was. True when a turn ended.
    pub(super) fn release_round(&mut self) -> bool {
        self.round.press = None;
        // A name on the ring lifted from where it was pressed: its page.
        if let Some((_, _, k)) = self.round.ring_tap.take().filter(|_| !self.round.turning && !self.round.scrolling) {
            self.round.settle = k;
            self.dirty = true;
            return true;
        }
        if self.round.scrolling {
            self.round.scrolling = false;
            return true;
        }
        if !self.round.turning {
            return false;
        }
        self.round.turning = false;
        let w = self.w as f32;
        self.round.settle = if self.round.turn.abs() > w / 6. { if self.round.turn < 0. { 1 } else { -1 } } else { 0 };
        self.dirty = true;
        true
    }

    /// Back on the circle: the bloom folded, then a page's parent, then the root, then the map; with the map showing, the readout closed. False when there was nothing to go back from.
    pub(super) fn back_round(&mut self) -> bool {
        self.layers_press = None;
        self.press = None;
        self.dirty = true;
        if self.round.bloom {
            self.round.bloom = false;
            return true;
        }
        if !self.open {
            if self.round.cap_top.take().is_some() {
                self.clear_measure = true;
                return true;
            }
            return false;
        }
        if self.stack.len() > 1 {
            self.pop();
        } else {
            self.close();
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The Pro's frame and circle: the beads inside the circle at every scale from a quarter to four times, clear of each other and of the orb.
    #[test]
    fn the_beads_stay_inside_the_circle_at_every_scale() {
        let c = SafeCircle { cx: 672., cy: 118.56 + 1436.72, r: 1436.72, top: true, bottom: true };
        for ru in [0.25, 0.5, 1., 2., 4.] {
            let mut p = Panel::new();
            p.set_safe(Some(c));
            p.set_ru(ru);
            p.layout(1344, 2992);
            let (gx, gy, gr) = p.gear;
            for &(x, y, r) in &p.round.beads {
                assert!((x - c.cx).hypot(y - c.cy) + r < c.r, "bead inside the circle at {ru}");
                assert!((x - gx).hypot(y - gy) >= gr + r, "bead clear of the orb at {ru}");
                assert!(x - r >= 0. && x + r <= 1344., "bead on the glass at {ru}");
            }
        }
    }

    /// The circle's paint names boxes holding every pixel it drew, and a paint after another clears what that one drew: the same pixels as a panel painted once.
    #[test]
    fn the_circles_boxes_hold_what_it_drew() {
        let c = SafeCircle { cx: 672., cy: 1555.28, r: 1436.72, top: true, bottom: true };
        let (w, h) = (1344, 2992);
        let r = Readouts { m_per_px: 2000., ..Default::default() };
        let (ctl, areas) = (Controls::default(), AreasView::default());
        let m = MeasureView { origin_px: (0., 0.), target_px: (672., 1500.), distance_m: 0., bearing_deg: 0., elev_origin: None, elev_target: None, profile: Vec::new(), info: vec!["Water".into()], ruler: false, target: (19.2, 90.23), route: false };
        let fresh = |load: Option<LoadState>, past: bool, m: Option<&MeasureView>| {
            let mut p = Panel::new();
            p.set_safe(Some(c));
            p.set_loading(load);
            p.set_past_data(past);
            p.paint(w, h, LayerMask::default(), ctl, &r, m, &[], &areas, None).to_vec()
        };
        let mut p = Panel::new();
        p.set_safe(Some(c));
        for (load, past, m) in [(Some(LoadState::Stalled(0.5, "Waiting on the network".into())), true, Some(&m)), (None, true, None), (Some(LoadState::Loading(0.25)), false, None), (None, false, Some(&m)), (None, false, None)] {
            p.set_loading(load.clone());
            p.set_past_data(past);
            let px = p.paint(w, h, LayerMask::default(), ctl, &r, m, &[], &areas, None).to_vec();
            let boxes = p.painted().expect("the circle names its boxes").to_vec();
            for (i, &q) in px.iter().enumerate() {
                let (x, y) = (i % w, i / w);
                assert!(q == 0 || boxes.iter().any(|b| x >= b.x0 && x < b.x1 && y >= b.y0 && y < b.y1), "({x}, {y}) drawn outside the boxes {boxes:?}");
            }
            assert!(px == fresh(load, past, m), "a paint over another the same as one alone");
        }
    }

    /// A released turn snaps by half the distance left a frame, floored, and lands on the next page.
    #[test]
    fn a_turn_snaps_by_halves_onto_the_next_page() {
        let mut p = Panel::new();
        p.set_safe(Some(SafeCircle { cx: 672., cy: 1555.28, r: 1436.72, top: true, bottom: true }));
        p.layout(1344, 2992);
        p.open = true;
        p.round.turn = -400.;
        p.round.settle = 1;
        let mut frames = 0;
        while p.animating() {
            p.step_turn(1344);
            frames += 1;
            assert!(frames < 64, "the snap ends");
        }
        assert!(p.page() == Page::Themes, "Layers turned left brings Theme");
        assert_eq!(p.round.turn, 0.);
    }
}

impl Panel {
    /// Hold a page's turn at `px` as a finger would, for a headless check of the titles and bodies mid-swipe.
    pub fn show_turn(&mut self, px: f32) {
        self.round.turning = px != 0.;
        self.round.turn = px;
        self.dirty = true;
    }
}

#[cfg(test)]
mod timing {
    use super::*;

    /// How long the circle's closed screen takes to paint at the Pro's full size (run with --ignored --nocapture).
    #[test]
    #[ignore]
    fn paint_time_at_the_pros_size() {
        let mut p = Panel::new();
        p.set_safe(Some(SafeCircle { cx: 672., cy: 1555.28, r: 1436.72, top: true, bottom: true }));
        p.set_loading(Some(LoadState::Loading(0.5)));
        let r = Readouts { m_per_px: 2000., ..Default::default() };
        let ctl = Controls::default();
        let areas = AreasView::default();
        p.paint(1344, 2992, LayerMask::default(), ctl, &r, None, &[], &areas, None);
        let t = std::time::Instant::now();
        for _ in 0..4 {
            p.paint(1344, 2992, LayerMask::default(), ctl, &r, None, &[], &areas, None);
        }
        println!("closed circle paint: {:.1} ms", t.elapsed().as_secs_f64() * 1000. / 4.);
        let m = MeasureView { origin_px: (0., 0.), target_px: (672., 1500.), distance_m: 0., bearing_deg: 0., elev_origin: None, elev_target: None, profile: Vec::new(), info: vec!["Water".into(), "-5177 m  \u{b7}  flat".into()], ruler: false, target: (19.2, 90.23), route: false };
        let time = |p: &mut Panel, what: &str, m: Option<&MeasureView>| {
            p.paint(1344, 2992, LayerMask::default(), ctl, &r, m, &[], &areas, None);
            let t = std::time::Instant::now();
            for _ in 0..4 {
                p.paint(1344, 2992, LayerMask::default(), ctl, &r, m, &[], &areas, None);
            }
            println!("{what}: {:.1} ms", t.elapsed().as_secs_f64() * 1000. / 4.);
        };
        time(&mut p, "with the cap", Some(&m));
        p.open = true;
        time(&mut p, "the split on Layers", None);
    }
}

/// What the map's cells are doing, for the loading ring (2026-11-27, the owner: "a progress bar showing the percentage loaded ... hard to know sometimes if the network is stuck or there just isn't coverage in certain spots").
#[derive(Clone, Debug, PartialEq)]
pub enum LoadState {
    /// Coming in: the share of the view's cells in.
    Loading(f32),
    /// Nothing has come for a while: the share in, and why (the last fetch's failure, or that the network is slow to answer).
    Stalled(f32, String),
    /// Everything there is has come, and some of the view has nothing finer.
    NoFiner,
}

/// The loading ring's amber, when the cells have stopped coming.
const STALLED: u32 = ink(0xE0_A0_40, 255);

impl Panel {
    /// The loading ring's state as last given ([`Panel::set_loading`]), for a host's report.
    pub fn loading(&self) -> Option<&LoadState> {
        self.load.as_ref()
    }

    /// The cells' state for the loading ring, or None when the view is in (no ring, the orb alone); repaints only when it changes.
    pub fn set_loading(&mut self, state: Option<LoadState>) {
        if self.load != state {
            self.load = state;
            self.dirty = true;
        }
    }

    /// Whether the screen's centre is past the finest map there is (the map's `past_data`): the loading ring is blue then, not white (owner 2026-11-29: "do we change the ring colour or anything to indicate we zoomed past max at the center of the screen?").
    pub fn set_past_data(&mut self, past: bool) {
        if self.past_data != past {
            self.past_data = past;
            self.dirty = true;
        }
    }

    /// The loading ring (owner 2026-11-27: "no animations and do a black/white stroke around the mahere orb. Black when not loaded, then filling with white like a clock around the disk ... change the colour depending on network conditions"): a stroke round the orb's edge, black, filled with white clockwise from the top by the share of the view's cells in, gone when they all are (the orb alone says the view is in); amber filling and the reason under the beads when they have stopped coming, "No finer map here" there for a moment after a wait where the view has nothing finer, and "Overzoom" in blue while the screen's centre is past the finest map. Drawn as the state is, nothing easing.
    pub(super) fn paint_loading(&mut self, canvas: &mut Canvas) {
        if self.host_orb.is_some() {
            return;
        }
        let (gx, gy, gr) = self.gear;
        let font = self.font;
        // Loaded (owner 2026-12-13: "when it finishes loading get rid of the white/black stroke and show only the mahere icon, that way the user knows the load is complete"): no ring, but blue all round past the finest map.
        let ring = match &self.load {
            Some(LoadState::Loading(f)) => Some((*f, if self.past_data { PAST } else { WHITE })),
            Some(LoadState::Stalled(f, _)) => Some((*f, STALLED)),
            Some(LoadState::NoFiner) | None => self.past_data.then_some((1., PAST)),
        };
        let words = match &self.load {
            Some(LoadState::Stalled(_, why)) => Some(why.clone()),
            Some(LoadState::NoFiner) => Some("No finer map here".to_string()),
            // Past the finest map the blue rim says so in words, in its own blue (owner 2026-12-22: "Might put 'overzoom' in the same colour text so the user knows what it means").
            _ if self.past_data => Some("Overzoom".to_string()),
            _ => None,
        };
        if let Some(s) = words {
            let colour = match self.load {
                Some(LoadState::Stalled(..)) => STALLED,
                Some(LoadState::NoFiner) => hue::text(),
                _ => PAST,
            };
            let (x, y, width) = match self.safe {
                // Close under the orb, inside the box the place names keep clear of it (u · 1.6 below its edge; the stroke takes the first sixth of a unit). It sat under the beads' old row, a radius below, and the beads now sit beside the orb (2026-12-22 capture).
                Some(_) => (gx, gy + gr + self.round.u * 0.8, self.w as f32 * 0.6),
                None => (gx - gr + font * 0.2, gy + gr + font * 0.9, self.w as f32 * 0.6),
            };
            let style = fitted(&mut self.text, &s, font * 0.75, colour, width, 600);
            let tw = if self.safe.is_some() {
                self.text.draw_text_center(canvas, &s, x, y, &style, None, None)
            } else {
                self.text.draw_text_left(canvas, &s, x, y, &style, None, None)
            };
            // A capsule of the beads' own ground behind the words, so they read over any terrain or trail (2026-12-22: thin blue lettering straight on the map read faintly over green and a red line).
            let left = if self.safe.is_some() { x - tw / 2. } else { x };
            let half = font * 0.75 * 0.7;
            capsule(canvas, (left, y), (left + tw, y), half, hue::gear_bg());
        }
        // One solid disc behind the orb, a twelfth of its radius wider: what shows past the orb is the stroke (owner 2026-11-27: "Draw the black and colour in one pass after the orb with a larger radius, solid circle, and the stroke will do the rest. makes a square pie edge too").
        if let Some((f, fill)) = ring {
            pie(canvas, gx, gy, gr, gr * (1. + 1. / 12.), f, fill, BLACK);
        }
    }
}

/// A disc of radius `r` about `(x, y)` under what is painted, `fill` from straight up clockwise over `f` of the turn and `rest` the remainder, the two meeting on straight radial edges; pixels inside `inner` (where something opaque lies in front) passed over.
/// Each pixel's colour is the two's mix by how much of it lies on either side of the nearer edge, the logistic of [`cover`] across it, as the disc's rim is; the mix is of areas within the one pixel, a single layer, not one layer over another.
/// The angle (an arctangent, a sine and a logistic) is taken only within `NEAR` pixels of a radial edge, and the rim's logistic only within it of the rim: past that the logistic is 1 or 0 to the last bit of an f32 (past 4.2 pixels), so a pixel there is wholly `fill` or `rest` by which side of the edges it lies, told by two cross products.
#[allow(clippy::too_many_arguments)]
fn pie(canvas: &mut Canvas, x: f32, y: f32, inner: f32, r: f32, f: f32, fill: u32, rest: u32) {
    use std::f32::consts::{FRAC_PI_2, TAU};
    const NEAR: f32 = 6.;
    let (w, h) = (canvas.width, canvas.height);
    let sweep = f * TAU;
    let (sn, cs) = sweep.sin_cos();
    // WHY: the orb sits near the frame's top on ferros, and its disc may reach past an edge; PROOF: an unclipped box indexes outside the buffer, and a negative bound's cast would wrap.
    let x0 = (x - r - 2.).floor().max(0.) as usize;
    let y0 = (y - r - 2.).floor().max(0.) as usize;
    let x1 = ((x + r + 2.).ceil().max(0.) as usize).min(w);
    let y1 = ((y + r + 2.).ceil().max(0.) as usize).min(h);
    canvas.damage.add_bounds(x0, y0, x1, y1);
    // The ring's band two pixels either side, squared: the root and the angle only there (the orb inside it was a root a pixel).
    let (out, hole) = ((r + 2.) * (r + 2.), if inner > 2. { (inner - 2.) * (inner - 2.) } else { -1. });
    for py in y0..y1 {
        let dy = py as f32 + 0.5 - y;
        let dy2 = dy * dy;
        // The row scanned within the ring's reach, its hole passed over (each a pixel inside what the squared test says).
        let reach = |r2: f32| if r2 > dy2 { (r2 - dy2).sqrt() } else { -1. };
        let far = reach(out) + 1.;
        if far <= 0. {
            continue;
        }
        let gap = reach(hole) - 1.;
        // WHY the bounds: the reach comes from the ring's own radius and may pass the box at the frame's edge; PROOF: the row's slice ends at the frame, and a span past the box would index past it or draw outside the damage named.
        let at = |d: f32| (x - 0.5 + d).ceil().max(x0 as f32).min(x1 as f32) as usize;
        let till = |d: f32| ((x - 0.5 + d).floor() + 1.).max(x0 as f32).min(x1 as f32) as usize;
        let (xs, xe) = (at(-far), till(far));
        let (gs, ge) = if gap > 0. { (at(-gap), till(gap)) } else { (xe, xe) };
        let row = &mut canvas.pixels[py * w..(py + 1) * w];
        for px in (xs..gs.max(xs)).chain(ge.max(gs).max(xs)..xe) {
            let dx = px as f32 + 0.5 - x;
            let q = dx * dx + dy * dy;
            if q < hole || q > out {
                continue;
            }
            let rho = q.sqrt();
            // The distance to each radial edge (the pixel's offset across its line where the pixel lies on the edge's side of the centre, else its radius, as the quarter turn's cap below has it): straight up, and `sweep` clockwise from it.
            let d0 = if dy < 0. { dx.abs() } else { rho };
            let t = cs * dx + sn * dy;
            let d1 = if sn * dx - cs * dy > 0. { t.abs() } else { rho };
            let lit = if f >= 1. {
                1.
            } else if f <= 0. {
                0.
            } else if d0.min(d1) > NEAR {
                // Clockwise of up and short of `sweep`: within a half turn both, past one not between `sweep` and up.
                let inside = if sweep <= std::f32::consts::PI { dx > 0. && t < 0. } else { !(t >= 0. && dx < 0.) };
                inside as u8 as f32
            } else {
                // The share of the pixel on `fill`'s side: the distance to the nearer radial edge (out to a quarter turn from it, past which it is the farthest a pixel of this disc can be), signed by the side.
                let a = dx.atan2(-dy).rem_euclid(TAU);
                if a < sweep { cover(-rho * a.min(sweep - a).min(FRAC_PI_2).sin()) } else { cover(rho * (a - sweep).min(TAU - a).min(FRAC_PI_2).sin()) }
            };
            let k = if rho < r - NEAR { 1. } else { cover(rho - r) };
            // No channel carries: the two parts' coverages sum to the pixel's, at most 255 in each byte.
            let c = part(fill, lit * k) + part(rest, (1. - lit) * k);
            row[px] = row[px].under(c, BlendMode::Normal);
        }
    }
}

/// The loading ring's white and black: the white a stop under the panel's white (owner 2026-11-28: "a bit bright, let's go 1 stop darker"), half its light, 0xFF times the square root of a half in gamma-2 bytes.
const WHITE: u32 = ink(0xB4_B4_B4, 255);
/// The ring past the finest map: a blue a stop under white's level, unlike the network's amber.
const PAST: u32 = ink(0x50_8C_D8, 255);
const BLACK: u32 = ink(0x00_00_00, 255);

impl Panel {
    /// Whether `(x, y)` is on one of the circle's controls over the map (the orb, a bead, the tool bead or its bloom, the readout's cap): Mahere's own surface, where a pinch scales the interface (owner 2026-11-27: "First finger down calls the surface").
    pub(super) fn on_round_control(&self, x: f32, y: f32) -> bool {
        let near = |(bx, by, br): (f32, f32, f32)| (x - bx).powi(2) + (y - by).powi(2) <= (br * 1.15).powi(2);
        near(self.gear) || self.round.beads.iter().any(|&b| near(b)) || near(self.round.tool_drawn) || self.round.bloom_beads.iter().any(|&(bx, by, br, _)| near((bx, by, br))) || self.round.cap_top.is_some_and(|t| y >= t)
    }
}

