//! The on-map controls (Nick 2026-10-06, after Lumis): one gear button in the corner shows and hides everything else, so the map can have the whole screen with only the gear showing. Open, a column holds the layer toggles and the readouts — position, world code, elevation, heading, scale, frame time.
//!
//! Painted with fluor's widgets and text into the panel's own buffer in fluor's pixel convention (α + darkness, topmost first), then composited by whichever renderer owns the screen: the GPU takes it as a premultiplied RGBA overlay over the engine's marks, the CPU frontend lays it over its canvas. Taps are routed here first; a tap the panel does not take is the map's.

pub mod fonts;
pub mod labels;
pub mod place;
mod circle;
pub use circle::LoadState;

use fluor::canvas::{Canvas, Damage};
use fluor::paint::{self, HitId, HIT_NONE};
use fluor::text::{TextRenderer, TextStyle};
use fluor::theme;
use fluor::widgets::{Button, Checkbox, Choice, List, ListRow, Slider, Textbox, Trail};
pub use mahere_engine::areas::{AREA_MAX_DEPTH, AREA_MIN_DEPTH, AreaView, AreasView};

/// The app's name as shown beside the orb and as the window's title.
pub const APP_NAME: &str = "Mahere";

/// The app orb: the paper-craft relief map, fluor's 256 × 256 VSF orb. The orb is the settings button on every platform, as in Photon (Nick 2026-10-10): the chrome draws it on a desktop, the panel draws it on a phone.
pub const APP_ORB_VSF: &[u8] = include_bytes!("../assets/mahere_orb.vsf");
use mahere_engine::theme::{Field, Theme};
use mahere_engine::{LayerMask, MeasureView};

/// The two modes the panel switches besides the layers.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Controls {
    pub real_sun: bool,
    /// The front camera lights the map.
    pub real_light: bool,
    pub follow_heading: bool,
    /// Measure from the fix rather than the screen centre.
    pub lock_to_fix: bool,
    /// Bytes the cell cache may hold; the slider sets it.
    pub cache_budget: u64,
    /// The theme, an index into the engine's themes.
    pub theme: usize,
    /// Highlights compressed into white (exposure 2/3 into Opsin's rail); off, linear: the stored range straight, 2.3 stops darker. The row shows it the other way up, as "Linear highlights".
    pub compressed: bool,
    /// What a touch on the map does: 0 navigates, 1 draws with the pen, 2 draws a selection, 3 erases ink. The pen's colour, an index into the engine's pens.
    pub tool: u8,
    /// The pen's colour and opacity, VSF RGB at gamma 2.
    pub pen_rgba: [u8; 4],
    /// The recorded track's colour, RGBA.
    pub track_rgba: [u8; 4],
    /// Where-I-am: shown or not, and its style (mahere_engine::MARKER_STYLES).
    pub marker_on: bool,
    pub marker_style: u8,
    /// How routes go: 1 by car, 2 by bike, 3 on foot (0 read as by car).
    pub travel: u8,
    /// What a tap does with routes (Nick 2026-10-25): 0 nothing, 1 directions (the start, then the end), 2 navigation (where to go, from the fix).
    pub route: u8,
    /// The search card is up: typing goes to it.
    pub search: bool,
    /// A track is being recorded (Nick 2026-10-13), the screen on or off.
    pub record: bool,
    /// One-shot asks: the ink or the selection cleared.
    pub clear_ink: bool,
    pub clear_sel: bool,
    /// One-shot: the locate button was tapped, centre on the fix.
    pub locate: bool,
    /// One-shot: the compass was tapped, north up.
    pub north: bool,
    /// A tap measures (the ruler) rather than only telling what is there.
    pub ruler: bool,
    /// The contour interval fits each view; off, it holds where it was (Nick 2026-10-21).
    pub contour_auto: bool,
    /// The contour interval, metres: the one in use, and the one held when the interval slider sets it.
    pub contour_interval: f32,
}

/// What the toolbox offers (Nick 2026-10-14: a popup toolbox for ruler, nav, info and the rest, so a plain tap just shows info): the tool a tap or a touch is for, and the pen's and the clears' one-shots.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Pick {
    Info,
    Ruler,
    Search,
    Directions,
    Navigate,
    Pen,
    Eraser,
    Select,
    PenColour,
    ClearInk,
    ClearSel,
}

impl Pick {
    fn word(self) -> &'static str {
        match self {
            Pick::Info => "Info",
            Pick::Ruler => "Ruler",
            Pick::Search => "Search",
            Pick::Directions => "Directions",
            Pick::Navigate => "Navigate",
            Pick::Pen => "Pen",
            Pick::Eraser => "Eraser",
            Pick::Select => "Select",
            Pick::PenColour => "Pen colour",
            Pick::ClearInk => "Clear ink",
            Pick::ClearSel => "Clear selection",
        }
    }

    /// The tool the controls have on.
    fn current(ctl: &Controls) -> Pick {
        match (ctl.tool, ctl.route, ctl.ruler) {
            (1, _, _) => Pick::Pen,
            (2, _, _) => Pick::Select,
            (3, _, _) => Pick::Eraser,
            _ if ctl.search => Pick::Search,
            (_, 1, _) => Pick::Directions,
            (_, 2, _) => Pick::Navigate,
            (_, _, true) => Pick::Ruler,
            _ => Pick::Info,
        }
    }

    /// The toolbox's list for these controls: the tools, then the pen's colour and the clears beside the tool they belong to.
    fn list(ctl: &Controls) -> Vec<Pick> {
        let mut v = vec![Pick::Info, Pick::Ruler, Pick::Search, Pick::Directions, Pick::Navigate, Pick::Pen, Pick::Eraser, Pick::Select];
        match Pick::current(ctl) {
            Pick::Pen => v.push(Pick::PenColour),
            // Clearing it all sits with the eraser, the tool for taking ink off (Nick 2026-10-21: the notes are cleaned up, rarely cleared).
            Pick::Eraser => v.push(Pick::ClearInk),
            Pick::Select => v.push(Pick::ClearSel),
            _ => {}
        }
        v
    }
}

/// A length as a person reads it: centimetres under a metre, metres with a decimal under ten, whole metres, kilometres from a thousand, no trailing zero.
pub fn length_text(m: f64) -> String {
    let trim = |x: f64, places: usize| {
        let t = format!("{x:.places$}");
        if t.contains('.') { t.trim_end_matches('0').trim_end_matches('.').to_string() } else { t }
    };
    if m < 1.0 {
        format!("{} cm", trim(m * 100.0, 0))
    } else if m < 10.0 {
        format!("{} m", trim(m, 1))
    } else if m < 1000.0 {
        format!("{} m", trim(m, 0))
    } else {
        format!("{} km", trim(m / 1000.0, 1))
    }
}

/// ferros's safe circle (the display's word, ferros WINDOWS.md "Drawn under the controls"): the app's frame is the whole glass, the system's controls float in front of its corners, and the app is the circle tangent to the camera cutout's bottom and the glass's bottom, wider than the frame (the Pixel 8 Pro's radius 1437 on a frame 1344 wide), so what is the system's is the four corners outside it. The panel keeps every control inside it (the owner, 2026-11-22: "shit overlaps like crazy"); no other host sets one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SafeCircle {
    pub cx: f32,
    pub cy: f32,
    pub r: f32,
    /// The frame outside the circle above its centre is the system's (the console's circles; gone in full screen).
    pub top: bool,
    /// The frame outside the circle below its centre is the system's (the helm's wedges).
    pub bottom: bool,
}

impl SafeCircle {
    /// Whether the frame's point (x, y) is the system's: outside the circle, on a half the system holds (fluor `SafeArea::contains`, the other way round).
    pub fn holds(&self, x: f32, y: f32) -> bool {
        let (dx, dy) = (x - self.cx, y - self.cy);
        let held = if y < self.cy { self.top } else { self.bottom };
        held && dx * dx + dy * dy > self.r * self.r
    }

    /// The circle's top edge over column `x`. The circle is wider than any phone's frame (its diameter the frame's height less the cutout), so every column of the frame meets it.
    pub fn top_at(&self, x: f32) -> f32 {
        self.cy - (self.r * self.r - (x - self.cx) * (x - self.cx)).sqrt()
    }

    /// The circle's bottom edge over column `x`.
    pub fn bottom_at(&self, x: f32) -> f32 {
        self.cy + (self.r * self.r - (x - self.cx) * (x - self.cx)).sqrt()
    }
}

/// What the readouts show.
#[derive(Clone, Copy, Debug, Default)]
pub struct Readouts {
    pub lat: f64,
    pub lon: f64,
    pub elev: Option<f32>,
    /// The GPS's own height above sea level (its height less the geoid) and its vertical accuracy, when there is a fix with a height.
    pub gps_height: Option<(f32, Option<f32>)>,
    /// Degrees the screen's up is turned from true north, clockwise positive, -180..180.
    pub heading_deg: f64,
    pub m_per_px: f64,
    pub frame_ms: f32,
    pub resident: usize,
    /// The phone's true heading from its orientation sensor, degrees clockwise from north, when it has one.
    pub phone_heading: Option<f32>,
    /// Bytes the cell cache holds now, and the most the slider may allow (what is cached plus the free space).
    pub cache_used: u64,
    pub cache_max: u64,
    /// There is a GPS fix to go to.
    pub has_fix: bool,
    /// The heavier (index) contours' spacing in metres, while contours draw.
    pub contour_major_m: Option<f32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Layer {
    RealSun,
    RealLight,
    Linear,
    FollowHeading,
    LockToFix,
    Dem,
    Hypso,
    Boundaries,
    Own,
    Mvum,
    Raw,
    /// The geoid's height above the ellipsoid (Nick 2026-10-19).
    Geoid,
    Land,
    Water,
    Line,
    Labels,
    Contours,
    /// Under Contours: the interval fits each view, or holds.
    ContourAuto,
    Slope,
    Infrared,
    Imagery,
    Debug,
    /// The areas page: saved selections, downloaded and shared.
    Areas,
    /// The recorded tracks page (Nick 2026-11-21).
    Tracks,
    /// The updates page.
    Updates,
    /// Recording a track, the screen on or off.
    Record,
    /// Where-I-am, shown or not; its style under it.
    Marker,
}

const LAYERS: [(Layer, &str); 27] = [
    (Layer::Dem, "Terrain"),
    (Layer::Hypso, "Elevation tint"),
    (Layer::Raw, "Raw elevation"),
    (Layer::Land, "Land cover"),
    (Layer::Water, "Water"),
    (Layer::Line, "Lines"),
    (Layer::Labels, "Labels"),
    (Layer::Boundaries, "Boundaries"),
    (Layer::Own, "Land ownership"),
    (Layer::Mvum, "Motor vehicle use"),
    (Layer::Contours, "Contours"),
    (Layer::ContourAuto, "Auto interval"),
    (Layer::Slope, "Slope bands"),
    (Layer::Imagery, "Imagery"),
    (Layer::Infrared, "Infrared"),
    (Layer::Geoid, "Sea level (geoid)"),
    (Layer::Debug, "Detail"),
    (Layer::RealSun, "Real sun"),
    (Layer::RealLight, "Real light"),
    (Layer::Linear, "Linear highlights"),
    (Layer::FollowHeading, "Follow heading"),
    (Layer::LockToFix, "Measure from me"),
    (Layer::Record, "Record track"),
    (Layer::Marker, "Position marker"),
    (Layer::Areas, "Areas  \u{203a}"),
    (Layer::Tracks, "Tracks  \u{203a}"),
    (Layer::Updates, "Updates  \u{203a}"),
];

/// The Layers page as a tree (Nick 2026-10-21: "a checkbox monolith"): each group a row that opens and closes over its rows; the pages (areas, updates) stay at the foot, always shown.
const GROUPS: [(&str, &[Layer]); 8] = [
    ("Ground", &[Layer::Dem, Layer::Hypso, Layer::Raw, Layer::Geoid, Layer::Contours, Layer::Slope]),
    ("Imagery", &[Layer::Imagery, Layer::Infrared]),
    ("Lines and names", &[Layer::Line, Layer::Labels, Layer::Boundaries]),
    ("Land and water", &[Layer::Land, Layer::Water, Layer::Own, Layer::Mvum]),
    ("Light", &[Layer::RealSun, Layer::RealLight, Layer::Linear]),
    ("Location", &[Layer::Marker, Layer::FollowHeading, Layer::LockToFix, Layer::Record]),
    // The interface's size, a slider, on a computer (Nick 2026-10-25); on a phone the pinch on the panel sets it and the group is not shown.
    ("Display", &[]),
    ("Diagnostics", &[Layer::Debug]),
];

/// The Display group, whose row is the interface size.
const DISPLAY_GROUP: usize = 6;

/// The map's lettering's size over the UI scale, at most and at least.
pub const LABEL_MIN: f32 = 0.5;
pub const LABEL_MAX: f32 = 3.0;

/// The interface sizes the slider steps through (the UI scale, fluor's RU: the panel, the orb, the buttons and the map's lettering with them; Cmd/Ctrl with + - 0 or scroll set the same).
const TEXT_SCALES: [f32; 13] = [0.5, 0.6, 0.7, 0.8, 0.9, 1.0, 1.1, 1.25, 1.4, 1.6, 1.8, 2.0, 2.5];

fn text_pos(ru: f32) -> f32 {
    let i = TEXT_SCALES.iter().enumerate().min_by(|a, b| (a.1.ln() - ru.ln()).abs().total_cmp(&(b.1.ln() - ru.ln()).abs())).map_or(5, |(i, _)| i);
    i as f32 / (TEXT_SCALES.len() - 1) as f32
}

fn text_at(pos: f32) -> f32 {
    TEXT_SCALES[(pos.clamp(0.0, 1.0) * (TEXT_SCALES.len() - 1) as f32).round() as usize]
}

/// Which groups start open: the ground's, the rest folded.
const GROUPS_OPEN: [bool; 8] = [true, false, false, false, false, false, false, false];

/// A row nested under another row of its group (Auto interval under Contours): set in one step further.
fn nested(l: Layer) -> bool {
    l == Layer::ContourAuto
}

/// A row of the Layers tree: a group's header, a layer's checkbox (an index into the checks), one of a layer's theme fields, the contour interval, or one of the open field's sliders.
#[derive(Clone, Copy, PartialEq, Debug)]
enum TreeRow {
    Group(usize),
    Check(usize),
    Field(Field),
    Interval,
    Slider(usize),
    /// The text size slider, the Display group's row.
    TextSize,
    /// Under Record track: the recording's numbers as it goes, opening the tracks page.
    TrackNow,
    /// Under Record track: the track's colour, opening its colour page.
    TrackColour,
    /// Under Position marker: its style, a fluor Choice.
    MarkerStyle,
}

/// A layer's own settings, opened under its row (Nick 2026-10-21: "sliders under each element so we don't have to open separate pages"): the theme's fields that layer draws with, and for the contours their interval.
fn settings_of(l: Layer) -> Vec<TreeRow> {
    let fields = |keep: &dyn Fn(&Field) -> bool| Field::all().into_iter().filter(|f| keep(f)).map(TreeRow::Field).collect::<Vec<_>>();
    match l {
        Layer::Dem => fields(&|f| matches!(f, Field::Sun | Field::Sky | Field::Flat | Field::NoDem | Field::Bg)),
        Layer::Hypso => fields(&|f| matches!(f, Field::Hypso(_) | Field::Sea)),
        // The Auto row's checkbox first (its index found when laid out), then the interval it governs.
        Layer::Contours => [TreeRow::Check(usize::MAX), TreeRow::Interval].into_iter().chain(fields(&|f| matches!(f, Field::Contour | Field::ContourIndex))).collect(),
        Layer::Water => fields(&|f| matches!(f, Field::Water)),
        Layer::Land => fields(&|f| matches!(f, Field::Land(_))),
        Layer::Line => fields(&|f| matches!(f, Field::Line(_))),
        Layer::Own => fields(&|f| matches!(f, Field::Own(_) | Field::Wild)),
        Layer::Mvum => fields(&|f| matches!(f, Field::Mvum(_))),
        Layer::Labels => fields(&|f| matches!(f, Field::LabelLook | Field::LabelAmount | Field::LabelFont | Field::Label(_))),
        Layer::Record => vec![TreeRow::TrackNow, TreeRow::TrackColour],
        Layer::Marker => vec![TreeRow::MarkerStyle],
        _ => Vec::new(),
    }
}

/// The contour intervals the slider steps through, metres: a centimetre to a kilometre, 1-2-5 a decade, so the slider is logarithmic (Nick 2026-10-21).
const INTERVALS: [f32; 16] = [0.01, 0.02, 0.05, 0.1, 0.2, 0.5, 1.0, 2.0, 5.0, 10.0, 20.0, 50.0, 100.0, 200.0, 500.0, 1000.0];

/// An interval as read: centimetres under a metre, kilometres from one.
fn interval_text(m: f32) -> String {
    if m <= 0.0 {
        "\u{2014}".into()
    } else if m < 1.0 {
        format!("{} cm", (m * 100.0).round() as i64)
    } else if m >= 1000.0 {
        format!("{} km", (m / 1000.0 * 10.0).round() / 10.0)
    } else if m < 10.0 && m.fract() != 0.0 {
        format!("{m:.1} m")
    } else {
        format!("{} m", m.round() as i64)
    }
}

/// An interval's place on the slider, 0..1: the nearest step's.
fn interval_pos(m: f32) -> f32 {
    let i = INTERVALS.iter().enumerate().min_by(|a, b| (a.1.ln() - m.max(0.01).ln()).abs().total_cmp(&(b.1.ln() - m.max(0.01).ln()).abs())).map_or(0, |(i, _)| i);
    i as f32 / (INTERVALS.len() - 1) as f32
}

fn interval_at(pos: f32) -> f32 {
    INTERVALS[(pos.clamp(0.0, 1.0) * (INTERVALS.len() - 1) as f32).round() as usize]
}

/// How many sliders a field has, and each one's label and value as shown.
fn field_sliders(f: Field) -> usize {
    match f {
        Field::Sun | Field::Sky => 3,
        Field::LabelAmount => 2,
        Field::LabelFont => 1,
        _ => 4,
    }
}

fn slider_text(f: Field, i: usize, vals: [f32; 4]) -> (&'static str, String) {
    let labels: [&str; 4] = match f {
        Field::Hypso(_) => ["R", "G", "B", "metres"],
        Field::LabelLook => ["Size", "Glow", "Smoothing", "Spacing"],
        Field::LabelAmount => ["Density", "Repeat", "", ""],
        Field::LabelFont => ["Typeface", "", "", ""],
        _ => ["R", "G", "B", "A"],
    };
    let val = match (f, i) {
        (Field::Hypso(_), 3) => format!("{} m", vals[3].round() as i64),
        (Field::Sun | Field::Sky, _) => format!("{:.2}", vals[i]),
        (Field::LabelLook, 0) => format!("{:.2}\u{d7}", vals[i]),
        (Field::LabelLook, 2) => format!("{:.2} letters", vals[i]),
        (Field::LabelLook, _) => format!("{:.2} of a letter", vals[i]),
        (Field::LabelAmount, 0) => format!("to {}", mahere_engine::theme::LABEL_TIERS[mahere_engine::theme::label_tier_limit(vals[0]) as usize]),
        (Field::LabelAmount, _) => format!("every {:.2} screen", vals[i]),
        (Field::LabelFont, _) => mahere_engine::theme::LABEL_FONTS[(vals[0].round().max(0.0) as usize).min(mahere_engine::theme::LABEL_FONTS.len() - 1)].to_string(),
        _ => format!("{}", vals[i] as u8),
    };
    (labels[i], val)
}

/// A field's swatch as the map shows it: a colour unlit, a light as the colour it makes white ground, none for the lettering's numbers.
fn field_swatch(f: Field, vals: [f32; 4]) -> Option<u32> {
    if matches!(f, Field::LabelLook | Field::LabelAmount | Field::LabelFont) {
        None
    } else if f.is_colour() {
        Some(swatch([vals[0] as u8, vals[1] as u8, vals[2] as u8]))
    } else {
        let c = mahere_engine::colour::Display::default().encode([vals[0] * 0.5, vals[1] * 0.5, vals[2] * 0.5], true);
        Some((theme::dark(theme::fmt(((c[0] as u32) << 16) | ((c[1] as u32) << 8) | c[2] as u32)) & 0x00FF_FFFF) | 0xFF00_0000)
    }
}

/// A row that takes a tap but changes nothing: a layer another layer has greyed, or the one of real sun and real light the other has taken (the sun is either the almanac's or the camera's).
fn inert(mask: &LayerMask, ctl: &Controls, l: Layer) -> bool {
    match l {
        // The interval's hold is the terrain's contours': nothing to hold with them off, and the geoid keeps its own.
        Layer::ContourAuto => !mask.contours || mask.geoid,
        Layer::RealSun => ctl.real_light,
        Layer::RealLight => ctl.real_sun,
        Layer::Linear | Layer::FollowHeading | Layer::LockToFix | Layer::Record | Layer::Marker | Layer::Areas | Layer::Tracks | Layer::Updates => false,
        _ => get(&mask.inert(), &Controls::default(), l),
    }
}

fn get(mask: &LayerMask, ctl: &Controls, l: Layer) -> bool {
    match l {
        Layer::RealSun => ctl.real_sun,
        Layer::RealLight => ctl.real_light,
        Layer::Linear => !ctl.compressed,
        Layer::FollowHeading => ctl.follow_heading,
        Layer::LockToFix => ctl.lock_to_fix,
        Layer::Dem => mask.dem,
        Layer::Hypso => mask.hypso,
        Layer::Land => mask.land,
        Layer::Water => mask.water,
        Layer::Line => mask.line,
        Layer::Labels => mask.labels,
        Layer::Boundaries => mask.boundaries,
        Layer::Own => mask.own,
        Layer::Raw => mask.raw,
        Layer::Geoid => mask.geoid,
        Layer::Mvum => mask.mvum,
        Layer::Contours => mask.contours,
        Layer::ContourAuto => ctl.contour_auto,
        Layer::Slope => mask.slope,
        Layer::Infrared => mask.infrared,
        Layer::Imagery => mask.imagery,
        Layer::Debug => mask.debug,
        Layer::Record => ctl.record,
        Layer::Marker => ctl.marker_on,
        Layer::Areas | Layer::Tracks | Layer::Updates => false,
    }
}

fn set(mask: &mut LayerMask, ctl: &mut Controls, l: Layer, v: bool) {
    match l {
        Layer::RealSun => ctl.real_sun = v,
        Layer::RealLight => ctl.real_light = v,
        Layer::Linear => ctl.compressed = !v,
        Layer::FollowHeading => ctl.follow_heading = v,
        Layer::LockToFix => ctl.lock_to_fix = v,
        Layer::Dem => mask.dem = v,
        Layer::Hypso => mask.hypso = v,
        Layer::Land => mask.land = v,
        Layer::Water => mask.water = v,
        Layer::Line => mask.line = v,
        Layer::Labels => mask.labels = v,
        Layer::Boundaries => mask.boundaries = v,
        Layer::Own => mask.own = v,
        Layer::Raw => mask.raw = v,
        Layer::Geoid => mask.geoid = v,
        Layer::Mvum => mask.mvum = v,
        Layer::Contours => mask.contours = v,
        Layer::ContourAuto => ctl.contour_auto = v,
        Layer::Slope => mask.slope = v,
        Layer::Infrared => mask.infrared = v,
        Layer::Imagery => mask.imagery = v,
        Layer::Debug => mask.debug = v,
        Layer::Record => ctl.record = v,
        Layer::Marker => ctl.marker_on = v,
        Layer::Areas | Layer::Tracks | Layer::Updates => {}
    }
}

/// A colour authored as visible 0xRRGGBB (gamma 2, 0xFF white) with an opacity, in fluor's stored form on this platform. Through [`theme::from_gamma2`] first: fluor's buffer is VSF `g2t`, where 0xFF is not white but the most the display puts out (9.7 times diffuse white, `g2t` 0xC2), and the panel's whites, its amber and its blues came out as glare on the Pro's panel (owner 2026-11-27: "ffffff is infinity, max display can put out"). The darks are as they were; the brights come in under white.
const fn ink(rgb: u32, alpha: u8) -> u32 {
    (theme::dark(theme::fmt(theme::vsf(theme::from_gamma2(rgb)))) & 0x00FF_FFFF) | ((alpha as u32) << 24)
}

/// The panel's colours: its own palette, or, once a platform has set a look of its own (ferros: the device theme as fluor's look, which its host sets and follows, preference 5; owner 2026-11-20: every kist in the device theme), drawn from that look, so the panel's words, ground and controls are the device's. Without one (desktop, Android) every colour is the palette's, as it always was.
#[cfg(target_os = "ferros")]
mod hue {
    use super::*;

    /// Whether ferros's host has set the device theme's look yet: fluor counts each change, and the default palette is none. Only the ferros build takes fluor from source, where the runtime look is (the published fluor has none yet).
    fn themed() -> bool {
        theme::look_generation() != 0
    }

    /// A look's colour at an opacity of the panel's own (the colour's darkness kept, its alpha replaced).
    fn at(c: u32, alpha: u8) -> u32 {
        (c & 0x00FF_FFFF) | ((alpha as u32) << 24)
    }

    pub fn text() -> u32 {
        if themed() { theme::look().text } else { theme::TEXTBOX_TEXT }
    }
    pub fn readout() -> u32 {
        if themed() { theme::look().text } else { READOUT }
    }
    pub fn readout_dim() -> u32 {
        if themed() { theme::look().label } else { READOUT_DIM }
    }
    pub fn panel_bg() -> u32 {
        if themed() { at(theme::look().field, 222) } else { PANEL_BG }
    }
    pub fn gear_bg() -> u32 {
        if themed() { at(theme::look().field, 230) } else { GEAR_BG }
    }
    pub fn panel_dim() -> u32 {
        if themed() { at(theme::look().field, 170) } else { PANEL_DIM }
    }
    pub fn footer_bg() -> u32 {
        if themed() { at(theme::look().field, 236) } else { FOOTER_BG }
    }
    pub fn slider_track() -> u32 {
        if themed() { theme::look().button } else { SLIDER_TRACK }
    }
    pub fn slider_fill() -> u32 {
        if themed() { theme::look().accent } else { SLIDER_FILL }
    }
}

/// The panel's colours everywhere but ferros: its own palette.
#[cfg(not(target_os = "ferros"))]
mod hue {
    use super::*;

    pub fn text() -> u32 {
        theme::TEXTBOX_TEXT
    }
    pub fn readout() -> u32 {
        READOUT
    }
    pub fn readout_dim() -> u32 {
        READOUT_DIM
    }
    pub fn panel_bg() -> u32 {
        PANEL_BG
    }
    pub fn gear_bg() -> u32 {
        GEAR_BG
    }
    pub fn panel_dim() -> u32 {
        PANEL_DIM
    }
    pub fn footer_bg() -> u32 {
        FOOTER_BG
    }
    pub fn slider_track() -> u32 {
        SLIDER_TRACK
    }
    pub fn slider_fill() -> u32 {
        SLIDER_FILL
    }
}

/// The label look's sliders, low and high: size, glow, smoothing, spacing (`Theme::label_look`).
const LOOK_RANGE: [(f32, f32); 4] = [(0.3, 2.0), (0.0, 0.4), (0.0, 2.0), (0.0, 1.0)];

/// The label amount's sliders, low and high: density, repeat (`Theme::label_amount`).
const AMOUNT_RANGE: [(f32, f32); 2] = [(0.0, 1.0), (0.1, 1.0)];

/// Fluor's production zoom bounds, 12.5% to 300%.
pub const RU_MIN: f32 = 0.125;
pub const RU_MAX: f32 = 3.0;

/// Harmonic mean, the smooth blend of two size candidates (no kink where they cross); zero if either is.
fn hm(a: f32, b: f32) -> f32 {
    let sum = a + b;
    if sum <= 0.0 { 0.0 } else { 2.0 * a * b / sum }
}

const PANEL_BG: u32 = ink(0x0E_12_1A, 222);
const GEAR_BG: u32 = ink(0x14_18_22, 230);
const PANEL_DIM: u32 = ink(0x0E_12_1A, 170);
/// The footer's ground: a shade apart from the column's, so the readouts read as their own panel.
const FOOTER_BG: u32 = ink(0x18_1E_2A, 236);
/// The footer's height in font sizes: the slider and its label, the place two ways (a label with its copy button, then the value), five readouts, and the world code's label and three lines.
const FOOTER_LINES: f32 = 18.0;
const STRIP_FILL: u32 = ink(0x3A_5A_7A, 200);
const SLIDER_TRACK: u32 = ink(0x2A_30_3C, 255);
const SLIDER_FILL: u32 = ink(0x1A_22_4E, 255);
const SLIDER_USED: u32 = ink(0x40_9C_FF, 255);
const SLIDER_KNOB: u32 = ink(0xE0_E0_DC, 255);
const STRIP_EDGE: u32 = ink(0xFF_C4_40, 255);
const READOUT: u32 = ink(0xC8_CC_D4, 255);
const READOUT_DIM: u32 = ink(0x80_86_92, 255);

/// The pages, stacked: opening one slides the page under it left into a rail and opens the new one beside it (Nick 2026-10-08). The rail takes a tap back.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Layers,
    Themes,
    /// The legend as the editor: every colour and number of the current theme a row.
    Edit,
    /// One field's sliders.
    Field(Field),
    /// The pen's colour: a mixer of red, green, blue and opacity.
    Pen,
    /// The saved areas, and one of them.
    Areas,
    Area(usize),
    /// The recorded tracks, and one of them.
    Tracks,
    Track(usize),
    /// Search (Nick 2026-10-26: a page of its own, the field up top, the places found below).
    Search,
    /// Updates: this build, the release and dev channels' builds, automatic updates.
    Updates,
    /// Where the view is, every way (ferros: the readouts the desktop column keeps at its foot).
    Here,
    /// The device's share: the cell cache and how the frames go (ferros).
    Device,
}

/// What the Updates page shows (the host's updater, as text): this build, each channel's row (a short title, a small line under it, and whether a tap gets it), the line of what is happening, a download's progress, and whether updates are automatic.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct UpdatesView {
    pub this: String,
    pub channels: [(String, String, bool); 2],
    pub status: String,
    pub progress: Option<f32>,
    pub auto: bool,
}

/// What a tap on the Updates page asks of the host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdateAct {
    /// The page opened: check both channels.
    Check,
    /// Get a channel's build: 0 release, 1 dev.
    Get(usize),
    Auto(bool),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum UpdateRow {
    Back,
    Get(usize),
    Auto,
}

/// A row of the areas pages.
#[derive(Clone, Copy, PartialEq, Eq)]
enum AreaRow {
    Back,
    Save,
    Download,
    Cancel,
    Refresh,
    Share,
    Show,
    Delete,
}

/// What the areas pages ask of the host, polled after every tap and drag.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AreaAct {
    /// The selection saved as a new area; the host opens it with [`Panel::show_area`].
    Save,
    SetDepth(usize, u8),
    Download(usize),
    Cancel(usize),
    /// Download again, asking for what was absent before.
    Refresh(usize),
    Share(usize),
    /// The area's shape shown as the selection.
    Show(usize),
    Delete(usize),
}

/// A track's numbers as the panel shows them (Nick 2026-11-21: "distance, time, avg speed, etc").
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TrackNumbers {
    pub metres: f64,
    /// From the first fix to the last, and the part of it spent moving.
    pub seconds: f64,
    pub moving_s: f64,
    /// The fastest the receiver measured, metres a second.
    pub max_ms: f32,
    pub climb_m: f32,
    pub descent_m: f32,
    pub fixes: u32,
}

/// A saved track in the list: when it began, as a person reads it, and its numbers.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TrackView {
    pub when: String,
    pub numbers: TrackNumbers,
}

/// The tracks the panel shows: the saved ones (newest first), the recording's numbers while one runs, and which saved one is on the map.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TracksView {
    pub tracks: Vec<TrackView>,
    pub live: Option<TrackNumbers>,
    pub shown: Option<usize>,
}

/// What the tracks pages ask of the host, polled after every tap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrackAct {
    /// The saved track drawn on the map and the view moved to it.
    Show(usize),
    /// The shown track taken off the map.
    Hide,
    Delete(usize),
}

/// A tappable row of the tracks pages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TrackRow {
    Back,
    Show,
    Hide,
    Delete,
}

/// A span of time as a person reads it: seconds under a minute, minutes under an hour, then hours and minutes.
pub fn duration_text(s: f64) -> String {
    let s = s.round() as i64;
    if s < 60 {
        format!("{s} s")
    } else if s < 3600 {
        format!("{} min", s / 60)
    } else {
        format!("{} h {:02} min", s / 3600, s % 3600 / 60)
    }
}

/// A speed in kilometres an hour, one decimal.
pub fn speed_text(ms: f64) -> String {
    format!("{:.1} km/h", ms * 3.6)
}

/// A track's numbers as lines of a label and a value, each short enough for a phone's panel: distance, time and moving time, the averages over each, top speed, climb and descent.
fn track_lines(n: &TrackNumbers) -> Vec<(&'static str, String)> {
    let avg = |s: f64| if s > 0.0 { speed_text(n.metres / s) } else { "\u{2014}".into() };
    vec![
        ("Distance", length_text(n.metres)),
        ("Time", duration_text(n.seconds)),
        ("Moving", duration_text(n.moving_s)),
        ("Average", avg(n.seconds)),
        ("Moving avg", avg(n.moving_s)),
        ("Top speed", if n.max_ms > 0.0 { speed_text(n.max_ms as f64) } else { "\u{2014}".into() }),
        ("Climb", format!("{} m", n.climb_m.round() as i64)),
        ("Descent", format!("{} m", n.descent_m.round() as i64)),
    ]
}

/// One short line of a track's numbers for a list row or the Record row: distance and time.
fn track_brief(n: &TrackNumbers) -> String {
    format!("{}  \u{b7}  {}", length_text(n.metres), duration_text(n.seconds))
}

/// What the editor asks of the host, polled after every tap and drag.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ThemeEdit {
    /// A field changed; apply it live.
    Set(Field, [f32; 4]),
    /// The editor closed: save the current theme.
    Done,
    /// A copy of the current theme under the next number, selected.
    Duplicate,
    /// A built-in back to what shipped.
    Reset,
    /// The user's own theme removed.
    Delete,
    /// The real light, as it stands, into the theme as its own light.
    CaptureLight,
    /// The theme's own light removed: back to its sun and sky.
    ClearLight,
}

/// A row of the editor: a field to open, or an action.
#[derive(Clone, Copy)]
enum Row {
    Field(Field, [f32; 4]),
    Act(ThemeEdit),
}


pub struct Panel {
    open: bool,
    dirty: bool,
    /// The UI's scale, fluor's RU multiplier: 1 is the default size, pinched while the panel is open and kept in the settings.
    ru: f32,
    stack: Vec<Page>,
    /// The theme page's rows: the back row, then one per theme, then the edit row, as (centre y, half height) in screen pixels.
    theme_rows: Vec<(f32, f32)>,
    /// The editor's rows: (centre y, half height, what the row is).
    edit_rows: Vec<(f32, f32, Row)>,
    /// How far the editor's list is scrolled, and a press on it: where it started, the row under it, and whether it has moved (a scroll, not a choice).
    edit_scroll: f32,
    /// How far the editor's list may scroll: its height past the screen, from the last paint.
    edit_extent: f32,
    press: Option<(f32, f32, Option<Row>, bool)>,
    /// The open field's sliders and the values they hold, and which slider a finger is on.
    sliders: Vec<Slider>,
    field_vals: [f32; 4],
    held: Option<usize>,
    edits: Vec<ThemeEdit>,
    hits: HitId,
    checks: Vec<(Layer, Checkbox)>,
    /// Which rows of `checks` the tree shows now (their groups open), and each group's state and header row (centre y, half height) from the last layout.
    shown: Vec<bool>,
    group_open: [bool; 8],
    group_rows: Vec<(f32, f32)>,
    /// The tree as laid out: each row's centre y, half height and kind; the layer whose settings are open, the field whose sliders are, and the current theme as last painted (its values for a field opened by a tap).
    tree: Vec<(f32, f32, TreeRow)>,
    layer_open: Option<Layer>,
    field_open: Option<Field>,
    theme_now: Option<Theme>,
    /// The contour interval's slider under Contours, and whether a finger is on it.
    interval: Slider,
    interval_held: bool,
    /// The interface size slider; the size it is being moved to (applied when it is let go, so the row stays under the finger); one for the host to apply and keep, once.
    text_slider: Slider,
    text_pending: Option<f32>,
    ru_request: Option<f32>,
    /// The map's lettering over the UI scale (Nick 2026-10-25: scroll on the map with the panel open, Shift and scroll with it closed, a pinch begun on the map with it open); the panel's own text follows the UI scale alone.
    label_scale: f32,
    /// A touch screen: the interface size is the pinch on the panel, and the slider is not shown.
    touch: bool,
    text: TextRenderer,
    /// The font packs, when the host gave them, and how far through their arrivals this renderer has loaded.
    fonts: Option<std::sync::Arc<fonts::FontPacks>>,
    font_cursor: fonts::FontCursor,
    buf: Vec<u32>,
    /// The boxes the last paint drew in ([`Panel::painted`]), with the size it was painted at: the next paint clears them alone, not the whole buffer. None after a paint that does not name its boxes (the side column's), and the next paint clears it all.
    painted: Option<(usize, usize, Vec<mahere_engine::PixelBox>)>,
    w: usize,
    h: usize,
    font: f32,
    gear: (f32, f32, f32),
    panel_w: f32,
    /// The theme row above the layers: x0, centre y, half height.
    theme_row: (f32, f32, f32),
    /// The cache slider's track on screen (x0, y, width), and whether a press is riding it.
    slider: (f32, f32, f32),
    slider_held: bool,
    cache_max: u64,
    /// The ruler strip's close button (centre and radius) while a measurement is shown, and whether a tap just hit it.
    strip_close: Option<(f32, f32, f32)>,
    /// A notice along the top of the map and the label of its one button (a desktop's unsaved session: "Open Photon"), where the button was painted, and whether it was tapped since the host last asked.
    notice: Option<(String, String)>,
    notice_btn: Option<(f32, f32, f32, f32)>,
    notice_tapped: bool,
    clear_measure: bool,
    /// The areas pages' rows from the last paint (centre y, half height, the row), what they asked, and what was shown.
    area_rows: Vec<(f32, f32, AreaRow)>,
    area_acts: Vec<AreaAct>,
    areas: AreasView,
    update_rows: Vec<(f32, f32, UpdateRow)>,
    update_acts: Vec<UpdateAct>,
    updates: UpdatesView,
    /// Where the host draws the orb itself (a desktop's chrome, with the title beside it): the panel then lays out under it, takes a tap there as the toggle, and paints no orb of its own.
    host_orb: Option<(f32, f32, f32)>,
    /// ferros's safe circle when the host has told one ([`Panel::set_safe`]): every control laid out inside it.
    safe: Option<SafeCircle>,
    /// The system's controls are hidden (ferros's full screen; owner 2026-12-23: "it would be nice to hide the top circles and bottom text/info when the controls in ferros are hidden, that way they only see map"): with the pages shut nothing of the panel is drawn and nothing of it takes a touch.
    bare: bool,
    /// Where the open page's own title row is measured from: the orb, or on ferros a place under the title on the arc ([`Self::on_title`]).
    page_gear: (f32, f32, f32),
    /// The circle's state on ferros (circle.rs).
    round: circle::Round,
    /// The loading ring's state (`set_loading`).
    load: Option<circle::LoadState>,
    /// A deferred tap being played on the lift ([`Self::release`]): it acts, not defers again.
    replaying: bool,
    /// The screen's centre past the finest map there is ([`Panel::set_past_data`]).
    past_data: bool,
    /// The Layers page scrolls between the orb and the footer (Nick 2026-10-11): how far, how far it can, a press on it (where it started, whether it has moved), and the band it scrolls in (top, bottom, where the footer starts).
    layers_scroll: f32,
    layers_extent: f32,
    layers_press: Option<(f32, f32, bool)>,
    layers_band: (f32, f32),
    /// The app orb decoded once, and resampled to the last size asked, in fluor's stored form.
    orb_icon: Option<fluor::host::icon::Icon>,
    orb_scaled: (usize, Vec<u32>),
    /// The locate button as last painted (centre, radius), for its tap.
    locate_btn: Option<(f32, f32, f32)>,
    /// The toolbox: its button as last painted (left, top, width, height), whether its list is up, and the list's rows.
    tool_btn: Option<(f32, f32, f32, f32)>,
    toolbox_open: bool,
    tool_rows: Vec<Pick>,
    /// The buttons, fluor's pills, and the Updates page's automatic-updates box.
    pills: Pills,
    auto_check: Checkbox,
    /// fluor's own choices and lists (Nick 2026-10-26): the way of travel and the toolbox; the themes, the areas and the places found.
    travel: Choice,
    toolbox: Choice,
    /// The position marker's style.
    marker_choice: Choice,
    /// The colour page edits the track's colour rather than the pen's.
    colour_of_track: bool,
    theme_list: List,
    area_list: List,
    /// The tracks pages: the list, what the host last gave (and a count of its changes, for a host that repaints only on change), the rows the last paint laid out, and what was asked.
    track_list: List,
    tracks: TracksView,
    tracks_version: u64,
    track_rows: Vec<(f32, f32, TrackRow)>,
    track_acts: Vec<TrackAct>,
    search_list: List,
    /// Copy buttons (Nick 2026-10-26: one next to the degrees, the degrees-minutes-seconds and the world code): each with the text it copies, and the text of the one tapped, for the host's clipboard.
    copy_btns: Vec<((f32, f32, f32, f32), String)>,
    copied: Option<String>,
    /// Search (Nick 2026-10-25): what is typed, whether the host has the latest, the places found (and whether the latest typing has been searched), the one picked, and what to do with it. The field is a fluor textbox on the search page.
    query: String,
    search_box: Option<Textbox>,
    query_dirty: bool,
    search_pending: bool,
    found: Vec<SearchRow>,
    picked: Option<usize>,
    search_act: Option<SearchAct>,
    search_rows: Vec<((f32, f32, f32, f32), usize)>,
    search_acts: Vec<((f32, f32, f32, f32), u8)>,
    search_field: Option<(f32, f32, f32, f32)>,
    /// The route card's buttons (1 to 3 the way of travel, 4 swap) and a swap asked for.
    route_pills: Vec<((f32, f32, f32, f32), u8)>,
    swap: bool,
    /// The bottom card's top edge as last painted: a tap below it is the card's, never the map's.
    card_top: Option<f32>,
}

/// The panel's buttons: fluor's own pills (Nick 2026-10-26: the interface on fluor's native elements), a pool handed out in paint order each frame so a button keeps its rasterized pill between frames, laid out and lettered as each paint wants. Taps are matched to the boxes the painters record, as the layer checkboxes are.
struct Pills {
    pool: Vec<Button>,
    used: usize,
    hits: HitId,
}

impl Pills {
    fn new(hits: HitId) -> Self {
        Pills { pool: Vec::new(), used: 0, hits }
    }

    /// A new frame: the pool is handed out from the start again.
    fn begin(&mut self) {
        self.used = 0;
    }

    /// A button at `rect` (left, top, width, height) reading `label`, lit when it is the one in force; its font size `font`. Painted; returns the rect.
    #[allow(clippy::too_many_arguments)]
    fn draw(&mut self, canvas: &mut Canvas, text: &mut TextRenderer, rect: (f32, f32, f32, f32), label: &str, lit: bool, font: f32, clip: Option<paint::Clip>) -> (f32, f32, f32, f32) {
        if self.used == self.pool.len() {
            self.pool.push(Button::new(&mut self.hits, 0.0, 0.0, 10.0, 10.0, font, label));
        }
        let b = &mut self.pool[self.used];
        self.used += 1;
        b.set_rect(rect.0 + rect.2 * 0.5, rect.1 + rect.3 * 0.5, rect.2, rect.3);
        b.set_font_size(font);
        b.set_label(label);
        b.set_fill(lit.then_some(theme::BUTTON_HELD));
        let id = b.hit_id();
        b.render_content_into(canvas, 0.0, 0.0, text, clip, None, id);
        rect
    }

    /// A button sized to its label, left edge at `x`, middle at `y_mid`.
    #[allow(clippy::too_many_arguments)]
    fn draw_fit(&mut self, canvas: &mut Canvas, text: &mut TextRenderer, x: f32, y_mid: f32, label: &str, lit: bool, font: f32, clip: Option<paint::Clip>) -> (f32, f32, f32, f32) {
        let w = text.measure_text(label, &TextStyle::new(font, hue::readout())) + font * 1.8;
        let h = font * 1.5;
        self.draw(canvas, text, (x, y_mid - h * 0.5, w, h), label, lit, font, clip)
    }
}

/// A place in decimal degrees with its hemispheres.
pub fn degrees_text(lat: f64, lon: f64) -> String {
    format!("{:.5}\u{b0} {}  {:.5}\u{b0} {}", lat.abs(), if lat >= 0.0 { "N" } else { "S" }, lon.abs(), if lon >= 0.0 { "E" } else { "W" })
}

/// A place in degrees, minutes and seconds with its hemispheres.
pub fn dms_text(lat: f64, lon: f64) -> String {
    let part = |v: f64, pos: &str, neg: &str| {
        let a = v.abs();
        let d = a.floor();
        let m = ((a - d) * 60.0).floor();
        let sec = ((a - d) * 60.0 - m) * 60.0;
        format!("{}\u{b0}{:02}\u{2032}{:04.1}\u{2033} {}", d as i64, m as i64, sec, if v >= 0.0 { pos } else { neg })
    };
    format!("{}  {}", part(lat, "N", "S"), part(lon, "E", "W"))
}

/// The search page as painted: its field and the rects that take taps.
#[derive(Default)]
struct SearchCard {
    field: (f32, f32, f32, f32),
    rows: Vec<((f32, f32, f32, f32), usize)>,
    acts: Vec<((f32, f32, f32, f32), u8)>,
}

/// A place the search found, as the card lists it.
#[derive(Clone, Debug, PartialEq)]
pub struct SearchRow {
    pub name: String,
    /// What it is and how far from the screen's centre.
    pub detail: String,
    pub lat: f64,
    pub lon: f64,
}

/// What the search card asks of the host: show a place, go there, or start or end directions there.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SearchAct {
    Show(f64, f64),
    Go(f64, f64),
    /// A route to the readout's point from where it measured (its Route bead on ferros's circle).
    Route(f64, f64),
    From(f64, f64),
    To(f64, f64),
}

/// Lines of a route card shown, its turns past them left out.
const ROUTE_LINES: usize = 8;

/// Places the search card lists.

impl Default for Panel {
    fn default() -> Self {
        Self::new()
    }
}

impl Panel {
    /// The font packs to draw text in scripts the binary lacks, shared with the labels ([`labels::Labeller::set_fonts`]).
    pub fn set_fonts(&mut self, fonts: std::sync::Arc<fonts::FontPacks>) {
        self.fonts = Some(fonts);
    }

    /// Whether a font pack is being fetched or has arrived unloaded: a host keeps a frame coming until it is painted.
    pub fn fonts_due(&self) -> bool {
        self.fonts.as_ref().is_some_and(|f| f.busy() || self.font_cursor.behind(f))
    }

    /// Packs arrived that the panel's text has not loaded: a frame is due for them. Unlike [`Panel::fonts_due`], a fetch still under way is not one: a host that looks every pass sees the arrival without a frame drawn while it waits.
    pub fn fonts_arrived(&self) -> bool {
        self.fonts.as_ref().is_some_and(|f| self.font_cursor.behind(f))
    }

    pub fn new() -> Panel {
        let mut hits: HitId = HIT_NONE;
        let checks = LAYERS.iter().map(|&(l, label)| (l, Checkbox::new(&mut hits, label, 0.0, 0.0, 10.0, 10.0, 10.0, false))).collect();
        let auto_check = Checkbox::new(&mut hits, "Automatic updates", 0.0, 0.0, 10.0, 10.0, 10.0, true);
        let travel = Choice::new(&mut hits, &["Car", "Bike", "Foot"], 0, 10.0);
        let mut toolbox = Choice::new(&mut hits, &[], 0, 10.0);
        let marker_choice = Choice::new(&mut hits, &mahere_engine::MARKER_STYLES, 0, 10.0);
        toolbox.set_vertical(true);
        let (theme_list, area_list, search_list) = (List::new(&mut hits, 0.0, 0.0, 10.0, 10.0, 10.0), List::new(&mut hits, 0.0, 0.0, 10.0, 10.0, 10.0), List::new(&mut hits, 0.0, 0.0, 10.0, 10.0, 10.0));
        let track_list = List::new(&mut hits, 0.0, 0.0, 10.0, 10.0, 10.0);
        // The buttons take their ids after every checkbox: the counter they are handed is their own from here on.
        let pills = Pills::new(hits + 1000);
        let interval = Slider::new(&mut hits, 0.0, 0.0, 10.0, 10.0, 0.0);
        let text_slider = Slider::new(&mut hits, 0.0, 0.0, 10.0, 10.0, text_pos(1.0));
        Panel { fonts: None, bare: false, font_cursor: Default::default(), open: false, dirty: true, ru: 1.0, stack: vec![Page::Layers], theme_rows: Vec::new(), edit_rows: Vec::new(), edit_scroll: 0.0, edit_extent: 0.0, press: None, sliders: Vec::new(), field_vals: [0.0; 4], held: None, edits: Vec::new(), hits, shown: vec![true; LAYERS.len()], group_open: GROUPS_OPEN, group_rows: Vec::new(), tree: Vec::new(), layer_open: None, field_open: None, theme_now: None, interval, interval_held: false, text_slider, text_pending: None, ru_request: None, label_scale: 1.0, touch: false, checks, text: TextRenderer::new(), buf: Vec::new(), painted: None, w: 0, h: 0, font: 16.0, gear: (0.0, 0.0, 0.0), panel_w: 0.0, theme_row: (0.0, 0.0, 0.0), slider: (0.0, 0.0, 0.0), slider_held: false, cache_max: CACHE_MIN + 1, strip_close: None, notice: None, notice_btn: None, notice_tapped: false, clear_measure: false, area_rows: Vec::new(), area_acts: Vec::new(), areas: AreasView::default(), update_rows: Vec::new(), update_acts: Vec::new(), updates: UpdatesView::default(), host_orb: None, safe: None, page_gear: (0.0, 0.0, 0.0), round: circle::Round::default(), load: None, past_data: false, replaying: false, layers_scroll: 0.0, layers_extent: 0.0, layers_press: None, layers_band: (0.0, 0.0), orb_icon: fluor::host::icon::Icon::from_vsf_bytes(APP_ORB_VSF).ok(), orb_scaled: (0, Vec::new()), locate_btn: None, tool_btn: None, toolbox_open: false, tool_rows: Vec::new(), pills, auto_check, travel, toolbox, marker_choice, colour_of_track: false, theme_list, area_list, search_list, track_list, tracks: TracksView::default(), tracks_version: 0, track_rows: Vec::new(), track_acts: Vec::new(), copy_btns: Vec::new(), copied: None, query: String::new(), search_box: None, query_dirty: false, search_pending: false, found: Vec::new(), picked: None, search_act: None, search_rows: Vec::new(), search_acts: Vec::new(), search_field: None, route_pills: Vec::new(), swap: false, card_top: None }
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn set_open(&mut self, open: bool) {
        self.open = open;
        self.dirty = true;
    }

    /// Open on the theme page.
    pub fn show_themes(&mut self) {
        self.open = true;
        self.stack = vec![Page::Layers, Page::Themes];
        self.dirty = true;
    }

    /// Open on the pen's mixer (the preview example).
    pub fn show_pen(&mut self, rgba: [u8; 4]) {
        self.open = true;
        self.stack = vec![Page::Layers];
        self.open_pen(rgba);
    }

    /// The orb the host draws, (centre x, centre y, radius) in screen pixels, or None for the panel to draw its own.
    /// ferros's safe circle, or None (every other host): the orb at its top, centred under the camera as every kist's is, and the column, the footer and the controls along the bottom kept inside it.
    /// The map alone, while the pages are shut (the system's controls hidden).
    pub fn set_bare(&mut self, bare: bool) {
        if self.bare != bare {
            self.bare = bare;
            self.dirty = true;
        }
    }

    /// Nothing of the panel shows or takes a touch: the controls hidden and the pages shut. Open pages stay as they are until they are shut.
    pub fn is_bare(&self) -> bool {
        self.bare && !self.open
    }

    pub fn set_safe(&mut self, safe: Option<SafeCircle>) {
        if self.safe != safe {
            self.safe = safe;
            self.dirty = true;
        }
    }

    /// ferros's safe circle as the host last told it, for the labeller to keep the names off the system's controls ([`labels::Labeller::keep_clear`]).
    pub fn safe(&self) -> Option<SafeCircle> {
        self.safe
    }

    /// The lowest row a box over columns `x0..x1` may reach and keep both its bottom corners inside the safe circle (the frame's bottom without one): the higher of the two columns' edges, for the same reason.
    fn safe_floor(&self, x0: f32, x1: f32) -> f32 {
        self.safe.map_or(self.h as f32, |c| c.bottom_at(x0).min(c.bottom_at(x1)))
    }

    /// The screen the panel's controls covered at its last paint, for the labeller to leave clear ([`labels::Labeller::set_keep_out`]): the orb and its name, the open column, the locate button and the toolbox, the strip or card, and the scale bar while the column is shut.
    pub fn label_keep_out(&self) -> Vec<[f32; 4]> {
        if self.is_bare() {
            return Vec::new();
        }
        if self.round_on() {
            return self.round_keep_out();
        }
        let (w, h, f) = (self.w as f32, self.h as f32, self.font);
        let (gx, gy, gr) = self.gear;
        let mut out = vec![[gx - gr, gy - gr, gx + gr + f * 5.0, gy + gr]];
        if self.open {
            out.push([0.0, 0.0, self.panel_w, h]);
        }
        if let Some((x, y, r)) = self.locate_btn {
            out.push([x - r, y - r, x + r, y + r]);
        }
        if let Some((x, y, bw, bh)) = self.tool_btn {
            out.push([x, y, x + bw, y + bh]);
        }
        if let Some(t) = self.card_top {
            out.push([0.0, t, w, h]);
        }
        if !self.open {
            let floor = self.safe_floor(0.0, w);
            out.push([0.0, floor - f * 3.2, f * 11.0, floor]);
        }
        out
    }

    /// A notice along the top of the map with one button (the words, the button's label), or none. Repaints only when it changes.
    pub fn set_notice(&mut self, notice: Option<(&str, &str)>) {
        let n = notice.map(|(w, b)| (w.to_string(), b.to_string()));
        if n != self.notice {
            self.notice = n;
            self.dirty = true;
        }
    }

    /// Whether the notice's button was tapped since the last ask.
    pub fn take_notice_tap(&mut self) -> bool {
        std::mem::take(&mut self.notice_tapped)
    }

    pub fn set_host_orb(&mut self, orb: Option<(f32, f32, f32)>) {
        if self.host_orb != orb {
            self.host_orb = orb;
            self.dirty = true;
        }
    }

    /// Back, from the phone's back button or Escape: one page up the stack, the panel closed from its first page. False when the panel was already closed, for the host to do whatever back means outside it.
    pub fn back(&mut self) -> bool {
        if self.round_on() {
            return self.back_round();
        }
        if !self.open {
            return false;
        }
        if self.stack.len() > 1 {
            self.pop();
        } else {
            self.open = false;
            self.dirty = true;
        }
        self.layers_press = None;
        self.press = None;
        true
    }

    /// Show or hide the panel (the host's orb was tapped).
    pub fn toggle(&mut self) {
        self.open = !self.open;
        self.dirty = true;
    }

    /// The app orb at `size` pixels across, box-filtered from the decoded icon; empty when the icon did not decode.
    fn orb_pixels(&mut self, size: usize) -> &[u32] {
        if self.orb_scaled.0 != size {
            let mut out = Vec::new();
            if let Some(icon) = &self.orb_icon {
                let (iw, ih) = (icon.width as usize, icon.height as usize);
                out = vec![0u32; size * size];
                for y in 0..size {
                    for x in 0..size {
                        let (sx0, sx1) = (x * iw / size, ((x + 1) * iw / size).max(x * iw / size + 1));
                        let (sy0, sy1) = (y * ih / size, ((y + 1) * ih / size).max(y * ih / size + 1));
                        let (mut r, mut g, mut b, mut n) = (0u32, 0u32, 0u32, 0u32);
                        for sy in sy0..sy1.min(ih) {
                            for sx in sx0..sx1.min(iw) {
                                let p = icon.pixels[sy * iw + sx];
                                r += (p >> 16) & 255;
                                g += (p >> 8) & 255;
                                b += p & 255;
                                n += 1;
                            }
                        }
                        let n = n.max(1);
                        // The icon's pixels are canonical 0xAARRGGBB; the buffer is the platform's order (red and blue swapped on Android, where the orb showed them swapped, 2026-10-14).
                        out[y * size + x] = theme::fmt(0xFF00_0000 | ((r / n) << 16) | ((g / n) << 8) | (b / n));
                    }
                }
            }
            self.orb_scaled = (size, out);
        }
        &self.orb_scaled.1
    }

    /// Open on one area (a new one saved, or one shared in).
    pub fn show_area(&mut self, i: usize, depth: u8) {
        self.open = true;
        self.stack = vec![Page::Layers, Page::Areas, Page::Area(i)];
        self.open_area_slider(depth);
    }

    /// The area page's slider: the depth over its range.
    fn open_area_slider(&mut self, depth: u8) {
        self.field_vals = [depth as f32, 0.0, 0.0, 0.0];
        self.sliders = vec![Slider::new(&mut self.hits, 0.0, 0.0, 10.0, 10.0, Self::depth_pos(depth))];
        self.held = None;
        self.dirty = true;
    }

    fn depth_pos(depth: u8) -> f32 {
        (depth.clamp(AREA_MIN_DEPTH, AREA_MAX_DEPTH) - AREA_MIN_DEPTH) as f32 / (AREA_MAX_DEPTH - AREA_MIN_DEPTH) as f32
    }

    fn depth_of(pos: f32) -> u8 {
        (AREA_MIN_DEPTH as f32 + pos.clamp(0.0, 1.0) * (AREA_MAX_DEPTH - AREA_MIN_DEPTH) as f32).round() as u8
    }

    /// Repaint on the next frame (a download's progress changed).
    pub fn invalidate(&mut self) {
        self.dirty = true;
    }

    /// Back one page (the preview example).
    pub fn pop_page(&mut self) {
        self.pop();
    }

    /// What the areas pages asked since last polled.
    pub fn take_area_acts(&mut self) -> Vec<AreaAct> {
        std::mem::take(&mut self.area_acts)
    }

    /// The tracks page open, and with `track` one saved track's page over it (previews, and a host that opens a track).
    pub fn show_tracks(&mut self, track: Option<usize>) {
        self.open = true;
        self.stack = vec![Page::Layers, Page::Tracks];
        if let Some(i) = track {
            self.stack.push(Page::Track(i));
        }
        self.dirty = true;
    }

    /// What the tracks pages asked since last polled.
    pub fn take_track_acts(&mut self) -> Vec<TrackAct> {
        std::mem::take(&mut self.track_acts)
    }

    /// The tracks as the host has them; the panel repaints when they change.
    pub fn set_tracks(&mut self, v: TracksView) {
        if v != self.tracks {
            self.tracks = v;
            self.tracks_version += 1;
            self.dirty = true;
        }
    }

    /// A count of the tracks' changes, for a host that repaints its overlay only when something it shows changed.
    pub fn tracks_version(&self) -> u64 {
        self.tracks_version
    }

    /// What the Updates page shows, from the host's updater; repaints when it changed while the page is open.
    pub fn set_updates(&mut self, v: UpdatesView) {
        if v != self.updates {
            self.updates = v;
            if self.stack.last() == Some(&Page::Updates) {
                self.dirty = true;
            }
        }
    }

    /// Open the Updates page (gpu_check's preview).
    pub fn show_updates(&mut self) {
        self.stack = vec![Page::Layers, Page::Updates];
        self.dirty = true;
    }

    pub fn take_update_acts(&mut self) -> Vec<UpdateAct> {
        std::mem::take(&mut self.update_acts)
    }

    /// What the editor changed since last asked.
    pub fn take_theme_edits(&mut self) -> Vec<ThemeEdit> {
        std::mem::take(&mut self.edits)
    }

    fn page(&self) -> Page {
        *self.stack.last().unwrap_or(&Page::Layers)
    }

    /// The text a copy button put on the clipboard's way, once.
    pub fn take_copy(&mut self) -> Option<String> {
        self.copied.take()
    }

    /// The query as a place of its own: seven words that check out as a world code, in any case and however spaced, or a latitude and longitude written any way ([`place::parse`]).
    fn typed_place(query: &str) -> Option<SearchRow> {
        let q = query.trim().to_lowercase();
        let words: Vec<&str> = q.split(|c: char| !c.is_alphabetic()).filter(|w| !w.is_empty()).collect();
        if words.len() == 7 {
            let words = words.join(" ");
            if let Some(c) = vsf::types::WorldCoord::from_words(&words) {
                let (lat, lon) = c.to_lat_lon();
                return Some(SearchRow { name: words, detail: format!("World code \u{b7} {}", degrees_text(lat, lon)), lat, lon });
            }
        }
        let (lat, lon) = place::parse(&q)?;
        Some(SearchRow { name: degrees_text(lat, lon), detail: format!("{} \u{b7} {}", dms_text(lat, lon), vsf::types::WorldCoord::from_lat_lon(lat, lon).to_words()), lat, lon })
    }

    /// Words wrapped to a width, none cut.
    fn wrap_words(text: &mut TextRenderer, words: &str, style: &TextStyle, max_w: f32) -> Vec<String> {
        let mut lines: Vec<String> = Vec::new();
        for word in words.split_whitespace() {
            match lines.last_mut() {
                Some(l) if text.measure_text(&format!("{l} {word}"), style) <= max_w => {
                    l.push(' ');
                    l.push_str(word);
                }
                _ => lines.push(word.to_string()),
            }
        }
        lines
    }

    /// A copy button after a label: a small pill reading "copy", kept with the text it copies.
    #[allow(clippy::too_many_arguments)]
    fn paint_copy(canvas: &mut Canvas, text: &mut TextRenderer, pills: &mut Pills, copies: &mut Vec<((f32, f32, f32, f32), String)>, x: f32, y_mid: f32, font: f32, what: String) {
        let r = pills.draw_fit(canvas, text, x, y_mid, "copy", false, font * 0.6, None);
        copies.push((r, what));
    }

    /// Whether the search page is up (the hosts route typing to it and raise the keyboard).
    pub fn is_searching(&self) -> bool {
        self.open && self.page() == Page::Search
    }

    /// Back one page; leaving the editor asks the host to save.
    fn pop(&mut self) {
        match self.stack.pop() {
            Some(Page::Edit) => self.edits.push(ThemeEdit::Done),
            Some(Page::Search) => {
                self.query.clear();
                self.found.clear();
                self.picked = None;
                self.search_pending = false;
            }
            _ => {}
        }
        if self.stack.is_empty() {
            self.stack.push(Page::Layers);
        }
        self.sliders.clear();
        self.held = None;
        self.dirty = true;
    }

    /// Where a page's content starts: every page has the whole column (the rail that showed the page under it is gone, Nick 2026-10-11); its title row goes back.
    fn rail_w(&self) -> f32 {
        0.0
    }

    /// Open the toolbox's list, as a tap on its button does (for a check that renders it).
    /// Open a layer's settings under its row, by the row's label, and with `field` the first theme field's sliders, as a tap would: for a headless check.
    pub fn show_settings(&mut self, label: &str, field: bool, t: Option<&Theme>) {
        let Some(&(l, _)) = LAYERS.iter().find(|(_, n)| *n == label) else { return };
        if let Some(gi) = GROUPS.iter().position(|(_, ls)| ls.contains(&l)) {
            self.group_open[gi] = true;
        }
        self.layer_open = Some(l);
        self.field_open = None;
        if let (true, Some(t)) = (field, t) {
            if let Some(TreeRow::Field(f)) = settings_of(l).into_iter().find(|r| matches!(r, TreeRow::Field(_))) {
                self.field_vals = t.get(f);
                self.sliders = (0..field_sliders(f)).map(|k| Slider::new(&mut self.hits, 0.0, 0.0, 10.0, 10.0, Self::slider_pos(f, k, self.field_vals[k]))).collect();
                self.field_open = Some(f);
            }
        }
        self.dirty = true;
    }

    pub fn show_toolbox(&mut self) {
        self.toolbox_open = true;
        self.dirty = true;
    }

    /// A toolbox pick into the controls: one tool at a time (a tap's info, the ruler, a way to travel, the pen, the selection), or a one-shot.
    fn pick(&mut self, p: Pick, ctl: &mut Controls) {
        let tool = |ctl: &mut Controls, tool: u8, route: u8, ruler: bool, search: bool| {
            ctl.tool = tool;
            ctl.route = route;
            ctl.ruler = ruler;
            ctl.search = search;
            if route != 0 && ctl.travel == 0 {
                ctl.travel = 1;
            }
        };
        match p {
            Pick::Info => tool(ctl, 0, 0, false, false),
            Pick::Ruler => tool(ctl, 0, 0, true, false),
            Pick::Search => {
                // The route stays as it is: a start set from one search waits for the end from the next.
                ctl.tool = 0;
                ctl.ruler = false;
                ctl.search = true;
                self.open = true;
                if self.page() != Page::Search {
                    self.stack.push(Page::Search);
                }
            }
            Pick::Directions => tool(ctl, 0, 1, false, false),
            Pick::Navigate => tool(ctl, 0, 2, false, false),
            Pick::Pen => tool(ctl, 1, 0, false, false),
            Pick::Select => tool(ctl, 2, 0, false, false),
            Pick::Eraser => tool(ctl, 3, 0, false, false),
            Pick::PenColour => {
                self.open = true;
                self.colour_of_track = false;
                let rgba = ctl.pen_rgba;
                self.open_pen(rgba);
            }
            Pick::ClearInk => ctl.clear_ink = true,
            Pick::ClearSel => ctl.clear_sel = true,
        }
        if !ctl.search && self.page() == Page::Search {
            self.pop();
        }
    }

    /// Whether a tap's height is on a page's title row ("‹  Title" goes back, Nick 2026-10-14: the pen and field pages had no way back but the phone's own).
    fn on_title(&self, y: f32) -> bool {
        let ty = self.page_gear.1 + self.page_gear.2 + self.font * 0.9 + self.font * 0.8;
        (y - ty).abs() <= self.font * 0.8
    }

    /// Open the pen's mixer: four sliders from the pen's bytes.
    fn open_pen(&mut self, rgba: [u8; 4]) {
        self.field_vals = [rgba[0] as f32, rgba[1] as f32, rgba[2] as f32, rgba[3] as f32];
        self.sliders = (0..4).map(|i| Slider::new(&mut self.hits, 0.0, 0.0, 10.0, 10.0, self.field_vals[i] / 255.0)).collect();
        self.stack.push(Page::Pen);
        self.held = None;
        self.dirty = true;
    }

    /// Open a field's page: one slider per value, from the theme's own bytes.
    fn open_field(&mut self, f: Field, vals: [f32; 4]) {
        self.field_vals = vals;
        let n = match f {
            Field::Sun | Field::Sky => 3,
            Field::LabelAmount => 2,
            Field::LabelFont => 1,
            _ => 4,
        };
        self.sliders = (0..n).map(|i| Slider::new(&mut self.hits, 0.0, 0.0, 10.0, 10.0, Self::slider_pos(f, i, self.field_vals[i]))).collect();
        self.stack.push(Page::Field(f));
        self.held = None;
        self.dirty = true;
    }

    /// A field value's place on its slider, 0..1, and back: bytes over 255, metres over 4000, an opacity as is, a light over 3.
    fn slider_pos(f: Field, i: usize, v: f32) -> f32 {
        match (f, i) {
            (Field::Hypso(_), 3) => v / 4000.0,
            (Field::Sun | Field::Sky, _) => v / 3.0,
            (Field::LabelLook, _) => (v - LOOK_RANGE[i].0) / (LOOK_RANGE[i].1 - LOOK_RANGE[i].0),
            (Field::LabelAmount, _) => (v - AMOUNT_RANGE[i].0) / (AMOUNT_RANGE[i].1 - AMOUNT_RANGE[i].0),
            (Field::LabelFont, _) => v / (mahere_engine::theme::LABEL_FONTS.len() - 1) as f32,
            _ => v / 255.0,
        }
    }

    fn slider_val(f: Field, i: usize, pos: f32) -> f32 {
        match (f, i) {
            (Field::Hypso(_), 3) => pos * 4000.0,
            (Field::Sun | Field::Sky, _) => pos * 3.0,
            (Field::LabelLook, _) => LOOK_RANGE[i].0 + pos * (LOOK_RANGE[i].1 - LOOK_RANGE[i].0),
            (Field::LabelAmount, _) => AMOUNT_RANGE[i].0 + pos * (AMOUNT_RANGE[i].1 - AMOUNT_RANGE[i].0),
            (Field::LabelFont, _) => (pos * (mahere_engine::theme::LABEL_FONTS.len() - 1) as f32).round(),
            _ => (pos * 255.0).round(),
        }
    }

    /// True once after anything the panel shows changed (opened, closed, a row flipped), for hosts that only repaint on change.
    pub fn take_dirty(&mut self) -> bool {
        std::mem::take(&mut self.dirty)
    }

    /// The UI's scale (fluor's RU multiplier), clamped as fluor clamps it. Relayout follows on the next paint.
    /// An interface size the slider set, once, for the host to apply as its UI scale and keep.
    pub fn take_ru_request(&mut self) -> Option<f32> {
        self.ru_request.take()
    }

    /// The map's lettering over the UI scale.
    /// A change is a frame: the phone draws nothing until something is dirty, and the lettering is laid out again from that frame (Nick 2026-10-26: a pinch on the map with the panel open did not size the text).
    pub fn set_label_scale(&mut self, t: f32) {
        let t = t.clamp(LABEL_MIN, LABEL_MAX);
        if t != self.label_scale {
            self.label_scale = t;
            self.dirty = true;
        }
    }

    pub fn label_scale(&self) -> f32 {
        self.label_scale
    }

    /// The map's lettering's size: the panel's text at the UI scale, times its own.
    pub fn label_font_px(&self) -> f32 {
        self.font * self.label_scale
    }

    /// A touch screen: the interface size is the pinch, the slider not shown.
    pub fn set_touch(&mut self, touch: bool) {
        self.touch = touch;
    }

    /// Whether a point is on the open panel's column (not the map beside it).
    pub fn covers(&self, x: f32, y: f32) -> bool {
        if self.is_bare() {
            return false;
        }
        if self.round_on() {
            return self.open && !self.map_takes(x, y) || self.on_round_control(x, y);
        }
        self.open && x < self.panel_w
    }

    /// A scroll over the open panel: its list moves, `dy` pixels (down positive). True when it moved.
    pub fn wheel(&mut self, dy: f32) -> bool {
        if !self.open {
            return false;
        }
        match self.page() {
            Page::Layers => {
                let to = (self.layers_scroll + dy).clamp(0.0, self.layers_extent);
                let moved = (to - self.layers_scroll).abs() > 0.0;
                self.layers_scroll = to;
                self.dirty |= moved;
                moved
            }
            Page::Edit => {
                let to = (self.edit_scroll + dy).clamp(0.0, self.edit_extent);
                let moved = (to - self.edit_scroll).abs() > 0.0;
                self.edit_scroll = to;
                self.dirty |= moved;
                moved
            }
            _ => false,
        }
    }

    pub fn set_ru(&mut self, ru: f32) {
        let ru = ru.clamp(RU_MIN, RU_MAX);
        if (ru - self.ru).abs() > 1e-4 {
            self.ru = ru;
            self.dirty = true;
        }
    }

    pub fn ru(&self) -> f32 {
        self.ru
    }

    pub fn close(&mut self) {
        if self.open {
            if self.page() == Page::Search {
                self.pop();
            }
            self.open = false;
            self.dirty = true;
        }
        self.round.bloom = false;
    }

    /// Whether the circle lays the screen out: ferros's safe circle set, and no host drawing its own orb.
    fn round_on(&self) -> bool {
        self.safe.is_some() && self.host_orb.is_none()
    }

    /// Sizes for a screen, every one a multiple of one unit, Photon's: the harmonic mean of the span (the screen's own harmonic mean of width and height) over 32 times the RU scale, and a thirteenth of the height, so the panel scales with the screen's shape, with the pinch, and never past what a short screen can hold. No clamps on the unit itself.
    fn layout(&mut self, w: usize, h: usize) {
        self.w = w;
        self.h = h;
        let (wf, hf) = (w as f32, h as f32);
        let span = if w + h > 0 { 2.0 * wf * hf / (wf + hf) } else { 0.0 };
        let unit = hm(span / 32.0 * self.ru, hf / 13.0);
        self.font = (unit * 0.5).max(6.0);
        // On ferros the circle lays the screen out (circle.rs): the orb, its beads, the pages' title on the arc and their body.
        if let (Some(c), None) = (self.safe, self.host_orb) {
            self.layout_round(c, wf, hf, span);
            return;
        }
        let r = self.font * 1.15;
        let pad = self.font * 0.6;
        // The orb in the top left.
        self.gear = self.host_orb.unwrap_or((pad + r, pad + r, r));
        self.page_gear = self.gear;
        let r = self.gear.2;
        // The column, or the whole screen for the search (Nick 2026-10-26: "Search needs to fill the screen left/right"): its field and the places found want the width.
        self.panel_w = if self.page() == Page::Search { w as f32 } else { (self.font * 13.0).min(w as f32 * 0.7) };
        let row = self.font * 1.7;
        let x0 = self.font * 0.8;
        // The footer: the cache slider and the readouts, fixed at the bottom, the layers scrolling above it.
        let footer_top = (hf - self.font * FOOTER_LINES).max(self.gear.1 + r + row * 3.0);
        let band_top = self.gear.1 + r + self.font * 0.5;
        self.layers_band = (band_top, footer_top);
        // The theme row sits first, then the layers.
        let theme_y = self.gear.1 + r + self.font * 0.9 + row * 0.5 - self.layers_scroll;
        self.theme_row = (x0, theme_y, row * 0.5);
        self.layout_layers(0.0, self.panel_w, theme_y + row * 0.8, true);
        // The cache slider at the footer's top: a track the width of the column.
        self.slider = (x0, footer_top + self.font * 1.9, self.panel_w - x0 * 2.0);
    }

    /// The Layers page's tree from `top` down a column `col_w` wide from `col_x`, inside the band [`Self::layers_band`] holds: each group's header, then its rows while it is open, indented. With `pages` the rows that open Areas, Tracks and Updates follow it (the column's foot; on ferros the root menu has them). A row out of the tree is parked off the page and not drawn.
    fn layout_layers(&mut self, col_x: f32, col_w: f32, top: f32, pages: bool) {
        let row = self.font * 1.7;
        let x0 = col_x + self.font * 0.8;
        let indent = self.font * 1.2;
        let full = col_w - self.font * 1.2;
        let scroll = self.layers_scroll;
        let footer_top = self.layers_band.1;
        let mut y = top;
        self.group_rows.clear();
        for v in self.shown.iter_mut() {
            *v = false;
        }
        self.tree.clear();
        let setting = row * 0.85;
        let slider_row = self.font * 2.4;
        for (gi, (_, layers)) in GROUPS.iter().enumerate() {
            // On a touch screen the Display group holds nothing (the pinch is its slider): parked off the page, its place kept.
            if gi == DISPLAY_GROUP && self.touch {
                self.group_rows.push((-1.0e6, 0.0));
                continue;
            }
            self.group_rows.push((y + row * 0.5, row * 0.5));
            self.tree.push((y + row * 0.5, row * 0.5, TreeRow::Group(gi)));
            y += row;
            if !self.group_open[gi] {
                continue;
            }
            if gi == DISPLAY_GROUP && !self.touch {
                self.text_slider.set_rect(x0 + indent + (full - indent) * 0.5, y + slider_row * 0.72, full - indent, self.font * 1.1);
                self.tree.push((y + slider_row * 0.5, slider_row * 0.5, TreeRow::TextSize));
                y += slider_row;
            }
            for l in layers.iter() {
                let Some(i) = self.checks.iter().position(|(c, _)| c == l) else { continue };
                let inset = if nested(*l) { indent * 2.0 } else { indent };
                let cb = &mut self.checks[i].1;
                cb.set_font_size(self.font);
                // Room at the row's right for its settings marker, where it has settings.
                let room = if settings_of(*l).is_empty() { 0.0 } else { self.font * 1.6 };
                cb.set_rect(x0 + inset + (full - inset - room) * 0.5, y + row * 0.5, full - inset - room, row);
                self.shown[i] = true;
                self.tree.push((y + row * 0.5, row * 0.5, TreeRow::Check(i)));
                y += row;
                if self.layer_open != Some(*l) {
                    continue;
                }
                // The layer's settings under it, a step further in; the open field's sliders under the field.
                let sx = x0 + inset + indent;
                let sw = full - inset - indent;
                for item in settings_of(*l) {
                    match item {
                        // A row of the layer's own that is a checkbox (Auto interval under Contours).
                        TreeRow::Check(_) => {
                            let Some(k) = self.checks.iter().position(|(c, _)| *c == Layer::ContourAuto) else { continue };
                            let cb = &mut self.checks[k].1;
                            cb.set_font_size(self.font);
                            cb.set_rect(sx + sw * 0.5, y + row * 0.5, sw, row);
                            self.shown[k] = true;
                            self.tree.push((y + row * 0.5, row * 0.5, TreeRow::Check(k)));
                            y += row;
                        }
                        TreeRow::Interval => {
                            self.interval.set_rect(sx + sw * 0.5, y + slider_row * 0.72, sw, self.font * 1.1);
                            self.tree.push((y + slider_row * 0.5, slider_row * 0.5, item));
                            y += slider_row;
                        }
                        TreeRow::TrackNow | TreeRow::TrackColour => {
                            self.tree.push((y + setting * 0.5, setting * 0.5, item));
                            y += setting;
                        }
                        TreeRow::MarkerStyle => {
                            self.marker_choice.set_font_size(self.font * 0.8);
                            self.marker_choice.set_rect(sx, y + row * 0.15, sw, row * 0.7);
                            self.tree.push((y + row * 0.5, row * 0.5, item));
                            y += row;
                        }
                        TreeRow::Field(f) => {
                            self.tree.push((y + setting * 0.5, setting * 0.5, item));
                            y += setting;
                            if self.field_open == Some(f) {
                                for (k, sl) in self.sliders.iter_mut().enumerate() {
                                    sl.set_rect(sx + sw * 0.5, y + slider_row * 0.72, sw, self.font * 1.1);
                                    self.tree.push((y + slider_row * 0.5, slider_row * 0.5, TreeRow::Slider(k)));
                                    y += slider_row;
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        y += row * 0.5;
        for (i, (l, cb)) in self.checks.iter_mut().enumerate() {
            if GROUPS.iter().any(|(_, ls)| ls.contains(l)) || nested(*l) || !pages {
                if !self.shown[i] {
                    cb.set_rect(-10_000.0, -10_000.0, 1.0, 1.0);
                }
                continue;
            }
            cb.set_font_size(self.font);
            cb.set_rect(x0 + full * 0.5, y + row * 0.5, full, row);
            self.shown[i] = true;
            y += row;
        }
        let last = y;
        // How far the list runs past the footer, from where it would sit unscrolled.
        self.layers_extent = (last + scroll + row * 0.5 - footer_top).max(0.0);
        if self.layers_scroll > self.layers_extent {
            self.layers_scroll = self.layers_extent;
        }
    }

    /// Whether a point on the Layers page is on a row the list shows (inside the band it scrolls in).
    fn in_band(&self, y: f32) -> bool {
        y >= self.layers_band.0 && y < self.layers_band.1
    }

    /// A press released where it started on the Layers page: the row under it opens or flips. True when something the host applies changed.
    fn activate_layers_row(&mut self, x: f32, y: f32, mask: &mut LayerMask, ctl: &mut Controls) -> bool {
        if !self.in_band(y) {
            return false;
        }
        let (tx, ty, tr) = self.theme_row;
        if (y - ty).abs() <= tr && x >= tx && x < self.panel_w {
            self.stack.push(Page::Themes);
            self.dirty = true;
            return false;
        }
        let under = self.tree.iter().find(|&&(cy, hh, _)| (y - cy).abs() <= hh).map(|&(_, _, r)| r);
        match under {
            Some(TreeRow::Group(gi)) if x >= tx && x < self.panel_w => {
                self.group_open[gi] = !self.group_open[gi];
                self.dirty = true;
                return false;
            }
            // A layer row's right end opens and closes its settings.
            Some(TreeRow::Check(i)) if x >= self.panel_w - self.font * 2.4 && !settings_of(self.checks[i].0).is_empty() => {
                let l = self.checks[i].0;
                self.layer_open = if self.layer_open == Some(l) { None } else { Some(l) };
                self.field_open = None;
                self.dirty = true;
                return false;
            }
            // A field opens its sliders in place, the one field at a time; again closes them.
            Some(TreeRow::Field(f)) => {
                if self.field_open == Some(f) {
                    self.field_open = None;
                } else if let Some(t) = &self.theme_now {
                    self.field_vals = t.get(f);
                    self.sliders = (0..field_sliders(f)).map(|k| Slider::new(&mut self.hits, 0.0, 0.0, 10.0, 10.0, Self::slider_pos(f, k, self.field_vals[k]))).collect();
                    self.field_open = Some(f);
                }
                self.held = None;
                self.dirty = true;
                return false;
            }
            Some(TreeRow::Interval | TreeRow::Slider(_) | TreeRow::TextSize) => return false,
            // The recording's numbers: the tracks page, where they are in full.
            Some(TreeRow::TrackNow) => {
                self.stack.push(Page::Tracks);
                self.dirty = true;
                return false;
            }
            // The track's colour: its page, the pen's sliders on the track's colour.
            Some(TreeRow::TrackColour) => {
                self.colour_of_track = true;
                let rgba = ctl.track_rgba;
                self.open_pen(rgba);
                return false;
            }
            // A style picked: the controls changed, for the host to apply.
            Some(TreeRow::MarkerStyle) => {
                self.dirty = true;
                if self.marker_choice.click_at(x, y) {
                    ctl.marker_style = self.marker_choice.selected() as u8;
                    ctl.marker_on = true;
                    return true;
                }
                return false;
            }
            _ => {}
        }
        for (i, (l, cb)) in self.checks.iter_mut().enumerate() {
            if !self.shown[i] {
                continue;
            }
            if cb.bbox().contains(x, y) {
                if *l == Layer::Areas {
                    self.stack.push(Page::Areas);
                    self.dirty = true;
                    return false;
                }
                if *l == Layer::Tracks {
                    self.stack.push(Page::Tracks);
                    self.dirty = true;
                    return false;
                }
                if *l == Layer::Updates {
                    self.stack.push(Page::Updates);
                    self.update_acts.push(UpdateAct::Check);
                    self.dirty = true;
                    return false;
                }
                // A row a dominating layer has greyed takes the tap but changes nothing.
                if inert(mask, ctl, *l) {
                    return false;
                }
                let v = !get(mask, ctl, *l);
                set(mask, ctl, *l, v);
                cb.set_checked(get(mask, ctl, *l));
                self.dirty = true;
                return true;
            }
        }
        false
    }

    /// A tap at screen (x, y): true if the panel took it. The orb toggles the panel; a row flips its layer in `mask`.
    pub fn tap(&mut self, x: f32, y: f32, w: usize, h: usize, mask: &mut LayerMask, ctl: &mut Controls, _themes: &[Theme]) -> bool {
        self.layout(w, h);
        if self.is_bare() {
            return false;
        }
        // On ferros the circle answers first (circle.rs); a page's body falls through to the page.
        if self.round_on() {
            if let Some(taken) = self.tap_round(x, y, ctl) {
                return taken;
            }
            // A page's body acts when the finger lifts without having moved ([`Self::release`]); what a press must take at once (a slider's drag, the lists that wait for the lift themselves) takes it now.
            let at_once = match self.page() {
                Page::Layers | Page::Edit | Page::Field(_) => true,
                Page::Device => self.on_cache_slider(x, y),
                Page::Area(_) => self.sliders.first().is_some_and(|sl| {
                    let b = sl.bbox();
                    y >= b.y - b.h * 0.5 && y <= b.y + b.h * 1.5 && x >= b.x - self.font && x <= b.x + b.w + self.font
                }),
                _ => false,
            };
            if !at_once && !self.replaying {
                self.round.deferred = Some((x, y));
                return true;
            }
        }
        let inside = |r: (f32, f32, f32, f32)| x >= r.0 && x <= r.0 + r.2 && y >= r.1 && y <= r.1 + r.3;
        // The toolbox's list takes the next tap: a row picks, anywhere else only closes it.
        if self.toolbox_open {
            self.toolbox_open = false;
            self.dirty = true;
            if let Some(pick) = self.toolbox.index_at(x, y).and_then(|i| self.tool_rows.get(i).copied()) {
                self.pick(pick, ctl);
            }
            return true;
        }
        if self.tool_btn.is_some_and(inside) {
            self.toolbox_open = true;
            self.dirty = true;
            return true;
        }
        if let Some((_, what)) = self.copy_btns.iter().find(|(r, _)| inside((r.0 - self.font * 0.3, r.1 - self.font * 0.3, r.2 + self.font * 0.6, r.3 + self.font * 0.6))) {
            self.copied = Some(what.clone());
            return true;
        }
        if self.notice_btn.is_some_and(|r| inside(r)) {
            self.notice_tapped = true;
            return true;
        }
        if let Some((cx, cy, cr)) = self.strip_close {
            if (x - cx).powi(2) + (y - cy).powi(2) <= (cr * 1.4).powi(2) {
                self.clear_measure = true;
                self.dirty = true;
                return true;
            }
        }
        if let Some(&(_, b)) = self.route_pills.iter().find(|(r, _)| inside(*r)) {
            if b == 4 {
                self.swap = true;
            }
            self.dirty = true;
            return true;
        }
        if self.card_top.is_some() && self.travel.click_at(x, y) {
            if let Some(i) = self.travel.take_change() {
                ctl.travel = i as u8 + 1;
            }
            self.dirty = true;
            return true;
        }
        if self.card_top.is_some_and(|t| y >= t) && !self.open {
            return true;
        }
        if let Some((bx, by, br)) = self.locate_btn {
            if (x - bx).powi(2) + (y - by).powi(2) <= (br * 1.3).powi(2) {
                ctl.locate = true;
                return true;
            }
        }
        let (gx, gy, r) = self.gear;
        if (x - gx).powi(2) + (y - gy).powi(2) <= (r * 1.3).powi(2) {
            self.open = !self.open;
            self.dirty = true;
            return true;
        }
        if !self.open {
            return false;
        }
        if x >= self.panel_w {
            return false;
        }
        match self.page() {
            Page::Themes => {
                // The title goes back, the button opens the editor, a row of the list is the theme.
                if self.theme_rows.first().is_some_and(|&(cy, hh)| (y - cy).abs() <= hh) {
                    self.pop();
                } else if self.theme_rows.get(1).is_some_and(|&(cy, hh)| (y - cy).abs() <= hh) {
                    self.stack.push(Page::Edit);
                    self.edit_scroll = 0.0;
                } else if self.theme_list.click_at(x, y) {
                    if let Some(i) = self.theme_list.take_click() {
                        ctl.theme = i;
                    }
                }
                self.dirty = true;
                return true;
            }
            Page::Edit => {
                // The row opens on release, so a drag scrolls the list instead.
                let under = self.edit_rows.iter().find(|&&(cy, hh, _)| (y - cy).abs() <= hh).map(|&(_, _, r)| r);
                self.press = Some((x, y, under, false));
                return true;
            }
            Page::Field(f) => {
                if self.on_title(y) {
                    self.pop();
                    return true;
                }
                for (i, sl) in self.sliders.iter_mut().enumerate() {
                    let b = sl.bbox();
                    if y >= b.y - b.h * 0.5 && y <= b.y + b.h * 1.5 && x >= b.x - self.font && x <= b.x + b.w + self.font {
                        sl.set_value_from_x(x);
                        self.held = Some(i);
                        self.field_vals[i] = Self::slider_val(f, i, sl.value());
                        self.edits.push(ThemeEdit::Set(f, self.field_vals));
                        self.dirty = true;
                        return true;
                    }
                }
                return true;
            }
            Page::Updates => {
                let rows = self.update_rows.clone();
                for (cy, hh, row) in rows {
                    if (y - cy).abs() <= hh {
                        match row {
                            UpdateRow::Back => self.pop(),
                            UpdateRow::Get(i) => {
                                if self.updates.channels[i].2 {
                                    self.update_acts.push(UpdateAct::Get(i));
                                }
                            }
                            UpdateRow::Auto => {
                                self.updates.auto = !self.updates.auto;
                                self.update_acts.push(UpdateAct::Auto(self.updates.auto));
                            }
                        }
                        self.dirty = true;
                        return true;
                    }
                }
                return true;
            }
            Page::Search => {
                if self.on_title(y) {
                    self.pop();
                    ctl.search = false;
                    self.dirty = true;
                    return true;
                }
                if let Some(&(_, a)) = self.search_acts.iter().find(|(r, _)| inside(*r)) {
                    if let Some(f) = self.picked.and_then(|i| self.found.get(i)) {
                        let at = (f.lat, f.lon);
                        self.search_act = Some(match a {
                            0 => SearchAct::Go(at.0, at.1),
                            1 => SearchAct::From(at.0, at.1),
                            _ => SearchAct::To(at.0, at.1),
                        });
                        // Going or routing leaves the search for the map and the route's card.
                        ctl.search = false;
                        ctl.route = if a == 0 { 2 } else { 1 };
                        if ctl.travel == 0 {
                            ctl.travel = 1;
                        }
                        self.pop();
                        self.open = false;
                    }
                    self.dirty = true;
                    return true;
                }
                if self.picked.is_none() && self.search_list.click_at(x, y) {
                    if let Some(i) = self.search_list.take_click() {
                        self.picked = Some(i);
                        if let Some(f) = self.found.get(i) {
                            self.search_act = Some(SearchAct::Show(f.lat, f.lon));
                        }
                    }
                    self.dirty = true;
                    return true;
                }
                if self.search_field.is_some_and(inside) {
                    self.picked = None;
                    self.dirty = true;
                }
                return true;
            }
            Page::Areas => {
                let rows = self.area_rows.clone();
                for (cy, hh, row) in rows {
                    if (y - cy).abs() <= hh {
                        match row {
                            AreaRow::Back => self.pop(),
                            AreaRow::Save => {
                                if self.areas.has_selection {
                                    self.area_acts.push(AreaAct::Save);
                                }
                            }
                            _ => {}
                        }
                        self.dirty = true;
                        return true;
                    }
                }
                // A row of the list opens the area's page.
                if self.area_list.click_at(x, y) {
                    if let Some(i) = self.area_list.take_click() {
                        let depth = self.areas.areas.get(i).map_or(AREA_MAX_DEPTH, |a| a.depth);
                        self.stack.push(Page::Area(i));
                        self.open_area_slider(depth);
                        self.dirty = true;
                    }
                }
                return true;
            }
            Page::Tracks => {
                if self.track_rows.iter().any(|&(cy, hh, r)| r == TrackRow::Back && (y - cy).abs() <= hh) {
                    self.pop();
                    self.dirty = true;
                    return true;
                }
                if self.track_rows.iter().any(|&(cy, hh, r)| r == TrackRow::Hide && (y - cy).abs() <= hh) {
                    self.track_acts.push(TrackAct::Hide);
                    self.dirty = true;
                    return true;
                }
                // A row of the list opens the track's page.
                if self.track_list.click_at(x, y) {
                    if let Some(i) = self.track_list.take_click() {
                        self.stack.push(Page::Track(i));
                        self.dirty = true;
                    }
                }
                return true;
            }
            Page::Track(i) => {
                let rows = self.track_rows.clone();
                for (cy, hh, row) in rows {
                    if (y - cy).abs() <= hh {
                        match row {
                            TrackRow::Back => self.pop(),
                            // Shown: the map, the panel out of the way.
                            TrackRow::Show => {
                                self.track_acts.push(TrackAct::Show(i));
                                self.open = false;
                            }
                            TrackRow::Hide => self.track_acts.push(TrackAct::Hide),
                            TrackRow::Delete => {
                                self.track_acts.push(TrackAct::Delete(i));
                                self.pop();
                            }
                        }
                        self.dirty = true;
                        return true;
                    }
                }
                return true;
            }
            Page::Area(i) => {
                if let Some(sl) = self.sliders.first_mut() {
                    let b = sl.bbox();
                    if y >= b.y - b.h * 0.5 && y <= b.y + b.h * 1.5 && x >= b.x - self.font && x <= b.x + b.w + self.font {
                        sl.set_value_from_x(x);
                        self.held = Some(0);
                        let d = Self::depth_of(sl.value());
                        self.field_vals[0] = d as f32;
                        self.area_acts.push(AreaAct::SetDepth(i, d));
                        self.dirty = true;
                        return true;
                    }
                }
                let rows = self.area_rows.clone();
                for (cy, hh, row) in rows {
                    if (y - cy).abs() <= hh {
                        match row {
                            AreaRow::Back => self.pop(),
                            AreaRow::Download => self.area_acts.push(AreaAct::Download(i)),
                            AreaRow::Cancel => self.area_acts.push(AreaAct::Cancel(i)),
                            AreaRow::Refresh => self.area_acts.push(AreaAct::Refresh(i)),
                            AreaRow::Share => self.area_acts.push(AreaAct::Share(i)),
                            AreaRow::Show => self.area_acts.push(AreaAct::Show(i)),
                            AreaRow::Delete => {
                                self.area_acts.push(AreaAct::Delete(i));
                                self.pop();
                            }
                            _ => {}
                        }
                        self.dirty = true;
                        return true;
                    }
                }
                return true;
            }
            Page::Pen => {
                if self.on_title(y) {
                    self.pop();
                    return true;
                }
                for (i, sl) in self.sliders.iter_mut().enumerate() {
                    let b = sl.bbox();
                    if y >= b.y - b.h * 0.5 && y <= b.y + b.h * 1.5 && x >= b.x - self.font && x <= b.x + b.w + self.font {
                        sl.set_value_from_x(x);
                        self.held = Some(i);
                        self.field_vals[i] = (sl.value() * 255.0).round();
                        if self.colour_of_track {
                            ctl.track_rgba[i] = self.field_vals[i] as u8;
                        } else {
                            ctl.pen_rgba[i] = self.field_vals[i] as u8;
                        }
                        self.dirty = true;
                        return true;
                    }
                }
                return true;
            }
            Page::Here => return true,
            Page::Device => {
                self.slider_press(x, y, ctl);
                return true;
            }
            Page::Layers => {}
        }
        // An inline slider takes the press at once, as the footer's does: a field's, or the contour interval's.
        if self.in_band(y) && self.page() == Page::Layers {
            let grab = |b: fluor::region::Region| y >= b.y - b.h * 0.5 && y <= b.y + b.h * 1.5 && x >= b.x - self.font && x <= b.x + b.w + self.font;
            if let Some(f) = self.field_open {
                if let Some(k) = self.sliders.iter().position(|sl| grab(sl.bbox())) {
                    let sl = &mut self.sliders[k];
                    sl.set_value_from_x(x);
                    self.field_vals[k] = Self::slider_val(f, k, sl.value());
                    self.edits.push(ThemeEdit::Set(f, self.field_vals));
                    self.held = Some(k);
                    self.dirty = true;
                    return true;
                }
            }
            if self.group_open[DISPLAY_GROUP] && self.tree.iter().any(|t| t.2 == TreeRow::TextSize) && grab(self.text_slider.bbox()) {
                self.text_slider.set_value_from_x(x);
                self.text_pending = Some(text_at(self.text_slider.value()));
                self.dirty = true;
                return true;
            }
            if self.layer_open == Some(Layer::Contours) && grab(self.interval.bbox()) {
                self.interval.set_value_from_x(x);
                ctl.contour_auto = false;
                ctl.contour_interval = interval_at(self.interval.value());
                self.interval_held = true;
                self.dirty = true;
                return true;
            }
        }
        // The list takes a press and acts on its release, so a drag scrolls it instead; the footer's slider acts at once.
        if self.in_band(y) {
            self.layers_press = Some((x, y, false));
            return true;
        }
        let _ = mask;
        if self.slider_press(x, y, ctl) {
            return true;
        }
        // Anywhere else on the column is the panel's, not the map's.
        x < self.panel_w
    }

    /// Paint for a `w × h` screen: the orb always (the app orb, or the light as a ball when `orb` gives one) with the app's name, unless the host draws its own; the column when open. Returns the buffer in fluor's pixel convention.
    #[allow(clippy::too_many_arguments)]
    pub fn paint(&mut self, w: usize, h: usize, mask: LayerMask, ctl: Controls, r: &Readouts, measure: Option<&MeasureView>, themes: &[Theme], areas: &AreasView, orb: Option<&dyn Fn(usize) -> Option<Vec<[u8; 4]>>>) -> &[u32] {
        // A released turn of the circle's pages snaps a step a frame.
        if self.round_on() {
            self.step_turn(w);
        }
        self.layout(w, h);
        // Font packs (Nick 2026-10-16): what arrived loaded and painted; what the last paint's text lacked asked for.
        if let Some(f) = self.fonts.clone() {
            if fonts::load_into(&mut self.text, &f, &mut self.font_cursor) {
                self.dirty = true;
            }
            fonts::ask(&mut self.text, &f, &mut self.font_cursor);
        }
        if self.areas != *areas {
            self.areas = areas.clone();
            self.dirty = true;
        }
        // An area gone from under its page: back to the list.
        if let Page::Area(i) = self.page() {
            if i >= self.areas.areas.len() {
                self.pop();
            }
        }
        // Only what the last paint drew is cleared, when it named it at this size: the whole buffer is 16 MiB at 1344 x 2992, and clearing it was a quarter of a paint (2026-12-22, a profile of the closed circle).
        match self.painted.take() {
            Some((pw, ph, boxes)) if (pw, ph) == (w, h) && self.buf.len() == w * h => {
                for b in boxes {
                    for y in b.y0..b.y1 {
                        self.buf[y * w + b.x0..y * w + b.x1].fill(0);
                    }
                }
            }
            _ => {
                self.buf.clear();
                self.buf.resize(w * h, 0);
            }
        }
        if w == 0 || h == 0 {
            return &self.buf;
        }
        // The map alone: the buffer is clear, and nothing was drawn to sum or to clear next time.
        if self.is_bare() {
            self.painted = Some((w, h, Vec::new()));
            return &self.buf;
        }
        let font = self.font;
        let gr = self.gear.2;
        // The orb where the settings live, with the app's name beside it; a host that draws its own orb (a desktop's chrome) draws both there instead. On ferros the circle paints the screen its own way (circle.rs).
        if self.host_orb.is_none() {
            if self.safe.is_some() {
                return self.paint_round(mask, ctl, r, measure, themes, areas, orb);
            }
            self.paint_orb(orb, true);
        }
        let (page, rail) = (self.page(), self.rail_w());
        let floor = self.safe_floor(0.0, w as f32);
        let mut damage = Damage::new();
        // The buffer is taken while the page paints into it, so the painting can call methods of the panel; it goes back before every return.
        let mut buf = std::mem::take(&mut self.buf);
        let mut canvas = Canvas::new(&mut buf, w, h, &mut damage);
        self.strip_close = None;
        self.copy_btns.clear();
        self.pills.begin();
        self.notice_btn = None;
        // The loading ring round the orb, in front of what the column draws.
        self.paint_loading(&mut canvas);
        if let Some((words, button)) = self.notice.clone() {
            // Along the top, level with the orb, right of it: the words, then the button lit beside them.
            let (gx, gy, gr) = self.gear;
            let x0 = gx + gr + font * 5.5;
            let words_box = self.pills.draw_fit(&mut canvas, &mut self.text, x0, gy, &words, false, font * 0.8, None);
            self.notice_btn = Some(self.pills.draw_fit(&mut canvas, &mut self.text, words_box.0 + words_box.2 + font * 0.5, gy, &button, true, font * 0.8, None));
        }
        self.route_pills.clear();
        self.search_rows.clear();
        self.search_acts.clear();
        self.search_field = None;
        self.card_top = None;
        // The bottom row (the strip, the card, the buttons, the scale) stands on the frame's bottom, or on ferros on the safe circle's edge over the full width, clear of the helm's Back and Deck in the corners.
        let mut bottom = floor;
        let floor_h = bottom as usize;
        if let Some(m) = measure {
            if m.route {
                // The way of travel and, for directions, the swap: above the card's lines, so painted before its background.
                let top = bottom - Self::strip_band(&mut self.text, w, font, m) + font * 0.3;
                let (pw, ph) = (font * 3.4, font * 1.25);
                self.travel.set_font_size(font * 0.8);
                self.travel.set_selected(ctl.travel.max(1) as usize - 1);
                self.travel.set_rect(font, top, pw * 3.0 + font * 0.7, ph);
                self.travel.render_content_into(&mut canvas, &mut self.text, None, None);
                let px = font + pw * 3.0 + font * 0.9;
                if ctl.route == 1 {
                    let r = (px + font * 0.4, top, pw, ph);
                    self.pills.draw(&mut canvas, &mut self.text, r, "Swap", false, font * 0.8, None);
                    self.route_pills.push((r, 4));
                }
            }
            self.strip_close = Some(Self::paint_strip(&mut canvas, &mut self.text, &mut self.pills, w, floor_h, font, m, &mut self.copy_btns));
            bottom -= Self::strip_band(&mut self.text, w, font, m);
            self.card_top = Some(bottom);
        }
        // The locate button, bottom right above any strip; dim without a fix.
        let br = gr * 0.8;
        let (bx, by) = (w as f32 - br - font * 0.6, bottom - br - font * 0.6);
        Self::paint_locate(&mut canvas, bx, by, br, r.has_fix);
        self.locate_btn = Some((bx, by, br));
        // The toolbox, left of the locate button: the tool on, and its list above when open.
        let (tw, th) = (font * 5.2, font * 1.5);
        let btn = (bx - br - font * 0.5 - tw, by - th * 0.5, tw, th);
        self.tool_btn = Some(btn);
        self.tool_rows.clear();
        let current = Pick::current(&ctl);
        if self.toolbox_open {
            // The tools, one in force, down a column above the button.
            let rows = Pick::list(&ctl);
            let words: Vec<&str> = rows.iter().map(|p| p.word()).collect();
            if self.toolbox.labels() != words {
                self.toolbox.set_labels(&mut self.hits, &words);
            }
            self.toolbox.set_font_size(font * 0.8);
            self.toolbox.set_selected(rows.iter().position(|&p| p == current).unwrap_or(0));
            let (rw, rh, gap) = (font * 7.0, font * 1.45, font * 0.35);
            let n = rows.len() as f32;
            let th = rh * n + gap * (n - 1.0);
            self.toolbox.set_rect(btn.0 + btn.2 - rw, btn.1 - font * 0.2 - th, rw, th);
            self.toolbox.render_content_into(&mut canvas, &mut self.text, None, None);
            self.tool_rows = rows;
        }
        self.pills.draw(&mut canvas, &mut self.text, btn, current.word(), current != Pick::Info, font * 0.8, None);
        if !self.open {
            // The scale bar, bottom left; the open panel shows the scale itself.
            Self::paint_scale(&mut canvas, &mut self.text, font, font * 0.8, bottom - font * 0.8, r.m_per_px, (w as f32 * 0.3).min(font * 10.0), r.contour_major_m);
            drop(canvas);
            self.buf = buf;
            return &self.buf;
        }
        if page != Page::Layers {
            // Top first: the content page, then the column's background.
            let cw = self.panel_w - rail;
            let current = themes.get(ctl.theme);
            match page {
                Page::Themes => self.theme_rows = Self::paint_themes(&mut canvas, &mut self.text, &mut self.pills, &mut self.theme_list, font, rail, cw, self.gear, themes, ctl.theme, true, None),
                Page::Edit => {
                    if let Some(t) = current {
                        let (rows, extent) = Self::paint_edit(&mut canvas, &mut self.text, font, rail, cw, self.gear, h, t, self.edit_scroll);
                        self.edit_rows = rows;
                        self.edit_extent = extent;
                    }
                }
                Page::Field(f) => Self::paint_field(&mut canvas, &mut self.text, font, rail, cw, self.gear, f, &mut self.sliders, self.field_vals, current),
                Page::Pen => Self::paint_pen(&mut canvas, &mut self.text, font, rail, cw, self.gear, &mut self.sliders, self.field_vals, if self.colour_of_track { "Track colour" } else { "Pen colour" }),
                Page::Areas => self.area_rows = Self::paint_areas(&mut canvas, &mut self.text, &mut self.pills, &mut self.area_list, font, rail, cw, self.gear, &self.areas, true, None),
                Page::Tracks => self.track_rows = Self::paint_tracks(&mut canvas, &mut self.text, &mut self.track_list, font, rail, cw, self.gear, &self.tracks, ctl.record, true, None),
                Page::Track(i) => self.track_rows = Self::paint_track(&mut canvas, &mut self.text, &mut self.pills, font, rail, cw, self.gear, &self.tracks, i),
                Page::Updates => self.update_rows = Self::paint_updates(&mut canvas, &mut self.text, &mut self.pills, &mut self.auto_check, font, rail, cw, self.gear, &self.updates, true),
                Page::Search => {
                    // The field: a fluor textbox, focused, holding the query as typed.
                    let (fx, fy, fw, fh) = (rail + font * 0.9, self.gear.1 + self.gear.2 + font * 0.9 + font * 1.6 * 1.3, cw - font * 1.8, font * 1.7);
                    let hits = &mut self.hits;
                    let tb = self.search_box.get_or_insert_with(|| Textbox::new(hits, fx + fw * 0.5, fy + fh * 0.5, fw, fh, font));
                    tb.set_rect(fx + fw * 0.5, fy + fh * 0.5, fw, fh);
                    tb.set_font_size(font, &mut self.text);
                    if tb.chars.iter().collect::<String>() != self.query {
                        tb.set_text(&self.query, &mut self.text);
                    }
                    tb.set_focused(true);
                    let card = Self::paint_search_page(&mut canvas, &mut self.text, &mut self.pills, &mut self.search_list, tb, font, rail, cw, floor as usize, self.gear, &self.found, self.picked, self.search_pending, self.query.trim().is_empty(), true);
                    self.search_field = Some(card.field);
                    self.search_rows = card.rows;
                    self.search_acts = card.acts;
                }
                Page::Area(i) => self.area_rows = Self::paint_area(&mut canvas, &mut self.text, &mut self.pills, font, rail, cw, self.gear, &self.areas, i, &mut self.sliders, self.field_vals[0] as u8),
                Page::Here | Page::Device | Page::Layers => {}
            }
            paint::fill_rect(&mut canvas, 0, 0, self.panel_w as isize, h as isize, hue::panel_bg(), None, None);
            drop(canvas);
            self.buf = buf;
            return &self.buf;
        }
        self.paint_layers(&mut canvas, mask, ctl, r, themes, true);
        drop(canvas);
        self.buf = buf;
        &self.buf
    }

    /// The readouts (where the view is, three ways with copy buttons, its elevation, the GPS's height, the headings, the scale, the frame) down from `y0` between `x` and `right`; the bottom of the last line. The desktop column's footer, and on ferros the Here page.
    fn paint_readouts(&mut self, canvas: &mut Canvas, x: f32, right: f32, y0: f32, r: &Readouts) -> f32 {
        let (h, font) = (self.h, self.font);
        let mut y = y0;
        let small = TextStyle::new(font * 0.82, hue::readout());
        let dim = TextStyle::new(font * 0.72, hue::readout_dim());
        let rows: [(&str, String); 7] = [
            ("position", format!("{:.5}  {:.5}", r.lat, r.lon)),
            ("elevation", r.elev.map_or("\u{2014}".into(), |e| format!("{} m", e.round() as i64))),
            ("GPS height", r.gps_height.map_or("\u{2014}".into(), |(h, v)| match v {
                Some(v) => format!("{} m  \u{b1}{}", h.round() as i64, v.round() as i64),
                None => format!("{} m", h.round() as i64),
            })),
            ("heading", format!("{:+}\u{b0}", r.heading_deg.round() as i64)),
            ("phone", r.phone_heading.map_or("\u{2014}".into(), |h| format!("{}\u{b0}", h.round() as i64))),
            ("scale", format!("{:.2} m/px", r.m_per_px)),
            ("frame", format!("{:.1} ms  \u{b7}  {} cells", r.frame_ms, r.resident)),
        ];
        let line = font * 1.15;
        for (k, (label, value)) in rows.iter().enumerate() {
            if y > h as f32 {
                break;
            }
            if k == 0 {
                // The place: its label with a copy button, the degrees under it; then the same in degrees, minutes and seconds (Nick 2026-10-26). The copies: the degrees signed and plain, the rest as shown.
                let dms = dms_text(r.lat, r.lon);
                for (label, shown, what) in [("position", value.clone(), format!("{:.6}, {:.6}", r.lat, r.lon)), ("d\u{b0} m\u{2032} s\u{2033}", dms.clone(), dms)] {
                    let lw = self.text.draw_text_left(canvas, label, x, y, &dim, None, None);
                    Self::paint_copy(canvas, &mut self.text, &mut self.pills, &mut self.copy_btns, x + lw + font * 0.4, y, font * 0.85, what);
                    y += font * 0.95;
                    self.text.draw_text_right(canvas, &shown, right, y, &small, None, None);
                    y += line;
                }
                continue;
            }
            self.text.draw_text_left(canvas, label, x, y, &dim, None, None);
            self.text.draw_text_right(canvas, value, right, y, &small, None, None);
            y += line;
        }
        // The world code is seven words: under its label, wrapped to the column so none is cut.
        let words = vsf::types::WorldCoord::from_lat_lon(r.lat, r.lon).to_words();
        let max_w = right - x;
        let mut world_lines: Vec<String> = Vec::new();
        for word in words.split_whitespace() {
            match world_lines.last_mut() {
                Some(l) if self.text.measure_text(&format!("{l} {word}"), &small) <= max_w => {
                    l.push(' ');
                    l.push_str(word);
                }
                _ => world_lines.push(word.to_string()),
            }
        }
        let lw = self.text.draw_text_left(canvas, "world", x, y, &dim, None, None);
        Self::paint_copy(canvas, &mut self.text, &mut self.pills, &mut self.copy_btns, x + lw + font * 0.4, y, font * 0.85, words.clone());
        y += font * 0.9;
        for l in &world_lines {
            if y > h as f32 {
                break;
            }
            self.text.draw_text_left(canvas, l, x, y, &small, None, None);
            y += font * 1.05;
        }
        y
    }

    /// The Layers page's list as [`Self::layout_layers`] laid it out, clipped to its band; with `column` the desktop column's theme row, footer (the cache slider and the readouts) and ground.
    fn paint_layers(&mut self, canvas: &mut Canvas, mask: LayerMask, ctl: Controls, r: &Readouts, themes: &[Theme], column: bool) {
        let (h, font) = (self.h, self.font);
        // Topmost first: the footer (its slider and readouts, then its own background), then the list clipped to its band, then the column's background.
        let (band_top, footer_top) = self.layers_band;
        if column {
            self.cache_max = r.cache_max;
            Self::paint_slider(canvas, &mut self.text, font, self.slider, &ctl, r);
            let y = self.slider.1 + font * 1.4;
            self.paint_readouts(canvas, font * 0.9, self.panel_w - font * 0.9, y, r);
            // The footer's own ground and a hairline along its top, so it reads apart from the list.
            paint::fill_rect(canvas, 0, footer_top as isize, self.panel_w as isize, 1.max((font / 24.0) as isize), hue::readout_dim(), None, None);
            paint::fill_rect(canvas, 0, footer_top as isize, self.panel_w as isize, (h as f32 - footer_top) as isize, hue::footer_bg(), None, None);
        }
        let clip = Some(paint::Clip::new(0, band_top.max(0.0) as usize, self.panel_w as usize, footer_top.max(0.0) as usize));
        // Where the list runs past the footer, a thin bar at the column's edge shows where in it the view is.
        if self.layers_extent > 0.0 {
            let span = footer_top - band_top;
            let len = span * span / (span + self.layers_extent);
            let at = band_top + (span - len) * (self.layers_scroll / self.layers_extent);
            paint::fill_rect(canvas, (self.panel_w - font * 0.25) as isize, at as isize, (font * 0.12).max(2.0) as isize, len as isize, hue::readout_dim(), None, None);
        }
        // The theme row: the current theme's name and a chevron.
        let (tx, ty, _) = self.theme_row;
        if column {
            let current = themes.get(ctl.theme).map_or("Trail", |t| t.name.as_str());
            self.text.draw_text_left(canvas, &format!("Theme   {current}  \u{203a}"), tx, ty, &TextStyle::new(font, hue::text()), clip, None);
        }
        self.theme_now = themes.get(ctl.theme).cloned();
        let row_ink = TextStyle::new(font * 0.9, hue::text());
        let dim = TextStyle::new(font * 0.72, hue::readout_dim());
        let small = TextStyle::new(font * 0.8, hue::readout());
        for &(cy, hh, kind) in &self.tree {
            if cy + hh < band_top || cy - hh > footer_top {
                continue;
            }
            let indent = font * 1.2;
            let col = |l: Layer| -> f32 { tx + if nested(l) { indent * 2.0 } else { indent } + indent };
            match kind {
                // A layer with settings: its marker at the row's right, open or folded.
                TreeRow::Check(i) => {
                    if !settings_of(self.checks[i].0).is_empty() {
                        let m = if self.layer_open == Some(self.checks[i].0) { "\u{25be}" } else { "\u{2026}" };
                        self.text.draw_text_left(canvas, m, self.panel_w - font * 1.6, cy, &row_ink, clip, None);
                    }
                }
                TreeRow::Field(f) => {
                    let x = self.layer_open.map_or(tx, col);
                    let vals = self.theme_now.as_ref().map_or([0.0; 4], |t| t.get(f));
                    let open = self.field_open == Some(f);
                    self.text.draw_text_left(canvas, &format!("{}  {}", if open { "\u{25be}" } else { "\u{25b8}" }, f.name()), x, cy, &row_ink, clip, None);
                    if let Some(c) = field_swatch(f, vals) {
                        let s = font * 0.9;
                        paint::fill_rect(canvas, (self.panel_w - font * 2.2) as isize, (cy - s * 0.5) as isize, (font * 1.4) as isize, s as isize, c, clip, None);
                    }
                }
                TreeRow::Interval => {
                    let x = self.layer_open.map_or(tx, col);
                    let auto = if ctl.contour_auto { "  (auto)" } else { "" };
                    let m = ctl.contour_interval;
                    let v = interval_text(m);
                    self.text.draw_text_left(canvas, "Interval", x, cy - font * 0.55, &dim, clip, None);
                    self.text.draw_text_left(canvas, &format!("{v}{auto}"), x + font * 4.5, cy - font * 0.55, &small, clip, None);
                    if !self.interval_held {
                        self.interval.set_value(interval_pos(m));
                    }
                    // Sliders take no clip: one only part in the band is left out.
                    if cy - hh >= band_top && cy + hh <= footer_top {
                        self.interval.render_content_into(canvas, None, HIT_NONE);
                    }
                }
                TreeRow::TextSize => {
                    let shown = self.text_pending.unwrap_or(self.ru);
                    self.text.draw_text_left(canvas, "Interface size", tx, cy - font * 0.55, &dim, clip, None);
                    self.text.draw_text_left(canvas, &format!("{}%", (shown * 100.0).round() as i64), tx + font * 4.5, cy - font * 0.55, &small, clip, None);
                    if self.text_pending.is_none() {
                        self.text_slider.set_value(text_pos(self.ru));
                    }
                    if cy - hh >= band_top && cy + hh <= footer_top {
                        self.text_slider.render_content_into(canvas, None, HIT_NONE);
                    }
                }
                TreeRow::Slider(k) => {
                    if let (Some(f), Some(sl)) = (self.field_open, self.sliders.get_mut(k)) {
                        let x = self.layer_open.map_or(tx, col);
                        let (label, val) = slider_text(f, k, self.field_vals);
                        self.text.draw_text_left(canvas, label, x, cy - font * 0.55, &dim, clip, None);
                        self.text.draw_text_left(canvas, &val, x + font * 4.5, cy - font * 0.55, &small, clip, None);
                        if cy - hh >= band_top && cy + hh <= footer_top {
                            sl.render_content_into(canvas, None, HIT_NONE);
                        }
                    }
                }
                TreeRow::TrackNow => {
                    let x = self.layer_open.map_or(tx, col);
                    let line = match (&self.tracks.live, ctl.record) {
                        (Some(n), true) if n.fixes > 0 => track_brief(n),
                        (_, true) => "Waiting for a fix".to_string(),
                        _ => format!("{} saved  \u{203a}", self.tracks.tracks.len()),
                    };
                    self.text.draw_text_left(canvas, &line, x, cy, &dim, clip, None);
                }
                TreeRow::TrackColour => {
                    let x = self.layer_open.map_or(tx, col);
                    self.text.draw_text_left(canvas, "\u{25b8}  Colour", x, cy, &row_ink, clip, None);
                    let s = font * 0.9;
                    paint::fill_rect(canvas, (self.panel_w - font * 2.2) as isize, (cy - s * 0.5) as isize, (font * 1.4) as isize, s as isize, pen_swatch(ctl.track_rgba), clip, None);
                }
                TreeRow::MarkerStyle => {
                    self.marker_choice.set_selected(ctl.marker_style as usize);
                    if cy - hh >= band_top && cy + hh <= footer_top {
                        self.marker_choice.render_content_into(canvas, &mut self.text, clip, None);
                    }
                }
                TreeRow::Group(_) => {}
            }
        }
        // The groups' headers: an open or folded marker and the name, in the theme row's ink.
        for (gi, &(cy, _)) in self.group_rows.iter().enumerate() {
            if cy < band_top || cy > footer_top {
                continue;
            }
            let marker = if self.group_open[gi] { "\u{25be}" } else { "\u{25b8}" };
            self.text.draw_text_left(canvas, &format!("{marker}  {}", GROUPS[gi].0), tx, cy, &TextStyle::new(font, hue::text()).weight(600), clip, None);
        }
        for (i, (l, cb)) in self.checks.iter_mut().enumerate() {
            if !self.shown[i] {
                continue;
            }
            cb.set_checked(get(&mask, &ctl, *l));
            let b = cb.bbox();
            if b.y + b.h < band_top || b.y > footer_top {
                continue;
            }
            // The pages at the foot are rows to open, not boxes to tick (Nick 2026-10-26: "random checkboxes next to things like updates").
            if matches!(l, Layer::Areas | Layer::Tracks | Layer::Updates) {
                self.text.draw_text_left(canvas, cb.label(), b.x + self.font * 0.3, b.y + b.h * 0.5, &TextStyle::new(self.font * 0.9, hue::text()), clip, None);
                continue;
            }
            // Greyed: a wash of the panel colour over the row, painted first so it lies on top.
            if inert(&mask, &ctl, *l) {
                paint::fill_rect(canvas, b.x as isize, b.y as isize, b.w as isize, b.h as isize, hue::panel_dim(), clip, None);
            }
            cb.render_content_into(canvas, &mut self.text, clip, None);
        }
        if column {
            paint::fill_rect(canvas, 0, 0, self.panel_w as isize, h as isize, hue::panel_bg(), None, None);
        }
    }

    /// The orb where the settings live, at [`Self::gear`]: the light as a ball when a mode has one, the app orb otherwise; with `name`, the app's name beside it (the desktop and phone; on ferros the beads sit there).
    fn paint_orb(&mut self, orb: Option<&dyn Fn(usize) -> Option<Vec<[u8; 4]>>>, name: bool) {
        let (w, h, font) = (self.w, self.h, self.font);
        let (gx, gy, gr) = self.gear;
        let size = (gr * 2.0) as usize;
        let ball: Option<Vec<u32>> = orb.and_then(|f| f(size)).map(|img| {
            img.iter().map(|p| if p[3] == 0 { 0 } else { (theme::dark(theme::fmt(((p[0] as u32) << 16) | ((p[1] as u32) << 8) | p[2] as u32)) & 0x00FF_FFFF) | 0xFF00_0000 }).collect()
        });
        let px: Vec<u32> = match ball {
            Some(b) => b,
            None => self.orb_pixels(size).to_vec(),
        };
        let (x0, y0) = ((gx - gr) as isize, (gy - gr) as isize);
        let drawn = px.len() == size * size;
        if drawn {
            for py in 0..size {
                for qx in 0..size {
                    let (dx, dy) = (qx as f32 + 0.5 - gr, py as f32 + 0.5 - gr);
                    let p = px[py * size + qx];
                    // Its edge the panel's logistic across a pixel, half a pixel in from the radius so the image square holds it: what it leaves of an edge pixel is the loading ring's behind it, with no seam (2026-11-27: a hard cut, and the gear's dark disc drawn out to the radius under it, left a pixel of black between the orb and its ring).
                    let d = dx.hypot(dy) - gr + 1.;
                    if d > 2. || p == 0 {
                        continue;
                    }
                    let (x, y) = (x0 + qx as isize, y0 + py as isize);
                    if x < 0 || y < 0 || x as usize >= w || y as usize >= h {
                        continue;
                    }
                    self.buf[y as usize * w + x as usize] = if d < -2. { p } else { circle::part(p, circle::cover(d)) };
                }
            }
        }
        let mut damage = Damage::new();
        let mut canvas = Canvas::new(&mut self.buf, w, h, &mut damage);
        if name {
            let ink_col = hue::text();
            // The name, level with the orb's centre; topmost first, so the text, then a dark edge under it to read over any map.
            let style = TextStyle::new(font * 1.05, ink_col);
            let shade = TextStyle::new(font * 1.05, hue::gear_bg());
            let (nx, ny) = (gx + gr + font * 0.5, gy);
            self.text.draw_text_left(&mut canvas, APP_NAME, nx, ny, &style, None, None);
            for (ox, oy) in [(-1.0, 0.0), (1.0, 0.0), (0.0, -1.0), (0.0, 1.0), (1.0, 1.0)] {
                self.text.draw_text_left(&mut canvas, APP_NAME, nx + ox, ny + oy, &shade, None, None);
            }
        }
        // The gear's own ground only where there is no orb to show: under the orb its edge was a dark ring between the orb and the loading ring.
        if !drawn {
            paint::circle_filled(&mut canvas, gx as isize, gy as isize, gr as isize, hue::gear_bg(), None, None);
        }
    }

    /// One painted pixel as premultiplied visible (r, g, b, a): fluor stores accumulated darkness with `dark ≤ α`, so the premultiplied channel is `α − dark`; Android's theme bytes are R↔B swapped.
    #[inline]
    /// A pixel of fluor's (α + darkness) as premultiplied RGBA in this platform's channel order.
    pub fn premul_pub(p: u32) -> (u8, u8, u8, u8) {
        Self::premul(p)
    }

    /// Gamma-2 bytes (0xRRGGBB, 255 white) as fluor's `g2t` codes, where 255 is the most the display puts out, not white (fluor `from_gamma2`): for a host summing the map's marks into an overlay read as `g2t`.
    pub fn g2t_of_gamma2(c: u32) -> u32 {
        theme::from_gamma2(c)
    }

    /// The panel's base font size, pixels, for anything lettered to match it.
    pub fn font_px(&self) -> f32 {
        self.font
    }

    fn premul(p: u32) -> (u8, u8, u8, u8) {
        let a = (p >> 24) as u8;
        let c0 = a - ((p >> 16) & 255).min(a as u32) as u8;
        let c1 = a - ((p >> 8) & 255).min(a as u32) as u8;
        let c2 = a - (p & 255).min(a as u32) as u8;
        if cfg!(target_os = "android") { (c2, c1, c0, a) } else { (c0, c1, c2, a) }
    }

    /// The screen overlay for the GPU as premultiplied RGBA bytes: the engine's marks (0xRRGGBB ink over black, the ink's brightness its coverage) under the panel.
    /// The panel as last painted, fluor's pixels.
    pub fn pixels(&self) -> &[u32] {
        &self.buf
    }

    /// The boxes the last paint drew in, when it named them (the circle's screen): nothing outside them shows, so a host sums these alone instead of finding the box of what shows.
    pub fn painted(&self) -> Option<&[mahere_engine::PixelBox]> {
        self.painted.as_ref().map(|p| &p.2[..])
    }

    pub fn overlay_rgba(&self, marks: &[u32], w: usize, h: usize) -> Vec<u8> {
        self.overlay_rows(marks, w, h, 0, h)
    }

    /// [`Self::overlay_rgba`] for rows `y0..y1` alone: what a host uploads when only they changed.
    pub fn overlay_rows(&self, marks: &[u32], w: usize, h: usize, y0: usize, y1: usize) -> Vec<u8> {
        let (y0, y1) = (y0.min(h), y1.min(h).max(y0.min(h)));
        let n = w * h;
        let mut out = vec![0u8; (y1 - y0) * w * 4];
        let panel = self.buf.len() == n;
        for (k, i) in (y0 * w..y1 * w).enumerate() {
            let m = marks.get(i).copied().unwrap_or(0);
            // Nothing here, the most of the screen: it stays clear (2026-10-25: the desktop built this every frame while the panel's readouts moved).
            if m == 0 && (!panel || self.buf[i] >> 24 == 0) {
                continue;
            }
            let (mr, mg, mb) = ((m >> 16) as u8, (m >> 8) as u8, m as u8);
            // Its opacity its own (the marks drawn front to back carry it in the top byte, so a dark casing is opaque), else its brightest channel.
            let ma = ((m >> 24) as u8).max(mr).max(mg).max(mb);
            let (r, g, b, a) = if panel { Self::premul(self.buf[i]) } else { (0, 0, 0, 0) };
            let keep = 255 - a as u32;
            out[4 * k] = r + ((mr as u32 * keep) / 255) as u8;
            out[4 * k + 1] = g + ((mg as u32 * keep) / 255) as u8;
            out[4 * k + 2] = b + ((mb as u32 * keep) / 255) as u8;
            out[4 * k + 3] = a + ((ma as u32 * keep) / 255) as u8;
        }
        out
    }

    /// For a CPU frontend: the panel over a visible 0xRRGGBB canvas, in place.
    pub fn composite_rgb(&self, canvas: &mut [u32], w: usize, h: usize) {
        let n = w * h;
        if self.buf.len() != n || canvas.len() < n {
            return;
        }
        for i in 0..n {
            let p = self.buf[i];
            if p >> 24 == 0 {
                continue;
            }
            let (r, g, b, a) = Self::premul(p);
            let keep = 255 - a as u32;
            let c = canvas[i];
            let cr = r as u32 + (((c >> 16) & 255) * keep) / 255;
            let cg = g as u32 + (((c >> 8) & 255) * keep) / 255;
            let cb = b as u32 + ((c & 255) * keep) / 255;
            canvas[i] = (cr.min(255) << 16) | (cg.min(255) << 8) | cb.min(255);
        }
    }

    pub fn hit_count(&self) -> HitId {
        self.hits
    }
}

impl Panel {
    /// How many profile samples a strip on a `w`-wide screen shows: one per pixel of its width.
    pub fn strip_samples(w: usize) -> usize {
        let font = (w.min(2400) as f32 / 26.0).clamp(14.0, 36.0);
        (w as f32 - font * 2.0).max(2.0) as usize
    }

    /// The measurement strip along the bottom: the elevation profile from origin to target as a filled area, with distance and bearing on the left and the elevations on the right.
    /// Returns the close button's centre and radius.
    /// The measurement strip's height: what is at the point, a line each, above the distance and the profile.
    fn strip_band(text: &mut TextRenderer, w: usize, font: f32, m: &MeasureView) -> f32 {
        if m.route {
            // The way-of-travel row, then the card's lines (the first few turns), then the ground along the way when the route has one (Nick 2026-10-26: an elevation profile for the route).
            let profile = if m.profile.is_empty() { 0.0 } else { font * 3.8 };
            return font * 2.0 + font * 0.9 + m.info.len().min(ROUTE_LINES) as f32 * font * 1.05 + profile;
        }
        if !m.ruler {
            // The card: what is there, a line each, and where three ways (degrees, degrees-minutes-seconds, the world code on as many lines as its words take), each with its copy button.
            let (lat, lon) = m.target;
            let words = vsf::types::WorldCoord::from_lat_lon(lat, lon).to_words();
            let lines = Self::wrap_words(text, &words, &TextStyle::new(font * 0.8, hue::readout()), w as f32 - font * 2.0 - font * 3.2).len();
            return font * 2.2 + (m.info.len() + 2 + lines) as f32 * font * 1.05;
        }
        font * 6.5 + m.info.len() as f32 * font * 1.05
    }

    /// The scale bar: the longest round distance (1, 2 or 5 of a power of ten metres) that fits in `max_px`, its length in metres or kilometres over it; text first, then the bar on a dark edge, as everything here paints top first.
    #[allow(clippy::too_many_arguments)]
    fn paint_scale(canvas: &mut Canvas, text: &mut TextRenderer, font: f32, x0: f32, y: f32, m_per_px: f64, max_px: f32, contour_major_m: Option<f32>) {
        if !(m_per_px > 0.0) {
            return;
        }
        let most = max_px as f64 * m_per_px;
        let mut d = 10f64.powf(most.log10().floor());
        for k in [5.0, 2.0] {
            if d * k <= most {
                d *= k;
                break;
            }
        }
        let px = (d / m_per_px) as f32;
        let label = if d >= 1000.0 { format!("{} km", d / 1000.0) } else if d >= 1.0 { format!("{} m", d) } else { format!("{} cm", d * 100.0) };
        let t = (font * 0.16).max(2.0);
        let style = TextStyle::new(font * 0.75, hue::text());
        let shade = TextStyle::new(font * 0.75, hue::gear_bg());
        let ty = y - font * 0.55;
        // Above it, the heavier contours' spacing while contours draw (Nick 2026-10-24: so we know what's going on).
        let major = contour_major_m.filter(|m| m.is_finite() && *m > 0.0).map(|m| format!("Contours {}", length_text(m as f64)));
        let lines: Vec<(String, f32)> = std::iter::once((label, ty)).chain(major.map(|m| (m, ty - font * 0.85))).collect();
        for (line, ly) in &lines {
            text.draw_text_left(canvas, line, x0, *ly, &style, None, None);
            for (ox, oy) in [(-1.0, 0.0), (1.0, 0.0), (0.0, -1.0), (0.0, 1.0)] {
                text.draw_text_left(canvas, line, x0 + ox, ly + oy, &shade, None, None);
            }
        }
        // The bar and its end ticks, then the dark edge under them.
        let (xi, yi, pi, ti) = (x0 as isize, y as isize, px as isize, t as isize);
        let tick = (font * 0.35) as isize;
        paint::fill_rect(canvas, xi, yi - ti / 2, pi, ti, hue::text(), None, None);
        paint::fill_rect(canvas, xi, yi - tick, ti, tick + ti / 2, hue::text(), None, None);
        paint::fill_rect(canvas, xi + pi - ti, yi - tick, ti, tick + ti / 2, hue::text(), None, None);
        paint::fill_rect(canvas, xi - 2, yi - tick - 2, pi + 4, tick + ti / 2 + 4, hue::gear_bg(), None, None);
    }

    /// A rounded button with its word centred, lit when it is the one on; text first, then the body under it.
    /// The locate button: a crosshair (four arms and a dot) on the gear's dark disc, dim without a fix.
    fn paint_locate(canvas: &mut Canvas, x: f32, y: f32, r: f32, live: bool) {
        let ink = if live { hue::text() } else { hue::readout_dim() };
        let (xi, yi) = (x as isize, y as isize);
        let t = (r * 0.12).max(2.0) as isize;
        let (inner, outer) = ((r * 0.32) as isize, (r * 0.72) as isize);
        paint::circle_filled(canvas, xi, yi, (r * 0.14).max(2.0) as isize, ink, None, None);
        paint::fill_rect(canvas, xi - outer, yi - t / 2, outer - inner, t, ink, None, None);
        paint::fill_rect(canvas, xi + inner, yi - t / 2, outer - inner, t, ink, None, None);
        paint::fill_rect(canvas, xi - t / 2, yi - outer, t, outer - inner, ink, None, None);
        paint::fill_rect(canvas, xi - t / 2, yi + inner, t, outer - inner, ink, None, None);
        paint::circle_filled(canvas, xi, yi, r as isize, hue::gear_bg(), None, None);
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_strip(canvas: &mut Canvas, text: &mut TextRenderer, pills: &mut Pills, w: usize, h: usize, font: f32, m: &MeasureView, copies: &mut Vec<((f32, f32, f32, f32), String)>) -> (f32, f32, f32) {
        // What is at the point, a line each, above the distance and the profile; the strip grows to hold them.
        let info_h = m.info.len() as f32 * font * 1.05;
        let band = Self::strip_band(text, w, font, m);
        let strip_top = h as f32 - band;
        let margin = font;
        // The close button, top right of the strip: a cross in a disc.
        let (cx, cy, cr) = (w as f32 - font * 0.9, strip_top + font * 0.9, font * 0.55);
        text.draw_text_center(canvas, "\u{00d7}", cx, cy, &TextStyle::new(font * 1.1, hue::readout()), None, None);
        paint::circle_filled(canvas, cx as isize, cy as isize, cr as isize, hue::gear_bg(), None, None);
        let point = TextStyle::new(font * 0.9, hue::text());
        if m.route {
            // Below the way-of-travel row: what to tap, the route's summary, then its turns as many as fit.
            for (k, line) in m.info.iter().take(ROUTE_LINES).enumerate() {
                let style = if k == 0 { point.clone() } else { TextStyle::new(font * 0.8, hue::readout()) };
                text.draw_text_left(canvas, line, margin, strip_top + font * 2.0 + font * 0.5 + k as f32 * font * 1.05, &style, None, None);
            }
            if !m.profile.is_empty() {
                // The ground along the route under the lines, the start and end elevations on the right.
                let ceil_y = h as f32 - font * 3.3;
                let e = |v: Option<f32>| v.map_or("\u{2014}".to_string(), |e| format!("{} m", e.round() as i64));
                let rise = match (m.elev_origin, m.elev_target) {
                    (Some(a), Some(b)) => format!("   {:+} m", (b - a).round() as i64),
                    _ => String::new(),
                };
                text.draw_text_right(canvas, &format!("{} \u{2192} {}{rise}", e(m.elev_origin), e(m.elev_target)), w as f32 - margin, ceil_y - font * 0.25, &TextStyle::new(font * 0.75, hue::readout_dim()), None, None);
                Self::paint_profile(canvas, text, w, font, ceil_y, h as f32 - font * 0.5, &m.profile);
            }
            paint::fill_rect(canvas, 0, strip_top as isize, w as isize, band as isize, hue::panel_bg(), None, None);
            return (cx, cy, cr);
        }
        for (k, line) in m.info.iter().enumerate() {
            text.draw_text_left(canvas, line, margin, strip_top + font * 0.9 + k as f32 * font * 1.05, &point, None, None);
        }
        if !m.ruler {
            // A tap's card (Nick 2026-10-14: a little info at the bottom per tap): the lines, then the place in degrees, in degrees, minutes and seconds, and as its seven words, a copy button by each (Nick 2026-10-26).
            let (lat, lon) = m.target;
            let style = TextStyle::new(font * 0.8, hue::readout());
            let mut y = strip_top + font * 0.9 + m.info.len() as f32 * font * 1.05;
            let words = vsf::types::WorldCoord::from_lat_lon(lat, lon).to_words();
            for (shown, copy) in [(degrees_text(lat, lon), format!("{lat:.6}, {lon:.6}")), (dms_text(lat, lon), dms_text(lat, lon))] {
                let tw = text.draw_text_left(canvas, &shown, margin, y, &style, None, None);
                Self::paint_copy(canvas, text, pills, copies, margin + tw + font * 0.6, y, font, copy);
                y += font * 1.05;
            }
            // The words wrapped to the width left of the copy button.
            let lines = Self::wrap_words(text, &words, &style, w as f32 - margin * 2.0 - font * 3.2);
            for (k, l) in lines.iter().enumerate() {
                let tw = text.draw_text_left(canvas, l, margin, y, &style, None, None);
                if k == 0 {
                    Self::paint_copy(canvas, text, pills, copies, margin + tw + font * 0.6, y, font, words.clone());
                }
                y += font * 1.05;
            }
            paint::fill_rect(canvas, 0, strip_top as isize, w as isize, band as isize, hue::panel_bg(), None, None);
            return (cx, cy, cr);
        }
        let top = strip_top + info_h;
        // Text first (topmost), then the profile, then the band under both.
        let small = TextStyle::new(font * 0.9, hue::readout());
        let dist = if m.distance_m < 1000.0 { format!("{} m", m.distance_m.round() as i64) } else { format!("{:.2} km", m.distance_m / 1000.0) };
        text.draw_text_left(canvas, &format!("{dist}   {}°", m.bearing_deg.round() as i64), margin, top + font * 0.9, &small, None, None);
        let e = |v: Option<f32>| v.map_or("—".to_string(), |e| format!("{} m", e.round() as i64));
        let rise = match (m.elev_origin, m.elev_target) {
            (Some(a), Some(b)) => format!("   {:+} m", (b - a).round() as i64),
            _ => String::new(),
        };
        text.draw_text_right(canvas, &format!("{} → {}{rise}", e(m.elev_origin), e(m.elev_target)), w as f32 - margin - font * 1.6, top + font * 0.9, &small, None, None);
        Self::paint_profile(canvas, text, w, font, top + font * 1.8, h as f32 - font * 0.5, &m.profile);
        paint::fill_rect(canvas, 0, strip_top as isize, w as isize, band as isize, hue::panel_bg(), None, None);
        (cx, cy, cr)
    }

    /// An elevation profile between `ceil_y` and `floor_y`: one column per sample from the floor up to the elevation, the high and the low lettered at the left; nothing where no sample is known.
    fn paint_profile(canvas: &mut Canvas, text: &mut TextRenderer, w: usize, font: f32, ceil_y: f32, floor_y: f32, profile: &[f32]) {
        let (lo, hi) = profile.iter().filter(|e| !e.is_nan()).fold((f32::MAX, f32::MIN), |(a, b), &e| (a.min(e), b.max(e)));
        if lo > hi {
            return;
        }
        let span = (hi - lo).max(1.0);
        let margin = font;
        let dim = TextStyle::new(font * 0.75, hue::readout_dim());
        text.draw_text_left(canvas, &format!("{} m", hi.round() as i64), margin, ceil_y + font * 0.1, &dim, None, None);
        text.draw_text_left(canvas, &format!("{} m", lo.round() as i64), margin, floor_y - font * 0.1, &dim, None, None);
        let n = profile.len().max(1);
        for (i, &el) in profile.iter().enumerate() {
            if el.is_nan() {
                continue;
            }
            let x = margin + i as f32 * (w as f32 - 2.0 * margin) / n as f32;
            let y = floor_y - (el - lo) / span * (floor_y - ceil_y);
            paint::fill_rect(canvas, x as isize, y as isize, 1, (floor_y - y).max(1.0) as isize, STRIP_FILL, None, None);
            paint::fill_rect(canvas, x as isize, y as isize - 1, 1, 2, STRIP_EDGE, None, None);
        }
    }

    /// The search page: the title, the field (the textbox, drawn by fluor), then the places found a row each (what it is and how far, small), or the one picked with Go, From here and To here. Returns the rects that take taps.
    #[allow(clippy::too_many_arguments)]
    fn paint_search_page(canvas: &mut Canvas, text: &mut TextRenderer, pills: &mut Pills, list: &mut List, tb: &mut Textbox, font: f32, ox: f32, cw: f32, h: usize, gear: (f32, f32, f32), found: &[SearchRow], picked: Option<usize>, pending: bool, empty: bool, show_title: bool) -> SearchCard {
        let mut card = SearchCard::default();
        let x0 = ox + font * 0.9;
        let row = font * 1.6;
        let mut y = gear.1 + gear.2 + font * 0.9 + row * 0.5;
        let title = TextStyle::new(font, hue::text());
        if show_title {
            text.draw_text_left(canvas, "\u{2039}  Search", x0, y, &title, None, None);
        }
        y += row * 1.3;
        let (fw, fh) = (cw - font * 1.8, font * 1.7);
        card.field = (x0, y, fw, fh);
        tb.render_content_into(canvas, 0.0, 0.0, text, None, None, None, HIT_NONE);
        y += fh + font * 0.6;
        // The names end at the panel's edge.
        let clip = Some(paint::Clip::new(0, 0, (ox + cw - font * 0.5).max(0.0) as usize, canvas.height));
        match picked.and_then(|i| found.get(i)) {
            Some(f) => {
                text.draw_text_left(canvas, &f.name, x0, y + font * 0.5, &TextStyle::new(font * 0.95, hue::text()), clip, None);
                text.draw_text_left(canvas, &f.detail, x0, y + font * 1.4, &TextStyle::new(font * 0.75, hue::readout()), clip, None);
                // Each button as wide as its word, in a row that wraps where the panel is narrow.
                let (mut px, mut py) = (x0, y + font * 2.8);
                for (a, word) in [(0u8, "Go"), (1, "From here"), (2, "To here")] {
                    let pw = text.measure_text(word, &TextStyle::new(font * 0.8, hue::readout())) + font * 1.44;
                    if px + pw > x0 + fw && px > x0 {
                        px = x0;
                        py += font * 1.55;
                    }
                    let r = pills.draw_fit(canvas, text, px, py, word, a == 0, font * 0.8, None);
                    card.acts.push((r, a));
                    px += pw + font * 0.35;
                }
            }
            None if found.is_empty() => {
                let say = if empty {
                    "Names in view, from the map on this device"
                } else if pending {
                    "Searching\u{2026}"
                } else {
                    "Nothing in view by that name"
                };
                text.draw_text_left(canvas, say, x0, y + font * 0.6, &TextStyle::new(font * 0.8, hue::readout()), None, None);
            }
            None => {
                // The places found, a list down the rest of the page.
                list.set_font_size(font * 0.9);
                list.set_rows(found.iter().map(|f| ListRow::new(f.name.clone()).detail(f.detail.clone())).collect());
                list.set_selected(None);
                list.set_rect(ox, y, cw, (h as f32 - y - font * 0.5).max(font));
                list.render_content_into(canvas, text, clip, None);
            }
        }
        card
    }

    /// Text typed into the search.
    pub fn type_text(&mut self, s: &str) {
        let s: String = s.chars().filter(|c| !c.is_control()).collect();
        if s.is_empty() {
            return;
        }
        self.query.push_str(&s);
        self.typed();
    }

    /// The search's last character taken back.
    pub fn backspace(&mut self) {
        if self.query.pop().is_some() {
            self.typed();
        }
    }

    fn typed(&mut self) {
        self.picked = None;
        self.query_dirty = true;
        self.search_pending = true;
        self.dirty = true;
    }

    /// Enter in the search: the first place found picked and shown.
    pub fn enter(&mut self) {
        if let Some(f) = self.found.first() {
            self.picked = Some(0);
            self.search_act = Some(SearchAct::Show(f.lat, f.lon));
            self.dirty = true;
        }
    }

    /// The search's text when it changed since the last take: the host searches for it.
    pub fn take_query(&mut self) -> Option<String> {
        std::mem::take(&mut self.query_dirty).then(|| self.query.clone())
    }

    /// The places the host found for the latest text.
    pub fn set_found(&mut self, rows: Vec<SearchRow>) {
        self.search_pending = false;
        // A place typed as itself goes first (Nick 2026-10-26: a world code in any case, if it checks out, is somewhere to go).
        let mut rows = rows;
        if let Some(row) = Self::typed_place(&self.query) {
            rows.insert(0, row);
        }
        if rows != self.found {
            self.found = rows;
            self.picked = None;
        }
        self.dirty = true;
    }

    /// What the search card asked for, once.
    pub fn take_search_act(&mut self) -> Option<SearchAct> {
        self.search_act.take()
    }

    /// True once after the route card's swap.
    pub fn take_swap(&mut self) -> bool {
        std::mem::take(&mut self.swap)
    }

    /// True once after a tap on the ruler's close button.
    pub fn take_clear_measure(&mut self) -> bool {
        std::mem::take(&mut self.clear_measure)
    }
}

/// Least the cache slider allows.
pub const CACHE_MIN: u64 = 64 << 20;

fn bytes_text(b: u64) -> String {
    if b >= 1 << 30 { format!("{:.1} GB", b as f64 / (1u64 << 30) as f64) } else { format!("{} MB", b >> 20) }
}

impl Panel {
    /// Whether `(x, y)` is on the cache's slider, as [`Self::slider_press`] takes it.
    fn on_cache_slider(&self, x: f32, y: f32) -> bool {
        let (sx, sy, sw) = self.slider;
        self.open && (y - sy).abs() <= self.font * 1.1 && x >= sx - self.font && x <= sx + sw + self.font
    }

    /// A press on the slider track sets the budget and arms a drag; true if the press was on it.
    fn slider_press(&mut self, x: f32, y: f32, ctl: &mut Controls) -> bool {
        let (sx, sy, sw) = self.slider;
        if !self.open || (y - sy).abs() > self.font * 1.1 || x < sx - self.font || x > sx + sw + self.font {
            return false;
        }
        self.slider_held = true;
        self.slider_set(x, ctl);
        true
    }

    fn slider_set(&mut self, x: f32, ctl: &mut Controls) {
        let (sx, _, sw) = self.slider;
        let t = ((x - sx) / sw.max(1.0)).clamp(0.0, 1.0);
        let max = self.cache_max.max(CACHE_MIN + 1);
        ctl.cache_budget = CACHE_MIN + ((max - CACHE_MIN) as f64 * t as f64) as u64;
        self.dirty = true;
    }

    /// A move while the slider is held: the budget follows the finger. True while it does.
    pub fn drag(&mut self, x: f32, y: f32, ctl: &mut Controls) -> bool {
        if self.is_bare() {
            return false;
        }
        if self.round_on() {
            if let Some(v) = self.drag_round(x, y) {
                return v;
            }
        }
        if self.page() == Page::Layers {
            if let (Some(k), Some(f)) = (self.held, self.field_open) {
                if let Some(sl) = self.sliders.get_mut(k) {
                    sl.set_value_from_x(x);
                    self.field_vals[k] = Self::slider_val(f, k, sl.value());
                    self.edits.push(ThemeEdit::Set(f, self.field_vals));
                    self.dirty = true;
                }
                return true;
            }
            if self.text_pending.is_some() {
                self.text_slider.set_value_from_x(x);
                self.text_pending = Some(text_at(self.text_slider.value()));
                self.dirty = true;
                return true;
            }
            if self.interval_held {
                self.interval.set_value_from_x(x);
                ctl.contour_auto = false;
                ctl.contour_interval = interval_at(self.interval.value());
                self.dirty = true;
                return true;
            }
        }
        if let (Some((px, py, moved)), Page::Layers) = (self.layers_press, self.page()) {
            let moved = moved || (y - py).abs() + (x - px).abs() > 12.0;
            if moved {
                self.layers_scroll = (self.layers_scroll - (y - py)).clamp(0.0, self.layers_extent);
                self.dirty = true;
            }
            self.layers_press = Some((x, y, moved));
            return true;
        }
        if let (Some((px, py, under, moved)), Page::Edit) = (self.press, self.page()) {
            let moved = moved || (y - py).abs() + (x - px).abs() > 12.0;
            if moved {
                // Never past the last row: the list's height less the screen's, known from the last paint.
                self.edit_scroll = (self.edit_scroll - (y - py)).clamp(0.0, self.edit_extent);
                self.dirty = true;
            }
            self.press = Some((x, y, under, moved));
            return true;
        }
        if let (Some(i), Page::Field(f)) = (self.held, self.page()) {
            if let Some(sl) = self.sliders.get_mut(i) {
                sl.set_value_from_x(x);
                self.field_vals[i] = Self::slider_val(f, i, sl.value());
                self.edits.push(ThemeEdit::Set(f, self.field_vals));
                self.dirty = true;
            }
            return true;
        }
        if let (Some(0), Page::Area(i)) = (self.held, self.page()) {
            if let Some(sl) = self.sliders.first_mut() {
                sl.set_value_from_x(x);
                let d = Self::depth_of(sl.value());
                if self.field_vals[0] != d as f32 {
                    self.field_vals[0] = d as f32;
                    self.area_acts.push(AreaAct::SetDepth(i, d));
                }
                self.dirty = true;
            }
            return true;
        }
        if let (Some(i), Page::Pen) = (self.held, self.page()) {
            if let Some(sl) = self.sliders.get_mut(i) {
                sl.set_value_from_x(x);
                self.field_vals[i] = (sl.value() * 255.0).round();
                if self.colour_of_track {
                    ctl.track_rgba[i] = self.field_vals[i] as u8;
                } else {
                    ctl.pen_rgba[i] = self.field_vals[i] as u8;
                }
                self.dirty = true;
            }
            return true;
        }
        if !self.slider_held {
            return false;
        }
        self.slider_set(x, ctl);
        true
    }

    /// The finger lifted. A press on the Layers list that never moved opens or flips its row there; true when that changed something the host applies from `mask` and `ctl`.
    pub fn release(&mut self, mask: &mut LayerMask, ctl: &mut Controls) -> bool {
        let deferred = self.round.deferred.take();
        // A swipe that turned a page ends here, nothing under it pressed.
        if self.round_on() && self.release_round() {
            return false;
        }
        // A press on a page's body that never moved: the tap, now that the finger has lifted.
        if let Some((x, y)) = deferred.filter(|_| self.round_on()) {
            self.replaying = true;
            let (w, h) = (self.w, self.h);
            let taken = self.tap(x, y, w, h, mask, ctl, &[]);
            self.replaying = false;
            self.round.press = None;
            return taken;
        }
        self.slider_held = false;
        self.held = None;
        self.interval_held = false;
        // The interface size let go: the panel takes it, and the host applies it as its UI scale and keeps it.
        if let Some(ru) = self.text_pending.take() {
            self.set_ru(ru);
            self.ru_request = Some(ru);
        }
        let mut changed = false;
        if let Some((x, y, moved)) = self.layers_press.take() {
            if !moved && self.page() == Page::Layers {
                changed = self.activate_layers_row(x, y, mask, ctl);
            }
        }
        match self.press.take() {
            Some((_, _, Some(Row::Field(f, v)), false)) => self.open_field(f, v),
            Some((_, _, Some(Row::Act(a)), false)) => {
                self.edits.push(a);
                // Deleting leaves the editor; the others stay on the theme they changed.
                if a == ThemeEdit::Delete {
                    self.pop();
                }
                self.dirty = true;
            }
            _ => {}
        }
        changed
    }

    fn paint_slider(canvas: &mut Canvas, text: &mut TextRenderer, font: f32, slider: (f32, f32, f32), ctl: &Controls, r: &Readouts) {
        let (sx, sy, sw) = slider;
        let max = r.cache_max.max(CACHE_MIN + 1);
        let t = ((ctl.cache_budget.saturating_sub(CACHE_MIN)) as f64 / (max - CACHE_MIN) as f64).clamp(0.0, 1.0) as f32;
        let used = (r.cache_used as f64 / max as f64).clamp(0.0, 1.0) as f32;
        let label = format!("cache  {}  \u{b7}  {} held", bytes_text(ctl.cache_budget), bytes_text(r.cache_used));
        text.draw_text_left(canvas, &label, sx, sy - font * 1.0, &TextStyle::new(font * 0.75, hue::readout_dim()), None, None);
        // Knob, then the budget's fill, then what is held, then the track under all of them.
        let th = (font * 0.28).max(3.0);
        paint::circle_filled(canvas, (sx + sw * t) as isize, sy as isize, (font * 0.45) as isize, SLIDER_KNOB, None, None);
        paint::fill_rect(canvas, sx as isize, (sy - th * 0.5) as isize, (sw * t) as isize, th as isize, hue::slider_fill(), None, None);
        paint::fill_rect(canvas, sx as isize, (sy - th * 0.5) as isize, (sw * used) as isize, th as isize, SLIDER_USED, None, None);
        paint::fill_rect(canvas, sx as isize, (sy - th * 0.5) as isize, sw as isize, th as isize, hue::slider_track(), None, None);
    }
}

impl Panel {
    /// The theme page: a back row, one row per theme (the current one ticked), and under them the legend of the chosen theme — the terrain ramp, the land cover swatches, the line classes and the inks. Returns the rows as (centre y, half height), the back row first.
    #[allow(clippy::too_many_arguments)]
    /// The Themes page: the title, the themes as a list with the current one picked, and a button to edit the current one. Returns the title's row and the button's.
    #[allow(clippy::too_many_arguments)]
    fn paint_themes(canvas: &mut Canvas, text: &mut TextRenderer, pills: &mut Pills, list: &mut List, font: f32, ox: f32, panel_w: f32, gear: (f32, f32, f32), themes: &[Theme], current: usize, show_title: bool, clip: Option<paint::Clip>) -> Vec<(f32, f32)> {
        let x0 = ox + font * 0.9;
        let row = font * 1.6;
        let mut y = gear.1 + gear.2 + font * 0.9 + row * 0.5;
        let mut rows = Vec::new();
        let title = TextStyle::new(font, hue::text());
        if show_title {
            text.draw_text_left(canvas, "\u{2039}  Themes", x0, y, &title, clip, None);
        }
        rows.push((y, row * 0.5));
        y += row * 1.2;
        list.set_font_size(font);
        list.set_rows(themes.iter().map(|t| ListRow::new(t.name.clone())).collect());
        list.set_selected(Some(current));
        let lh = list.extent();
        list.set_rect(ox + font * 0.3, y - row * 0.5, panel_w - font * 0.6, lh);
        list.render_content_into(canvas, text, clip, None);
        y += lh + row * 0.3;
        // Under the list, the editor on the current theme.
        let edit_label = match themes.get(current) {
            Some(t) => format!("\u{270e}  Edit {}", t.name),
            None => "\u{270e}  Edit".into(),
        };
        pills.draw_fit(canvas, text, x0, y, &edit_label, false, font * 0.85, clip);
        rows.push((y, row * 0.5));
        rows
    }
}

impl Panel {
    /// The editor: the back row, then every field of the theme as a row with its swatch (a number for the numbers), one to a line, scrolled by `scroll`. Returns the rows on screen for hit testing, with their values.
    #[allow(clippy::too_many_arguments)]
    fn paint_edit(canvas: &mut Canvas, text: &mut TextRenderer, font: f32, ox: f32, cw: f32, gear: (f32, f32, f32), h: usize, t: &Theme, scroll: f32) -> (Vec<(f32, f32, Row)>, f32) {
        let x0 = ox + font * 0.9;
        let row = font * 1.15;
        let top = gear.1 + gear.2 + font * 0.9 + font * 0.8;
        let title = TextStyle::new(font, hue::text());
        let small = TextStyle::new(font * 0.8, hue::readout());
        let dim = TextStyle::new(font * 0.72, hue::readout_dim());
        text.draw_text_left(canvas, &format!("\u{2039}  {}", t.name), x0, top, &title, None, None);
        let mut y = top + row * 1.3 - scroll;
        let mut rows = Vec::new();
        let mut section = "";
        let _ = cw;
        for f in Field::all() {
            let sec = match f {
                Field::Hypso(_) => "terrain",
                Field::Sea | Field::Flat | Field::Bg | Field::NoDem => "ground",
                Field::Land(_) => "land cover",
                Field::Line(_) => "lines",
                Field::Own(_) | Field::Wild => "land ownership",
                Field::Mvum(_) => "motor vehicle use",
                Field::Water | Field::Contour | Field::ContourIndex => "inks",
                Field::Sun | Field::Sky => "light",
                Field::Label(_) | Field::LabelLook | Field::LabelAmount | Field::LabelFont => "labels",
            };
            if sec != section {
                section = sec;
                y += font * 0.3;
                if y > top + row && y < h as f32 {
                    text.draw_text_left(canvas, sec, x0, y, &dim, None, None);
                }
                y += font * 0.9;
            }
            if y > h as f32 + row {
                break;
            }
            let v = t.get(f);
            // Rows scrolled under the title are skipped, not drawn over it.
            if y > top + row {
                if f.is_colour() {
                    let c = [v[0] as u8, v[1] as u8, v[2] as u8];
                    let (sw, sh) = if matches!(f, Field::Line(_)) { (font * 0.8, (font * 0.16).max(2.0)) } else { (font * 0.8, font * 0.6) };
                    paint::fill_rect(canvas, x0 as isize, (y - sh * 0.5) as isize, sw as isize, sh as isize, swatch(c), None, None);
                } else {
                    let label = match f {
                        _ => format!("{:.1}", 0.3 * v[0] + 0.6 * v[1] + 0.1 * v[2]),
                    };
                    text.draw_text_left(canvas, &label, x0, y, &small, None, None);
                }
                let name = match f {
                    Field::Hypso(i) => format!("{} m", t.hypso[i as usize].0.round() as i64),
                    _ => f.name(),
                };
                // A number is wider than a swatch: its name sits further along.
                let name_x = x0 + if f.is_colour() { font * 1.1 } else { font * 2.6 };
                text.draw_text_left(canvas, &name, name_x, y, &small, None, None);
                rows.push((y, row * 0.5, Row::Field(f, v)));
            }
            y += row;
        }
        // The actions: a copy for anyone, the shipped theme back for a built-in that has been changed, deletion for the user's own.
        let mut actions: Vec<(&str, ThemeEdit)> = vec![("\u{29c9}  Duplicate", ThemeEdit::Duplicate), ("\u{25cb}  Capture light", ThemeEdit::CaptureLight)];
        if t.probe.is_some() {
            actions.push(("\u{2715}  Clear light", ThemeEdit::ClearLight));
        }
        if t.is_builtin() && t.edited {
            actions.push(("\u{21ba}  Reset to shipped", ThemeEdit::Reset));
        }
        if !t.is_builtin() {
            actions.push(("\u{2715}  Delete", ThemeEdit::Delete));
        }
        y += font * 0.6;
        for (label, a) in actions {
            if y > top + row && y < h as f32 + row {
                text.draw_text_left(canvas, label, x0, y, &TextStyle::new(font * 0.9, hue::text()), None, None);
                rows.push((y, row * 0.5, Row::Act(a)));
            }
            y += row * 1.2;
        }
        // The list's reach past the screen, with the scroll put back: what a drag may take it to.
        let extent = (y + scroll + font - h as f32).max(0.0);
        (rows, extent)
    }

    /// One field: its name, the colour or light as a swatch through the display encode, and a slider per value with the value beside it.
    fn paint_field(canvas: &mut Canvas, text: &mut TextRenderer, font: f32, ox: f32, cw: f32, gear: (f32, f32, f32), f: Field, sliders: &mut [Slider], vals: [f32; 4], t: Option<&Theme>) {
        let _ = t;
        let x0 = ox + font * 0.9;
        let mut y = gear.1 + gear.2 + font * 0.9 + font * 0.8;
        let title = TextStyle::new(font, hue::text());
        let small = TextStyle::new(font * 0.8, hue::readout());
        let dim = TextStyle::new(font * 0.72, hue::readout_dim());
        text.draw_text_left(canvas, &format!("\u{2039}  {}", f.name()), x0, y, &title, None, None);
        y += font * 1.6;
        // The swatch: a colour as the map shows it unlit; a light as the colour it would make white ground.
        let sw = cw - font * 1.8;
        if matches!(f, Field::LabelLook | Field::LabelAmount | Field::LabelFont) {
            // No swatch: the look is numbers, shown beside their sliders.
        } else if f.is_colour() {
            paint::fill_rect(canvas, x0 as isize, y as isize, sw as isize, (font * 1.6) as isize, swatch([vals[0] as u8, vals[1] as u8, vals[2] as u8]), None, None);
        } else {
            let c = mahere_engine::colour::Display::default().encode([vals[0] * 0.5, vals[1] * 0.5, vals[2] * 0.5], true);
            paint::fill_rect(canvas, x0 as isize, y as isize, sw as isize, (font * 1.6) as isize, (theme::dark(theme::fmt(((c[0] as u32) << 16) | ((c[1] as u32) << 8) | c[2] as u32)) & 0x00FF_FFFF) | 0xFF00_0000, None, None);
        }
        y += font * 2.4;
        for (i, sl) in sliders.iter_mut().enumerate() {
            let (label, val) = slider_text(f, i, vals);
            text.draw_text_left(canvas, label, x0, y, &dim, None, None);
            text.draw_text_left(canvas, &val, x0 + font * 4.5, y, &small, None, None);
            y += font * 0.9;
            sl.set_rect(x0 + sw * 0.5, y, sw, font * 1.1);
            sl.render_content_into(canvas, None, HIT_NONE);
            y += font * 1.7;
        }
    }
}

impl Panel {
    /// The areas list: the back row, a row to save the selection (dim without one), then every area with what is on the device.
    /// The Updates page: this build, then each channel's row (a tap gets its build, when it is not this one), the line of what is happening and a download's bar, and the automatic switch.
    #[allow(clippy::too_many_arguments)]
    fn paint_updates(canvas: &mut Canvas, text: &mut TextRenderer, pills: &mut Pills, auto_check: &mut Checkbox, font: f32, ox: f32, cw: f32, gear: (f32, f32, f32), u: &UpdatesView, show_title: bool) -> Vec<(f32, f32, UpdateRow)> {
        let x0 = ox + font * 0.9;
        let row = font * 1.6;
        let mut y = gear.1 + gear.2 + font * 0.9 + row * 0.5;
        let title = TextStyle::new(font, hue::text());
        let dim = TextStyle::new(font, hue::readout_dim());
        let small = TextStyle::new(font * 0.75, hue::readout_dim());
        let mut rows = Vec::new();
        if show_title {
            text.draw_text_left(canvas, "\u{2039}  Updates", x0, y, &title, None, None);
        }
        rows.push((y, row * 0.5, UpdateRow::Back));
        y += row * 1.1;
        text.draw_text_left(canvas, &format!("This build  {}", u.this), x0, y, &small, None, None);
        y += row * 1.1;
        for (i, (label, detail, live)) in u.channels.iter().enumerate() {
            // A build to get is a button; the rest is said.
            if *live {
                pills.draw_fit(canvas, text, x0, y, label, false, font * 0.85, None);
            } else {
                text.draw_text_left(canvas, label, x0, y, &dim, None, None);
            }
            if !detail.is_empty() {
                text.draw_text_left(canvas, detail, x0 + font * 0.4, y + font * if *live { 1.15 } else { 0.95 }, &small, None, None);
            }
            rows.push((y + font * 0.4, row * 0.75, UpdateRow::Get(i)));
            y += row * 1.5;
        }
        if !u.status.is_empty() {
            text.draw_text_left(canvas, &u.status, x0, y, &small, None, None);
            y += row * 0.8;
        }
        if let Some(p) = u.progress {
            let w = cw - font * 1.8;
            paint::fill_rect(canvas, x0 as isize, y as isize, (w * p.clamp(0.0, 1.0)) as isize, (font * 0.35) as isize, SLIDER_USED, None, None);
            paint::fill_rect(canvas, x0 as isize, y as isize, w as isize, (font * 0.35) as isize, hue::slider_track(), None, None);
            y += row * 0.8;
        }
        y += row * 0.4;
        auto_check.set_font_size(font);
        auto_check.set_checked(u.auto);
        auto_check.set_rect(x0 + (cw - font * 1.8) * 0.5, y, cw - font * 1.8, font * 1.4);
        auto_check.render_content_into(canvas, text, None, None);
        text.draw_text_left(canvas, "release builds, on Wi-Fi", x0 + font * 0.4, y + font * 0.95, &small, None, None);
        rows.push((y, row * 0.5, UpdateRow::Auto));
        rows
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_areas(canvas: &mut Canvas, text: &mut TextRenderer, pills: &mut Pills, list: &mut List, font: f32, ox: f32, cw: f32, gear: (f32, f32, f32), areas: &AreasView, show_title: bool, clip: Option<paint::Clip>) -> Vec<(f32, f32, AreaRow)> {
        let x0 = ox + font * 0.9;
        let right = ox + cw - font * 0.9;
        let row = font * 1.6;
        let mut y = gear.1 + gear.2 + font * 0.9 + row * 0.5;
        let title = TextStyle::new(font, hue::text());
        let dim = TextStyle::new(font, hue::readout_dim());
        let small = TextStyle::new(font * 0.75, hue::readout_dim());
        let mut rows = Vec::new();
        if show_title {
            text.draw_text_left(canvas, "\u{2039}  Areas", x0, y, &title, clip, None);
        }
        rows.push((y, row * 0.5, AreaRow::Back));
        y += row * 1.2;
        if areas.has_selection {
            pills.draw_fit(canvas, text, x0, y, "+  Save selection", false, font * 0.85, clip);
        } else {
            text.draw_text_left(canvas, "+  Save selection", x0, y, &dim, clip, None);
        }
        rows.push((y, row * 0.5, AreaRow::Save));
        y += row * 1.2;
        // Each area a row: its name, then what is on the device, and a chevron to its page.
        let status = |a: &AreaView| match (a.progress, a.fetched) {
            (Some((done, total, _)), _) if total > 0 => format!("downloading  {}%", done * 100 / total),
            (_, Some(b)) => format!("{} on this device", bytes_text(b)),
            _ => "not downloaded".to_string(),
        };
        list.set_font_size(font);
        list.set_rows(areas.areas.iter().map(|a| ListRow::new(a.name.clone()).detail(status(a)).trail(Trail::Chevron)).collect());
        list.set_selected(None);
        list.set_rect(ox + font * 0.3, y - row * 0.5, cw - font * 0.6, list.extent());
        list.render_content_into(canvas, text, clip, None);
        let _ = (right, small);
        rows
    }

    /// One area: its detail on a slider (texel size, cells and an estimate, or what is on the device), a download's progress, then its actions.
    #[allow(clippy::too_many_arguments)]
    #[allow(clippy::too_many_arguments)]
    fn paint_area(canvas: &mut Canvas, text: &mut TextRenderer, pills: &mut Pills, font: f32, ox: f32, cw: f32, gear: (f32, f32, f32), areas: &AreasView, i: usize, sliders: &mut [Slider], depth: u8) -> Vec<(f32, f32, AreaRow)> {
        let x0 = ox + font * 0.9;
        let sw = cw - font * 1.8;
        let row = font * 1.6;
        let mut y = gear.1 + gear.2 + font * 0.9 + row * 0.5;
        let title = TextStyle::new(font, hue::text());
        let small = TextStyle::new(font * 0.8, hue::readout());
        let dim = TextStyle::new(font * 0.72, hue::readout_dim());
        let mut rows = Vec::new();
        let Some(a) = areas.areas.get(i) else { return rows };
        text.draw_text_left(canvas, &format!("\u{2039}  {}", a.name), x0, y, &title, None, None);
        rows.push((y, row * 0.5, AreaRow::Back));
        y += row * 1.4;
        // The detail: the texel's edge at the depth, the depth itself small beside it.
        let m = mahere_tiles::texel_m(depth);
        let edge = if m >= 10.0 { format!("{m:.0} m") } else { format!("{m:.1} m") };
        text.draw_text_left(canvas, "Detail", x0, y, &dim, None, None);
        text.draw_text_left(canvas, &format!("{edge} texels"), x0 + font * 3.2, y, &small, None, None);
        y += font * 0.9;
        if let Some(sl) = sliders.first_mut() {
            sl.set_rect(x0 + sw * 0.5, y, sw, font * 1.1);
            sl.render_content_into(canvas, None, HIT_NONE);
        }
        y += font * 1.6;
        // Two short lines: the cells, then the bytes.
        let (cells, bytes) = match (a.progress, a.fetched) {
            (Some((done, total, bytes)), _) => (format!("{done} of {total} cells"), format!("{} so far", bytes_text(bytes))),
            (None, Some(b)) => (format!("{} cells  \u{b7}  depth {depth}", a.cells), format!("{} on this device", bytes_text(b))),
            (None, None) => (format!("{} cells  \u{b7}  depth {depth}", a.cells), format!("about {}", bytes_text(a.est_bytes))),
        };
        text.draw_text_left(canvas, &cells, x0, y, &small, None, None);
        y += font * 0.9;
        text.draw_text_left(canvas, &bytes, x0, y, &small, None, None);
        y += font * 0.9;
        // A download's progress as a bar.
        if let Some((done, total, _)) = a.progress {
            let th = (font * 0.28).max(3.0);
            let t = if total > 0 { done as f32 / total as f32 } else { 0.0 };
            paint::fill_rect(canvas, x0 as isize, (y - th * 0.5) as isize, (sw * t) as isize, th as isize, hue::slider_fill(), None, None);
            paint::fill_rect(canvas, x0 as isize, (y - th * 0.5) as isize, sw as isize, th as isize, hue::slider_track(), None, None);
            y += font * 0.9;
        }
        y += row * 0.6;
        let actions: Vec<(&str, AreaRow)> = if a.progress.is_some() {
            vec![("\u{25a0}  Cancel", AreaRow::Cancel)]
        } else if a.fetched.is_some() {
            vec![("Download again", AreaRow::Refresh)]
        } else {
            vec![("Download", AreaRow::Download)]
        };
        for (label, r) in actions.into_iter().chain([("\u{203a}  Share", AreaRow::Share), ("\u{25cb}  Show selection", AreaRow::Show), ("\u{2715}  Delete", AreaRow::Delete)]) {
            pills.draw_fit(canvas, text, x0, y, label, false, font * 0.85, None);
            rows.push((y, row * 0.5, r));
            y += row;
        }
        rows
    }

    /// The tracks page: the recording's numbers while one runs, then every saved track, newest first, a row each with its distance, time and average, a chevron to its page.
    #[allow(clippy::too_many_arguments)]
    fn paint_tracks(canvas: &mut Canvas, text: &mut TextRenderer, list: &mut List, font: f32, ox: f32, cw: f32, gear: (f32, f32, f32), tracks: &TracksView, recording: bool, show_title: bool, clip: Option<paint::Clip>) -> Vec<(f32, f32, TrackRow)> {
        let x0 = ox + font * 0.9;
        let row = font * 1.6;
        let mut y = gear.1 + gear.2 + font * 0.9 + row * 0.5;
        let title = TextStyle::new(font, hue::text());
        let label = TextStyle::new(font * 0.72, hue::readout_dim());
        let value = TextStyle::new(font * 0.8, hue::readout());
        let mut rows = Vec::new();
        if show_title {
            text.draw_text_left(canvas, "\u{2039}  Tracks", x0, y, &title, clip, None);
        }
        rows.push((y, row * 0.5, TrackRow::Back));
        y += row * 1.2;
        if recording {
            text.draw_text_left(canvas, "Recording now", x0, y, &title, clip, None);
            y += row * 0.8;
            match &tracks.live {
                Some(n) if n.fixes > 0 => {
                    for (l, v) in track_lines(n) {
                        text.draw_text_left(canvas, l, x0, y, &label, clip, None);
                        text.draw_text_left(canvas, &v, x0 + font * 5.2, y, &value, clip, None);
                        y += font * 0.95;
                    }
                }
                _ => {
                    text.draw_text_left(canvas, "Waiting for a fix", x0, y, &value, clip, None);
                    y += font * 0.95;
                }
            }
            y += row * 0.4;
        }
        if tracks.shown.is_some() {
            text.draw_text_left(canvas, "\u{2715}  Hide the shown track", x0, y, &value, clip, None);
            rows.push((y, row * 0.5, TrackRow::Hide));
            y += row;
        }
        if tracks.tracks.is_empty() {
            text.draw_text_left(canvas, "No saved tracks yet", x0, y, &label, clip, None);
            return rows;
        }
        list.set_font_size(font);
        list.set_rows(tracks.tracks.iter().map(|t| ListRow::new(t.when.clone()).detail(track_brief(&t.numbers)).trail(Trail::Chevron)).collect());
        list.set_selected(tracks.shown);
        list.set_rect(ox + font * 0.3, y - row * 0.5, cw - font * 0.6, list.extent());
        list.render_content_into(canvas, text, clip, None);
        rows
    }

    /// One saved track: when it was recorded, its numbers, then show it on the map (or take it off) and delete it.
    #[allow(clippy::too_many_arguments)]
    fn paint_track(canvas: &mut Canvas, text: &mut TextRenderer, pills: &mut Pills, font: f32, ox: f32, cw: f32, gear: (f32, f32, f32), tracks: &TracksView, i: usize) -> Vec<(f32, f32, TrackRow)> {
        let x0 = ox + font * 0.9;
        let row = font * 1.6;
        let mut y = gear.1 + gear.2 + font * 0.9 + row * 0.5;
        let title = TextStyle::new(font, hue::text());
        let label = TextStyle::new(font * 0.72, hue::readout_dim());
        let value = TextStyle::new(font * 0.8, hue::readout());
        let mut rows = Vec::new();
        let Some(t) = tracks.tracks.get(i) else { return rows };
        text.draw_text_left(canvas, &format!("\u{2039}  {}", t.when), x0, y, &title, None, None);
        rows.push((y, row * 0.5, TrackRow::Back));
        y += row * 1.3;
        for (l, v) in track_lines(&t.numbers).into_iter().chain([("Fixes", t.numbers.fixes.to_string())]) {
            text.draw_text_left(canvas, l, x0, y, &label, None, None);
            text.draw_text_left(canvas, &v, x0 + font * 5.2, y, &value, None, None);
            y += font * 0.95;
        }
        y += row * 0.6;
        let shown = tracks.shown == Some(i);
        let actions = [if shown { ("\u{2715}  Hide from map", TrackRow::Hide) } else { ("\u{25cb}  Show on map", TrackRow::Show) }, ("\u{2715}  Delete", TrackRow::Delete)];
        let _ = cw;
        for (l, r) in actions {
            pills.draw_fit(canvas, text, x0, y, l, false, font * 0.85, None);
            rows.push((y, row * 0.5, r));
            y += row;
        }
        rows
    }

    /// The pen's mixer: the colour as a swatch, then red, green, blue and opacity sliders.
    #[allow(clippy::too_many_arguments)]
    fn paint_pen(canvas: &mut Canvas, text: &mut TextRenderer, font: f32, ox: f32, cw: f32, gear: (f32, f32, f32), sliders: &mut [Slider], vals: [f32; 4], title_word: &str) {
        let x0 = ox + font * 0.9;
        let mut y = gear.1 + gear.2 + font * 0.9 + font * 0.8;
        let title = TextStyle::new(font, hue::text());
        let small = TextStyle::new(font * 0.8, hue::readout());
        let dim = TextStyle::new(font * 0.72, hue::readout_dim());
        text.draw_text_left(canvas, &format!("\u{2039}  {title_word}"), x0, y, &title, None, None);
        y += font * 1.6;
        // The swatch: the colour at its opacity over the panel, as a stroke would sit over a dark ground.
        let sw = cw - font * 1.8;
        let blended = pen_swatch([vals[0] as u8, vals[1] as u8, vals[2] as u8, vals[3] as u8]);
        paint::fill_rect(canvas, x0 as isize, y as isize, sw as isize, (font * 1.6) as isize, blended, None, None);
        y += font * 2.4;
        let labels = ["R", "G", "B", "A"];
        for (i, sl) in sliders.iter_mut().enumerate() {
            text.draw_text_left(canvas, labels[i], x0, y, &dim, None, None);
            text.draw_text_left(canvas, &format!("{}", vals[i] as u8), x0 + font * 4.5, y, &small, None, None);
            y += font * 0.9;
            sl.set_rect(x0 + sw * 0.5, y, sw, font * 1.1);
            sl.render_content_into(canvas, None, HIT_NONE);
            y += font * 1.7;
        }
    }
}

/// The pen's colour as a swatch: the opaque swatch mixed over the panel by the pen's opacity, so a faint pen shows faint.
fn pen_swatch(rgba: [u8; 4]) -> u32 {
    let full = swatch([rgba[0], rgba[1], rgba[2]]);
    let a = rgba[3] as f32 / 255.0;
    let mix = |shift: u32| -> u32 {
        let s = ((full >> shift) & 255) as f32;
        let bg = ((hue::panel_bg() >> shift) & 255) as f32;
        ((bg + (s - bg) * a).round() as u32) << shift
    };
    0xFF00_0000 | mix(16) | mix(8) | mix(0)
}

/// A legend swatch of an authored theme colour, as the map shows it unlit (through the same display encode), opaque, in fluor's stored form.
fn swatch(c: [u8; 3]) -> u32 {
    let c = mahere_engine::colour::Display::default().swatch(c);
    (theme::dark(theme::fmt(((c[0] as u32) << 16) | ((c[1] as u32) << 8) | c[2] as u32)) & 0x00FF_FFFF) | 0xFF00_0000
}

#[cfg(test)]
mod typed_place_tests {
    #[test]
    fn a_typed_world_code_or_degrees_is_a_place() {
        let row = super::Panel::typed_place("  Holly STINKY biggest, canopy pneumatic quarterly silent ").expect("a world code");
        assert!((row.lat - 47.445453).abs() < 1e-4 && (row.lon + 121.423522).abs() < 1e-4, "{row:?}");
        assert!(row.detail.starts_with("World code"));
        let row = super::Panel::typed_place("47.4455, -121.4235").expect("degrees");
        assert!((row.lat - 47.4455).abs() < 1e-9 && (row.lon + 121.4235).abs() < 1e-9);
        assert!(super::Panel::typed_place("holly stinky biggest canopy pneumatic quarterly loud").is_none(), "a code that does not check out");
        assert!(super::Panel::typed_place("snow lake").is_none());
    }
}
