//! mahere's host-independent map core — the #pagetable edition. A frame is fetches: 32 px block grid → diamond UV → page table → plane fetch → LUT composite. No vectors, no reservoir, no source data at runtime: the renderer's entire diet is baked cells served by a CellStore through the clipmap residency layer. Frontends feed input and blit `canvas`.

pub mod areas;
pub mod colour;
pub mod ink;
pub mod labels;
pub mod plain_http;
pub mod plan;
pub mod probe;
pub mod raster;
pub mod residency;
pub mod route;
pub mod geocode;
pub mod search;
pub mod sh;
pub mod theme;
pub mod viewplan;

use std::sync::Arc;
use std::time::Instant;

use mahere_coord::Coord;
use mahere_tiles::TEX;
pub use raster::LayerMask;
use raster::{Contours, DEM_BASE_DEPTH, ElevRange, FrameLuts, VEC_BASE_DEPTH, build_hypso_lut, select_depth};
use residency::{CellStore, Residency};

pub const PPD_REF: f64 = 6000.;
pub const BG_RGB: u32 = 0x12141A;

/// Where the view stands in the frame, for a host whose frame is not all on show: its centre's offset from the frame's middle (x right, y down, pixels) and the radius about that centre the host shows, which the globe's fit keeps inside (`MapCore::ppd_floor`).
/// On ferros an app lives in a circle on the glass, tangent to the bottom of the camera cutout and the bottom of the screen, while its frame is the whole panel, so the circle's centre is half the cutout's height below the frame's middle (owner, 2026-11-12: "the earth isn't centered in the app circle").
/// Unset (desktop, Android) the view is the frame's middle and the whole frame, as it always was.
#[derive(Clone, Copy, Debug)]
pub struct View {
    pub dx: f64,
    pub dy: f64,
    pub radius: f64,
}

/// The view's three numbers as their bits (dx, dy, radius): read for every pixel the CPU raster places, so plain loads, no lock. Unset: the frame's middle and an unbounded radius.
static VIEW: [std::sync::atomic::AtomicU64; 3] = [std::sync::atomic::AtomicU64::new(0), std::sync::atomic::AtomicU64::new(0), std::sync::atomic::AtomicU64::new(f64::INFINITY.to_bits())];

/// The view's place in the frame, set by the host before its first frame and again when the host's word on it changes (ferros: the display's safe area, ferros WINDOWS.md "Drawn under the controls"), between frames; true when it changed.
pub fn set_view(v: View) -> bool {
    use std::sync::atomic::Ordering::Relaxed;
    let was = view();
    for (a, x) in VIEW.iter().zip([v.dx, v.dy, v.radius]) {
        a.store(x.to_bits(), Relaxed);
    }
    (was.dx, was.dy, was.radius) != (v.dx, v.dy, v.radius)
}

/// The view's place in the frame as the host last set it (`set_view`).
pub fn view() -> View {
    use std::sync::atomic::Ordering::Relaxed;
    let x = |i: usize| f64::from_bits(VIEW[i].load(Relaxed));
    View { dx: x(0), dy: x(1), radius: x(2) }
}

/// View state: the globe seen from far off, orthographically. The view is a rotation of the ball, kept as its basis in world coordinates (the unit sphere, x toward 0°N 0°E, z toward the north pole): screen right, screen up, and the axis toward the viewer, which is the camera point at the screen's centre. Latitude, longitude and bearing are read off it, never stored, so no pole is special: an unmarked ball (Nick 2026-10-10). ppd = pixels per degree of arc at the centre, so the whole globe is a disk of radius ppd·180/π pixels.
#[derive(Clone, Copy)]
pub struct Camera {
    basis: [[f64; 3]; 3],
    pub ppd: f64,
}

impl Camera {
    /// The view over (lat, lon) with screen up turned `bearing` radians clockwise from north.
    pub fn new(lat: f64, lon: f64, ppd: f64, bearing: f64) -> Camera {
        let (sl, cl) = lat.to_radians().sin_cos();
        let (so, co) = lon.to_radians().sin_cos();
        let east = [-so, co, 0.0];
        let north = [-sl * co, -sl * so, cl];
        let centre = [cl * co, cl * so, sl];
        let (sb, cb) = bearing.sin_cos();
        let right = [east[0] * cb - north[0] * sb, east[1] * cb - north[1] * sb, east[2] * cb - north[2] * sb];
        let up = [east[0] * sb + north[0] * cb, east[1] * sb + north[1] * cb, east[2] * sb + north[2] * cb];
        Camera { basis: [right, up, centre], ppd }
    }

    /// The camera whose view has this basis, made orthonormal again (the axis toward the viewer kept, right squared against it, up their cross).
    pub fn from_basis(b: [[f64; 3]; 3], ppd: f64) -> Camera {
        let c = normalize(b[2]);
        let d = dot(b[0], c);
        let r = normalize([b[0][0] - d * c[0], b[0][1] - d * c[1], b[0][2] - d * c[2]]);
        let u = cross(c, r);
        Camera { basis: [r, u, c], ppd }
    }

    pub fn basis(&self) -> [[f64; 3]; 3] {
        self.basis
    }

    /// Latitude of the camera point, degrees.
    pub fn lat(&self) -> f64 {
        self.basis[2][2].clamp(-1.0, 1.0).asin().to_degrees()
    }

    /// Longitude of the camera point, degrees in (−180, 180].
    pub fn lon(&self) -> f64 {
        self.basis[2][1].atan2(self.basis[2][0]).to_degrees()
    }

    /// Screen up's turn clockwise from north at the camera point, radians in [0, 2π). At a pole north is whichever meridian the longitude names, so the pair stays consistent.
    pub fn bearing(&self) -> f64 {
        let (sl, cl) = self.lat().to_radians().sin_cos();
        let (so, co) = self.lon().to_radians().sin_cos();
        let east = [-so, co, 0.0];
        let north = [-sl * co, -sl * so, cl];
        let r = self.basis[0];
        (-dot(r, north)).atan2(dot(r, east)).rem_euclid(core::f64::consts::TAU)
    }

    pub fn coslat(&self) -> f64 {
        let z = self.basis[2][2];
        (1.0 - z * z).max(0.0).sqrt()
    }

    /// Turn the view about its own axis by `delta` radians, screen up going clockwise: pure rotation of the ball, no angle read back, so it is as good at a pole as anywhere (Nick 2026-10-10: turning at a pole spun the globe, since the bearing read there is noise).
    pub fn rotate_view(&mut self, delta: f64) {
        let (s, c) = delta.sin_cos();
        let [r, u, centre] = self.basis;
        let right = [r[0] * c - u[0] * s, r[1] * c - u[1] * s, r[2] * c - u[2] * s];
        let up = [u[0] * c + r[0] * s, u[1] * c + r[1] * s, u[2] * c + r[2] * s];
        self.basis = [right, up, centre];
    }

    /// Turn the view about its own axis so screen up is this bearing (an absolute target, which at a pole means little; gestures turn by [`Camera::rotate_view`]).
    pub fn set_bearing(&mut self, bearing: f64) {
        let delta = bearing - self.bearing();
        self.rotate_view(delta);
    }

    /// Look at a place, screen up at this bearing.
    pub fn look_at(&mut self, lat: f64, lon: f64, bearing: f64) {
        *self = Camera::new(lat, lon, self.ppd, bearing);
    }

    /// The globe's radius on the screen, in pixels: pixels per radian of arc.
    pub fn radius(&self) -> f64 {
        self.ppd * 180.0 / core::f64::consts::PI
    }

    /// The unit vector of a place on the globe.
    pub fn unit(lat: f64, lon: f64) -> [f64; 3] {
        let (sl, cl) = lat.to_radians().sin_cos();
        let (so, co) = lon.to_radians().sin_cos();
        [cl * co, cl * so, sl]
    }

    /// The screen point the view looks along, where the camera point lands: the frame's middle, or where the host put it (`set_view`).
    pub fn centre(w: usize, h: usize) -> (f64, f64) {
        let v = view();
        (w as f64 * 0.5 + v.dx, h as f64 * 0.5 + v.dy)
    }

    /// The view-space direction of a screen point on the globe, the limb for a point past it.
    pub fn view_dir(&self, px: f64, py: f64, w: usize, h: usize) -> [f64; 3] {
        let r = self.radius();
        let (cx, cy) = Camera::centre(w, h);
        let mut x = (px - cx) / r;
        let mut y = (cy - py) / r;
        let rho2 = x * x + y * y;
        if rho2 >= 1.0 {
            let k = (1.0 - 1e-9) / rho2.sqrt();
            x *= k;
            y *= k;
        }
        [x, y, (1.0 - x * x - y * y).max(0.0).sqrt()]
    }

    /// Where a place lands on the screen. A place on the far side of the globe is pushed well outside the disk, so a mark there draws nowhere.
    pub fn geo_to_screen(&self, lat: f64, lon: f64, w: usize, h: usize) -> (f64, f64) {
        let p = Camera::unit(lat, lon);
        let r = self.radius();
        let mut x = dot(p, self.basis[0]) * r;
        let mut y = dot(p, self.basis[1]) * r;
        if dot(p, self.basis[2]) < 0.0 {
            let rho = (x * x + y * y).sqrt();
            if rho < 1e-6 {
                // The antipode itself has no direction: straight up and away.
                x = 0.0;
                y = r * 4.0;
            } else {
                let k = r * 4.0 / rho;
                x *= k;
                y *= k;
            }
        }
        let (cx, cy) = Camera::centre(w, h);
        (cx + x, cy - y)
    }

    /// The ground under a screen point. Past the limb the point is taken at the limb, so a corner off the globe still names ground (the renderers paint the background there).
    pub fn screen_to_geo(&self, px: f64, py: f64, w: usize, h: usize) -> (f64, f64) {
        let v = self.view_dir(px, py, w, h);
        let b = self.basis;
        let p = [
            v[0] * b[0][0] + v[1] * b[1][0] + v[2] * b[2][0],
            v[0] * b[0][1] + v[1] * b[1][1] + v[2] * b[2][1],
            v[0] * b[0][2] + v[1] * b[1][2] + v[2] * b[2][2],
        ];
        (p[2].clamp(-1.0, 1.0).asin().to_degrees(), p[1].atan2(p[0]).to_degrees())
    }

    /// Whether a screen point lies on the globe.
    pub fn on_globe(&self, px: f64, py: f64, w: usize, h: usize) -> bool {
        let (cx, cy) = Camera::centre(w, h);
        let (sx, sy) = (px - cx, py - cy);
        let r = self.radius();
        sx * sx + sy * sy <= r * r
    }

    /// Whether any of the screen lies off the globe: the frame's corner farthest from the view's centre is past the limb.
    pub fn limb_visible(&self, w: usize, h: usize) -> bool {
        let r = self.radius();
        let v = view();
        let (fx, fy) = (w as f64 * 0.5 + v.dx.abs(), h as f64 * 0.5 + v.dy.abs());
        fx * fx + fy * fy > r * r
    }
}

/// The sun's world direction from an azimuth (degrees clockwise from north) and altitude at a place: along that place's east, north and up.
fn sun_world_at(lat: f64, lon: f64, az_deg: f32, alt_deg: f32) -> [f64; 3] {
    let (sl, cl) = lat.to_radians().sin_cos();
    let (so, co) = lon.to_radians().sin_cos();
    let east = [-so, co, 0.0];
    let north = [-sl * co, -sl * so, cl];
    let up = [cl * co, cl * so, sl];
    let (sa, ca) = (az_deg as f64).to_radians().sin_cos();
    let (sh, ch) = (alt_deg as f64).to_radians().sin_cos();
    let (e, n, u) = (sa * ch, ca * ch, sh);
    [e * east[0] + n * north[0] + u * up[0], e * east[1] + n * north[1] + u * up[1], e * east[2] + n * north[2] + u * up[2]]
}

fn normalize(v: [f64; 3]) -> [f64; 3] {
    let n = dot(v, v).sqrt().max(1e-300);
    [v[0] / n, v[1] / n, v[2] / n]
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

/// Which way [`MapCore::turn_about`] turns the screen for a positive angle against the screen's own angles (y down): the sign that makes `hold_two`'s error shrink.
const TURN_SIGN: f64 = -1.0;

/// `v` turned about the unit axis `k` by `angle` (Rodrigues).
fn rotate(v: [f64; 3], k: [f64; 3], angle: f64) -> [f64; 3] {
    let (s, c) = angle.sin_cos();
    let kv = cross(k, v);
    let kd = dot(k, v) * (1.0 - c);
    [v[0] * c + kv[0] * s + k[0] * kd, v[1] * c + kv[1] * s + k[1] * kd, v[2] * c + kv[2] * s + k[2] * kd]
}

/// A stroke in progress: its screen points, the user layer as it was before it (for a cancel), the depth it draws at, and for a selection whether it adds or takes.
struct Stroke {
    /// Screen points with the brush width at each, from the pen's pressure.
    pts: Vec<(f64, f64, f64)>,
    depth: u8,
    add: bool,
    /// The stroke's job, fixed at its start: the S Pen inks with no tool picked.
    tool: ink::Tool,
}

#[derive(Clone, Copy)]
pub struct GpsFix {
    pub lat: f64,
    pub lon: f64,
    pub accuracy_m: f32,
    /// Height above the WGS84 ellipsoid, as the receiver gives it, and its vertical accuracy; None where it gave none.
    pub height_m: Option<f32>,
    pub v_accuracy_m: Option<f32>,
}

/// The map: all state and rendering, no host. Frontends call the input methods, drive `tick` until `converged`, and blit `canvas` (0xRRGGBB, row-major) after `render`.
/// How much wider the eraser is than the pen at the same pressure: cleaning up is broader work than writing.
const ERASER_WIDTH: f64 = 3.0;

pub struct MapCore {
    pub cam: Camera,
    res: Residency,
    luts: FrameLuts,
    luts_sun: (f32, f32, f64),
    /// The map's own sun, fixed to the screen: azimuth clockwise from screen up, altitude. The real sun never touches these (it once did, and the session kept the almanac's last place as the map's own light; Nick 2026-10-10: "it's def lit from the left").
    pub sun_az: f32,
    pub sun_alt: f32,
    /// The real sun's last azimuth and altitude from the almanac, true north and the horizon.
    real_az: f32,
    real_alt: f32,
    /// The sun as a direction in the world (the unit sphere), fixed while the ball turns under the camera; set from the azimuth and altitude at the camera point when they change, or by the almanac. The frame takes it into view space with the ball's basis, so no bearing is read, and the poles are nothing special (Nick 2026-10-10: the lighting jumped there).
    sun_world: [f64; 3],
    pub gps: Option<GpsFix>,
    pub canvas: Vec<u32>,
    canvas_w: usize,
    canvas_h: usize,
    /// What the canvas holds when `overlay_marks` drew it last and nothing else has since: its size and the box its marks cover, so the next clears that box alone; None when it holds anything else (a CPU frame, nothing yet).
    marks_at: Option<(usize, usize, PixelBox)>,
    /// The box the marks being drawn have touched so far (each stroke's own box, as `draw_segment` answers it).
    ink: PixelBox,
    vec_depth: u8,
    dem_depth: u8,
    /// The depths the camera's scale asks for (`select_depth`, its hysteresis kept on these); `vec_depth` and `dem_depth` are them less `depth_short`.
    vec_ideal: u8,
    dem_ideal: u8,
    /// How many depths coarser than the scale asks the plans are made: a host whose GPU holds fewer cells than a screen at the scale's depth names sets it (ferros: a block of the layer arena holds 20 to 104 cell planes, a 1080 x 2400 screen names 114 to 376 at its depth), so the cells asked for and kept are the ones it can draw; 0 by default.
    pub depth_short: u8,
    home: Camera,
    /// Measured cost of the last `render` call in milliseconds.
    pub last_frame_ms: f32,
    /// What the last traced frame reported ([`MapCore::trace_frame`]): the next is logged only when it differs.
    last_trace: Option<FrameTrace>,
    /// Pixels the screen's top-right marks (the compass, the heading and the zoom) move down, below a host's own controls there (the desktop's window buttons, Nick 2026-10-17); 0 on the phone.
    pub marks_top: f32,
    /// The screen's corner marks (the compass, the heading and the zoom) drawn: off where a host's own controls show the bearing (ferros: the circle's compass bead).
    pub marks: bool,
    pub last_straddle_blocks: usize,
    /// The last `plan`'s µs: preparing the view (`prepare`), the plan itself (`plan::plan_frame`), the residency's want; zeros for a plan from the cache.
    pub plan_us: [u64; 3],
    /// Why `tick` asked for a frame, counted: cells arrived, the map marked dirty, a route or its refinement landed, the wants said again changed the pool (a host says them on its console to find what keeps a still map drawing).
    pub tick_why: [u64; 4],
    /// Something changed since the last render (camera, sun, GPS). Reported by `tick` so shells that only draw on demand get a frame.
    dirty: bool,
    /// The cells the last frame wanted and the view's centre it sorted them by: `tick` says them to the residency again while it is unsettled, so the wants go on (the once-a-second resend, the retry of a failed cell) without a frame drawn for them.
    want_last: (Vec<mahere_tiles::CellKey>, (u64, u64)),
    /// Elevation range the last frame saw; the next frame's contour interval is fit to it (one loop, a frame late — close enough).
    last_range: ElevRange,
    /// The lighting environment (device frame); folded into `luts.light` with the bearing each time either changes.
    env: sh::Sh9,
    /// Contours on screen the interval is fit to.
    pub contours_on_screen: f32,
    /// The interval the last frame drew, metres.
    pub contour_interval: f32,
    /// The contour interval held by hand, metres; None fits it to the view's elevation span (Nick 2026-10-21: an Auto row to lock it in).
    pub contour_hold: Option<f32>,
    /// The next frame fits the whole globe to the screen (a fresh install's first view; the screen's size is known only then).
    fit_globe: bool,
    /// The next route found is framed: a route asked for by a person (a pin put down, a destination picked, the travel changed), never one navigation asked for again because the fix left it; a camera move while it is searched forgets it (Nick 2026-12-08: "zoom to fit when we get a route solution").
    fit_route: bool,
    /// A route came in to frame, at the next tick (which knows the screen).
    fit_due: bool,
    /// When the map was made, until its first view is complete (then logged).
    started: Option<Instant>,
    /// Since when the view has had cells missing, and how many arrived since: logged as the view's time to sharp once none is missing (ferros, 2026-11-14: "the map seems to be loading quite slow").
    unsharp: Option<(Instant, u64)>,
    /// Degrees the device is turned clockwise from north (0 when no sensor feeds it); the lighting turns against it.
    pub device_heading: f32,
    /// The device's rotation matrix from the orientation sensor, world (east, north, up) = R · device (x right, y up the screen, z out of it); identity without a sensor.
    pub device_rot: [f32; 9],
    /// Light the terrain by where the sun actually is, from the clock and the position.
    pub real_sun: bool,
    /// The front camera is the light: its latest frame, projected, replaces the sun and sky while it is on.
    pub real_light: bool,
    /// The camera's light, in the device frame at the latest rotation, held to the sphere's own level.
    probe: Option<sh::Sh9>,
    /// The world-fixed sphere the camera paints, and the lens its frames come through.
    sphere: Option<Box<probe::Sphere>>,
    lens: Option<probe::Lens>,
    /// The real sun's direction in the device frame, as last lit.
    sun_device: [f32; 3],
    /// Turn the map with the device so screen-up is the way the phone points.
    pub follow_heading: bool,
    /// Magnetic declination at the position, degrees, east positive: true heading = the sensor's magnetic heading + this.
    pub declination_deg: f32,
    /// Whether an orientation sensor has ever reported.
    pub have_rotation: bool,
    /// The layers as chosen (the drawn mask is their `effective()`).
    layer_mask: LayerMask,
    /// Where the pin was last drawn, so a fix that leaves it still or off screen costs no frame.
    last_pin: Option<(f32, f32)>,
    /// The last plan and what it was for.
    plan_cache: Option<(PlanKey, Arc<plan::FramePlan>)>,
    /// The last view plan (`plan_view`), the view it was for and the pool's version it was found over.
    view_plan_cache: Option<(ViewKey, u64, Arc<viewplan::ViewPlan>)>,
    /// The current measurement, if a point was tapped.
    measure: Option<Measure>,
    /// The last plan came from the cache: the view and the cells were as before.
    plan_cached: bool,
    /// The themes available (the built-ins until a host loads the vault's), the one in use, and a counter a GPU host watches to re-upload the tables.
    pub themes: Vec<theme::Theme>,
    pub theme: usize,
    style_version: u64,
    /// Bumped whenever the lighting is rebuilt, so a host can tell a light-only change from a cell arriving.
    light_version: u64,
    /// Measure from the fix rather than the screen centre, until the camera moves.
    pub lock_to_fix: bool,
    /// A tap measures (the ruler: a line from the origin, its distance and profile); off, a tap only tells what is there (Nick 2026-10-14: a plain tap shows info, not the distance line).
    pub ruler: bool,
    /// The user's own layer: ink and selection (see `ink`), what a touch does, the pen and its width in pixels.
    pub user: ink::UserLayer,
    pub tool: ink::Tool,
    pub pen: u8,
    /// The pen's colour, VSF RGB at gamma 2, and its opacity (Nick 2026-10-10: a mixer, not a selector).
    pub pen_colour: [u8; 4],
    /// Where-I-am (Nick 2026-11-15: "a few different where I am indicators, the one that's there is difficult to see"): shown or not, and its style, one of [`MARKER_STYLES`].
    pub marker_on: bool,
    pub marker_style: u8,
    /// The track being recorded, drawn as it grows (Nick: "Draw what's being recorded"), in its own colour.
    pub track: Vec<(f64, f64)>,
    /// The route's line and the recorded track drawn with the marks, half this many pixels wide, for a host whose map draws neither (ferros's GPU map, whose lettering is its glyphs alone: 2026-11-28, "The route itself doesn't show"); None where the lettering's strokes draw them.
    pub marks_lines: Option<f32>,
    /// The marks canvas being drawn front to back ([`Self::overlay_marks`]): strokes go under what is there.
    marks_under: bool,
    pub track_rgba: [u8; 4],
    pub track_version: u64,
    pub pen_width: f32,
    stroke: Option<Stroke>,
    /// The selection being drawn, as a screen mask (w × h bytes, 255 inside the closed curve), and a version for a renderer to notice a change; empty when none.
    pub preview: Vec<u8>,
    pub preview_version: u64,
    user_store: Option<Arc<dyn ink::UserStore>>,
    /// What the last tap found at its point, for the measurement strip.
    tap_info: Vec<String>,
    /// Cells' names as labels last read them; None for a resident cell with none.
    names_cache: labels::NamesCache,
    /// The geoid of the depth-2 cell last looked in, centimetres per texel (one cell covers a few hundred kilometres).
    geoid_cell: Option<(mahere_tiles::CellKey, Arc<Vec<i16>>)>,
    /// Cells replaced by a newer copy since a label worker last asked, for it to forget their names.
    names_reloaded: Vec<mahere_tiles::CellKey>,
    /// Navigation (Nick 2026-10-13): how a tap routes there, if it does; the route found and its version; the search running.
    pub travel: Option<route::Travel>,
    /// What a tap does with routes (Nick 2026-10-25): directions between two pins, or navigation to a destination from the fix.
    pub route_mode: RouteMode,
    /// Directions' start and end, latitude and longitude.
    pub pin_a: Option<(f64, f64)>,
    pub pin_b: Option<(f64, f64)>,
    /// Navigation's destination.
    pub nav_to: Option<(f64, f64)>,
    /// The place the search picked, marked until the search closes or a route takes it.
    pub found_at: Option<(f64, f64)>,
    /// Why the last search found no route.
    route_error: Option<String>,
    /// When the route on the map was last asked for (navigation asks again as the fix leaves it).
    route_asked: Option<Instant>,
    /// The cells' routing kept across searches.
    route_cache: Arc<route::RouteCache>,
    route: Option<Arc<route::Route>>,
    pub route_version: u64,
    route_rx: Option<std::sync::mpsc::Receiver<Result<route::Route, String>>>,
    /// A tap's cells being read from the device on a thread of their own (`read_tap`), and the label the tap landed on, said first when they come.
    tap_rx: Option<std::sync::mpsc::Receiver<TapRead>>,
    tap_first: Option<(String, String)>,
    /// The running route search's stop: set when another is asked for or the route is cleared, so the old one ends instead of computing beside the new.
    route_stop: Option<Arc<std::sync::atomic::AtomicBool>>,
    /// The found route again with the ground along it, when it comes ([`route::with_terrain`]).
    terrain_rx: Option<std::sync::mpsc::Receiver<route::Route>>,
    /// The route being drawn again through finer cells, and whether cells arrived since it last was (Nick 2026-10-26: zooming in on a stretch fixes its line).
    refine_rx: Option<std::sync::mpsc::Receiver<Option<route::Route>>>,
    refine_due: bool,
    refine_at: Option<Instant>,
}

type PlanKey = (u64, u64, u64, u64, usize, usize, u64, u8, u8);
/// A view: the camera's latitude, longitude, scale and bearing (their bits), the frame's size, the two depths.
type ViewKey = (u64, u64, u64, u64, usize, usize, u8, u8);

impl MapCore {
    pub fn new(store: Arc<dyn CellStore>, home: Camera) -> MapCore {
        MapCore::layered(store, None, home)
    }

    /// The map over published cells: the base from `store`, imagery and infrared from their own stores, fetched while a view shows them.
    pub fn layered(store: Arc<dyn CellStore>, layers: Option<residency::LayerStores>, home: Camera) -> MapCore {
        MapCore {
            cam: home,
            res: Residency::layered(store, layers),
            luts: FrameLuts {
                hypso: build_hypso_lut(),
                style: raster::Style::default(),
                sun: [0.0, 0.0, 1.0],
                mask: LayerMask::default(),
                dem_depth: DEM_BASE_DEPTH,
                contours: Contours { interval: 0.0, index_every: 5, m_per_px: 1.0, lo_m: 0.0, hi_m: 4000.0 },
                light: sh::Sh9::sun_and_sky(315.0, 40.0).quadratic((0.0, 1.0)),
                display: colour::Display::default(),
                compressed: true,
                pole: [0.0, 1.0, 0.0],
                disk: [0.0, 0.0, 1.0e9],
            },
            env: sh::Sh9::sun_and_sky(315.0, 40.0),
            luts_sun: (f32::NAN, f32::NAN, f64::NAN),
            sun_az: 315.0,
            sun_alt: 40.0,
            real_az: f32::NAN,
            real_alt: f32::NAN,
            sun_world: sun_world_at(home.lat(), home.lon(), 315.0, 40.0),
            gps: None,
            canvas: Vec::new(),
            canvas_w: 0,
            canvas_h: 0,
            marks_at: None,
            ink: PixelBox::EMPTY,
            vec_depth: VEC_BASE_DEPTH,
            dem_depth: DEM_BASE_DEPTH,
            vec_ideal: VEC_BASE_DEPTH,
            dem_ideal: DEM_BASE_DEPTH,
            depth_short: 0,
            home,
            last_frame_ms: 0.0,
            last_trace: None,
            marks_top: 0.0,
            marks: true,
            last_straddle_blocks: 0,
            plan_us: [0; 3],
            tick_why: [0; 4],
            dirty: true,
            want_last: (Vec::new(), (0, 0)),
            last_range: ElevRange::EMPTY,
            contours_on_screen: 32.0,
            contour_interval: 0.0,
            contour_hold: None,
            fit_globe: false,
            fit_route: false,
            fit_due: false,
            started: Some(Instant::now()),
            unsharp: None,
            device_heading: 0.0,
            device_rot: [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0],
            real_sun: false,
            real_light: false,
            probe: None,
            sphere: None,
            lens: None,
            sun_device: [0.0, 0.0, 1.0],
            follow_heading: false,
            declination_deg: 0.0,
            have_rotation: false,
            layer_mask: LayerMask::default(),
            last_pin: None,
            plan_cache: None,
            view_plan_cache: None,
            measure: None,
            plan_cached: false,
            themes: theme::builtin(),
            theme: 0,
            style_version: 0,
            light_version: 0,
            lock_to_fix: false,
            ruler: false,
            user: ink::UserLayer::default(),
            tool: ink::Tool::None,
            pen: 0,
            pen_colour: [230, 40, 40, 255],
            marker_on: true,
            marker_style: 0,
            track: Vec::new(),
            marks_lines: None,
            marks_under: false,
            track_rgba: TRACK_RGBA,
            track_version: 0,
            pen_width: 6.0,
            stroke: None,
            preview: Vec::new(),
            preview_version: 0,
            user_store: None,
            tap_info: Vec::new(),
            names_cache: Default::default(),
            names_reloaded: Vec::new(),
            geoid_cell: None,
            travel: None,
            route_mode: RouteMode::Off,
            pin_a: None,
            pin_b: None,
            nav_to: None,
            found_at: None,
            route_error: None,
            route_asked: None,
            route_cache: Arc::new(route::RouteCache::default()),
            route: None,
            route_version: 0,
            route_rx: None,
            tap_rx: None,
            tap_first: None,
            route_stop: None,
            terrain_rx: None,
            refine_rx: None,
            refine_due: false,
            refine_at: None,
        }
    }

    // ==================== INPUT ====================

    /// The ball stays a ball: the basis made orthonormal again after a turn.
    pub fn clamp_camera(&mut self) {
        self.cam = Camera::from_basis(self.cam.basis(), self.cam.ppd);
    }

    /// Pan by a screen-pixel delta: the ground at the centre goes that far across the screen, the globe turning under the camera.
    pub fn pan(&mut self, dx: f64, dy: f64, w: usize, h: usize) {
        let (cx, cy) = Camera::centre(w, h);
        let (lat, lon) = self.cam.screen_to_geo(cx, cy, w, h);
        self.place_anchor(lat, lon, cx + dx, cy + dy, w, h);
    }

    /// A fresh install's first view (Nick 2026-10-22): the whole globe, centred on the GPS fix when there is one and anywhere at all when not, turned any way; the globe fits the screen at the first frame.
    pub fn fresh_globe(&mut self, at: Option<(f64, f64)>) {
        // A seed from the clock: nothing here needs more than a different place each install.
        let mut x = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos() as u64) ^ 0x9E37_79B9_7F4A_7C15;
        let mut next = move || {
            x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = x;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            (z ^ (z >> 31)) as f64 / u64::MAX as f64
        };
        // Uniform over the sphere: the sine of the latitude even, not the latitude.
        let (lat, lon) = at.unwrap_or_else(|| ((2.0 * next() - 1.0).asin().to_degrees(), next() * 360.0 - 180.0));
        let bearing = next() * core::f64::consts::TAU;
        self.cam = Camera::new(lat, lon, 1.0, bearing);
        self.fit_globe = true;
        self.dirty = true;
    }

    /// The heavier (index) contours' spacing in metres, while the terrain's contours draw (not the geoid's, whose interval is its own).
    pub fn contour_major(&self) -> Option<f32> {
        let m = self.luts.mask;
        (m.contours && !m.geoid && self.luts.contours.interval > 0.0).then(|| self.luts.contours.interval * self.luts.contours.index_every as f32)
    }

    /// The globe's base set while it is coming in: the share of the ten depth-0 cells loaded, None once all are (or with nothing to wait for).
    pub fn globe_loading(&self) -> Option<f32> {
        let n = self.res.globe_bases();
        (n < 10).then_some(n as f32 / 10.0)
    }

    /// The least pixels per degree a screen may show: the whole globe as a disk filling 94% of the largest disk about the view's centre that shows, inside the frame and the host's radius (`set_view`); unset, the shorter side.
    /// The mins are that disk's geometry, the nearest of the frame's four edges and the host's circle, not a guard: with no view set they are the shorter side's half, as before.
    pub fn ppd_floor(w: usize, h: usize) -> f64 {
        let v = view();
        let fit = (w as f64 * 0.5 - v.dx.abs()).min(h as f64 * 0.5 - v.dy.abs()).min(v.radius);
        (0.94 * fit * core::f64::consts::PI / 180.0).max(1.0)
    }

    /// Exact geo-anchored zoom: the geography under (ax, ay) stays there.

    pub fn zoom_about(&mut self, factor: f64, ax: f64, ay: f64, w: usize, h: usize) {
        let (alat, alon) = self.cam.screen_to_geo(ax, ay, w, h);
        self.cam.ppd = (self.cam.ppd * factor).clamp(Self::ppd_floor(w, h), 4_000_000.);
        self.place_anchor(alat, alon, ax, ay, w, h);
    }

    /// Re-solve the camera so (alat, alon) sits at screen (ax, ay): the globe turns, in view space, by the one rotation that carries the anchor from where it appears to where it should, about the axis between the two. Exact at every zoom, the limb included, and parallel transport along the way, so a pan near or across a pole does not spin the map (Nick 2026-10-09).
    pub fn place_anchor(&mut self, alat: f64, alon: f64, ax: f64, ay: f64, w: usize, h: usize) {
        let b = self.cam.basis();
        let p = Camera::unit(alat, alon);
        let from = [dot(p, b[0]), dot(p, b[1]), dot(p, b[2])];
        let to = self.cam.view_dir(ax, ay, w, h);
        let mut axis = cross(from, to);
        let n = dot(axis, axis).sqrt();
        let angle = dot(from, to).clamp(-1.0, 1.0).acos();
        if n < 1e-12 {
            if angle < 1e-9 {
                self.camera_moved(w, h);
                return;
            }
            // Antipodal: half a turn about any axis across the line, screen up.
            axis = [0.0, 1.0, 0.0];
        } else {
            axis = [axis[0] / n, axis[1] / n, axis[2] / n];
        }
        // The rotation acts in view space; the basis vectors (world) move by its rows: new row_i = Σ_j D_ij row_j, where D's columns are the turned axes.
        let e = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        let cols = [rotate(e[0], axis, angle), rotate(e[1], axis, angle), rotate(e[2], axis, angle)];
        let mut nb = [[0.0; 3]; 3];
        for i in 0..3 {
            for k in 0..3 {
                nb[i][k] = cols[0][i] * b[0][k] + cols[1][i] * b[1][k] + cols[2][i] * b[2][k];
            }
        }
        self.cam = Camera::from_basis(nb, self.cam.ppd);
        self.clamp_camera();
        self.camera_moved(w, h);
    }

    /// Turn the ball by `angle` radians about the view direction of screen point (ax, ay): the ground there stays there and everything turns about it, as a twist of two fingers turns the map about their midpoint.
    /// `rotate_view` turns about the camera point instead; a turn there followed by `place_anchor` leaves a twist off the camera point (2026-11-12: fingers turned 45 degrees about a point a third of the screen from the view's centre at a region's scale ended 5 pixels from their ground).
    pub fn turn_about(&mut self, angle: f64, ax: f64, ay: f64, w: usize, h: usize) {
        let b = self.cam.basis();
        let axis = self.cam.view_dir(ax, ay, w, h);
        let e = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        let cols = [rotate(e[0], axis, angle), rotate(e[1], axis, angle), rotate(e[2], axis, angle)];
        let mut nb = [[0.0; 3]; 3];
        for i in 0..3 {
            for k in 0..3 {
                nb[i][k] = cols[0][i] * b[0][k] + cols[1][i] * b[1][k] + cols[2][i] * b[2][k];
            }
        }
        self.cam = Camera::from_basis(nb, self.cam.ppd);
        self.unlock_measure();
        self.camera_moved(w, h);
    }

    /// Two fingers holding the ground they came down on: the ground under their midpoint at the start (`mid`) put under their midpoint now, then the ball turned about it until the line from finger a's ground to finger b's runs as the fingers do (`ga`, `gb`: the ground each came down on). The scale is the caller's (the fingers' distance against their first).
    /// Two passes of the turn and the scale: off the camera point the ball's turn about the midpoint and the scale's ratio are not quite the screen's (the orthographic view foreshortens them), the second pass takes what the first left.
    #[allow(clippy::too_many_arguments)]
    pub fn hold_two(&mut self, mid: (f64, f64), ga: (f64, f64), gb: (f64, f64), a: (f64, f64), b: (f64, f64), w: usize, h: usize) {
        let (mx, my) = ((a.0 + b.0) * 0.5, (a.1 + b.1) * 0.5);
        let want = (b.1 - a.1).atan2(b.0 - a.0);
        let want_d = (b.0 - a.0).hypot(b.1 - a.1);
        for _ in 0..2 {
            self.place_anchor(mid.0, mid.1, mx, my, w, h);
            let (pa, pb) = (self.cam.geo_to_screen(ga.0, ga.1, w, h), self.cam.geo_to_screen(gb.0, gb.1, w, h));
            let now = (pb.1 - pa.1).atan2(pb.0 - pa.0);
            // The error the short way round, in (-pi, pi].
            let err = (want - now + core::f64::consts::PI).rem_euclid(core::f64::consts::TAU) - core::f64::consts::PI;
            self.turn_about(TURN_SIGN * err, mx, my, w, h);
            // The scale too: off the camera point the screen's distance between the two grounds is foreshortened from the scale's ratio.
            let (pa, pb) = (self.cam.geo_to_screen(ga.0, ga.1, w, h), self.cam.geo_to_screen(gb.0, gb.1, w, h));
            let now_d = (pb.0 - pa.0).hypot(pb.1 - pa.1);
            // WHY: two fingers past the limb take their ground at the limb, both at the same point when they lie on one ray from the ball's centre: no distance to scale by (a ppd of infinity or NaN would lose the camera).
            if now_d > 0.0 {
                self.set_ppd(self.cam.ppd * want_d / now_d);
            }
        }
        self.place_anchor(mid.0, mid.1, mx, my, w, h);
        // The two grounds' own midpoint on the screen onto the fingers' (on the ball the ground under their midpoint is not the midpoint of theirs: a pixel or so at a region's scale).
        let (pa, pb) = (self.cam.geo_to_screen(ga.0, ga.1, w, h), self.cam.geo_to_screen(gb.0, gb.1, w, h));
        let c = self.cam.screen_to_geo((pa.0 + pb.0) * 0.5, (pa.1 + pb.1) * 0.5, w, h);
        self.place_anchor(c.0, c.1, mx, my, w, h);
    }

    /// Turn the view by `delta` radians clockwise.
    pub fn rotate_view(&mut self, delta: f64) {
        self.cam.rotate_view(delta);
        self.unlock_measure();
        self.dirty = true;
    }

    pub fn set_bearing(&mut self, bearing: f64) {
        self.cam.set_bearing(bearing.rem_euclid(core::f64::consts::TAU));
        self.unlock_measure();
        self.dirty = true;
    }

    pub fn set_ppd(&mut self, ppd: f64) {
        self.cam.ppd = ppd.clamp(6., 4_000_000.);
        self.unlock_measure();
        self.dirty = true;
    }

    /// Look at a place: the camera point goes there, north up, at the zoom given or the one it has.
    /// The map centred on the GPS fix, the zoom kept (Nick 2026-10-14: a go-to-my-location button); false without a fix.
    pub fn locate(&mut self, w: usize, h: usize) -> bool {
        let Some(g) = self.gps else { return false };
        self.go_to(g.lat, g.lon, None, w, h);
        true
    }

    pub fn go_to(&mut self, lat: f64, lon: f64, ppd: Option<f64>, w: usize, h: usize) {
        self.cam.look_at(lat, lon, 0.0);
        if let Some(p) = ppd {
            self.cam.ppd = p.clamp(Self::ppd_floor(w, h), 4_000_000.);
        }
        self.clamp_camera();
        self.camera_moved(w, h);
    }

    /// The camera framing these places, the bearing kept: the middle of their box on the screen at the view's centre, at the scale where the box fits the view with an eighth to spare (as a track is framed). The box is taken in the screen's own plane, so the fit is right at any size, a hemisphere's included.
    pub fn frame(&mut self, pts: &[(f64, f64)], w: usize, h: usize) {
        let bearing = self.cam.bearing();
        let units: Vec<[f64; 3]> = pts.iter().map(|&(la, lo)| Camera::unit(la, lo)).collect();
        let sum = units.iter().fold([0.0; 3], |s, p| [s[0] + p[0], s[1] + p[1], s[2] + p[2]]);
        let n = dot(sum, sum).sqrt();
        // Places spread evenly round the globe have no middle to look at: the camera stays.
        if n < 1e-12 {
            return;
        }
        let at = |v: [f64; 3]| (v[2].asin().to_degrees(), v[1].atan2(v[0]).to_degrees());
        let mid = at([sum[0] / n, sum[1] / n, sum[2] / n]);
        let mut cam = Camera::new(mid.0, mid.1, self.cam.ppd, bearing);
        // The places on the screen's plane, a unit globe: their box about the camera point.
        let plane = |cam: &Camera| -> Vec<(f64, f64)> {
            let b = cam.basis();
            units.iter().map(|&p| (dot(p, b[0]), dot(p, b[1]))).collect()
        };
        // The box's middle, put at the view's centre: the point of the globe that lands there. The box seen from there is a little other than from before (the projection bends it), so again, each pass leaving the square of the last's error: four leave none a pixel shows.
        for _ in 0..4 {
            let uv = plane(&cam);
            let (lo, hi) = uv.iter().fold(((f64::MAX, f64::MAX), (f64::MIN, f64::MIN)), |(lo, hi), &(u, v)| ((lo.0.min(u), lo.1.min(v)), (hi.0.max(u), hi.1.max(v))));
            let (uc, vc) = ((lo.0 + hi.0) / 2.0, (lo.1 + hi.1) / 2.0);
            let b = cam.basis();
            // Inside the disk: a route never spans a hemisphere (the search gives up long before).
            let z = (1.0 - uc * uc - vc * vc).sqrt();
            let c = [uc * b[0][0] + vc * b[1][0] + z * b[2][0], uc * b[0][1] + vc * b[1][1] + z * b[2][1], uc * b[0][2] + vc * b[1][2] + z * b[2][2]];
            let middle = at(c);
            cam = Camera::new(middle.0, middle.1, self.cam.ppd, bearing);
        }
        // The scale: the farthest place across, up and from the centre against the room the view has each way (as `ppd_floor` measures it).
        let uv = plane(&cam);
        let (across, up, out) = uv.iter().fold((0.0f64, 0.0f64, 0.0f64), |m, &(u, v)| (m.0.max(u.abs()), m.1.max(v.abs()), m.2.max((u * u + v * v).sqrt())));
        let view = view();
        let spare = 1. - 1. / ((1 << 3) as f64);
        let radius = spare * ((w as f64 * 0.5 - view.dx.abs()) / across).min((h as f64 * 0.5 - view.dy.abs()) / up).min(view.radius / out);
        // The zoom's own bounds, as a pinch has them: the globe never smaller than the screen fits, and a route a few metres long not past the finest zoom (its scale there is infinite for a single place).
        cam.ppd = (radius * core::f64::consts::PI / 180.0).clamp(Self::ppd_floor(w, h), 4_000_000.);
        self.cam = cam;
        self.clamp_camera();
        self.unlock_measure();
        self.dirty = true;
    }

    // ==================== INK AND SELECTION ====================

    /// The depth a mark is drawn at: one above what the view wants, so a texel is one to two pixels wide (the view's own depth puts texels under a pixel, for the supersampled render, and a mark there would be a sprinkle).
    fn draw_depth(&self) -> u8 {
        select_depth(self.cam.ppd, self.vec_ideal, VEC_BASE_DEPTH).saturating_sub(1)
    }

    pub fn set_tool(&mut self, tool: ink::Tool) {
        if self.tool != tool {
            self.cancel_stroke();
            self.tool = tool;
            self.dirty = true;
        }
    }

    pub fn set_pen(&mut self, pen: u8) {
        self.pen = pen % ink::PENS.len() as u8;
        let c = ink::PENS[self.pen as usize];
        self.pen_colour = [c[0], c[1], c[2], 255];
    }

    pub fn set_pen_colour(&mut self, rgba: [u8; 4]) {
        self.pen_colour = rgba;
    }

    /// The marker shown or not, and its style.
    pub fn set_marker(&mut self, on: bool, style: u8) {
        if (on, style) != (self.marker_on, self.marker_style) {
            (self.marker_on, self.marker_style) = (on, style % MARKER_STYLES.len() as u8);
            self.dirty = true;
        }
    }

    /// The recorded track's colour.
    pub fn set_track_colour(&mut self, rgba: [u8; 4]) {
        if rgba != self.track_rgba {
            self.track_rgba = rgba;
            self.track_version += 1;
            self.dirty = true;
        }
    }

    /// A new track: what was drawn of the last one is let go.
    pub fn track_clear(&mut self) {
        if !self.track.is_empty() {
            self.track.clear();
            self.track_version += 1;
            self.dirty = true;
        }
    }

    /// A recorded fix onto the drawn track.
    pub fn track_push(&mut self, lat: f64, lon: f64) {
        self.track.push((lat, lon));
        self.track_version += 1;
        self.dirty = true;
    }

    /// The marker as this frame places it: where, the accuracy's radius in pixels, the style, and which way the phone faces on the screen (radians clockwise from up) when the heading is known; None with the marker off or no fix.
    pub fn marker(&self, w: usize, h: usize) -> Option<Marker> {
        if !self.marker_on {
            return None;
        }
        let (x, y, r) = self.gps_screen(w, h)?;
        let heading = self.have_rotation.then(|| (self.true_heading() - self.cam.bearing().to_degrees() as f32).to_radians());
        Some(Marker { x, y, accuracy_px: r, style: self.marker_style, heading })
    }

    /// Where the user's cells are kept; loading what is there.
    pub fn set_user_store(&mut self, store: Arc<dyn ink::UserStore>) {
        for (k, bytes) in store.load_all() {
            self.user.load(k, &bytes);
        }
        self.user.loaded();
        self.user_store = Some(store);
        self.dirty = true;
    }

    /// The cells a stroke changed, encoded and written on a thread of their own: the encode is the slow part, and the touch must not wait for it.
    fn save_user(&mut self) {
        let dirty = self.user.take_dirty_cells();
        if dirty.is_empty() {
            return;
        }
        if let Some(store) = &self.user_store {
            let store = store.clone();
            std::thread::spawn(move || {
                for (k, cell) in dirty {
                    match cell {
                        Some(c) => store.put(k, &ink::encode_user_cell(&c)),
                        None => store.delete(k),
                    }
                }
            });
        }
    }

    /// The depth the map draws its lines at.
    pub fn vec_depth(&self) -> u8 {
        self.vec_depth
    }

    pub fn stroke_active(&self) -> bool {
        self.stroke.is_some()
    }

    /// The brush's width at a pressure: the pen's width at a middle pressure (a finger's), half of it at a touch, over one and a half times it pressed hard (Nick 2026-10-10: a legit brush).
    fn brush_width(&self, pressure: f64) -> f64 {
        self.pen_width as f64 * (0.4 + 1.2 * pressure.clamp(0.0, 1.0))
    }

    /// A touch down with a tool, at a pressure 0..1 (a finger passes 0.5): the pen stamps its first dot; the selection remembers where it started (inside the selection takes, outside adds).
    pub fn begin_stroke(&mut self, x: f64, y: f64, pressure: f64, w: usize, h: usize) {
        self.begin_stroke_as(self.tool, x, y, pressure, w, h);
    }

    /// A touch down doing a given job, whatever tool is picked: a stylus inks even with none (Nick 2026-10-13: the pen always writes on the map).
    pub fn begin_stroke_as(&mut self, tool: ink::Tool, x: f64, y: f64, pressure: f64, w: usize, h: usize) {
        if tool == ink::Tool::None {
            return;
        }
        let depth = self.draw_depth();
        let add = !self.user.selected_at(&self.cam, w, h, depth, x, y);
        let width = self.brush_width(pressure);
        self.user.begin_undo();
        self.stroke = Some(Stroke { pts: vec![(x, y, width)], depth, add, tool });
        if tool == ink::Tool::Pen {
            let c = self.pen_colour;
            self.user.stroke(&self.cam, w, h, depth, &[(x, y, width)], [c[0], c[1], c[2]], c[3] as f32 / 255.0);
        }
        if tool == ink::Tool::Erase {
            self.user.erase(&self.cam, w, h, depth, &[(x, y, width * ERASER_WIDTH)]);
        }
        self.dirty = true;
    }

    /// The touch moved: the pen stamps the segment, its width following the pressure; the selection grows its curve and the preview closes it.
    pub fn extend_stroke(&mut self, x: f64, y: f64, pressure: f64, w: usize, h: usize) {
        let Some(st) = &mut self.stroke else { return };
        let last = *st.pts.last().unwrap();
        if (x - last.0).abs() < 0.5 && (y - last.1).abs() < 0.5 {
            return;
        }
        let width = self.pen_width as f64 * (0.4 + 1.2 * pressure.clamp(0.0, 1.0));
        st.pts.push((x, y, width));
        let depth = st.depth;
        match st.tool {
            ink::Tool::Pen => {
                let seg = [last, (x, y, width)];
                let c = self.pen_colour;
                self.user.stroke(&self.cam, w, h, depth, &seg, [c[0], c[1], c[2]], c[3] as f32 / 255.0);
            }
            ink::Tool::Erase => self.user.erase(&self.cam, w, h, depth, &[(last.0, last.1, last.2 * ERASER_WIDTH), (x, y, width * ERASER_WIDTH)]),
            ink::Tool::Select => self.rebuild_preview(w, h),
            ink::Tool::None => {}
        }
        self.dirty = true;
    }

    /// The touch lifted: the pen's mark stands; the selection's curve is closed and applied. Either is saved.
    pub fn end_stroke(&mut self, w: usize, h: usize) {
        let Some(st) = self.stroke.take() else { return };
        if st.tool == ink::Tool::Select && st.pts.len() >= 3 {
            let poly: Vec<(f64, f64)> = st.pts.iter().map(|p| (p.0, p.1)).collect();
            self.user.select(&self.cam, w, h, st.depth, &poly, st.add);
        }
        self.user.commit_undo();
        self.preview.clear();
        self.preview_version += 1;
        self.save_user();
        self.dirty = true;
    }

    /// A second finger, or a tool change, mid-stroke: everything the stroke did is undone.
    pub fn cancel_stroke(&mut self) {
        if self.stroke.take().is_some() {
            self.user.rollback_undo();
            self.preview.clear();
            self.preview_version += 1;
            self.dirty = true;
        }
    }

    /// The selection's curve so far, closed back to its start and filled, as the screen mask.
    fn rebuild_preview(&mut self, w: usize, h: usize) {
        let Some(st) = &self.stroke else { return };
        let poly_v: Vec<(f64, f64)> = st.pts.iter().map(|p| (p.0, p.1)).collect();
        let poly = &poly_v;
        self.preview.clear();
        self.preview.resize(w * h, 0);
        if poly.len() < 3 {
            self.preview_version += 1;
            return;
        }
        let (mut y0, mut y1) = (f64::MAX, f64::MIN);
        for p in poly {
            y0 = y0.min(p.1);
            y1 = y1.max(p.1);
        }
        let y0 = y0.floor().max(0.0) as usize;
        let y1 = (y1.ceil().max(0.0) as usize).min(h.saturating_sub(1));
        let mut xs: Vec<f64> = Vec::new();
        for py in y0..=y1 {
            let yc = py as f64 + 0.5;
            xs.clear();
            for i in 0..poly.len() {
                let (a, b) = (poly[i], poly[(i + 1) % poly.len()]);
                if (a.1 <= yc) != (b.1 <= yc) {
                    xs.push(a.0 + (yc - a.1) / (b.1 - a.1) * (b.0 - a.0));
                }
            }
            xs.sort_by(|a, b| a.partial_cmp(b).unwrap());
            for pair in xs.chunks(2) {
                if pair.len() < 2 {
                    break;
                }
                let x0 = pair[0].round().max(0.0) as usize;
                let x1 = (pair[1].round().max(0.0) as usize).min(w);
                for px in x0..x1 {
                    self.preview[py * w + px] = 255;
                }
            }
        }
        self.preview_version += 1;
    }

    pub fn clear_ink(&mut self) {
        self.cancel_stroke();
        self.user.clear_ink();
        self.save_user();
        self.dirty = true;
    }

    pub fn clear_selection(&mut self) {
        self.cancel_stroke();
        self.user.clear_selection();
        self.save_user();
        self.dirty = true;
    }

    /// An area's shape shown as the selection, replacing what was selected.
    pub fn show_selection(&mut self, planes: Vec<(mahere_tiles::CellKey, mahere_tiles::CovCell)>) {
        self.cancel_stroke();
        self.user.load_selection(planes);
        self.save_user();
        self.dirty = true;
    }

    /// The depth a selection would be drawn at now: what a new area asks for by default, clamped to what areas may ask.
    pub fn area_depth(&self) -> u8 {
        self.draw_depth().clamp(areas::AREA_MIN_DEPTH, areas::AREA_MAX_DEPTH)
    }

    pub fn go_home(&mut self, w: usize, h: usize) {
        self.cam = self.home;
        self.camera_moved(w, h);
    }

    pub fn adjust_sun(&mut self, daz: f32, dalt: f32) {
        self.sun_az = (self.sun_az + daz).rem_euclid(360.0);
        self.sun_alt = (self.sun_alt + dalt).clamp(5.0, 85.0);
        self.sun_world = sun_world_at(self.cam.lat(), self.cam.lon(), self.sun_az, self.sun_alt);
        self.dirty = true;
    }

    /// The sun in view space: screen right, up, toward the viewer.
    fn sun_view(&self) -> [f32; 3] {
        let b = self.cam.basis();
        let s = self.sun_world;
        [dot(b[0], s) as f32, dot(b[1], s) as f32, dot(b[2], s) as f32]
    }

    /// A fix redraws only when the pin is on screen and has moved by a pixel (Nick 2026-10-06): a phone sitting still gets no frame per second from its GPS.
    /// The geoid's height above the WGS84 ellipsoid at a place, metres (EGM2008, baked into the planet's depth-2 cells): from the device alone, never the network.
    pub fn geoid_at(&mut self, lat: f64, lon: f64) -> Option<f32> {
        const DEPTH: u8 = 2;
        let c = Coord::from_lat_lon(lat, lon);
        let key = mahere_tiles::CellKey { depth: DEPTH, prefix: c.raw() >> (60 - 2 * DEPTH as u32) };
        if self.geoid_cell.as_ref().is_none_or(|(k, _)| *k != key) {
            let plane = match self.res.store().get_local(key) {
                residency::Fetch::Bytes(b) => mahere_tiles::decode_geoid_only(&b)?,
                _ => return None,
            };
            self.geoid_cell = Some((key, Arc::new(plane)));
        }
        let (iu, iv) = c.uv();
        let i = raster::tri_index((iu as i64) << 16, (iv as i64) << 16, 16 + (22 - DEPTH as u32));
        self.geoid_cell.as_ref().and_then(|(_, p)| p.get(i)).map(|&cm| cm as f32 / 100.0)
    }

    /// The fix's height above sea level, the receiver's height less the geoid, with its vertical accuracy (Nick 2026-10-13: the GPS readout above sea level).
    pub fn gps_sea_level(&mut self) -> Option<(f32, Option<f32>)> {
        let g = self.gps?;
        let h = g.height_m?;
        Some((h - self.geoid_at(g.lat, g.lon)?, g.v_accuracy_m))
    }

    pub fn set_gps(&mut self, fix: GpsFix) {
        self.gps = Some(fix);
        let (w, h) = (self.canvas_w, self.canvas_h);
        if w == 0 || h == 0 {
            self.dirty = true;
            return;
        }
        let (x, y) = self.cam.geo_to_screen(fix.lat, fix.lon, w, h);
        let (x, y) = (x as f32, y as f32);
        let px_per_m = (self.cam.ppd / 111_320.0) as f32;
        let r = (fix.accuracy_m * px_per_m).clamp(6.0, 4000.0);
        let on_screen = x + r >= 0.0 && y + r >= 0.0 && x - r <= w as f32 && y - r <= h as f32;
        let moved = self.last_pin.is_none_or(|(lx, ly)| (lx - x).abs() >= 1.0 || (ly - y).abs() >= 1.0);
        if on_screen && moved {
            self.last_pin = Some((x, y));
            self.dirty = true;
        }
    }

    /// The client's layer filter: which of dem / land / water / line draw.
    /// Hold the contour interval where it is now (true), or fit it to each view again (false).
    pub fn hold_contours(&mut self, hold: bool) {
        self.contour_hold = hold.then(|| self.contour_interval.max(0.5));
        self.mark_dirty();
    }

    /// A view's wanted cells, with the globe's ten depth-0 cells always: the base set every view falls back to, loaded first on a fresh install with the ring round the globe (Nick 2026-10-22), and the geoid's source at every zoom (2026-10-19).
    /// A frame's wants to the residency, kept for `tick` to say again while the residency is unsettled.
    fn want_cells(&mut self, want: Vec<mahere_tiles::CellKey>, center: (u64, u64)) {
        self.want_last.0.clear();
        self.want_last.0.extend_from_slice(&want);
        self.want_last.1 = center;
        self.res.want(want, center);
    }

    fn with_globe(&self, mut want: Vec<mahere_tiles::CellKey>) -> Vec<mahere_tiles::CellKey> {
        for d in 0..10u8 {
            let k = mahere_tiles::CellKey::from_grid(d, 0, 0, 0);
            if !want.contains(&k) {
                want.push(k);
            }
        }
        want
    }

    pub fn layers(&self) -> LayerMask {
        self.layer_mask
    }

    /// The client's choices as made; what draws is `effective()` of them.
    pub fn set_layers(&mut self, mask: LayerMask) {
        self.layer_mask = mask;
        self.luts.mask = mask.effective();
        // The image layers come with each cell only while a view shows them: true colour, or the infrared alone.
        let mut want = match (mask.imagery, mask.infrared) {
            (true, false) => residency::WANT_IMG,
            (true, true) => residency::WANT_NIR,
            _ => 0,
        };
        // The terrain whenever anything drawn from it shows: the shading, the tint, contours, slope bands, raw elevation, and the sea under imagery.
        if mask.dem || mask.hypso || mask.contours || mask.slope || mask.raw || mask.imagery {
            want |= residency::WANT_DEM;
        }
        self.res.set_imagery(want);
        self.dirty = true;
    }

    /// DEM elevation at the GPS fix from resident cells (deepest first).
    pub fn gps_elevation(&self) -> Option<f32> {
        let g = self.gps?;
        self.elevation_at(g.lat, g.lon)
    }

    pub fn elevation_at(&self, lat: f64, lon: f64) -> Option<f32> {
        let c = Coord::from_lat_lon(lat, lon);
        let raw = c.raw();
        let (iu, iv) = c.uv();
        for depth in (raster::MIN_DEPTH..=DEM_BASE_DEPTH).rev() {
            let key = mahere_tiles::CellKey { depth, prefix: raw >> (60 - 2 * depth as u32) };
            if let Some(e) = self.res.pool.map.get(&key).filter(|e| e.has_dem()) {
                let shift = 16 + (22 - depth as u32);
                let i = raster::tri_index((iu as i64) << 16, (iv as i64) << 16, shift);
                if let Some(eq) = e.elev_q_at(i).filter(|&eq| eq != mahere_tiles::ELEV_NODATA) {
                    return Some(mahere_tiles::dequantize_elev(eq));
                }
            }
        }
        None
    }

    /// The most bytes the resident cells' planes may hold, the coarse cells out of view let go past it, farthest first ([`residency::Residency::set_budget`]).
    pub fn set_pool_budget(&mut self, bytes: usize) {
        self.res.set_budget(bytes);
    }

    /// Cells whose planes a GPU host wrote into its memory and released on the CPU, and which it has since let go of there: loaded again from the store ([`residency::Residency::forget`]).
    pub fn forget_cells(&mut self, keys: &[mahere_tiles::CellKey]) {
        self.res.forget(keys);
    }

    /// Every cell with a plane only a GPU host held, out of the pool to be loaded again whole: the host's memory of them is gone, or the CPU raster draws instead ([`residency::Residency::drop_released`]). How many went.
    pub fn drop_released(&mut self) -> usize {
        self.res.drop_released()
    }

    /// A host that draws with the GPU only: the loader stops packing the CPU raster's texels, saving a megabyte and the normal pass per cell.
    pub fn set_gpu_only(&mut self) {
        self.res.set_pack_cpu(false);
    }

    /// The device's heading, degrees clockwise from north, from an orientation sensor: the lighting environment turns against it so the sun stays where it physically is as the phone turns (Nick's "sun top-left" with the room, not the screen).
    pub fn set_device_heading(&mut self, heading_deg: f32) {
        if (self.device_heading - heading_deg).abs() > 0.5 {
            self.device_heading = heading_deg;
            self.luts_sun = (f32::NAN, f32::NAN, f64::NAN);
            if self.follow_heading {
                self.cam.set_bearing((self.true_heading() as f64).to_radians().rem_euclid(core::f64::consts::TAU));
            }
            self.dirty = true;
        }
    }

    /// The full orientation: the sensor's rotation matrix, row-major, world = R · device. The heading falls out of it (Android's own formula), and with the real sun on the landscape is lit exactly as the phone is held.
    pub fn set_device_rotation(&mut self, r: [f32; 9]) {
        let changed = self.device_rot.iter().zip(&r).any(|(a, b)| (a - b).abs() > 0.002);
        self.device_rot = r;
        self.have_rotation = true;
        // Nothing on screen depends on the orientation unless a mode uses it: no frame for a phone merely being held.
        if !self.real_sun && !self.follow_heading && !self.real_light {
            return;
        }
        let heading = r[1].atan2(r[4]).to_degrees().rem_euclid(360.0);
        self.set_device_heading(heading);
        if changed {
            // The painted sphere is world-fixed: the phone turning under it is a new light.
            if self.real_light {
                self.relight_probe();
            }
            self.luts_sun = (f32::NAN, f32::NAN, f64::NAN);
            self.dirty = true;
        }
    }

    /// The device's heading from true north, degrees clockwise.
    pub fn true_heading(&self) -> f32 {
        (self.device_heading + self.declination_deg).rem_euclid(360.0)
    }

    pub fn set_declination(&mut self, deg: f32) {
        if (self.declination_deg - deg).abs() > 0.05 {
            self.declination_deg = deg;
            self.luts_sun = (f32::NAN, f32::NAN, f64::NAN);
            if self.follow_heading {
                self.cam.set_bearing((self.true_heading() as f64).to_radians());
            }
            self.dirty = true;
        }
    }

    pub fn set_real_sun(&mut self, on: bool) {
        self.real_sun = on;
        self.luts_sun = (f32::NAN, f32::NAN, f64::NAN);
        self.dirty = true;
    }

    pub fn set_real_light(&mut self, on: bool) {
        self.real_light = on;
        self.probe = None;
        self.sphere = None;
        self.luts_sun = (f32::NAN, f32::NAN, f64::NAN);
        self.dirty = true;
    }

    /// A new frame from the front camera, upright, in absolute units: painted onto the sphere where the phone points, and the light taken from the sphere.
    pub fn paint_probe(&mut self, w: usize, h: usize, tan_w: f32, tan_h: f32, rgb: &[[u32; 3]]) {
        if !self.real_light || rgb.len() != w * h {
            return;
        }
        if self.lens.as_ref().is_none_or(|l| !l.fits(w, h, tan_w, tan_h)) {
            self.lens = Some(probe::Lens::new(w, h, tan_w, tan_h));
        }
        let sphere = self.sphere.get_or_insert_with(|| Box::new(probe::Sphere::new()));
        sphere.paint(rgb, self.lens.as_ref().unwrap(), &self.device_rot);
        self.relight_probe();
    }

    /// The sphere's light at the current rotation.
    fn relight_probe(&mut self) {
        let Some(sphere) = &mut self.sphere else { return };
        self.probe = sphere.light(&self.device_rot);
        self.luts_sun = (f32::NAN, f32::NAN, f64::NAN);
        self.dirty = true;
    }

    /// The light as a ball the size of the gear, `size × size` display RGBA, oriented to the screen (x right, y up, z out): with real light, the painted sphere itself, every visible point the radiance in that direction; with the real sun, a white ball lit by it with the sun as a point where it stands. None when neither mode is on.
    pub fn orb(&self, size: usize) -> Option<Vec<[u8; 4]>> {
        if !(self.real_light || self.real_sun) || size == 0 {
            return None;
        }
        let t = &self.themes[self.theme.min(self.themes.len() - 1)];
        let sun = colour::lin(t.sun.map(|v| (v.sqrt() * 256.0).min(255.0) as u8));
        let mut out = vec![[0u8; 4]; size * size];
        let r = size as f32 * 0.5;
        for py in 0..size {
            for px in 0..size {
                let (x, y) = ((px as f32 + 0.5 - r) / r, (r - py as f32 - 0.5) / r);
                let rr = x * x + y * y;
                if rr > 1.0 {
                    continue;
                }
                let d = [x, y, (1.0 - rr).sqrt()];
                let lit: Option<[f32; 3]> = if self.real_light {
                    self.sphere.as_ref().map(|s| {
                        let rot = &self.device_rot;
                        s.radiance([rot[0] * d[0] + rot[1] * d[1] + rot[2] * d[2], rot[3] * d[0] + rot[4] * d[1] + rot[5] * d[2], rot[6] * d[0] + rot[7] * d[1] + rot[8] * d[2]])
                    })
                } else {
                    let s = self.sun_device;
                    let cos = d[0] * s[0] + d[1] * s[1] + d[2] * s[2];
                    // The disc of the sun: a few degrees across, white.
                    if cos > 0.996 { Some([4.0; 3]) } else { Some([sun[0] * cos.max(0.0) + 0.04, sun[1] * cos.max(0.0) + 0.04, sun[2] * cos.max(0.0) + 0.05]) }
                };
                if let Some(l) = lit {
                    let c = self.luts.display.encode(l, self.luts.compressed);
                    out[py * size + px] = [c[0], c[1], c[2], 255];
                }
            }
        }
        Some(out)
    }

    /// For the log: the sphere's level, and the light's luminance on the world's up and on the screen's normal after it, with the brightest triangle's luminance on the map's scale.
    pub fn probe_report(&self) -> Option<(f32, f32, f32, f32)> {
        let s = self.sphere.as_ref()?;
        let p = self.probe.as_ref()?;
        let lum = |e: [f32; 3]| 0.3 * e[0] + 0.6 * e[1] + 0.1 * e[2];
        let r = &self.device_rot;
        // World up in the device frame: rotᵀ · (0, 0, 1).
        let up_dev = [r[6], r[7], r[8]];
        let brightest = s.tris.iter().map(|t| lum([t[0] as f32, t[1] as f32, t[2] as f32])).fold(0.0, f32::max) * std::f32::consts::PI / s.level.max(1e-6);
        Some((s.level, lum(p.irradiance(up_dev)), lum(p.irradiance([0.0, 0.0, 1.0])), brightest))
    }

    /// How much of the sphere the camera has painted, 0..1: the triangles no longer black.
    pub fn probe_coverage(&self) -> f32 {
        self.sphere.as_ref().map_or(0.0, |s| s.tris.iter().filter(|&&v| v != [0; 3]).count() as f32 / probe::TRIS as f32)
    }

    pub fn set_follow_heading(&mut self, on: bool) {
        self.follow_heading = on;
        if on {
            self.cam.set_bearing((self.true_heading() as f64).to_radians().rem_euclid(core::f64::consts::TAU));
        }
        self.dirty = true;
    }

    pub fn camera_moved(&mut self, _w: usize, _h: usize) {
        self.fit_route = false;
        self.fit_due = false;
        self.unlock_measure();
        self.dirty = true;
    }

    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    /// A frame drawn without planning the map again (a host folding its overlay, the marks and the panel, over the map it kept): what changed is on the screen, so the ticks stop asking for frames for it (2026-11-29: ferros's folds left the flag set, and every tick drew another, 60 a second).
    pub fn drawn(&mut self) {
        self.dirty = false;
    }

    // ==================== PROGRESS ====================

    /// Integrate async-loaded cells. True if a redraw is due: cells arrived or the camera/sun/GPS changed since the last render.
    pub fn tick(&mut self, w: usize, h: usize) -> bool {
        let routed = self.poll_route() | self.poll_refine() | self.poll_terrain() | self.poll_tap();
        // A route a person asked for, framed as it comes in: the line and its pins (Nick 2026-12-08: "zoom to fit when we get a route solution"). Here, before a host keys its frame on the camera.
        if std::mem::take(&mut self.fit_due) && w > 0 && h > 0 {
            let pins = match self.route_mode {
                RouteMode::Navigate => [self.gps.map(|g| (g.lat, g.lon)), self.nav_to],
                _ => [self.pin_a, self.pin_b],
            };
            let pts: Vec<(f64, f64)> = self.route.iter().flat_map(|r| r.pts.iter().copied()).chain(pins.into_iter().flatten()).collect();
            self.frame(&pts, w, h);
        }
        self.follow_fix();
        let arrived = self.res.drain();
        if arrived > 0 {
            self.refine_due = true;
        }
        // The last frame's wants said again when the residency would re-send them (once a second while cells are missing): a host that draws only on change (the CPU path) gets them without drawing a frame for them (ferros, 2026-11-11: a frame drawn every pass while cells came in tens of seconds apart kept the four cores busy redrawing the same screen). A want that marks cells absent changed the pool, which is a frame.
        let mut wanted = false;
        if self.res.resend_due() && !self.want_last.0.is_empty() {
            let version = self.res.pool_version;
            let (list, center) = (self.want_last.0.clone(), self.want_last.1);
            self.res.want(list, center);
            wanted = self.res.pool_version != version;
        }
        self.refine_route();
        let changed = arrived > 0 || self.dirty || routed || wanted;
        for (n, why) in self.tick_why.iter_mut().zip([arrived > 0, self.dirty, routed, wanted]) {
            *n += why as u64;
        }
        // The view's time to sharp: from the first tick with a cell missing to the first with none, and the cells that arrived meanwhile (the network's own summary is plain_http's).
        match (self.unsharp.as_mut(), self.res.converged()) {
            (None, false) => self.unsharp = Some((Instant::now(), arrived as u64)),
            (Some((_, n)), false) => *n += arrived as u64,
            (Some(&mut (t, n)), true) => {
                eprintln!("map: the view sharp in {} ms, {} cells arrived meanwhile", t.elapsed().as_millis(), n + arrived as u64);
                self.unsharp = None;
            }
            (None, true) => {}
        }
        // When the first view and the globe's base set are complete, how long that took and the loaders' share (2026-10-22: ten seconds on a relaunch with every cell on the phone).
        if let Some(t) = self.started.filter(|_| self.res.converged() && !self.res.pool.map.is_empty() && self.globe_loading().is_none()) {
            self.started = None;
            let (b, bms, f, fms) = residency::load_stats();
            eprintln!("map: first view complete {:.2} s after start: {b} bases loaded in {bms:.0} ms, {f} with their layers in {fms:.0} ms (summed over the loaders), {} cells resident", t.elapsed().as_secs_f32(), self.res.pool.map.len());
        }
        changed
    }

    // ==================== NAVIGATION ====================

    /// How a tap routes there: by car, bike or foot, or not at all (which clears the route).
    pub fn set_travel(&mut self, travel: Option<route::Travel>) {
        if travel != self.travel {
            self.travel = travel;
            if travel.is_none() {
                self.clear_route();
            }
            self.dirty = true;
        }
    }

    /// The running route search told to stop.
    fn stop_route(&mut self) {
        if let Some(s) = self.route_stop.take() {
            s.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }

    fn clear_route(&mut self) {
        self.stop_route();
        self.terrain_rx = None;
        if self.route.take().is_some() {
            self.route_version += 1;
        }
        self.route_rx = None;
    }

    /// The route on the map, as latitude and longitude.
    pub fn route_points(&self) -> Option<&[(f64, f64)]> {
        self.route.as_ref().map(|r| r.pts.as_slice())
    }

    pub fn route(&self) -> Option<&route::Route> {
        self.route.as_deref()
    }

    /// Search for a route between two points on a thread of its own; the result comes in through [`MapCore::tick`].
    fn route_between(&mut self, from: (f64, f64), to: (f64, f64)) {
        let Some(travel) = self.travel else { return };
        let store = self.res.store();
        // The climb comes from the terrain, its own layer when cells come in layers.
        let layers = self.res.layer_stores();
        let dem = layers.as_ref().map_or(store.clone(), |l| l.dem.clone());
        // The cells past the coarsest depth from their route bundles, where cells come in layers.
        let bundles = layers.and_then(|l| l.route);
        // The search before this one, if it still runs, stops: its answer would be dropped.
        self.stop_route();
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.route_stop = Some(stop.clone());
        let (ttx, trx) = std::sync::mpsc::channel();
        let (tx, rx) = std::sync::mpsc::channel();
        let cache = self.route_cache.clone();
        // What a route search did, on the console (2026-11-27: on ferros routes never came and nothing said why).
        eprintln!("route: asked by {} from {:.5},{:.5} to {:.5},{:.5}", travel.word(), from.0, from.1, to.0, to.1);
        std::thread::spawn(move || {
            let t = Instant::now();
            let r = route::find_cached(store, bundles, from, to, travel, Some(cache), Some(stop.clone()));
            match &r {
                Ok(route) => eprintln!("route: found {:.2} km, {:.0} min, in {} ms", route.metres / 1000., route.seconds / 60., t.elapsed().as_millis()),
                Err(e) => eprintln!("route: none after {} ms: {e}", t.elapsed().as_millis()),
            }
            // The route shown at once; the ground along it (the profile, a rider's or walker's climb and time) after, unless another route was asked for meanwhile (Nick 2026-11-28: "frontload it as much as possible").
            let found = r.as_ref().ok().cloned();
            let _ = tx.send(r);
            if let Some(route) = found.filter(|_| !stop.load(std::sync::atomic::Ordering::Relaxed)) {
                let t = Instant::now();
                if let Some(grounded) = route::with_terrain(&route, &dem) {
                    eprintln!("route: its profile and climb in {} ms more", t.elapsed().as_millis());
                    let _ = ttx.send(grounded);
                }
            }
        });
        self.route_rx = Some(rx);
        self.terrain_rx = Some(trx);
        self.route_asked = Some(Instant::now());
        self.route_error = None;
        self.dirty = true;
    }

    /// The route drawn again through the finer cells that arrived (a second after they did, one pass at a time, while any run is coarse).
    fn refine_route(&mut self) {
        let Some(r) = &self.route else { return };
        if !self.refine_due || self.refine_rx.is_some() || self.route_rx.is_some() || r.coarse_runs() == 0 || self.refine_at.is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(1)) {
            return;
        }
        self.refine_due = false;
        self.refine_at = Some(Instant::now());
        let (store, cache, route) = (self.res.store(), self.route_cache.clone(), r.clone());
        let layers = self.res.layer_stores();
        let dem = layers.as_ref().map_or(store.clone(), |l| l.dem.clone());
        let bundles = layers.and_then(|l| l.route);
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(route::refine_route(store, bundles, dem, &route, Some(cache)));
        });
        self.refine_rx = Some(rx);
    }

    /// A route drawn again: kept in the old one's place when a run got finer.
    fn poll_refine(&mut self) -> bool {
        let Some(rx) = &self.refine_rx else { return false };
        let Ok(finer) = rx.try_recv() else { return false };
        self.refine_rx = None;
        let Some(r) = finer else { return false };
        // Only while it is still the route it was drawn from.
        if self.route_rx.is_some() {
            return false;
        }
        self.route = Some(Arc::new(r));
        self.route_version += 1;
        self.dirty = true;
        true
    }

    /// The route's ground come in: kept while the route shown is the one it was read for, still without its own (a finer line drawn meanwhile has its ground already).
    fn poll_terrain(&mut self) -> bool {
        let Some(rx) = &self.terrain_rx else { return false };
        let Ok(grounded) = rx.try_recv() else { return false };
        self.terrain_rx = None;
        if self.route_rx.is_some() || !self.route.as_ref().is_some_and(|r| r.waits_for_terrain()) {
            return false;
        }
        self.route = Some(Arc::new(grounded));
        self.route_version += 1;
        self.dirty = true;
        true
    }

    /// A finished search: the route kept, or why there is none.
    fn poll_route(&mut self) -> bool {
        let Some(rx) = &self.route_rx else { return false };
        let Ok(found) = rx.try_recv() else { return false };
        self.route_rx = None;
        match found {
            Ok(r) => {
                self.route = Some(Arc::new(r));
                self.fit_due = std::mem::take(&mut self.fit_route);
            }
            Err(e) => {
                self.route = None;
                self.route_error = Some(e);
                self.fit_route = false;
            }
        }
        self.route_version += 1;
        self.dirty = true;
        true
    }

    /// A route search is on its way.
    pub fn routing(&self) -> bool {
        self.route_rx.is_some()
    }

    /// The route as a session keeps it: the mode (0 off, 1 directions, 2 navigation), the way of travel's code (1 car, 2 bike, 3 foot), and the pins.
    pub fn route_state(&self) -> (u8, u8, Option<(f64, f64)>, Option<(f64, f64)>, Option<(f64, f64)>) {
        let travel = match self.travel {
            Some(route::Travel::Car) => 1,
            Some(route::Travel::Bike) => 2,
            Some(route::Travel::Foot) => 3,
            None => 0,
        };
        (self.route_mode as u8, travel, self.pin_a, self.pin_b, self.nav_to)
    }

    /// A session's route back (Nick 2026-10-26): its mode, way of travel and pins as they stood, and the route found again.
    pub fn restore_route(&mut self, mode: u8, travel: u8, pin_a: Option<(f64, f64)>, pin_b: Option<(f64, f64)>, nav_to: Option<(f64, f64)>) {
        let mode = match mode {
            1 => RouteMode::Directions,
            2 => RouteMode::Navigate,
            _ => return,
        };
        self.set_route_mode(mode);
        self.travel = match travel {
            1 => Some(route::Travel::Car),
            2 => Some(route::Travel::Bike),
            3 => Some(route::Travel::Foot),
            _ => None,
        };
        let on_globe = |p: Option<(f64, f64)>| p.filter(|(a, b)| a.is_finite() && b.is_finite() && a.abs() <= 90.0 && b.abs() <= 180.0);
        self.pin_a = on_globe(pin_a);
        self.pin_b = on_globe(pin_b);
        self.nav_to = on_globe(nav_to);
        self.reroute();
        self.dirty = true;
    }

    /// Directions or navigation, or neither (which clears the pins and the route).
    pub fn set_route_mode(&mut self, mode: RouteMode) {
        if mode != self.route_mode {
            self.route_mode = mode;
            self.pin_a = None;
            self.pin_b = None;
            self.nav_to = None;
            self.route_error = None;
            self.clear_route();
            self.dirty = true;
        }
    }

    /// The route asked for again from the pins or the fix as they stand (a pin dropped, the way of travel changed).
    pub fn reroute(&mut self) {
        self.fit_route = true;
        match self.route_mode {
            RouteMode::Directions => {
                if let (Some(a), Some(b)) = (self.pin_a, self.pin_b) {
                    self.route_between(a, b);
                }
            }
            RouteMode::Navigate => {
                if let (Some(g), Some(to)) = (self.gps, self.nav_to) {
                    self.route_between((g.lat, g.lon), to);
                }
            }
            RouteMode::Off => {}
        }
    }

    /// A pin set where a search found a place or a tap fell: the start or the end of directions (the route asked for when both are down), or navigation's destination.
    pub fn set_pin(&mut self, pin: Pin, at: (f64, f64)) {
        match pin {
            Pin::A => self.pin_a = Some(at),
            Pin::B => self.pin_b = Some(at),
            Pin::Dest => self.nav_to = Some(at),
        }
        self.clear_route();
        self.route_error = None;
        self.reroute();
        self.dirty = true;
    }

    /// A route to `to`: navigation from the fix when there is one; without one, directions to it, from where the readout measured when `from_readout` (its Route bead), else from the start the next tap puts down (2026-11-27: on ferros, without a fix, a destination waited for a fix that never came, and nothing was ever routed).
    pub fn route_to(&mut self, to: (f64, f64), from_readout: bool, w: usize, h: usize) {
        if self.gps.is_some() {
            self.set_route_mode(RouteMode::Navigate);
            self.set_pin(Pin::Dest, to);
            return;
        }
        let from = if from_readout { self.measure_origin(w, h) } else { None };
        self.set_route_mode(RouteMode::Directions);
        self.pin_a = from;
        self.set_pin(Pin::B, to);
    }

    /// Directions the other way round.
    pub fn swap_pins(&mut self) {
        std::mem::swap(&mut self.pin_a, &mut self.pin_b);
        self.clear_route();
        self.reroute();
        self.dirty = true;
    }

    /// The pin under screen (x, y), within a finger's reach.
    pub fn pin_at(&self, x: f64, y: f64, w: usize, h: usize) -> Option<Pin> {
        let reach = (w.min(h) as f64 / 18.0).max(24.0);
        [(Pin::A, self.pin_a), (Pin::B, self.pin_b), (Pin::Dest, self.nav_to)]
            .into_iter()
            .filter_map(|(p, at)| {
                let (lat, lon) = at?;
                let (px, py) = self.cam.geo_to_screen(lat, lon, w, h);
                let d = ((px - x).powi(2) + (py - y).powi(2)).sqrt();
                (d <= reach).then_some((p, d))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(p, _)| p)
    }

    /// A pin dragged to screen (x, y): moved, the route left until it is dropped ([`Self::reroute`]).
    pub fn move_pin(&mut self, pin: Pin, x: f64, y: f64, w: usize, h: usize) {
        let at = self.cam.screen_to_geo(x, y, w, h);
        match pin {
            Pin::A => self.pin_a = Some(at),
            Pin::B => self.pin_b = Some(at),
            Pin::Dest => self.nav_to = Some(at),
        }
        self.dirty = true;
    }

    /// Navigation follows the fix: a route asked for when there is none, and again when the fix is off the one there (farther than its accuracy and 40 m), at most every five seconds.
    fn follow_fix(&mut self) {
        if self.route_mode != RouteMode::Navigate || self.route_rx.is_some() {
            return;
        }
        let (Some(g), Some(_)) = (self.gps, self.nav_to) else { return };
        if self.route_asked.is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(5)) {
            return;
        }
        let off = match &self.route {
            None => self.route_error.is_none() || self.route_asked.is_some_and(|t| t.elapsed() > std::time::Duration::from_secs(30)),
            Some(r) => along(&r.pts, (g.lat, g.lon)).1 > (g.accuracy_m as f64).max(40.0),
        };
        if off {
            self.reroute();
            // Navigation asking again leaves the view where the person keeps it.
            self.fit_route = false;
        }
    }

    /// What the route card says: what to tap next, the route's length, time and climb and its turns, or for navigation the next turn and what is left from the fix.
    pub fn route_card(&self) -> Vec<String> {
        let finding = self.route_rx.is_some();
        let word = self.travel.map_or("route", |t| t.word()).to_lowercase();
        let mut lines = Vec::new();
        match self.route_mode {
            RouteMode::Off => return lines,
            RouteMode::Directions => match (self.pin_a, self.pin_b) {
                (None, _) => lines.push("Tap the start".to_string()),
                (Some(_), None) => lines.push("Tap the end".to_string()),
                _ => {}
            },
            RouteMode::Navigate => {
                if self.nav_to.is_none() {
                    lines.push("Tap where to go".to_string());
                } else if self.gps.is_none() {
                    lines.push("Waiting for a GPS fix".to_string());
                }
            }
        }
        if finding {
            lines.push(format!("Finding a route by {word}\u{2026}"));
        }
        if let Some(e) = &self.route_error {
            lines.push(format!("No route: {e}"));
        }
        let Some(r) = &self.route else { return lines };
        let time = |s: f64| {
            let mins = (s / 60.0).round() as i64;
            if mins >= 60 { format!("{} h {:02} min", mins / 60, mins % 60) } else { format!("{mins} min") }
        };
        let name = |s: &route::Step| if s.name.is_empty() { "the way".to_string() } else { s.name.clone() };
        match (self.route_mode, self.gps) {
            (RouteMode::Navigate, Some(g)) => {
                let (at, _) = along(&r.pts, (g.lat, g.lon));
                let left = (r.metres - at).max(0.0);
                if let Some(s) = r.steps.iter().find(|s| s.at_m > at) {
                    lines.push(format!("In {}: {} {}", length_rounded(s.at_m - at), s.turn, name(s)));
                } else {
                    lines.push("Arriving".to_string());
                }
                lines.push(format!("{:.1} km \u{b7} {} left", left / 1000.0, time(r.seconds * left / r.metres.max(1.0))));
            }
            _ => {
                let climb = if r.climb_m >= 1.0 { format!(" \u{b7} {} m up", r.climb_m.round() as i64) } else { String::new() };
                lines.push(format!("{} \u{b7} {:.1} km \u{b7} {}{climb}", r.travel.word(), r.metres / 1000.0, time(r.seconds)));
                for s in r.steps.iter().skip(1) {
                    lines.push(format!("{:.1} km  {} {}", s.at_m / 1000.0, s.turn, name(s)));
                }
            }
        }
        lines
    }

    pub fn converged(&self) -> bool {
        self.res.converged()
    }

    /// The cells the last want named (the view's cells at its depths, the ancestors it falls back through, the rings around them, the globe's base set), sorted: what a GPU host keeps in its memory before cells no view wants.
    pub fn desired_sorted(&self) -> Vec<mahere_tiles::CellKey> {
        let mut d: Vec<mahere_tiles::CellKey> = self.res.desired.iter().copied().collect();
        d.sort_unstable();
        d
    }

    /// Cells in view the pool's budget keeps from being asked for, drawn from their parents meanwhile ([`residency::Residency::withheld`]).
    pub fn withheld(&self) -> usize {
        self.res.withheld()
    }

    pub fn pending_cells(&self) -> usize {
        self.res.pending_count()
    }

    /// How far the view's cells have come in (2026-11-27, the owner: "a progress bar showing the percentage loaded"): of the cells the last frame wanted at its own depths (not the coarser ones standing in), those resident, those the store has nothing for (no coverage there: as done, they will not come), those whose last fetch failed, and those still on their way.
    pub fn loading(&self) -> Loading {
        let mut l = Loading::default();
        for k in self.want_last.0.iter().filter(|k| k.depth == self.dem_depth || k.depth == self.vec_depth) {
            l.wanted += 1;
            match self.res.pool.map.get(k) {
                Some(e) if e.is_absent() => l.empty += 1,
                Some(_) => l.done += 1,
                None if self.res.failed_recently(k) => l.failing += 1,
                // Kept back by the budget, it waits drawn from its parent until the view moves: nothing is on its way, so the ring does not wait on it (owner 2026-12-22: "The loading circle stays black on ferros", 108 cells withheld and counted on their way forever).
                None if self.res.is_withheld(k) => l.withheld += 1,
                None => l.pending += 1,
            }
        }
        l
    }

    /// Cells in view still without their base: the lines are all drawn when it is none.
    pub fn bases_left(&self) -> usize {
        self.res.bases_left()
    }

    /// The elevations a GPU's map pass drew (quantised, lowest and highest), read back after the frame: the next frame's contour interval and raw elevation range come from them, and a change redraws. None when it drew no terrain, which keeps the last. Until the first arrives a frame draws unscaled.
    pub fn set_drawn_range(&mut self, range: Option<(u16, u16)>) {
        if let Some((lo, hi)) = range {
            if (lo, hi) != (self.last_range.lo, self.last_range.hi) {
                self.last_range = ElevRange { lo, hi };
                self.dirty = true;
            }
        }
    }

    pub fn needs_render(&self, _w: usize, _h: usize) -> bool {
        true
    }

    // ==================== RENDER ====================

    /// The resident cells, for a renderer that mirrors them (the GPU).
    pub fn pool(&self) -> &residency::Pool {
        &self.res.pool
    }

    /// The frame's style and lighting parameters.
    pub fn luts(&self) -> &FrameLuts {
        &self.luts
    }

    /// Plan a frame for a GPU: the same preparation as `render`, then the lattice, references and page table instead of pixels. Residency is driven from the plan's desired set; the contour interval is fit to the lattice's elevation range.
    pub fn plan(&mut self, w: usize, h: usize) -> Arc<plan::FramePlan> {
        let t0 = Instant::now();
        self.prepare(w, h);
        // The same view over the same cells, the user's included, is the same plan: a frame the sensor or the GPS made dirty costs nothing here.
        let key = (self.cam.lat().to_bits(), self.cam.lon().to_bits(), self.cam.ppd.to_bits(), self.cam.bearing().to_bits(), w, h, self.res.pool_version + (self.user.version << 40), self.dem_depth, self.vec_depth);
        self.plan_cached = false;
        if let Some((k, p)) = &self.plan_cache {
            if *k == key {
                self.plan_cached = true;
                let p = p.clone();
                // Residency still hears the want: it re-sends an unchanged missing list once a second.
                let center = Coord::from_lat_lon(self.cam.lat(), self.cam.lon());
                let (cu, cv) = center.uv();
                self.want_cells(self.with_globe(p.want.clone()), (cu, cv));
                self.last_frame_ms = t0.elapsed().as_secs_f32() * 1000.0;
                return p;
            }
        }
        let t1 = Instant::now();
        let p = Arc::new(plan::plan_frame(w, h, &self.cam, &self.res.pool, self.dem_depth, self.vec_depth, &self.user));
        self.last_straddle_blocks = p.straddle_blocks;
        let t2 = Instant::now();
        let center = Coord::from_lat_lon(self.cam.lat(), self.cam.lon());
        let (cu, cv) = center.uv();
        self.want_cells(self.with_globe(p.want.clone()), (cu, cv));
        self.plan_us = [(t1 - t0).as_micros() as u64, (t2 - t1).as_micros() as u64, t2.elapsed().as_micros() as u64];
        self.plan_cache = Some((key, p.clone()));
        self.last_frame_ms = t0.elapsed().as_secs_f32() * 1000.0;
        p
    }

    /// Plan a view for a GPU that projects every pixel itself (`viewplan`, ferros's GPU map): the same preparation as `plan`, then the faces in view, the page table's boxes and stand-ins, the desired set and the elevation range. Residency is driven from its desired set; the same view over the same cells is the same plan.
    /// The want is said before the stand-ins are found: it lets go of the cells out of view (a square of the page table's margin among them) and those over the budget, so a plan found first could name a cell gone by the time the host writes the frame (ferros 2026-11-12, on the 8a: the GPU map's slot write found no entry for a planned cell, a panic). Every cell the plan names is in the pool when this returns.
    pub fn plan_view(&mut self, w: usize, h: usize) -> Arc<viewplan::ViewPlan> {
        let t0 = Instant::now();
        self.prepare(w, h);
        let view: ViewKey = (self.cam.lat().to_bits(), self.cam.lon().to_bits(), self.cam.ppd.to_bits(), self.cam.bearing().to_bits(), w, h, self.dem_depth, self.vec_depth);
        let center = Coord::from_lat_lon(self.cam.lat(), self.cam.lon());
        let (cu, cv) = center.uv();
        self.plan_cached = false;
        // The same view wants the same cells: said again (residency re-sends an unchanged missing list once a second), then the plan kept when the pool is the one it was found over.
        let mut said = false;
        if let Some((k, version, p)) = &self.view_plan_cache {
            if *k == view {
                let (p, version) = (p.clone(), *version);
                self.want_cells(self.with_globe(p.want.clone()), (cu, cv));
                said = true;
                if self.res.pool_version == version {
                    self.plan_cached = true;
                    self.last_frame_ms = t0.elapsed().as_secs_f32() * 1000.0;
                    return p;
                }
            }
        }
        let t1 = Instant::now();
        let (mut p, points) = viewplan::view_points(w, h, &self.cam, self.dem_depth, self.vec_depth);
        let t2 = Instant::now();
        if !said {
            self.want_cells(self.with_globe(p.want.clone()), (cu, cv));
        }
        let t3 = Instant::now();
        viewplan::stand_ins(&mut p, &points, &self.res.pool);
        let p = Arc::new(p);
        self.plan_us = [(t1 - t0).as_micros() as u64, ((t2 - t1) + t3.elapsed()).as_micros() as u64, (t3 - t2).as_micros() as u64];
        self.view_plan_cache = Some((view, self.res.pool_version, p.clone()));
        self.last_frame_ms = t0.elapsed().as_secs_f32() * 1000.0;
        p
    }

    /// Switch themes: the tables, the lighting colours and the theme's layer defaults.
    /// The themes a host loaded (display-converted); the current one is re-applied by name, or the first if it is gone.
    pub fn set_themes(&mut self, themes: Vec<theme::Theme>) {
        if themes.is_empty() {
            return;
        }
        let name = self.themes.get(self.theme).map(|t| t.name.clone());
        self.themes = themes;
        let i = name.and_then(|n| self.themes.iter().position(|t| t.name == n)).unwrap_or(0);
        self.set_theme(i);
    }

    pub fn set_theme(&mut self, i: usize) {
        self.theme = i.min(self.themes.len() - 1);
        let t = self.themes[self.theme].clone();
        self.luts.hypso = t.hypso_lut();
        self.luts.style = t.style();
        self.set_layers(t.layers);
        self.luts_sun = (f32::NAN, f32::NAN, f64::NAN);
        self.style_version += 1;
        self.dirty = true;
    }

    /// Highlights compressed (exposure 2/3 into Opsin's rail) or linear (the stored range straight, 2.3 stops darker).
    pub fn compressed(&self) -> bool {
        self.luts.compressed
    }

    pub fn set_compressed(&mut self, on: bool) {
        self.luts.compressed = on;
        self.style_version += 1;
        self.dirty = true;
    }

    /// Change one field of the current theme, live: the tables and the light follow at once. Nothing is written; the host saves when the editor closes.
    pub fn edit_theme(&mut self, f: theme::Field, v: [f32; 4]) {
        let i = self.theme.min(self.themes.len() - 1);
        self.themes[i].set(f, v);
        self.themes[i].edited = true;
        let t = self.themes[i].clone();
        self.luts.hypso = t.hypso_lut();
        self.luts.style = t.style();
        self.luts_sun = (f32::NAN, f32::NAN, f64::NAN);
        self.style_version += 1;
        self.dirty = true;
    }

    /// The current theme back to what shipped, when it is a built-in: true if it changed.
    pub fn reset_theme(&mut self) -> bool {
        let i = self.theme.min(self.themes.len() - 1);
        let Some(shipped) = self.themes[i].shipped() else { return false };
        self.themes[i] = shipped;
        self.set_theme(i);
        true
    }

    /// Remove the current theme when it is the user's own; the first theme takes its place. Returns the removed theme's name.
    pub fn delete_theme(&mut self) -> Option<String> {
        let i = self.theme.min(self.themes.len() - 1);
        if self.themes[i].is_builtin() || self.themes.len() < 2 {
            return None;
        }
        let gone = self.themes.remove(i);
        self.set_theme(0);
        Some(gone.name)
    }

    /// A copy of the current theme under a new name (its name with the first free number), a user theme, selected.
    pub fn duplicate_theme(&mut self) -> usize {
        let i = self.theme.min(self.themes.len() - 1);
        let mut t = self.themes[i].clone();
        let base = t.name.trim_end_matches(|c: char| c.is_ascii_digit() || c == ' ').to_string();
        let mut n = 2;
        while self.themes.iter().any(|x| x.name == format!("{base} {n}")) {
            n += 1;
        }
        t.name = format!("{base} {n}");
        t.revision = 0;
        t.edited = true;
        self.themes.push(t);
        let j = self.themes.len() - 1;
        self.set_theme(j);
        j
    }

    /// The real light as it stands, into the current theme as its own light: absolute, in the screen's frame as the phone is held now. False without a real light to take.
    pub fn capture_light(&mut self) -> bool {
        let (Some(p), Some(s)) = (&self.probe, &self.sphere) else { return false };
        let absolute = p.scaled(s.level);
        let i = self.theme.min(self.themes.len() - 1);
        self.themes[i].probe = Some(absolute);
        self.themes[i].edited = true;
        self.luts_sun = (f32::NAN, f32::NAN, f64::NAN);
        self.dirty = true;
        true
    }

    /// The current theme back to its sun and sky.
    pub fn clear_light(&mut self) {
        let i = self.theme.min(self.themes.len() - 1);
        self.themes[i].probe = None;
        self.themes[i].edited = true;
        self.luts_sun = (f32::NAN, f32::NAN, f64::NAN);
        self.dirty = true;
    }

    /// How much of the light sphere the camera has painted, 0..1, for a capture to show what it would take.
    pub fn light_seen(&self) -> Option<f32> {
        self.sphere.as_ref().map(|s| s.tris.iter().filter(|t| **t != [0; 3]).count() as f32 / s.tris.len() as f32)
    }

    pub fn current_theme(&self) -> &theme::Theme {
        &self.themes[self.theme.min(self.themes.len() - 1)]
    }

    pub fn style_version(&self) -> u64 {
        self.style_version
    }

    pub fn light_version(&self) -> u64 {
        self.light_version
    }

    pub fn plan_cached(&self) -> bool {
        self.plan_cached
    }

    pub fn pool_version(&self) -> u64 {
        self.res.pool_version
    }

    /// The resident cells, for a renderer that mirrors them and may release what it has copied.
    pub fn pool_mut(&mut self) -> &mut residency::Pool {
        &mut self.res.pool
    }

    /// The screen-space marks (GPS pin, compass) on a cleared canvas, for a renderer that composites them itself. 0xRRGGBB over black; the ink's brightness is its coverage. `with_pin` false leaves the pin out for a renderer that draws it itself (the GPU, where the pin would otherwise force a full overlay upload on every pan).
    pub fn overlay(&mut self, w: usize, h: usize, with_pin: bool) -> &[u32] {
        self.overlay_marks(w, h, with_pin, true).0
    }

    /// `overlay`, for a host that keeps the marks resident and sends only what changed (ferros's GPU map): the canvas, and the box of pixels that may differ from what the last call left there (the marks it cleared and the marks it drew; the whole screen when the canvas held anything else). Only that box is cleared, so marks that cover a corner of the screen cost a corner. `with_ring` false leaves the globe's loading ring out for a renderer that draws it from `globe_ring` itself.
    pub fn overlay_marks(&mut self, w: usize, h: usize, with_pin: bool, with_ring: bool) -> (&[u32], PixelBox) {
        let cleared = match self.marks_at {
            Some((mw, mh, b)) if (mw, mh) == (w, h) => {
                for y in b.y0..b.y1 {
                    self.canvas[y * w + b.x0..y * w + b.x1].fill(0);
                }
                b
            }
            _ => {
                self.canvas.clear();
                self.canvas.resize(w * h, 0);
                PixelBox::screen(w, h)
            }
        };
        self.ink = PixelBox::EMPTY;
        // Front to back, each under what is drawn before it (the house's `under`): the pins, the route and the track, the globe's ring, the compass, the fix.
        self.marks_under = true;
        self.draw_pins(w, h);
        if let Some(half) = self.marks_lines {
            self.draw_lines(w, h, half);
        }
        if with_ring {
            self.draw_globe_ring(w, h);
        }
        self.draw_compass(w, h);
        if with_pin {
            self.draw_gps(w, h);
        }
        self.marks_under = false;
        self.marks_at = Some((w, h, self.ink));
        (&self.canvas, cleared.union(self.ink))
    }

    /// The box the marks `overlay_marks` drew last cover (empty when none, or when the canvas holds something else).
    pub fn marks_box(&self) -> PixelBox {
        self.marks_at.map_or(PixelBox::EMPTY, |m| m.2)
    }

    /// The marks `overlay` drew last, as it left them (empty before the first): for a host that sums them again with a new panel and nothing of theirs changed.
    pub fn marks_canvas(&self) -> &[u32] {
        &self.canvas
    }

    /// The strokes the marks are drawn with now: under what is there while the marks canvas is drawn front to back ([`Self::overlay_marks`]), else over the frame (the CPU raster's).
    fn stroke_fn(&self) -> StrokeFn {
        if self.marks_under { under_segment } else { draw_segment }
    }

    /// A stroke into the canvas ([`Self::stroke_fn`]), its box added to the marks'.
    #[allow(clippy::too_many_arguments)]
    fn seg(&mut self, w: usize, h: usize, x0: f32, y0: f32, x1: f32, y1: f32, half_w: f32, rgb: [u8; 3]) {
        let b = (self.stroke_fn())(&mut self.canvas, w, h, x0, y0, x1, y1, half_w, rgb);
        self.ink = self.ink.union(b);
    }

    /// Seven-segment text into the canvas (`draw_seven_seg`), its box added to the marks'.
    #[allow(clippy::too_many_arguments)]
    fn seven(&mut self, w: usize, h: usize, text: &str, x: f32, y: f32, size: f32, rgb: [u8; 3]) {
        let seg = self.stroke_fn();
        let b = seven_seg_with(&mut self.canvas, w, h, text, x, y, size, rgb, seg);
        self.ink = self.ink.union(b);
    }

    /// The route over its casing (the theme's route colours, the lettering's: a line half `half` pixels wide, its casing a little wider round it), then the recorded track under both, front to back: a point less than half a pixel from the last drawn is passed over.
    fn draw_lines(&mut self, w: usize, h: usize, half: f32) {
        let palette = self.themes.get(self.theme).map_or(theme::LABELS_LIGHT, |t| t.label);
        let (route, casing) = (palette[theme::LABEL_ROUTE], palette[theme::LABEL_ROUTE + 1]);
        let t = self.track_rgba;
        let way = self.route.as_ref().map_or(Vec::new(), |r| r.pts.clone());
        // The casing as the lettering strokes it elsewhere: about seven sixteenths wider than the line.
        let lines: [(&[(f64, f64)], [u8; 3], f32); 3] = [(&way, [route[0], route[1], route[2]], half), (&way, [casing[0], casing[1], casing[2]], half * (1. + 7. / 16.)), (&self.track.clone(), [t[0], t[1], t[2]], half)];
        for (pts, rgb, half) in lines {
            let mut last: Option<(f32, f32)> = None;
            for &(lat, lon) in pts {
                let (x, y) = self.cam.geo_to_screen(lat, lon, w, h);
                let p = (x as f32, y as f32);
                match last {
                    Some(q) if (p.0 - q.0).hypot(p.1 - q.1) < 0.5 => continue,
                    Some(q) => self.seg(w, h, q.0, q.1, p.0, p.1, half, rgb),
                    None => {}
                }
                last = Some(p);
            }
        }
    }

    /// The route pins: the start green, the end and the destination red, the search's place blue, each a disc in a white ring, the disc first and the ring under it (front to back).
    fn draw_pins(&mut self, w: usize, h: usize) {
        let r = (w.min(h) as f32 / 70.0).max(9.0);
        for (at, colour) in [(self.found_at, [64u8, 156, 255]), (self.pin_a, [52, 168, 83]), (self.pin_b, [220, 60, 50]), (self.nav_to, [220, 60, 50])] {
            let Some((lat, lon)) = at else { continue };
            let (x, y) = self.cam.geo_to_screen(lat, lon, w, h);
            let (x, y) = (x as f32, y as f32);
            self.seg(w, h, x, y, x, y, r * 0.72, colour);
            self.seg(w, h, x, y, x, y, r, [255, 255, 255]);
        }
    }

    /// The ring round the globe while its base set loads: from the top, clockwise, closing as the ten depth-0 cells arrive, gone when they are all in (Nick 2026-10-22).
    fn draw_globe_ring(&mut self, w: usize, h: usize) {
        let Some(g) = self.globe_ring(w, h) else { return };
        let [cx, cy] = g.centre;
        let steps = ((g.radius * g.sweep) as usize / 3).clamp(8, 1440);
        let at = |a: f32| (cx + g.radius * a.sin(), cy - g.radius * a.cos());
        let mut prev = at(0.0);
        for i in 1..=steps {
            let p = at(i as f32 / steps as f32 * g.sweep);
            self.seg(w, h, prev.0, prev.1, p.0, p.1, g.half_w, g.rgb);
            prev = p;
        }
    }

    /// The globe's loading ring as it stands (`draw_globe_ring` draws it as strokes; ferros's GPU map from these few numbers in its kernel, so a ring that follows the globe's every pinch costs no pixels sent): None when it does not show (the base set in, or the limb off the screen).
    pub fn globe_ring(&self, w: usize, h: usize) -> Option<GlobeRing> {
        let done = self.globe_loading()?;
        if !self.cam.limb_visible(w, h) {
            return None;
        }
        let (cx, cy) = Camera::centre(w, h);
        Some(GlobeRing {
            centre: [cx as f32, cy as f32],
            radius: self.cam.radius() as f32 + 0.015 * w.min(h) as f32,
            half_w: (0.004 * w.min(h) as f32).max(1.5),
            sweep: done.max(0.01) * core::f32::consts::TAU,
            rgb: [232, 232, 236],
        })
    }

    /// The GPS pin on screen: centre and accuracy radius in pixels, for a renderer that draws it itself.
    pub fn gps_screen(&self, w: usize, h: usize) -> Option<(f32, f32, f32)> {
        let g = self.gps?;
        let (x, y) = self.cam.geo_to_screen(g.lat, g.lon, w, h);
        let px_per_m = (self.cam.ppd / 111_320.0) as f32;
        Some((x as f32, y as f32, (g.accuracy_m * px_per_m).clamp(6.0, 4000.0)))
    }

    /// Everything a frame needs before any pixel: drain arrivals, lighting for the current sun and bearing, depth selection, the contour interval fit to the previous frame's range.
    fn prepare(&mut self, w: usize, h: usize) {
        if std::mem::take(&mut self.fit_globe) && w > 0 && h > 0 {
            self.cam.ppd = Self::ppd_floor(w, h);
        }
        self.dirty = false;
        self.res.frame += 1;
        self.res.drain();
        // A cell replaced by a newer copy: its names are read again, here and by a label worker.
        for k in std::mem::take(&mut self.res.reloaded) {
            self.names_cache.remove(&k);
            self.names_reloaded.push(k);
        }
        self.canvas_w = w;
        self.canvas_h = h;
        // The real sun: azimuth and altitude from the clock and the position (the fix, or the view), as a screen-relative azimuth. Nothing is clamped: below the horizon it is below the horizon.
        if self.real_sun {
            let (lat, lon) = self.gps.map_or((self.cam.lat(), self.cam.lon()), |g| (g.lat, g.lon));
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64());
            let (az, alt) = sh::sun_position(lat, lon, now);
            // The clock moves the sun a few thousandths of a degree a second: follow it in steps too small to see, so a still screen is not relit every frame.
            let az = (az.rem_euclid(360.0)) as f32;
            if !((az - self.real_az).abs() <= 0.05 && (alt as f32 - self.real_alt).abs() <= 0.05) {
                self.real_az = az;
                self.real_alt = alt as f32;
                self.sun_world = sun_world_at(lat, lon, self.real_az, self.real_alt);
            }
        }
        // Lighting lives in the view frame, where the normals now are (each turned by its own place on the ball). The map's own sun is fixed to the screen: its azimuth is clockwise from screen up and nothing about the view enters, so the lit side stays where the phone has it as the globe turns and a pole is nothing special (Nick 2026-10-10: phone-relative, not planet-relative). The real sun is a world direction, brought into view space by the basis. The key is the sun's view vector, to the thousandth, so a still screen is not relit every frame.
        let sv = if self.real_sun {
            self.sun_view()
        } else {
            let az = (self.sun_az as f64).to_radians();
            let alt = (self.sun_alt as f64).to_radians();
            [(az.sin() * alt.cos()) as f32, (az.cos() * alt.cos()) as f32, alt.sin() as f32]
        };
        let key = (if self.real_sun { self.real_az } else { self.sun_az }, if self.real_sun { self.real_alt } else { self.sun_alt }, ((sv[0] * 1000.0).round() as f64) * 1.0e6 + ((sv[1] * 1000.0).round() as f64) * 1.0e3 + (sv[2] * 1000.0).round() as f64);
        if self.luts_sun != key {
            self.luts.sun = sv;
            if let (true, Some(env)) = (self.real_light, self.probe.as_ref()) {
                // The camera's environment is already in the device frame, which is the view frame.
                self.luts.light = env.quadratic((0.0, 1.0));
                self.luts_sun = key;
                self.light_version += 1;
            } else if self.real_sun {
                // The real sun alone, in the device frame: the landscape is lit exactly as the phone is held, by max(0, n·sun) and nothing else. No sky, no fading: at night the sun is under the landscape and it renders black; turn the phone over and the sun lights it from below (Nick 2026-10-06).
                let (lat, lon) = self.gps.map_or((self.cam.lat(), self.cam.lon()), |g| (g.lat, g.lon));
                let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64());
                let (az, alt) = sh::sun_position(lat, lon, now);
                // The frames, in order. The almanac gives a true azimuth; the sensor's world frame has magnetic north on its Y axis, so the sun is first expressed against magnetic north (azimuth less the declination, east positive). Rᵀ then takes it into the device frame: x right, y up the screen, z out of it — the lighting frame, since the Activity is locked to portrait. Last, when the map's up is not where the phone points, the device-frame sun is turned by (bearing − true heading): a device turned clockwise sees a fixed world vector turn counterclockwise, so this is the lighting the phone would show turned to match the map, tilt kept. With follow heading on the two agree and nothing turns; without a sensor (R identity, heading = declination) it collapses to the map-locked rotation by the bearing.
                let frames = Frames { declination_deg: self.declination_deg, map_locked: !self.have_rotation, rot: self.device_rot, bearing_deg: self.cam.bearing().to_degrees() as f32, heading_mag_deg: self.device_heading };
                let t = &self.themes[self.theme.min(self.themes.len() - 1)];
                let (sb, cb) = self.cam.bearing().sin_cos();
                self.sun_device = frames.to_screen(az as f32, alt as f32);
                self.luts.sun = self.sun_device;
                let _ = (sb, cb);
                self.luts.light = sh::Quad::directional(self.sun_device, t.sun, (0.0, 1.0));
                self.luts_sun = key;
                self.light_version += 1;
            } else if let Some(p) = self.themes[self.theme.min(self.themes.len() - 1)].probe {
                // The theme's own light, turned with the map's sun (its azimuth from where the probe was made, top left) and held to its level, so flat ground lights to one whatever it was captured at (Nick 2026-10-10: stored absolute, normalised when used).
                let turned = p.rotated_z(-(self.sun_az - 315.0).to_radians());
                self.env = turned.scaled(1.0 / turned.level());
                self.luts.sun = self.env.dominant_dir();
                self.luts.light = self.env.quadratic((0.0, 1.0));
                self.luts_sun = key;
                self.light_version += 1;
            } else {
                // The sun and sky around the sun's view direction: its azimuth and altitude as seen on the screen.
                let t = &self.themes[self.theme.min(self.themes.len() - 1)];
                let az_v = sv[0].atan2(sv[1]).to_degrees();
                let alt_v = sv[2].clamp(-1.0, 1.0).asin().to_degrees();
                self.env = sh::Sh9::sun_and_sky_coloured(az_v, alt_v, t.sun, t.sky);
                self.luts.light = self.env.quadratic((0.0, 1.0));
                self.luts_sun = key;
                self.light_version += 1;
            }
        }
        self.vec_ideal = select_depth(self.cam.ppd, self.vec_ideal, VEC_BASE_DEPTH);
        self.dem_ideal = select_depth(self.cam.ppd, self.dem_ideal, DEM_BASE_DEPTH);
        // WHY saturating: at the globe the scale asks for depth 1 or 2 and a short host can be shorter than that; there is no depth under 0 (MIN_DEPTH).
        self.vec_depth = self.vec_ideal.saturating_sub(self.depth_short);
        self.dem_depth = self.dem_ideal.saturating_sub(self.depth_short);
        self.luts.dem_depth = self.dem_depth;
        // Contours: fit N levels to the previous frame's elevation span.
        let interval = if let Some(held) = self.contour_hold {
            held
        } else if self.last_range.is_empty() {
            0.0
        } else {
            ((self.last_range.hi - self.last_range.lo) as f32 * 0.25 / self.contours_on_screen).max(0.5)
        };
        self.contour_interval = interval;
        let (lo_m, hi_m) = if self.last_range.is_empty() {
            (0.0, 4000.0)
        } else {
            (self.last_range.lo as f32 * mahere_tiles::ELEV_STEP - mahere_tiles::ELEV_OFFSET, self.last_range.hi as f32 * mahere_tiles::ELEV_STEP - mahere_tiles::ELEV_OFFSET)
        };
        self.luts.contours = Contours { interval, index_every: 5, m_per_px: (111_320.0 / self.cam.ppd) as f32, lo_m, hi_m };
    }

    /// Render the full frame into `self.canvas` (visible 0xRRGGBB). Cheap by construction (fetch + composite), so it runs every host frame.
    pub fn render(&mut self, w: usize, h: usize) {
        let t0 = Instant::now();
        self.prepare(w, h);
        self.marks_at = None;
        self.canvas.resize(w * h, BG_RGB);
        if w == 0 || h == 0 {
            return;
        }
        {
            // Every pixel's own frame: the pole in view coordinates and the disk, for the ball's lighting.
            let b = self.cam.basis();
            self.luts.pole = [b[0][2] as f32, b[1][2] as f32, b[2][2] as f32];
            let (cx, cy) = Camera::centre(w, h);
            self.luts.disk = [cx as f32, cy as f32, self.cam.radius() as f32];
        }
        let (stats, want) = raster::render_frame(
            &mut self.canvas,
            w,
            h,
            &self.cam,
            &self.res.pool,
            &self.luts,
            self.dem_depth,
            self.vec_depth,
            &self.user,
        );
        self.last_straddle_blocks = stats.straddle_blocks;
        self.last_range = stats.elev;
        // The selection being drawn, as a wash over the frame.
        if self.preview.len() == w * h {
            let tint = colour::Display::default().swatch([
                (ink::SEL_TINT[0].sqrt() * 255.0) as u8,
                (ink::SEL_TINT[1].sqrt() * 255.0) as u8,
                (ink::SEL_TINT[2].sqrt() * 255.0) as u8,
            ]);
            // The wash inside, and the edge (two pixels either side of the curve) stronger, as the selection itself is drawn.
            let pv = &self.preview;
            for (i, px) in self.canvas.iter_mut().enumerate() {
                let m = pv[i];
                let (x, y) = (i % w, i / w);
                let edge = (x > 0 && pv[i - 1] != m) || (x + 1 < w && pv[i + 1] != m) || (y > 0 && pv[i - w] != m) || (y + 1 < h && pv[i + w] != m);
                if m != 0 || edge {
                    let (r, g, b) = ((*px >> 16) & 255, (*px >> 8) & 255, *px & 255);
                    let a = ((if edge { ink::SEL_EDGE_ALPHA } else { ink::SEL_ALPHA }) * 255.0) as u32;
                    let mix = |c: u32, t: u32| (c * (255 - a) + t * a) / 255;
                    *px = (mix(r, tint[0] as u32) << 16) | (mix(g, tint[1] as u32) << 8) | mix(b, tint[2] as u32);
                }
            }
        }

        // Residency: request what the lattice says we need, nearest-first.
        let center = Coord::from_lat_lon(self.cam.lat(), self.cam.lon());
        let (cu, cv) = center.uv();
        if trace() {
            self.trace_frame(&want, w, h);
        }
        self.want_cells(self.with_globe(want), (cu, cv));

        self.draw_gps(w, h);
        self.draw_compass(w, h);
        self.draw_measure(w, h);
        self.last_frame_ms = t0.elapsed().as_secs_f32() * 1000.0;
    }

    /// The frame as the residency sees it, logged when it changes (ferros, or MAHERE_TRACE): the camera, the depths, and each terrain cell the frame wants at its depth: resident with terrain, confirmed absent, arrived empty, or not arrived; of those without terrain, how many a coarser cell stands in for and how many have nothing at any depth (drawn as the dark mesh).
    fn trace_frame(&mut self, want: &[mahere_tiles::CellKey], w: usize, h: usize) {
        let pool = &self.res.pool;
        let mut t = FrameTrace { dem_depth: self.dem_depth, vec_depth: self.vec_depth, pool: pool.map.len() as u32, ..FrameTrace::default() };
        for k in want.iter().filter(|k| k.depth == self.dem_depth) {
            t.wanted += 1;
            match pool.map.get(k) {
                Some(e) if e.dem.is_some() => {
                    t.terrain += 1;
                    continue;
                }
                Some(e) if e.is_absent() => t.absent += 1,
                Some(_) => t.empty += 1,
                None => t.pending += 1,
            }
            let below = (k.depth > raster::MIN_DEPTH).then(|| raster::probe(pool, k.depth - 1, k.prefix >> 2, |e| e.dem.is_some())).flatten();
            match below {
                Some((_, d, _)) => {
                    t.stand_in += 1;
                    t.stand_in_depth = t.stand_in_depth.max(d);
                }
                None => t.nothing += 1,
            }
        }
        for e in pool.map.values() {
            t.pool_terrain += e.dem.is_some() as u32;
            t.pool_absent += e.is_absent() as u32;
        }
        if self.last_trace == Some(t) {
            return;
        }
        let c = &self.cam;
        eprintln!(
            "map frame {w} x {h}: camera {:.5} {:.5} ppd {:.1} bearing {:.3}; depths terrain {} vectors {}; {} terrain cells wanted: {} with terrain, {} absent, {} arrived empty, {} not arrived; of the rest {} drawn from a coarser cell (finest depth {}), {} with nothing at any depth (the dark mesh); pool {} cells, {} with terrain, {} absent",
            c.lat(), c.lon(), c.ppd, c.bearing(), t.dem_depth, t.vec_depth, t.wanted, t.terrain, t.absent, t.empty, t.pending, t.stand_in, t.stand_in_depth, t.nothing, t.pool, t.pool_terrain, t.pool_absent
        );
        self.last_trace = Some(t);
    }

    /// The measurement for a CPU frontend: the line from origin to target and a crosshair on the target.
    fn draw_measure(&mut self, w: usize, h: usize) {
        let Some(m) = self.measure_view(w, h, 2) else { return };
        const INK: [u8; 3] = [255, 196, 64];
        let (ox, oy) = m.origin_px;
        let (tx, ty) = m.target_px;
        self.seg(w, h, ox, oy, tx, ty, 1.3, INK);
        for (dx0, dy0, dx1, dy1) in [(-12., 0., 12., 0.), (0., -12., 0., 12.)] {
            self.seg(w, h, tx + dx0, ty + dy0, tx + dx1, ty + dy1, 1.6, INK);
        }
    }

    /// Whether the view is zoomed past the finest data under the crosshair: the cell there at the view's depth is known to be absent (a 404 from the bucket, or under a cell that was). A cell still loading is not past anything.
    pub fn past_data(&self) -> bool {
        if self.zoom_depth() > self.vec_ideal {
            return true;
        }
        let key = mahere_tiles::CellKey::containing(Coord::from_lat_lon(self.cam.lat(), self.cam.lon()), self.vec_ideal);
        self.res.pool.map.get(&key).is_some_and(|e| e.present == 0 && e.is_absent())
    }

    /// The depth the zoom asks for: the view's depth, counting on past the finest any cell is baked to (so z keeps climbing as the map magnifies past its detail).
    pub fn zoom_depth(&self) -> u8 {
        let ideal = raster::select_depth(self.cam.ppd, 0, 30);
        if self.vec_ideal == raster::VEC_BASE_DEPTH { ideal.max(self.vec_ideal) } else { self.vec_ideal }
    }

    /// North arrow, top-right, with the view's heading below it: degrees the screen's up is turned from true north, clockwise positive, -180..180. No letters.
    /// The compass's scale: the screen's span (the harmonic mean of its sides) over that of the 1024 x 768 window it was drawn for, so it is the same share of every screen (the Pro's 1344 x 2992 drew it a speck, 2026-11-22).
    fn marks_scale(w: usize, h: usize) -> f32 {
        const SPAN: f32 = ((1 << 10) - (1 << 7)) as f32;
        2.0 * (w * h) as f32 / (w + h).max(1) as f32 / SPAN
    }

    /// The left edge of the compass's column (its barbs at their widest), pixels: where a host measures how far down its own controls push the marks ([`Self::marks_top`]).
    pub fn marks_left(w: usize, h: usize) -> f32 {
        w as f32 - 92.0 * Self::marks_scale(w, h)
    }

    /// The screen the compass, the heading and the zoom cover, for the labeller to leave clear.
    pub fn compass_box(&self, w: usize, h: usize) -> [f32; 4] {
        if !self.marks {
            return [0.0; 4];
        }
        let s = Self::marks_scale(w, h);
        [Self::marks_left(w, h), self.marks_top + 40.0 * s, w as f32, self.marks_top + 190.0 * s]
    }

    fn draw_compass(&mut self, w: usize, h: usize) {
        if !self.marks {
            return;
        }
        let s = Self::marks_scale(w, h);
        if (w as f32) < 120.0 * s || (h as f32) < 160.0 * s + self.marks_top {
            return;
        }
        const INK: [u8; 3] = [236, 238, 244];
        let (cx, cy) = (w as f32 - 46.0 * s, 78.0 * s + self.marks_top);
        // Screen direction of true north: up = (sin B, cos B) in east/north, so north on screen is (-sin B, -cos B) in (x right, y down).
        let (sb, cb) = self.cam.bearing().sin_cos();
        let (nx, ny) = (-(sb as f32), -(cb as f32));
        let len = 26.0 * s;
        let (tx, ty) = (cx + nx * len, cy + ny * len);
        let (bx, by) = (cx - nx * len * 0.6, cy - ny * len * 0.6);
        self.seg(w, h, bx, by, tx, ty, 1.4 * s, INK);
        // Arrow head: two barbs back from the tip.
        let (px, py) = (-ny, nx);
        for sgn in [-1.0f32, 1.0] {
            let hx = tx - nx * 9.0 * s + px * sgn * 6.0 * s;
            let hy = ty - ny * 9.0 * s + py * sgn * 6.0 * s;
            self.seg(w, h, tx, ty, hx, hy, 1.4 * s, INK);
        }
        let mut deg = self.cam.bearing().to_degrees().rem_euclid(360.0);
        if deg > 180.0 {
            deg -= 360.0;
        }
        let text = format!("{}", deg.round() as i64);
        self.seven(w, h, &text, cx, cy + len + 30.0 * s, 18.0 * s, INK);
        // The zoom: the depth of the cells the view is drawn from, under the heading (Nick 2026-10-10: to see the level and when it changes).
        // Amber past the data (Nick 2026-10-16): the cell under the crosshair at this depth is known not to exist, on the device or in the bucket; white while it is there or still on its way.
        const AMBER: [u8; 3] = [255, 168, 0];
        let zoom_ink = if self.past_data() { AMBER } else { INK };
        let zoom = format!("z{}", self.zoom_depth());
        self.seven(w, h, &zoom, cx, cy + len + 58.0 * s, 18.0 * s, zoom_ink);
        // With Detail on, its legend under the zoom: a bar in each depth's colour, the depth beside it, finest at the top.
        if self.luts.mask.debug {
            let n = raster::DETAIL_COLOURS.len();
            for (k, col) in raster::DETAIL_COLOURS.iter().enumerate().rev() {
                let y = cy + len + 84.0 * s + (n - 1 - k) as f32 * 22.0 * s;
                self.seg(w, h, cx - 22.0 * s, y, cx - 8.0 * s, y, 5.0 * s, *col);
                let d = raster::DETAIL_FIRST as usize + k;
                self.seven(w, h, &format!("{d}"), cx + 14.0 * s, y + 7.0 * s, 14.0 * s, INK);
            }
        }
    }

    /// The depth of the cells the view is drawn from: what the corner shows as z.
    pub fn view_depth(&self) -> u8 {
        self.vec_depth
    }

    /// The where-I-am marker on the CPU's canvas: each pixel it covers has half the code range added, wrapping, so it shows on any ground ([`marker_coverage`]); its pixels join the marks' box.
    fn draw_gps(&mut self, w: usize, h: usize) {
        let Some(m) = self.marker(w, h) else { return };
        let span = 2.0 * (w * h) as f32 / (w + h).max(1) as f32;
        let reach = (span / 24.0).max(if m.accuracy_px > span / 16.0 { m.accuracy_px } else { 0.0 }) + 2.0;
        let (x0, x1) = ((m.x - reach).floor().max(0.0) as usize, ((m.x + reach).ceil().max(0.0) as usize).min(w));
        let (y0, y1) = ((m.y - reach).floor().max(0.0) as usize, ((m.y + reach).ceil().max(0.0) as usize).min(h));
        self.ink = self.ink.union(PixelBox { x0, y0, x1, y1 });
        for y in y0..y1 {
            for x in x0..x1 {
                let cov = marker_coverage(x as f32 + 0.5 - m.x, y as f32 + 0.5 - m.y, &m, span);
                if cov > 0.0 {
                    let i = y * w + x;
                    // In the marks canvas, under what is in front: the grey the wrap makes over its black. On a frame, the wrap itself, so it shows on any ground.
                    self.canvas[i] = if self.marks_under { under_rgb([128, 128, 128])(self.canvas[i], cov) } else { wrap_half(self.canvas[i], cov) };
                }
            }
        }
    }
}

// Keep TEX re-exported for frontends/tests that size things off cells.
pub use mahere_tiles::TEX as CELL_TEX;

/// Whether the residency's working is logged: always on ferros (no other way to see it there yet), elsewhere with MAHERE_TRACE set.
pub(crate) fn trace() -> bool {
    cfg!(target_os = "ferros") || std::env::var_os("MAHERE_TRACE").is_some()
}

/// One frame's residency, as [`MapCore::trace_frame`] logs it.
#[derive(Clone, Copy, Default, PartialEq)]
struct FrameTrace {
    dem_depth: u8,
    vec_depth: u8,
    wanted: u32,
    terrain: u32,
    absent: u32,
    empty: u32,
    pending: u32,
    stand_in: u32,
    stand_in_depth: u8,
    nothing: u32,
    pool: u32,
    pool_terrain: u32,
    pool_absent: u32,
}
const _: () = assert!(TEX == 256);

/// The where-I-am marker's styles, by their number.
pub const MARKER_STYLES: [&str; 4] = ["Cross", "Ring", "Dot", "Arrow"];

/// The recorded track's colour until one is chosen: a magenta no theme draws a road, a river or the route in.
pub const TRACK_RGBA: [u8; 4] = [255, 32, 176, 255];

/// The where-I-am marker in screen pixels: its place, the accuracy's radius, its style, and the phone's heading on the screen when known (radians clockwise from up).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Marker {
    pub x: f32,
    pub y: f32,
    pub accuracy_px: f32,
    pub style: u8,
    pub heading: Option<f32>,
}

/// How much of a pixel `(dx, dy)` from the marker's centre the marker covers, 0 to 1, every size a fraction of the screen's span (the harmonic mean of its width and height): the cross a twelfth of the span across (Nick 2026-11-15), the ring, the dot, the arrow along the heading (a ring without one), and the accuracy as a thin ring where it reaches past the mark. The GPU's present pass computes the same (map.wgsl, marker_cov); both draw it as a wrapping add of half the code range, so it shows on any ground.
pub fn marker_coverage(dx: f32, dy: f32, m: &Marker, span: f32) -> f32 {
    let hw = span / (1 << 9) as f32;
    let stroke = |d: f32, hw: f32| (hw - d + 0.5).clamp(0.0, 1.0);
    let seg = |ax: f32, ay: f32, bx: f32, by: f32| -> f32 {
        let (ux, uy) = (bx - ax, by - ay);
        let t = (((dx - ax) * ux + (dy - ay) * uy) / (ux * ux + uy * uy)).clamp(0.0, 1.0);
        (dx - ax - ux * t).hypot(dy - ay - uy * t)
    };
    let r = dx.hypot(dy);
    let reach = span / 24.0;
    let mark = match (m.style, m.heading) {
        (0, _) => {
            let gap = span / (1 << 7) as f32;
            [seg(gap, 0.0, reach, 0.0), seg(-gap, 0.0, -reach, 0.0), seg(0.0, gap, 0.0, reach), seg(0.0, -gap, 0.0, -reach)].into_iter().map(|d| stroke(d, hw)).fold(0.0, f32::max)
        }
        (2, _) => (span / 48.0 - r + 0.5).clamp(0.0, 1.0),
        (3, Some(h)) => {
            // A triangle pointing the heading: its tip at the reach, its base half the reach behind the centre, as wide as the reach.
            let (s, c) = h.sin_cos();
            let (u, v) = (dx * s - dy * c, dx * c + dy * s);
            let (tip, back, half) = (reach, -reach * 0.5, reach * 0.5);
            let edge = |px: f32, py: f32, qx: f32, qy: f32| -> f32 {
                let (ex, ey) = (qx - px, qy - py);
                ((u - px) * ey - (v - py) * ex) / ex.hypot(ey)
            };
            // Corners in the order that puts the inside on each edge's left.
            let inside = edge(tip, 0.0, back, -half).min(edge(back, -half, back, half)).min(edge(back, half, tip, 0.0));
            (inside + 0.5).clamp(0.0, 1.0)
        }
        _ => stroke((r - span / 32.0).abs(), hw),
    };
    let accuracy = if m.accuracy_px > reach * 1.5 { stroke((r - m.accuracy_px).abs(), hw * 0.5) } else { 0.0 };
    mark.max(accuracy)
}

/// A 0xRRGGBB pixel with half the code range added to each channel, wrapping, by coverage: the marker's ink, which shows on any ground.
pub fn wrap_half(p: u32, cov: f32) -> u32 {
    let mix = |shift: u32| -> u32 {
        let c = ((p >> shift) & 255) as f32;
        let w = (((p >> shift) & 255) ^ 128) as f32;
        ((c + (w - c) * cov).round() as u32) << shift
    };
    mix(16) | mix(8) | mix(0)
}

/// A box of screen pixels, columns `x0..x1` of rows `y0..y1`; empty when either range is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PixelBox {
    pub x0: usize,
    pub y0: usize,
    pub x1: usize,
    pub y1: usize,
}

impl PixelBox {
    pub const EMPTY: PixelBox = PixelBox { x0: 0, y0: 0, x1: 0, y1: 0 };

    /// The whole `w` × `h` screen.
    pub fn screen(w: usize, h: usize) -> PixelBox {
        PixelBox { x0: 0, y0: 0, x1: w, y1: h }
    }

    pub fn is_empty(&self) -> bool {
        self.x0 >= self.x1 || self.y0 >= self.y1
    }

    /// The least box holding both.
    pub fn union(self, o: PixelBox) -> PixelBox {
        if self.is_empty() {
            return o;
        }
        if o.is_empty() {
            return self;
        }
        PixelBox { x0: self.x0.min(o.x0), y0: self.y0.min(o.y0), x1: self.x1.max(o.x1), y1: self.y1.max(o.y1) }
    }

    pub fn area(&self) -> usize {
        if self.is_empty() { 0 } else { (self.x1 - self.x0) * (self.y1 - self.y0) }
    }

    /// The boxes with every two that overlap made one, so no pixel is cleared or summed twice: a few a paint, each against the rest until none overlap; the empty ones left out.
    pub fn merged(mut boxes: Vec<PixelBox>) -> Vec<PixelBox> {
        boxes.retain(|b| !b.is_empty());
        let meet = |a: &PixelBox, b: &PixelBox| a.x0 < b.x1 && b.x0 < a.x1 && a.y0 < b.y1 && b.y0 < a.y1;
        let mut i = 0;
        while i < boxes.len() {
            match (i + 1..boxes.len()).find(|&j| meet(&boxes[i], &boxes[j])) {
                Some(j) => {
                    let b = boxes.swap_remove(j);
                    boxes[i] = boxes[i].union(b);
                    i = 0;
                }
                None => i += 1,
            }
        }
        boxes
    }
}

/// The globe's loading ring (`MapCore::globe_ring`): an arc about `centre` of `radius` pixels from the top clockwise thru `sweep` radians, `half_w` either side of it, in `rgb` (gamma-2 bytes, as every mark).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlobeRing {
    pub centre: [f32; 2],
    pub radius: f32,
    pub half_w: f32,
    pub sweep: f32,
    pub rgb: [u8; 3],
}

/// Anti-aliased stroke laid over a frame ([`over_rgb`]); the box of pixels it may have touched (empty when it is off the canvas).
#[allow(clippy::too_many_arguments)]
pub fn draw_segment(canvas: &mut [u32], w: usize, h: usize, x0: f32, y0: f32, x1: f32, y1: f32, half_w: f32, rgb: [u8; 3]) -> PixelBox {
    stroke(canvas, w, h, x0, y0, x1, y1, half_w, over_rgb(rgb))
}

/// An anti-aliased stroke's pixels, each given to `blend` with its coverage; the box of pixels it may have touched (empty when it is off the canvas).
#[allow(clippy::too_many_arguments)]
fn stroke(canvas: &mut [u32], w: usize, h: usize, x0: f32, y0: f32, x1: f32, y1: f32, half_w: f32, blend: impl Fn(u32, f32) -> u32) -> PixelBox {
    let pad = half_w + 1.0;
    let bx0 = (x0.min(x1) - pad).floor().max(0.) as usize;
    let by0 = (y0.min(y1) - pad).floor().max(0.) as usize;
    // Clamp through isize and floor at 0: a segment fully off-canvas yields a negative bound, and a bare `as usize` would wrap it past the guard.
    let bx1 = ((x0.max(x1) + pad).ceil() as isize).clamp(0, w as isize) as usize;
    let by1 = ((y0.max(y1) + pad).ceil() as isize).clamp(0, h as isize) as usize;
    if bx0 >= bx1 || by0 >= by1 {
        return PixelBox::EMPTY;
    }
    let dx = x1 - x0;
    let dy = y1 - y0;
    let len2 = dx * dx + dy * dy;
    for py in by0..by1 {
        let fy = py as f32 + 0.5;
        let row = &mut canvas[py * w..py * w + w];
        for (px, pixel) in row[bx0..bx1].iter_mut().enumerate() {
            let fx = (bx0 + px) as f32 + 0.5;
            let t = if len2 > 0. {
                (((fx - x0) * dx + (fy - y0) * dy) / len2).clamp(0., 1.)
            } else {
                0.
            };
            let ex = fx - (x0 + t * dx);
            let ey = fy - (y0 + t * dy);
            let d = (ex * ex + ey * ey).sqrt();
            let cov = (half_w + 0.5 - d).clamp(0., 1.);
            if cov > 0. {
                *pixel = blend(*pixel, cov);
            }
        }
    }
    PixelBox { x0: bx0, y0: by0, x1: bx1, y1: by1 }
}

/// [`draw_segment`] onto a frame: the stroke laid over what is there by its coverage (the CPU raster's strokes over its own map).
fn over_rgb(rgb: [u8; 3]) -> impl Fn(u32, f32) -> u32 {
    move |bg, cov| {
        let lerp = |b: u32, f: u8| -> u32 { (b as f32 + (f as f32 - b as f32) * cov) as u32 };
        (lerp((bg >> 16) & 255, rgb[0]) << 16) | (lerp((bg >> 8) & 255, rgb[1]) << 8) | lerp(bg & 255, rgb[2])
    }
}

/// A mark under what the marks already hold, front to back (the house's `under`; 2026-11-29: the marks gained their opacity so a dark casing can lie under the route's line, "why can't we get the dark outline"): the canvas holds premultiplied gamma-2 colour and its opacity in the top byte, and what is in front leaves `1 − α` of the pixel for the mark. No channel passes its opacity, so none passes 255.
fn under_rgb(rgb: [u8; 3]) -> impl Fn(u32, f32) -> u32 {
    move |p, cov| {
        let a = (p >> 24) as f32;
        let k = cov * (255. - a) / 255.;
        let add = |shift: u32, c: u8| (((p >> shift) & 255) as f32 + c as f32 * k).round() as u32;
        ((a + 255. * k).round() as u32) << 24 | add(16, rgb[0]) << 16 | add(8, rgb[1]) << 8 | add(0, rgb[2])
    }
}

/// [`draw_segment`] into a marks canvas, front to back: the stroke under what is there ([`under_rgb`]).
#[allow(clippy::too_many_arguments)]
pub fn under_segment(canvas: &mut [u32], w: usize, h: usize, x0: f32, y0: f32, x1: f32, y1: f32, half_w: f32, rgb: [u8; 3]) -> PixelBox {
    stroke(canvas, w, h, x0, y0, x1, y1, half_w, under_rgb(rgb))
}

/// Seven-segment digits via strokes: field-readable numerals, zero font deps. The box of pixels its strokes may have touched.
#[allow(clippy::too_many_arguments)]
pub fn draw_seven_seg(canvas: &mut [u32], w: usize, h: usize, text: &str, x: f32, y: f32, size: f32, rgb: [u8; 3]) -> PixelBox {
    seven_seg_with(canvas, w, h, text, x, y, size, rgb, draw_segment)
}

/// The strokes a stroke at a time a mark is drawn with: laid over a frame, or under a marks canvas.
type StrokeFn = fn(&mut [u32], usize, usize, f32, f32, f32, f32, f32, [u8; 3]) -> PixelBox;

/// [`draw_seven_seg`] with its strokes made by `seg`.
#[allow(clippy::too_many_arguments)]
fn seven_seg_with(canvas: &mut [u32], w: usize, h: usize, text: &str, x: f32, y: f32, size: f32, rgb: [u8; 3], seg: StrokeFn) -> PixelBox {
    let mut touched = PixelBox::EMPTY;
    const GLYPHS: [u8; 10] = [
        0b0111111, 0b0000110, 0b1011011, 0b1001111, 0b1100110, 0b1101101, 0b1111101, 0b0000111,
        0b1111111, 0b1101111,
    ];
    let sw = size * 0.62;
    let total = text.chars().count() as f32 * (sw + size * 0.28);
    let mut cx = x - total * 0.5;
    let hw = (size * 0.09).max(1.2);
    for ch in text.chars() {
        let segs = match ch {
            '0'..='9' => GLYPHS[ch as usize - '0' as usize],
            '-' => 0b1000000,
            // A z: the top and bottom bars, the diagonal drawn below.
            'z' => 0b0001001,
            _ => 0,
        };
        let (x0, x1) = (cx, cx + sw);
        let (y0, ym, y1) = (y - size, y - size * 0.5, y);
        if ch == 'z' {
            touched = touched.union(seg(canvas, w, h, x1, y0, x0, y1, hw, rgb));
        }
        let lines = [
            (x0, y0, x1, y0),
            (x1, y0, x1, ym),
            (x1, ym, x1, y1),
            (x0, y1, x1, y1),
            (x0, ym, x0, y1),
            (x0, y0, x0, ym),
            (x0, ym, x1, ym),
        ];
        for (i, &(ax, ay, bx, by)) in lines.iter().enumerate() {
            if segs >> i & 1 == 1 {
                touched = touched.union(seg(canvas, w, h, ax, ay, bx, by, hw, rgb));
            }
        }
        cx += sw + size * 0.28;
    }
    touched
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Empty;
    impl CellStore for Empty {
        fn get(&self, _key: mahere_tiles::CellKey) -> residency::Fetch {
            residency::Fetch::Absent
        }
    }

    /// Two fingers twisted and pinched away from the camera point hold the ground each came down on (`hold_two`), at a town's scale, a region's and the globe's; the turn about the camera point and the midpoint put back (the device app's solve until 2026-11-12) left them pixels off at a region's.
    #[test]
    fn two_fingers_hold_their_ground() {
        let (w, h) = (1080usize, 2400usize);
        for &(lat, lon, ppd) in &[(46.2, -121.5, 6000.0), (46.2, -121.5, 60.0), (20.0, -150.0, 6.0)] {
            for &(cx, cy, r, turn, spread) in &[(300.0, 1800.0, 250.0, 45.0f64, 1.0f64), (800.0, 1000.0, 150.0, -60.0, 1.5), (540.0, 1200.0, 200.0, 90.0, 1.25)] {
                let cam0 = Camera::new(lat, lon, ppd, 0.3);
                let mut map = MapCore::new(Arc::new(Empty), cam0);
                // At the globe only a gesture on the ball: off it, a finger's ground is the limb's.
                if ppd < 10.0 && (cx - 540.0f64).hypot(cy - 1200.0) + r > 0.9 * map.cam.radius() {
                    continue;
                }
                let (a, b) = ((cx - r, cy), (cx + r, cy));
                let (ga, gb) = (map.cam.screen_to_geo(a.0, a.1, w, h), map.cam.screen_to_geo(b.0, b.1, w, h));
                let mid = map.cam.screen_to_geo(cx, cy, w, h);
                let t = turn.to_radians();
                let (na, nb) = ((cx - r * spread * t.cos(), cy - r * spread * t.sin()), (cx + r * spread * t.cos(), cy + r * spread * t.sin()));
                map.set_ppd(cam0.ppd * spread);
                map.rotate_view(-t);
                map.hold_two(mid, ga, gb, na, nb, w, h);
                for (g, n) in [(ga, na), (gb, nb)] {
                    let p = map.cam.geo_to_screen(g.0, g.1, w, h);
                    assert!((p.0 - n.0).hypot(p.1 - n.1) < 0.1, "ppd {ppd}, fingers about ({cx}, {cy}) turned {turn}: a finger's ground at {p:?}, the finger at {n:?}");
                }
            }
        }
    }

    /// Marks kept on the canvas and cleared by their own box are what a cleared canvas draws, and the box `overlay_marks` answers holds every pixel that changed: a host that sends only that box keeps a resident copy right.
    #[test]
    fn marks_redrawn_in_their_box_are_a_clean_canvas() {
        let (w, h) = (320, 480);
        let mut kept = MapCore::new(Arc::new(Empty), Camera::new(10.0, 20.0, 1.0, 0.0));
        let mut changed = 0;
        for k in 0..12u32 {
            // The globe turning, zooming and coming in close (the ring shows, then not), the ring left to the host on every other.
            let cam = Camera::new(10.0 + k as f64 * 3.0, 20.0 - k as f64, (1u64 << (k / 2)) as f64, k as f64 * 0.4);
            let ring = k % 2 == 0;
            kept.cam = cam;
            let before = kept.marks_canvas().to_vec();
            let (now, dirty) = kept.overlay_marks(w, h, true, ring);
            let now = now.to_vec();
            let mut fresh = MapCore::new(Arc::new(Empty), cam);
            let clean = fresh.overlay_marks(w, h, true, ring).0.to_vec();
            assert!(now == clean, "pass {k}: the kept canvas is not a clean one's");
            assert_eq!(kept.marks_box(), fresh.marks_box());
            if before.len() == now.len() {
                for (i, (a, b)) in before.iter().zip(&now).enumerate() {
                    if a != b {
                        changed += 1;
                        let (x, y) = (i % w, i / w);
                        assert!(x >= dirty.x0 && x < dirty.x1 && y >= dirty.y0 && y < dirty.y1, "pass {k}: ({x}, {y}) changed outside {dirty:?}");
                    }
                }
                assert!(dirty.area() < w * h, "pass {k}: the whole screen sent for marks in a corner");
            }
        }
        assert!(changed > 0);
    }

    /// The zoom turns amber past the data: where no cell exists under the crosshair once the view has looked, and past the finest depth any cell is baked to, where it keeps counting.
    #[test]
    fn the_zoom_says_when_it_is_past_the_data() {
        let mut map = MapCore::new(Arc::new(Empty), Camera::new(47.6, -122.3, 20_000.0, 0.0));
        let (w, h) = (400, 300);
        for _ in 0..500 {
            map.render(w, h);
            if map.converged() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
            map.tick(w, h);
        }
        assert!(map.past_data(), "nothing anywhere: past the data at z{}", map.zoom_depth());
        let mut deep = MapCore::new(Arc::new(Empty), Camera::new(47.6, -122.3, 5_000_000.0, 0.0));
        deep.render(w, h);
        assert!(deep.zoom_depth() > raster::VEC_BASE_DEPTH, "the zoom counts on past the finest depth: z{}", deep.zoom_depth());
        assert!(deep.past_data());
    }

    /// Navigation reads where the fix is along the route: how far along and how far off, the next turn ahead and what is left; directions' taps fill the start, then the end, then start again.
    #[test]
    fn navigation_follows_the_fix_and_directions_take_a_then_b() {
        // A route due north 2 km, then east 1 km, with a turn at the corner.
        let deg = |m: f64| m / 111_320.0;
        let (lat0, lon0) = (47.5f64, -122.5f64);
        let m_lon = 111_320.0 * lat0.to_radians().cos();
        let pts = vec![(lat0, lon0), (lat0 + deg(2000.0), lon0), (lat0 + deg(2000.0), lon0 + 1000.0 / m_lon)];
        let (at, off) = along(&pts, (lat0 + deg(500.0), lon0 + 30.0 / m_lon));
        assert!((at - 500.0).abs() < 1.0 && (off - 30.0).abs() < 1.0, "500 m along, 30 m off: {at} {off}");
        let (at, _) = along(&pts, (lat0 + deg(2000.0), lon0 + 400.0 / m_lon));
        assert!((at - 2400.0).abs() < 2.0, "past the corner: {at}");

        let mut map = MapCore::new(Arc::new(Empty), Camera::new(lat0, lon0, 20_000.0, 0.0));
        map.set_travel(Some(route::Travel::Foot));
        map.set_route_mode(RouteMode::Navigate);
        assert_eq!(map.route_card(), vec!["Tap where to go".to_string()]);
        map.nav_to = Some(pts[2]);
        assert_eq!(map.route_card(), vec!["Waiting for a GPS fix".to_string()]);
        map.route = Some(Arc::new(route::Route { travel: route::Travel::Foot, pts: pts.clone(), metres: 3000.0, seconds: 3000.0, climb_m: 0.0, steps: vec![route::Step { name: "North Road".into(), turn: "Start", at_m: 0.0 }, route::Step { name: "East Road".into(), turn: "Turn right onto", at_m: 2000.0 }], profile: Vec::new(), again: None, terrain: None }));
        map.gps = Some(GpsFix { lat: lat0 + deg(1500.0), lon: lon0, accuracy_m: 5.0, height_m: None, v_accuracy_m: None });
        assert_eq!(map.route_card(), vec!["In 500 m: Turn right onto East Road".to_string(), "1.5 km \u{b7} 25 min left".to_string()]);

        map.set_route_mode(RouteMode::Directions);
        assert!(map.nav_to.is_none() && map.route.is_none(), "a new mode starts clean");
        let (w, h) = (400, 300);
        map.tap(100.0, 100.0, w, h);
        assert!(map.pin_a.is_some() && map.pin_b.is_none());
        map.tap(300.0, 200.0, w, h);
        assert!(map.pin_a.is_some() && map.pin_b.is_some());
        assert_eq!(map.pin_at(300.0, 200.0, w, h), Some(Pin::B));
        let b = map.pin_b;
        map.swap_pins();
        assert_eq!(map.pin_a, b);
        map.tap(50.0, 50.0, w, h);
        assert!(map.pin_a.is_some() && map.pin_b.is_none(), "a third tap starts again");
    }

    /// "Go" to a place: navigation from the fix when there is one; without one, directions to it from the start the next tap puts down, or from the readout's origin for its Route bead (ferros 2026-11-27: a destination with no fix waited forever).
    #[test]
    fn route_to_navigates_from_a_fix_and_directs_without_one() {
        let (lat0, lon0) = (47.5f64, -122.5f64);
        let to = (47.51, -122.49);
        let (w, h) = (400, 400);
        let mut map = MapCore::new(Arc::new(Empty), Camera::new(lat0, lon0, 20_000.0, 0.0));
        map.set_travel(Some(route::Travel::Foot));
        map.route_to(to, false, w, h);
        assert_eq!(map.route_mode, RouteMode::Directions);
        assert_eq!((map.pin_a, map.pin_b), (None, Some(to)));
        assert!(!map.routing());
        assert_eq!(map.route_card(), vec!["Tap the start".to_string()]);
        let (cx, cy) = Camera::centre(w, h);
        map.tap(cx, cy, w, h);
        assert!(map.pin_a.is_some() && map.routing(), "the tap is the start, and the route is asked for");

        map.set_route_mode(RouteMode::Off);
        map.tap(cx, cy, w, h);
        map.route_to(to, true, w, h);
        let a = map.pin_a.expect("a start where the readout measured from");
        assert!((a.0 - lat0).abs() < 1e-6 && (a.1 - lon0).abs() < 1e-6, "the readout measures from the view's centre: {a:?}");
        assert!(map.routing(), "the route is asked for at once");

        map.gps = Some(GpsFix { lat: lat0, lon: lon0, accuracy_m: 5.0, height_m: None, v_accuracy_m: None });
        map.route_to(to, false, w, h);
        assert_eq!(map.route_mode, RouteMode::Navigate);
        assert_eq!(map.nav_to, Some(to));
        assert!(map.pin_a.is_none() && map.pin_b.is_none());
        assert!(map.routing());
    }

    /// A route framed (Nick 2026-12-08: "zoom to fit when we get a route solution"): every place inside the view with an eighth to spare, the widest one at that edge, the box's middle at the view's centre and the bearing kept; tall and wide boxes both, on a screen that is not square.
    #[test]
    fn frame_fits_the_places_with_an_eighth_to_spare() {
        let (w, h) = (600, 400);
        for (pts, bearing) in [(vec![(47.43711, -122.48747), (47.46, -122.40), (47.48509, -122.46837)], 0.3), (vec![(46.99, -120.55), (47.61, -122.33)], 0.0), (vec![(18.56, 108.75), (19.90, 110.58), (19.2, 109.1)], 2.0)] {
            let mut map = MapCore::new(Arc::new(Empty), Camera::new(0.0, 0.0, 20_000.0, bearing));
            map.frame(&pts, w, h);
            assert!((map.cam.bearing() - bearing).abs() < 1e-9, "the bearing kept");
            let (cx, cy) = Camera::centre(w, h);
            let screen: Vec<(f64, f64)> = pts.iter().map(|&(la, lo)| map.cam.geo_to_screen(la, lo, w, h)).collect();
            let (rx, ry) = screen.iter().fold((0.0f64, 0.0f64), |m, &(x, y)| (m.0.max((x - cx).abs()), m.1.max((y - cy).abs())));
            let spare = 1. - 1. / ((1 << 3) as f64);
            let (room_x, room_y) = (w as f64 * 0.5 * spare, h as f64 * 0.5 * spare);
            assert!(rx <= room_x + 1e-6 && ry <= room_y + 1e-6, "inside the view: {rx} of {room_x}, {ry} of {room_y}");
            assert!((rx - room_x).abs() < 1e-3 || (ry - room_y).abs() < 1e-3, "the widest at the edge: {rx} of {room_x}, {ry} of {room_y}");
            let (lo, hi) = screen.iter().fold(((f64::MAX, f64::MAX), (f64::MIN, f64::MIN)), |(lo, hi), &(x, y)| ((lo.0.min(x), lo.1.min(y)), (hi.0.max(x), hi.1.max(y))));
            assert!(((lo.0 + hi.0) / 2.0 - cx).abs() < 1e-3 && ((lo.1 + hi.1) / 2.0 - cy).abs() < 1e-3, "the box's middle at the centre: {lo:?} {hi:?}");
        }
    }

    /// Shells that draw on demand rely on `tick` to report camera changes (the Android two-finger path has no redraw request of its own).
    #[test]
    fn tick_reports_camera_changes() {
        let cam = Camera::new(46.2, -121.5, 2800.0, 0.0);
        let mut map = MapCore::new(Arc::new(Empty), cam);
        for _ in 0..500 {
            map.render(64, 64);
            if map.converged() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        map.tick(64, 64);
        map.render(64, 64);
        assert!(!map.tick(64, 64), "nothing changed, nothing to draw");
        map.set_bearing(1.0);
        assert!(map.tick(64, 64), "bearing changed: a frame is due");
        map.render(64, 64);
        assert!(!map.tick(64, 64));
    }
}

/// The chain from the sky to the screen, so it can be tested on paper cases: true azimuth → magnetic frame → device frame (the sensor's matrix transposed) → turned by (map bearing − true heading) so the lighting is what the phone would show turned to match the map.
#[derive(Clone, Copy)]
pub struct Frames {
    pub declination_deg: f32,
    /// True when there is no orientation sensor: the device-frame sun is turned by (bearing − heading) so the lighting is the map's, as if the phone were turned to match it. With a sensor the terrain is a relief model held in the hand and the real sun lights it however the phone is turned (Nick 2026-10-06).
    pub map_locked: bool,
    /// Row-major, world (east, magnetic north, up) = rot · device (x right, y up the screen, z out).
    pub rot: [f32; 9],
    pub bearing_deg: f32,
    pub heading_mag_deg: f32,
}

impl Frames {
    fn device(&self, v: [f32; 3]) -> [f32; 3] {
        let r = self.rot;
        let d = [r[0] * v[0] + r[3] * v[1] + r[6] * v[2], r[1] * v[0] + r[4] * v[1] + r[7] * v[2], r[2] * v[0] + r[5] * v[1] + r[8] * v[2]];
        if !self.map_locked {
            return d;
        }
        let (sd, cd) = (self.bearing_deg - (self.heading_mag_deg + self.declination_deg)).to_radians().sin_cos();
        [d[0] * cd - d[1] * sd, d[0] * sd + d[1] * cd, d[2]]
    }

    /// A direction given as true azimuth (clockwise from true north) and altitude, in the screen frame.
    pub fn to_screen(&self, az_true_deg: f32, alt_deg: f32) -> [f32; 3] {
        let (az, alt) = ((az_true_deg - self.declination_deg).to_radians(), alt_deg.to_radians());
        self.device([az.sin() * alt.cos(), az.cos() * alt.cos(), alt.sin()])
    }

    /// Earth's vertical in the screen frame.
    pub fn up(&self) -> [f32; 3] {
        self.device([0.0, 0.0, 1.0])
    }
}

#[cfg(test)]
mod frame_tests {
    use super::Frames;

    const IDENTITY: [f32; 9] = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];
    /// Phone flat, top pointing east: device x is south, device y is east.
    const POINTING_EAST: [f32; 9] = [0.0, 1.0, 0.0, -1.0, 0.0, 0.0, 0.0, 0.0, 1.0];

    fn close(a: [f32; 3], b: [f32; 3]) -> bool {
        a.iter().zip(&b).all(|(x, y)| (x - y).abs() < 1e-4)
    }

    #[test]
    fn a_south_sun_lights_from_the_bottom_of_a_north_up_map() {
        // No sensor: the sun's screen position is the map's.
        let f = Frames { declination_deg: 0.0, map_locked: true, rot: IDENTITY, bearing_deg: 0.0, heading_mag_deg: 0.0 };
        assert!(close(f.to_screen(180.0, 0.0), [0.0, -1.0, 0.0]));
        // The phone points east with the map still north-up: the same answer, the lighting is the map's.
        let f = Frames { declination_deg: 0.0, map_locked: true, rot: POINTING_EAST, bearing_deg: 0.0, heading_mag_deg: 90.0 };
        assert!(close(f.to_screen(180.0, 0.0), [0.0, -1.0, 0.0]));
        // Follow heading: the map turns with the phone and the south sun is to the right, as it physically is.
        let f = Frames { declination_deg: 0.0, map_locked: true, rot: POINTING_EAST, bearing_deg: 90.0, heading_mag_deg: 90.0 };
        assert!(close(f.to_screen(180.0, 0.0), [1.0, 0.0, 0.0]));
        // Declination 15° east with no sensor collapses to the map-locked answer exactly.
        let f = Frames { declination_deg: 15.0, map_locked: true, rot: IDENTITY, bearing_deg: 0.0, heading_mag_deg: 0.0 };
        assert!(close(f.to_screen(180.0, 0.0), [0.0, -1.0, 0.0]));
        assert!(close(f.up(), [0.0, 0.0, 1.0]));
        // A map turned 90° clockwise (screen-up east) shows the south sun on the right.
        let f = Frames { declination_deg: 0.0, map_locked: true, rot: IDENTITY, bearing_deg: 90.0, heading_mag_deg: 0.0 };
        assert!(close(f.to_screen(180.0, 0.0), [1.0, 0.0, 0.0]));
        // With a sensor the terrain is held in the hand: the phone pointing east sees the south sun on its right whatever the map's bearing.
        let f = Frames { declination_deg: 0.0, map_locked: false, rot: POINTING_EAST, bearing_deg: 0.0, heading_mag_deg: 90.0 };
        assert!(close(f.to_screen(180.0, 0.0), [1.0, 0.0, 0.0]));
    }

    #[test]
    fn a_phone_tilted_away_from_the_sun_sees_it_below_the_screen() {
        // Phone on its back with its top edge lifted 60°: the top of the screen points north and up, device y = (0, cos60, sin60) in world, and the screen faces south and up, device z = (0, −sin60, cos60).
        let (s, c) = 60f32.to_radians().sin_cos();
        let rot = [1.0, 0.0, 0.0, 0.0, c, -s, 0.0, s, c];
        let f = Frames { declination_deg: 0.0, map_locked: true, rot, bearing_deg: 0.0, heading_mag_deg: 0.0 };
        // A north sun 30° up is behind the screen: negative z. A south one is in front.
        let north = f.to_screen(0.0, 30.0);
        assert!(north[2] < 0.0, "{north:?}");
        let south = f.to_screen(180.0, 30.0);
        assert!(south[2] > 0.0, "{south:?}");
        // Earth's up leans toward the top of the screen and still comes out of it.
        let up = f.up();
        assert!(up[1] > 0.8 && up[2] > 0.4, "{up:?}");
    }
}

// ==================== MEASUREMENT ====================

/// A tapped point and where it is measured from: the fix while locked to it, the screen centre otherwise. A pan, zoom or rotate unlocks; a tap starts a new one.
#[derive(Clone, Copy, Debug)]
pub struct Measure {
    pub target: (f64, f64),
    pub from_fix: bool,
}

/// A cell a tap reads, as the reading holds it: None where the device has none.
type TapCell = (mahere_tiles::CellKey, Option<std::rc::Rc<mahere_tiles::CellPlanes>>);

/// A tap's cells as read from the device, with the tap they are for: where it was on the screen and the view it was made in.
struct TapRead {
    x: f64,
    y: f64,
    w: usize,
    h: usize,
    cam: Camera,
    cells: Vec<(mahere_tiles::CellKey, Option<mahere_tiles::CellPlanes>)>,
}

/// A measurement as seen this frame: screen points, distance and bearing from origin to target, elevation at both ends, and the profile along the way.
#[derive(Clone, Debug)]
pub struct MeasureView {
    pub origin_px: (f32, f32),
    pub target_px: (f32, f32),
    pub distance_m: f64,
    pub bearing_deg: f64,
    pub elev_origin: Option<f32>,
    pub elev_target: Option<f32>,
    /// Elevation every step from origin to target, NaN where no terrain is resident.
    pub profile: Vec<f32>,
    /// What is at the target, a line each: the road, trail or boundary under the finger, motor vehicle use, who manages the land, the ground, and the elevation with its slope and the way it faces.
    pub info: Vec<String>,
    /// A ruler's measurement (line, distance, profile) or only a tap's card.
    pub ruler: bool,
    /// The target, latitude and longitude.
    pub target: (f64, f64),
    /// The route card (directions or navigation): its lines and the way of travel, no measurement.
    pub route: bool,
}

/// The view's cells as they come in ([`MapCore::loading`]).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Loading {
    pub wanted: u32,
    pub done: u32,
    pub empty: u32,
    pub failing: u32,
    pub pending: u32,
    /// Wanted, and kept from being asked for by the residency budget: drawn from their parents, not counted as to come.
    pub withheld: u32,
}

impl Loading {
    /// The share come in of the cells that can come: resident, or known to have nothing, out of those wanted less the withheld; 1 when nothing can come.
    pub fn fraction(&self) -> f32 {
        let can = self.wanted - self.withheld;
        if can == 0 { 1. } else { (self.done + self.empty) as f32 / can as f32 }
    }
}

/// What a tap does with routes.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum RouteMode {
    #[default]
    Off,
    /// Directions between two pins, A then B.
    Directions,
    /// Navigation to a destination from the fix, following it.
    Navigate,
}

/// A route pin.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Pin {
    A,
    B,
    Dest,
}

/// How far along a route a point is, metres from its start (its nearest place on the route), and how far off it, metres.
pub fn along(pts: &[(f64, f64)], at: (f64, f64)) -> (f64, f64) {
    let m_lat = 111_320.0;
    let m_lon = 111_320.0 * at.0.to_radians().cos();
    let xy = |p: (f64, f64)| ((p.1 - at.1) * m_lon, (p.0 - at.0) * m_lat);
    let (mut best, mut best_at, mut run) = (f64::MAX, 0.0, 0.0);
    for s in pts.windows(2) {
        let (a, b) = (xy(s[0]), xy(s[1]));
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let len2 = dx * dx + dy * dy;
        let t = if len2 > 0.0 { (-(a.0 * dx + a.1 * dy) / len2).clamp(0.0, 1.0) } else { 0.0 };
        let (px, py) = (a.0 + dx * t, a.1 + dy * t);
        let d = (px * px + py * py).sqrt();
        let len = len2.sqrt();
        if d < best {
            best = d;
            best_at = run + len * t;
        }
        run += len;
    }
    (best_at, best)
}

/// A distance ahead as a driver hears it: tens of metres, then hundreds, then kilometres with a decimal.
fn length_rounded(m: f64) -> String {
    if m < 100.0 {
        format!("{} m", ((m / 10.0).round() * 10.0) as i64)
    } else if m < 1000.0 {
        format!("{} m", ((m / 50.0).round() * 50.0) as i64)
    } else {
        format!("{:.1} km", m / 1000.0)
    }
}

impl MapCore {
    /// A tap on the map at screen (x, y): a new measurement to that point.
    pub fn tap(&mut self, x: f64, y: f64, w: usize, h: usize) {
        let target = self.cam.screen_to_geo(x, y, w, h);
        // Directions: the first tap the start, the next the end, another a new start (Nick 2026-10-25); navigation: a tap is where to go.
        match self.route_mode {
            RouteMode::Directions => {
                match (self.pin_a, self.pin_b) {
                    (Some(_), None) => self.set_pin(Pin::B, target),
                    (None, Some(_)) => self.set_pin(Pin::A, target),
                    (None, None) => self.set_pin(Pin::A, target),
                    (Some(_), Some(_)) => {
                        self.pin_b = None;
                        self.set_pin(Pin::A, target);
                    }
                }
                return;
            }
            RouteMode::Navigate => {
                self.set_pin(Pin::Dest, target);
                return;
            }
            RouteMode::Off => {}
        }
        self.measure = Some(Measure { target, from_fix: self.lock_to_fix && self.gps.is_some() });
        self.read_tap(x, y, w, h);
        self.dirty = true;
    }

    /// What a tap says, in two steps: at once what is in memory (the elevation and slope), and the rest (the road, the land, the names) when its cells have been read from the device on a thread of their own (`poll_tap`).
    /// The thread that draws reads no cell: a read waits behind every cell the loaders have asked for, many seconds after a long fling (2026-12-23, komodo: the map answered nothing for 27 seconds after a touch on ground a fling had just reached).
    fn read_tap(&mut self, x: f64, y: f64, w: usize, h: usize) {
        let asked = std::cell::RefCell::new(Vec::new());
        self.tap_info = self.point_info(x, y, w, h, &[], &asked);
        self.tap_first = None;
        self.tap_rx = None;
        let keys = asked.into_inner();
        if keys.is_empty() {
            return;
        }
        let read = self.res.read_planes_later(&keys);
        let (tx, rx) = std::sync::mpsc::channel();
        let cam = self.cam;
        std::thread::spawn(move || {
            let t = Instant::now();
            let cells = read();
            eprintln!("tap: {} cells read in {} ms", cells.len(), t.elapsed().as_millis());
            let _ = tx.send(TapRead { x, y, w, h, cam, cells });
        });
        self.tap_rx = Some(rx);
    }

    /// A tap's cells read: what it says told whole, from the view the tap was made in. True when it came.
    fn poll_tap(&mut self) -> bool {
        let Some(rx) = &self.tap_rx else { return false };
        let t = match rx.try_recv() {
            Ok(t) => t,
            Err(std::sync::mpsc::TryRecvError::Empty) => return false,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.tap_rx = None;
                return false;
            }
        };
        self.tap_rx = None;
        let cells: Vec<TapCell> = t.cells.into_iter().map(|(k, c)| (k, c.map(std::rc::Rc::new))).collect();
        let now = std::mem::replace(&mut self.cam, t.cam);
        let mut info = self.point_info(t.x, t.y, t.w, t.h, &cells, &std::cell::RefCell::new(Vec::new()));
        self.cam = now;
        if let Some((label, first)) = self.tap_first.clone() {
            info.retain(|l| !l.starts_with(&format!("{label} \u{b7}")) && *l != label);
            info.insert(0, first);
        }
        self.tap_info = info;
        self.dirty = true;
        true
    }

    /// A tap that landed on a label: the label's feature first in what the tap says, then the rest as a tap says it.
    pub fn tap_label(&mut self, x: f64, y: f64, w: usize, h: usize, label: Option<&mahere_tiles::Named>) {
        self.tap(x, y, w, h);
        if let Some(n) = label {
            let first = format!("{} \u{b7} {}", n.label(), named_kind(n));
            self.tap_info.retain(|l| !l.starts_with(&format!("{} \u{b7}", n.label())) && *l != n.label());
            self.tap_info.insert(0, first.clone());
            // And first again when the rest of the reading comes.
            self.tap_first = Some((n.label().to_string(), first));
        }
    }

    pub fn clear_measure(&mut self) {
        self.measure = None;
        self.tap_rx = None;
        self.tap_first = None;
        self.tap_info.clear();
        self.pin_a = None;
        self.pin_b = None;
        self.nav_to = None;
        self.route_error = None;
        self.clear_route();
        self.dirty = true;
    }

    /// What is at a point on the screen (Nick 2026-10-11: the road, the national park, the elevation): from the finest resident cell there that carries vector planes, the lines searched within a finger's width, the areas read at the point itself.
    /// The cells are the ones in `read`, read from the device beforehand; one not among them reads as absent and is named in `asked`, so a first pass with none read says which to read (`read_tap`).
    fn point_info(&self, x: f64, y: f64, w: usize, h: usize, read: &[TapCell], asked: &std::cell::RefCell<Vec<mahere_tiles::CellKey>>) -> Vec<String> {
        use mahere_tiles::CellKey;
        use mahere_tiles::landuse::{mvum, own};
        // Each cell read once and shared: the ring search below looks up hundreds of points, and a whole cell (terrain, imagery, lines, names) copied for each froze the phone's input for five seconds (2026-10-19, Android's "not responding").
        // A handful of cells at most (the finger's reach crosses a corner of four, the points' reach nine): found by looking along the list.
        let planes_of = |key: CellKey| -> Option<std::rc::Rc<mahere_tiles::CellPlanes>> {
            match read.iter().find(|c| c.0 == key) {
                Some(c) => c.1.clone(),
                None => {
                    let mut a = asked.borrow_mut();
                    if !a.contains(&key) {
                        a.push(key);
                    }
                    None
                }
            }
        };
        let at = |px: f64, py: f64| -> Option<(u64, i64, i64)> {
            if !self.cam.on_globe(px, py, w, h) {
                return None;
            }
            let (lat, lon) = self.cam.screen_to_geo(px, py, w, h);
            let c = Coord::from_lat_lon(lat, lon);
            let (iu, iv) = c.uv();
            Some((c.raw(), (iu as i64) << 16, (iv as i64) << 16))
        };
        let Some((raw, uq, vq)) = at(x, y) else { return Vec::new() };
        // The finest resident cell under the point that has vectors: the depth the rest of the reading uses.
        let vec_bits = residency::PRESENT_LINE | residency::PRESENT_LAND | residency::PRESENT_WATER | residency::PRESENT_OWN | residency::PRESENT_MVUM;
        let mut depth = None;
        for d in (raster::MIN_DEPTH..=self.vec_depth.max(14)).rev() {
            let key = CellKey { depth: d, prefix: raw >> (60 - 2 * d as u32) };
            if self.res.pool.map.get(&key).is_some_and(|e| e.present & vec_bits != 0) {
                depth = Some(d);
                break;
            }
        }
        let mut out = Vec::new();
        if let Some(d) = depth {
            let texel = |uq: i64, vq: i64| raster::tri_index(uq, vq, 16 + 22 - d as u32);
            let key_of = |raw: u64| CellKey { depth: d, prefix: raw >> (60 - 2 * d as u32) };
            // Lines are thin: the nearest within about 14 px, in rings a pixel apart out from the point.
            let mut line: Option<(u8, u8, Option<mahere_tiles::Named>)> = None;
            let mut route: Option<u8> = None;
            let mut near: Vec<CellKey> = Vec::new();
            'rings: for r in 0..=14 {
                let rr = r as f64;
                let n = if r == 0 { 1 } else { (std::f64::consts::TAU * rr).ceil() as usize };
                for k in 0..n {
                    let a = k as f64 / n as f64 * std::f64::consts::TAU;
                    let Some((sraw, su, sv)) = at(x + rr * a.cos(), y + rr * a.sin()) else { continue };
                    let Some(p) = planes_of(key_of(sraw)) else { continue };
                    let i = texel(su, sv);
                    let named = p.names.as_ref().and_then(|n| n.line_at(i));
                    if !near.contains(&key_of(sraw)) {
                        near.push(key_of(sraw));
                    }
                    if line.is_none() {
                        if let Some(l) = &p.line {
                            if l.cov[i] >= 96 && l.class[i] != 0 {
                                line = Some((l.class[i], l.uses_at(i), named.filter(|e| !e.is_point()).cloned()));
                            }
                        }
                    }
                    if route.is_none() {
                        if let Some(m) = &p.mvum {
                            if m.cov[i] >= 96 && m.class[i] != 0 {
                                route = Some(m.class[i]);
                            }
                        }
                    }
                    if line.is_some() && route.is_some() {
                        break 'rings;
                    }
                }
            }
            // A named point is one texel, which can be under a pixel: searched in every cell within reach of the finger, and its reach grows with its rank (Nick 2026-10-13), from 14 px for a spring or a trailhead to about 40 px for a big summit or a city; the nearest by its own reach wins.
            for (dx, dy) in [(-40.0, -40.0), (0.0, -40.0), (40.0, -40.0), (-40.0, 0.0), (40.0, 0.0), (-40.0, 40.0), (0.0, 40.0), (40.0, 40.0)] {
                if let Some((sraw, _, _)) = at(x + dx, y + dy) {
                    if !near.contains(&key_of(sraw)) {
                        near.push(key_of(sraw));
                    }
                }
            }
            let reach = |rank: u32| 14.0 + 26.0 * ((rank as f64 + 1.0).log10() / 5.5).clamp(0.0, 1.0);
            let mut point: Option<(f64, mahere_tiles::Named)> = None;
            for k in near {
                let Some(p) = planes_of(k) else { continue };
                let Some(n) = &p.names else { continue };
                if !n.entries.iter().any(|e| e.is_point()) {
                    continue;
                }
                for (i, &e) in n.line.iter().enumerate() {
                    if e == 0 || !n.entries[e as usize - 1].is_point() {
                        continue;
                    }
                    let (plat, plon) = k.texel_lat_lon(i);
                    let (px, py) = self.cam.geo_to_screen(plat, plon, w, h);
                    let entry = &n.entries[e as usize - 1];
                    let near_by = (px - x).hypot(py - y) / reach(entry.rank);
                    if near_by <= 1.0 && point.as_ref().is_none_or(|(d, _)| near_by < *d) {
                        point = Some((near_by, entry.clone()));
                    }
                }
            }
            let point = point.map(|(_, e)| e);
            if let Some(e) = &point {
                let what = mahere_osm_point_name(e.kind);
                out.push(format!("{} \u{b7} {what}", e.label()));
            }
            if let Some((class, uses, named)) = line {
                let name = theme::class_word(class);
                let name = match &named {
                    Some(e) => format!("{} \u{b7} {name}", e.label()),
                    None => name.to_string(),
                };
                use mahere_tiles::use_bits::*;
                let mut how: Vec<&str> = Vec::new();
                for (bit, word) in [(FOOT, "foot"), (BIKE, "bikes"), (HORSE, "horses"), (SKI, "ski"), (MOTOR, "motor vehicles"), (UNPAVED, "unpaved"), (RESTRICTED, "restricted")] {
                    if uses & bit != 0 {
                        how.push(word);
                    }
                }
                out.push(if how.is_empty() { name } else { format!("{name}: {}", how.join(", ")) });
            }
            if let Some(c) = route {
                out.push(format!("Motor vehicle use: {}", mvum::NAMES.get(c as usize).copied().unwrap_or("")));
            }
            if let Some(p) = planes_of(key_of(raw)) {
                let i = texel(uq, vq);
                if let Some(o) = &p.own {
                    let c = o.class[i];
                    if o.cov[i] >= 128 && c != 0 {
                        let mgr = if c >= own::WILD { c - own::WILD } else { c };
                        let name = own::NAMES.get(mgr as usize).copied().unwrap_or("Public land");
                        out.push(if c >= own::WILD { format!("{name} \u{b7} Wilderness") } else { name.to_string() });
                    } else {
                        out.push("Private or unlisted land".to_string());
                    }
                }
                // The water or land cover here, by its name where it has one.
                let area = p.names.as_ref().and_then(|n| n.area_at(i)).map(|e| e.label());
                let wet = p.water.as_ref().is_some_and(|w| w.cov[i] >= 128);
                let cover = if wet {
                    Some("Water")
                } else {
                    p.land.as_ref().filter(|l| l.cov[i] >= 128 && l.class[i] != 0).map(|l| theme::LAND_NAMES.get(l.class[i] as usize).copied().unwrap_or(""))
                };
                match (area, cover) {
                    (Some(a), Some(c)) if wet => out.push(if a.to_lowercase().contains("lake") || a.to_lowercase().contains("river") { a } else { format!("{a} \u{b7} {c}") }),
                    (Some(a), Some(c)) => out.push(format!("{a} \u{b7} {c}")),
                    (Some(a), None) => out.push(a),
                    (None, Some(c)) => out.push(c.to_string()),
                    (None, None) => {}
                }
            }
        }
        // The ground: the elevation, and from the elevations a few metres either side the slope and the way it faces.
        let (lat, lon) = self.cam.screen_to_geo(x, y, w, h);
        if let Some(e) = self.elevation_at(lat, lon) {
            let step = (mahere_tiles::texel_m(self.dem_depth) as f64 * 1.5).max(2.0);
            let (dlat, dlon) = (step / 111_320.0, step / (111_320.0 * lat.to_radians().cos().max(1e-6)));
            let face = match (self.elevation_at(lat, lon + dlon), self.elevation_at(lat, lon - dlon), self.elevation_at(lat + dlat, lon), self.elevation_at(lat - dlat, lon)) {
                (Some(ee), Some(ew), Some(en), Some(es)) => {
                    let (gx, gy) = ((ee - ew) as f64 / (2.0 * step), (en - es) as f64 / (2.0 * step));
                    let slope = gx.hypot(gy).atan().to_degrees();
                    if slope < 2.0 {
                        "  \u{b7}  flat".to_string()
                    } else {
                        // Downhill is where it faces.
                        let az = (-gx).atan2(-gy).to_degrees().rem_euclid(360.0);
                        let dirs = ["N", "NE", "E", "SE", "S", "SW", "W", "NW"];
                        format!("  \u{b7}  {}\u{b0} slope facing {}", slope.round() as i64, dirs[((az + 22.5) / 45.0) as usize % 8])
                    }
                }
                _ => String::new(),
            };
            out.push(format!("{} m{face}", e.round() as i64));
        }
        out
    }

    pub fn set_lock_to_fix(&mut self, on: bool) {
        self.lock_to_fix = on;
        if let Some(m) = &mut self.measure {
            m.from_fix = on && self.gps.is_some();
        }
        self.dirty = true;
    }

    /// The camera moved: a measurement from the fix now measures from the screen centre.
    fn unlock_measure(&mut self) {
        if let Some(m) = &mut self.measure {
            m.from_fix = false;
        }
    }

    /// The origin of the current measurement, geographic.
    fn measure_origin(&self, w: usize, h: usize) -> Option<(f64, f64)> {
        let m = self.measure?;
        if m.from_fix {
            if let Some(g) = self.gps {
                return Some((g.lat, g.lon));
            }
        }
        let (cx, cy) = Camera::centre(w, h);
        Some(self.cam.screen_to_geo(cx, cy, w, h))
    }

    /// The measurement for a `w × h` screen with a profile of `samples` points, if one is set.
    pub fn measure_view(&self, w: usize, h: usize, samples: usize) -> Option<MeasureView> {
        // Directions and navigation: the route card, no line or mark of the ruler's (the pins are drawn in the overlay).
        if self.route_mode != RouteMode::Off {
            let at = self.pin_b.or(self.pin_a).or(self.nav_to).unwrap_or((self.cam.lat(), self.cam.lon()));
            // The route's own profile, resampled to the strip's width; the ends' elevations are its first and last known points.
            let (profile, distance_m, elev_origin, elev_target) = match &self.route {
                Some(r) if !r.profile.is_empty() => {
                    // Smoothed (Nick 2026-10-26): each sample the mean of its neighbours over a fiftieth of the route, then a line between samples for every column of the strip.
                    let n = samples.max(2);
                    let m = r.profile.len();
                    let half = (m / 100).max(1);
                    let smooth: Vec<f32> = (0..m)
                        .map(|k| {
                            let (lo, hi) = (k.saturating_sub(half), (k + half).min(m - 1));
                            let known: Vec<f32> = r.profile[lo..=hi].iter().copied().filter(|e| !e.is_nan()).collect();
                            if known.is_empty() { f32::NAN } else { known.iter().sum::<f32>() / known.len() as f32 }
                        })
                        .collect();
                    let p: Vec<f32> = (0..n)
                        .map(|i| {
                            let x = i as f64 * (m - 1) as f64 / (n - 1) as f64;
                            let (k, f) = (x.floor() as usize, (x - x.floor()) as f32);
                            let (a, b) = (smooth[k], smooth[(k + 1).min(m - 1)]);
                            if a.is_nan() || b.is_nan() { a } else { a + (b - a) * f }
                        })
                        .collect();
                    (p, r.metres, r.profile.iter().find(|e| !e.is_nan()).copied(), r.profile.iter().rev().find(|e| !e.is_nan()).copied())
                }
                // Its length at once; the profile comes with its ground.
                Some(r) => (Vec::new(), r.metres, None, None),
                None => (Vec::new(), 0.0, None, None),
            };
            return Some(MeasureView { origin_px: (0.0, 0.0), target_px: (0.0, 0.0), distance_m, bearing_deg: 0.0, elev_origin, elev_target, profile, info: self.route_card(), ruler: false, target: at, route: true });
        }
        let m = self.measure?;
        let (olat, olon) = self.measure_origin(w, h)?;
        let (tlat, tlon) = m.target;
        let (tx, ty) = self.cam.geo_to_screen(tlat, tlon, w, h);
        // Without the ruler the line folds onto the target: only its mark shows.
        let (ox, oy) = if self.ruler { self.cam.geo_to_screen(olat, olon, w, h) } else { (tx, ty) };
        // Flat-earth over the span a screen can show: metres east and north.
        let m_lat = 111_320.0;
        let m_lon = 111_320.0 * ((olat + tlat) * 0.5).to_radians().cos();
        let (de, dn) = ((tlon - olon) * m_lon, (tlat - olat) * m_lat);
        let distance_m = (de * de + dn * dn).sqrt();
        let bearing_deg = de.atan2(dn).to_degrees().rem_euclid(360.0);
        let n = samples.max(2);
        let profile = (0..n)
            .map(|i| {
                let t = i as f64 / (n - 1) as f64;
                self.elevation_at(olat + (tlat - olat) * t, olon + (tlon - olon) * t).unwrap_or(f32::NAN)
            })
            .collect();
        Some(MeasureView {
            origin_px: (ox as f32, oy as f32),
            target_px: (tx as f32, ty as f32),
            distance_m,
            bearing_deg,
            elev_origin: self.elevation_at(olat, olon),
            elev_target: self.elevation_at(tlat, tlon),
            profile,
            info: self.tap_info.clone(),
            ruler: self.ruler,
            target: m.target,
            route: false,
        })
    }

    pub fn has_measure(&self) -> bool {
        self.measure.is_some()
    }

    /// What the marks and the readout show beyond the camera: the pins, the place found, the tapped point, the ruler, and the route, its mode, its way of travel and its search. A host that keeps them painted and draws again only on a change (ferros's GPU map) watches this (2026-11-27: a tap's pin and readout showed only once the map was moved).
    pub fn marks_state(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let at = |p: Option<(f64, f64)>| p.map(|(a, b)| (a.to_bits(), b.to_bits()));
        let mut hs = std::hash::DefaultHasher::new();
        (at(self.pin_a), at(self.pin_b), at(self.nav_to), at(self.found_at), at(self.measure.map(|m| m.target)), self.measure.map(|m| m.from_fix), self.ruler, self.track.len()).hash(&mut hs);
        (self.route_version, self.route_rx.is_some(), &self.route_error, self.route_mode as u8, self.travel.map(|t| t.word())).hash(&mut hs);
        hs.finish()
    }
}

#[cfg(test)]
mod globe_tests {
    use super::Camera;

    /// The projection inverts itself across the visible hemisphere, and the far side lands off the disk.
    #[test]
    fn the_globe_projection_round_trips() {
        let cam = Camera::new(47.0, -121.0, 20.0, 0.7);
        let (w, h) = (1200, 800);
        for &(lat, lon) in &[(47.0, -121.0), (21.3, -157.8), (64.0, -150.0), (10.0, -80.0), (47.1, -120.9), (-20.0, -170.0)] {
            let (px, py) = cam.geo_to_screen(lat, lon, w, h);
            assert!(cam.on_globe(px, py, w, h), "{lat},{lon} on the near side");
            let (la, lo) = cam.screen_to_geo(px, py, w, h);
            assert!((la - lat).abs() < 1e-6 && (lo - lon).abs() < 1e-6, "{lat},{lon} came back as {la},{lo}");
        }
        let (px, py) = cam.geo_to_screen(-47.0, 59.0, w, h);
        assert!(!cam.on_globe(px, py, w, h), "the antipode is off the disk");
        assert!((cam.radius() - 20.0 * 180.0 / core::f64::consts::PI).abs() < 1e-9);
    }

    /// A pan is a rigid slide of the map on the screen, even near a pole: the ground above the drag target ends the same distance above the centre, the bearing having followed the great circle.
    #[test]
    fn a_pan_near_the_pole_does_not_spin() {
        use super::MapCore;
        let (w, h) = (1000, 800);
        struct Nothing;
        impl crate::residency::CellStore for Nothing {
            fn get(&self, _key: mahere_tiles::CellKey) -> crate::residency::Fetch {
                crate::residency::Fetch::Absent
            }
        }
        let mut map = MapCore::new(std::sync::Arc::new(Nothing), Camera::new(84.0, 30.0, 20.0, 0.4));
        for _ in 0..6 {
            let (dx, dy) = (120.0, -260.0);
            let target = (w as f64 * 0.5 - dx, h as f64 * 0.5 - dy);
            let above = map.cam.screen_to_geo(target.0, target.1 - 100.0, w, h);
            map.pan(dx, dy, w, h);
            let (px, py) = map.cam.geo_to_screen(above.0, above.1, w, h);
            // A sphere's pan is not quite a rigid slide: a screen-vertical line through the target is a great circle only through the centre, so a point 100 px up lands within a couple of pixels, never spun away.
            assert!((px - w as f64 * 0.5).abs() < 3.0 && (py - (h as f64 * 0.5 - 100.0)).abs() < 3.0, "the ground above the target drifted to {px},{py}");
        }
    }

    /// A pen stroke lands on the frame in its colour, a cancelled one leaves nothing, and a selection washes what it encloses.
    #[test]
    fn ink_draws_and_a_cancel_undoes() {
        use super::{MapCore, ink};
        struct Nothing;
        impl crate::residency::CellStore for Nothing {
            fn get(&self, _key: mahere_tiles::CellKey) -> crate::residency::Fetch {
                crate::residency::Fetch::Absent
            }
        }
        let (w, h) = (256, 192);
        let mut map = MapCore::new(std::sync::Arc::new(Nothing), Camera::new(46.2, -122.19, 24000.0, 0.0));
        map.render(w, h);
        let (bare_on, bare_off) = (map.canvas[100 * w + 120], map.canvas[40 * w + 120]);
        map.set_tool(ink::Tool::Pen);
        map.set_pen(0);
        map.begin_stroke(60.0, 100.0, 0.5, w, h);
        map.extend_stroke(180.0, 100.0, 0.5, w, h);
        map.end_stroke(w, h);
        map.render(w, h);
        let on = map.canvas[100 * w + 120];
        assert_ne!(on, bare_on, "the stroke shows");
        assert!((on >> 16) & 255 > (on & 255), "red ink is red: {on:#08x}");
        map.begin_stroke(60.0, 40.0, 0.5, w, h);
        map.extend_stroke(180.0, 40.0, 0.5, w, h);
        map.cancel_stroke();
        map.render(w, h);
        let (lat, lon) = map.cam.screen_to_geo(120.5, 40.5, w, h);
        let raw = mahere_coord::Coord::from_lat_lon(lat, lon).raw();
        assert!(map.user.ink_at(raw, 12).is_none(), "a cancelled stroke leaves no ink");
        let p = map.canvas[40 * w + 120];
        assert!((p >> 16) & 255 < 150, "nor any red on the frame: {p:#08x} (bare {bare_off:#08x})");
        map.set_tool(ink::Tool::Select);
        map.begin_stroke(40.0, 120.0, 0.5, w, h);
        map.extend_stroke(200.0, 120.0, 0.5, w, h);
        map.extend_stroke(200.0, 180.0, 0.5, w, h);
        map.extend_stroke(40.0, 180.0, 0.5, w, h);
        assert_eq!(map.preview.len(), w * h, "the preview mask is live");
        assert_eq!(map.preview[150 * w + 120], 255, "inside the curve");
        map.end_stroke(w, h);
        assert!(map.preview.is_empty());
        assert!(map.user.selected_at(&map.cam, w, h, 12, 120.0, 150.0), "selected");
    }

    /// Turning at a pole turns about the view axis and nothing else: the camera point stays put and the ball stays a ball.
    #[test]
    fn turning_at_the_pole_only_turns() {
        let mut cam = Camera::new(89.9999, 12.0, 300.0, 0.0);
        let before = cam.basis()[2];
        for _ in 0..50 {
            cam.rotate_view(0.137);
        }
        let b = cam.basis();
        for k in 0..3 {
            assert!((b[2][k] - before[k]).abs() < 1e-12, "the camera point moved");
        }
        for i in 0..3 {
            for j in 0..3 {
                let d = b[i][0] * b[j][0] + b[i][1] * b[j][1] + b[i][2] * b[j][2];
                assert!((d - if i == j { 1.0 } else { 0.0 }).abs() < 1e-9, "not orthonormal");
            }
        }
    }

    /// Over the pole and back: the ball has no seam there. A pan straight up from 89°N crosses the pole onto the far meridian, the ground under the drag keeps its place, and the angles read off the basis rebuild the same basis.
    #[test]
    fn the_pole_is_nothing_special() {
        use super::MapCore;
        struct Nothing;
        impl crate::residency::CellStore for Nothing {
            fn get(&self, _key: mahere_tiles::CellKey) -> crate::residency::Fetch {
                crate::residency::Fetch::Absent
            }
        }
        let (w, h) = (1000, 800);
        let mut map = MapCore::new(std::sync::Arc::new(Nothing), Camera::new(89.0, 30.0, 20.0, 0.0));
        for _ in 0..4 {
            let target = (500.0, 100.0);
            let ground = map.cam.screen_to_geo(target.0, target.1, w, h);
            map.pan(0.0, 300.0, w, h);
            let (px, py) = map.cam.geo_to_screen(ground.0, ground.1, w, h);
            assert!((px - 500.0).abs() < 1e-6 && (py - 400.0).abs() < 1e-6, "the ground under the drag landed at {px},{py}");
            let again = Camera::new(map.cam.lat(), map.cam.lon(), map.cam.ppd, map.cam.bearing());
            for i in 0..3 {
                for k in 0..3 {
                    assert!((again.basis()[i][k] - map.cam.basis()[i][k]).abs() < 1e-9, "the angles do not rebuild the basis");
                }
            }
        }
        assert!(map.cam.lat() < 89.0, "the camera crossed the pole: lat {}", map.cam.lat());
    }

    /// A screen corner off the globe still names ground, at the limb.
    #[test]
    fn a_corner_off_the_globe_names_the_limb() {
        let cam = Camera::new(0.0, 0.0, 6.0, 0.0);
        let (lat, lon) = cam.screen_to_geo(0.0, 0.0, 1024, 768);
        assert!(lat.is_finite() && lon.is_finite());
        let (px, py) = cam.geo_to_screen(lat, lon, 1024, 768);
        let (dx, dy) = (px - 512.0, py - 384.0);
        assert!(((dx * dx + dy * dy).sqrt() - cam.radius()).abs() < 1e-3, "at the limb");
    }
}

/// What a named point is, by its kind in the name table.
fn mahere_osm_point_name(kind: u8) -> &'static str {
    mahere_tiles::names::POINT_NAMES.get(kind.saturating_sub(mahere_tiles::names::POINT) as usize).copied().unwrap_or("Place")
}

/// What a named thing is, in words: a point's kind, a line's class, an area's cover.
pub fn named_kind(n: &mahere_tiles::Named) -> &'static str {
    if n.is_point() {
        mahere_osm_point_name(n.kind)
    } else if n.is_area() {
        theme::LAND_NAMES.get((n.kind - mahere_tiles::names::AREA + 1) as usize).copied().filter(|s| !s.is_empty()).unwrap_or("Area")
    } else {
        theme::class_word(n.kind)
    }
}

#[cfg(test)]
mod marker_tests {
    use super::{marker_coverage, wrap_half, Marker};

    #[test]
    fn the_marker_is_sized_by_the_span_and_inverts_what_it_covers() {
        let span = 1536.0;
        let m = |style: u8, heading: Option<f32>| Marker { x: 0.0, y: 0.0, accuracy_px: 0.0, style, heading };
        // The cross a twelfth of the span across: its arms reach a twenty-fourth each way, with a gap at the centre.
        let reach = span / 24.0;
        assert_eq!(marker_coverage(reach - 2.0, 0.0, &m(0, None), span), 1.0);
        assert_eq!(marker_coverage(0.0, -(reach - 2.0), &m(0, None), span), 1.0);
        assert_eq!(marker_coverage(reach + 4.0, 0.0, &m(0, None), span), 0.0);
        assert_eq!(marker_coverage(0.0, 0.0, &m(0, None), span), 0.0, "the centre is left open to see the spot");
        assert_eq!(marker_coverage(reach * 0.5, reach * 0.5, &m(0, None), span), 0.0, "off the arms");
        // The dot filled, the ring hollow.
        assert_eq!(marker_coverage(0.0, 0.0, &m(2, None), span), 1.0);
        assert_eq!(marker_coverage(0.0, 0.0, &m(1, None), span), 0.0);
        assert_eq!(marker_coverage(span / 32.0, 0.0, &m(1, None), span), 1.0);
        // The arrow points the heading: east (a quarter turn clockwise from up) covers ahead to the east, not to the west.
        let east = Some(std::f32::consts::FRAC_PI_2);
        assert_eq!(marker_coverage(reach * 0.5, 0.0, &m(3, east), span), 1.0);
        assert_eq!(marker_coverage(-reach * 0.9, 0.0, &m(3, east), span), 0.0);
        // Without a heading the arrow is a ring.
        assert_eq!(marker_coverage(span / 32.0, 0.0, &m(3, None), span), 1.0);
        // The accuracy's ring where it reaches past the mark.
        let wide = Marker { accuracy_px: 400.0, ..m(2, None) };
        assert_eq!(marker_coverage(400.0, 0.0, &wide, span), 1.0);
        // Half the code range added, wrapping: black to grey, white to dark grey, every colour moved by half.
        assert_eq!(wrap_half(0x000000, 1.0), 0x808080);
        assert_eq!(wrap_half(0xFFFFFF, 1.0), 0x7F7F7F);
        assert_eq!(wrap_half(0x12C480, 1.0), 0x924400);
        assert_eq!(wrap_half(0x12C480, 0.0), 0x12C480);
    }
}
