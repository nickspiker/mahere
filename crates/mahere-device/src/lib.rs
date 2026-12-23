//! Mahere on a touch device: the app Android and ferros both run (mahere-android's JNI shell, mahere-ferros's process), the shared MapCore under fluor's touch shells, plus the raw two-finger gesture solve and the GPS fix.
//!
//! Gesture philosophy (Nick's spec): no gesture recognizers, no slop radius, no focal-point abstraction. Two fingers are two point correspondences; with rotation locked the solve is scale = finger-distance ratio and the geographic midpoint pinned under the screen midpoint — applied per raw touch event, so the map locks to the fingers from the first event.
//! Rotation joins when the camera grows a bearing.
//!
//! Single-finger events forward into the platform's fluor shell (which synthesizes MouseInput/CursorMoved); the shell's synthetic MouseWheel (meant for scrolly apps) is swallowed — zoom belongs to the two-finger solve.
//!
//! The map draws on the platform's GPU where it has one (`G`: Android's Vulkan host) and on the CPU raster otherwise (ferros, whose GPU is not a wgpu adapter, and Android without Vulkan): the map, its lettering and the panel composed here, as the desktop does on its CPU path.

use fluor::coord::Coord as Px;
use fluor::event::{CursorIcon, ElementState, Event as FEvent, MouseButton};
use fluor::host::EventResponse;
use fluor::host::app::{Context, FluorApp};
use fluor::paint::pack_argb;
use mahere_engine::{Camera, GpsFix, MapCore};
use mahere_panel::{Controls, Panel, Readouts};
use std::time::{Duration, Instant};

pub mod coast;

/// Seconds since the app first asked: the clock where the host gives none (`DeviceApp::clock`).
fn since_start() -> f64 {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs_f64()
}

/// The platform's GPU map host, as the app needs it: the lettering it laid out, to name what a tap lands on. Android's Vulkan host is one; a platform with none uses [`NoGpu`].
pub trait MapGpu {
    fn labeller(&self) -> &mahere_panel::labels::Labeller;
}

/// No GPU map host: the map draws on the CPU raster (ferros: its Mali is driven by its own gpu process, not a wgpu adapter).
pub enum NoGpu {}

impl MapGpu for NoGpu {
    fn labeller(&self) -> &mahere_panel::labels::Labeller {
        match *self {}
    }
}

pub struct TwoFinger {
    /// The ground under the screen midpoint at the gesture's start, which the gesture keeps there.
    pub geo_mid: (f64, f64),
    pub d0: f64,
    /// The view at the gesture's start: every update is built from it.
    pub cam0: Camera,
    /// Screen angle of the finger vector at capture.
    pub alpha0: f64,
    /// The ground each finger came down on, which `MapCore::hold_two` keeps under it.
    pub ga: (f64, f64),
    pub gb: (f64, f64),
    /// The last updates' views and when, for the console at the lift (2026-11-29, "still jerky": whether the view jumps as a finger lifts).
    pub recent: Vec<(Instant, Camera)>,
    /// The fingers' places at the last update and when (the app's clock, seconds), and each finger's own speed on the glass: what the one that stays had when the other lifts (`DeviceApp::two_lift`).
    pub la: ((f64, f64), f64),
    pub lb: ((f64, f64), f64),
    pub fa: coast::Speed,
    pub fb: coast::Speed,
}

pub struct DeviceApp<G: MapGpu = NoGpu> {
    pub map: MapCore,
    /// Why `tick` asked for a frame beyond the map's own (`MapCore::tick_why`), counted: a search landed, the panel dirty, the lettering landed.
    pub tick_why: [u64; 3],
    /// The loading ring's bookkeeping: when the view began waiting for cells, the count in and when it last grew, and when the last wait ended.
    load_began: Option<Instant>,
    load_got: (u32, Instant),
    load_ended: Option<Instant>,
    /// The panel asked to be painted again since a host that paints it itself last looked (`tick` takes its dirty flag): a GPU host's overlay repaints it on this as well as on its own key (ferros, 2026-11-12: a font pack arriving marked the panel dirty every tick until a paint loaded it, the GPU host never painted it for that, and the still map drew at the panel's rate).
    pub panel_changed: bool,
    /// The last [`DeviceApp::paint_panel`]'s µs in the panel's own paint, of all it took (the readouts and the measure first).
    pub panel_paint_us: u64,
    /// How many times the panel has changed: a host that keeps a frame waiting knows by this whether the frame is still the panel's (a flag set and taken back would tell it twice, and the same frame be planned again; 2026-11-29: each press on a still map ran the nine-sample map twice on ferros).
    pub panel_gen: u64,
    /// Whether the map is lettered (place names laid out by the labeller and drawn over it): a host that draws the map itself without the lettering turns it off, and with it the labeller's layouts, its glyph atlases and the font packs only place names ask for (ferros's GPU map, 2026-11-12: lettered every time the view rested, never drawn, with the Chinese, Korean and Japanese packs, 37 MiB, loaded for it). On by default.
    pub lettering: bool,
    /// The way of travel routes take (1 car, 2 bike, 3 foot), kept while no route mode is on; whether the search card is up, and whether the keyboard was last asked up for it.
    pub travel_pref: u8,
    pub searching: bool,
    pub keyboard_up: bool,
    /// The search running on its own thread; the worker's cache of cells' names.
    pub search_rx: Option<std::sync::mpsc::Receiver<(Vec<mahere_engine::search::Found>, Vec<mahere_tiles::addr::Found>)>>,
    /// Address documents for the geocoder: the vault's copies, else the bucket's (Nick 2026-10-27).
    pub docs: Option<std::sync::Arc<mahere_store::VaultDocs>>,
    /// The query typed while a search ran, for the next (Nick 2026-10-26: "search sticks hard" — every keystroke started a search and they queued behind one another).
    pub search_next: Option<String>,
    pub search_cache: std::sync::Arc<std::sync::Mutex<mahere_engine::labels::NamesCache>>,
    /// A route pin held by the finger.
    pub pin_drag: Option<mahere_engine::Pin>,
    pub w: usize,
    pub h: usize,
    pub dragging: bool,
    /// The farthest the finger has been from where it pressed, pixels: under [`Self::tap_slop`] at release is a tap.
    pub travel: f64,
    /// Where the finger pressed.
    pub press_at: (f64, f64),
    /// A second finger touched during this press.
    pub had_two: bool,
    /// A finger down on the map with the panel open: the panel closes when it lifts, unless a second finger came (a pinch sizes the interface or the lettering, Nick 2026-10-26) or it travelled.
    pub close_on_lift: bool,
    pub pinched: bool,
    /// A stroke of the pen or a selection in progress; the touch that is drawing is a stylus; its pressure; when a stylus last touched, since while the pen is out fingers only navigate.
    pub drawing: bool,
    pub stylus: bool,
    /// The stylus is erasing: its eraser end, or its side button held.
    pub erasing: bool,
    pub pressure: f32,
    pub stylus_seen: Option<Instant>,
    /// What the phone says about its pen being out (Samsung's slot broadcast, or a stylus hover); None when it has said nothing, and the last stylus touch decides.
    pub pen_out: Option<bool>,
    pub last_cursor: (f64, f64),
    pub two: Option<TwoFinger>,
    /// The one finger's own travel on the glass by the touch reports' own times: the speed it goes on at when it lifts (coast.rs).
    pub speed: coast::Speed,
    /// When the fingers last moved the map, and when `last_cursor` was taken (the app's clock, seconds).
    pub moved_at: f64,
    pub cursor_at: f64,
    /// The fingers that lifted from the map and go on (coast.rs `Ghost`; two at most, the solve's), stepped each tick from `coast_at`; and where the finger still down was at the last step, its travel since being the speed they come toward.
    pub ghosts: Vec<coast::Ghost>,
    pub coast_at: f64,
    pub ghost_ref: (f64, f64),
    /// How far the map has gone on with no finger down, the ghosts' mean travel summed: said on the console when they stop, to check a fling's reach.
    pub coast_run: f64,
    /// The time of the touch report being handled (seconds on `clock`), set by a host whose reports carry their own (ferros: the driver's read time); None, the clock as the event is handled.
    pub touch_at: Option<f64>,
    /// The app's clock, seconds from any start: a host whose touch reports are timed by another clock gives that one.
    pub clock: fn() -> f64,
    /// Re-anchor the next CursorMoved instead of panning (finger handoff after a pinch would otherwise jump by the stale delta).
    pub suppress_move: bool,
    pub centered_once: bool,
    pub store: Option<std::sync::Arc<mahere_store::Store>>,
    /// The dated cell cache, flushed at the pause moment.
    pub cells_cache: Option<std::sync::Arc<mahere_store::VaultCells>>,
    pub recorder: Option<std::sync::Arc<std::sync::Mutex<mahere_store::TrackRecorder>>>,
    /// Recording a track (Nick 2026-10-13): fixes go to the recorder only while this is on, and the activity runs the track service, which owns the GPS meanwhile.
    pub recording: bool,
    pub fixes_since_save: u32,
    /// The view and the route as last saved ([`Self::save_at_rest`]).
    pub session_saved: u64,
    /// The recorded tracks (Nick 2026-11-21: a track "doesn't save to map and disappears when you're done... no data for the track"): the saved ones newest first with their numbers, the recording's numbers as it grows, the saved one drawn on the map, and a list a background load has made ready.
    pub tracks: Vec<(i64, mahere_store::TrackStats)>,
    pub track_live: mahere_store::TrackStats,
    pub track_shown: Option<i64>,
    pub tracks_fresh: std::sync::Arc<std::sync::Mutex<Option<Vec<(i64, mahere_store::TrackStats)>>>>,
    pub persist: Persist,
    /// The GPU path, created on the first draw; None after a failure means the CPU present is in use.
    pub gpu: Option<G>,
    pub gpu_failed: bool,
    /// Draws that panicked inside wgpu; the host is remade each time, until a few in a row.
    pub gpu_panics: u32,
    /// The latest short bracket from the front camera (its stop, the binned frame): the long frame's clipped bins take their light from it.
    pub probe_short: Option<(u32, mahere_engine::probe::Binned)>,
    /// The UI's scale, pinched while the panel is open; the last finger distance of such a pinch.
    pub ui_ru: f32,
    pub ui_pinch: Option<f64>,
    /// Where the first finger came down, and whether a pinch with the panel open began there on the panel (the interface size) or on the map (the map's lettering).
    pub first_down: (f64, f64),
    pub pinch_on_panel: bool,
    pub panel: Panel,
    /// Font packs (Nick 2026-10-16), shared by the panel and the GPU host's labels.
    pub fonts: std::sync::Arc<mahere_panel::fonts::FontPacks>,
    /// Bytes the cell cache may hold; purged to it at the pause moment.
    pub cache_budget: u64,
    pub data_dir: Option<String>,
    /// The saved areas, and a file written for the share sheet, taken by the touch that asked for it.
    pub areas: mahere_engine::areas::Areas,
    pub share_file: Option<String>,
    /// When the panel last repainted for a download's progress: a few times a second, not every frame.
    pub areas_shown: Instant,
    /// Updates (after Photon's): the channels' builds, a download, and a verified APK waiting for the activity to install.
    pub updater: mahere_update::Updater,
    pub install: Option<String>,
    /// The lettering on the CPU path (with a GPU host, the host letters the map), and when the camera last moved: labels are laid out a quarter second after it rests.
    pub labeller: mahere_panel::labels::Labeller,
    pub label_cam: ((u64, u64, u64, u64), Instant),
    /// The map with its lettering and the panel over it, the CPU path's frame.
    frame: Vec<u32>,
}

/// Vault writes, off the UI thread. The vault serialises every write through one queue, and the loader fills it with cells while the map streams: a settings save on the UI thread waited behind hundreds of them and the system killed the app as unresponsive. Touch, location and pause now hand their writes here and return at once.
pub struct Persist {
    pub tx: std::sync::mpsc::Sender<Box<dyn FnOnce() + Send>>,
    /// The latest settings not yet written; a burst of changes (a slider drag) collapses into one write.
    pub pending_settings: std::sync::Arc<std::sync::Mutex<Option<mahere_store::Settings>>>,
}

impl Persist {
    pub fn new() -> Persist {
        let (tx, rx) = std::sync::mpsc::channel::<Box<dyn FnOnce() + Send>>();
        std::thread::Builder::new()
            .name("mahere-persist".into())
            .spawn(move || {
                while let Ok(job) = rx.recv() {
                    job();
                }
            })
            .expect("persist thread");
        Persist { tx, pending_settings: Default::default() }
    }

    pub fn run(&self, job: impl FnOnce() + Send + 'static) {
        let _ = self.tx.send(Box::new(job));
    }

    pub fn settings(&self, store: std::sync::Arc<mahere_store::Store>, s: mahere_store::Settings) {
        let was_pending = self.pending_settings.lock().unwrap().replace(s).is_some();
        if !was_pending {
            let pending = self.pending_settings.clone();
            self.run(move || {
                let latest = pending.lock().unwrap().take();
                if let Some(s) = latest {
                    let _ = mahere_store::save_settings(&store, &s);
                }
            });
        }
    }
}

/// A gigabyte of cells until the slider says otherwise.
pub const DEFAULT_CACHE_BUDGET: u64 = 1 << 30;

/// The most the search's cache of cells' names may hold between searches: 32 MiB.
const SEARCH_NAMES_BYTES: usize = 1 << 25;

/// Free bytes on the volume holding `dir`, or none if it cannot be asked.
#[cfg(target_os = "android")]
fn free_bytes(dir: &str) -> Option<u64> {
    let c = std::ffi::CString::new(dir).ok()?;
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut st) } != 0 {
        return None;
    }
    Some(st.f_bavail as u64 * st.f_frsize as u64)
}

/// No volume on ferros: the cells live in the vault, whose room the kernel keeps (a free-space call is to come); the cache slider's top is what the cache holds.
#[cfg(not(target_os = "android"))]
fn free_bytes(_dir: &str) -> Option<u64> {
    None
}

impl<G: MapGpu> DeviceApp<G> {
    /// A search of the view for `query` over the cells the device keeps, on a thread of its own.
    /// One search at a time: a query typed while one runs waits as the next, the keystrokes between folded into it.
    pub fn start_search(&mut self, query: String) {
        if self.search_rx.is_some() {
            self.search_next = Some(query);
            return;
        }
        let cells = self.cells_cache.clone();
        let docs = self.docs.clone();
        let mut job = self.map.search_job(&query, self.w, self.h, Vec::new());
        let cache = self.search_cache.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            // An address typed: its places from its ZIP's document, or the ZIPs near the view.
            let addresses = docs.map(|d| mahere_engine::geocode::geocode(&job.query, (job.cam.lat(), job.cam.lon()), &*d)).unwrap_or_default();
            let Some(cells) = cells else {
                let _ = tx.send((Vec::new(), addresses));
                return;
            };
            // The cells the device keeps, listed on the worker: the index is long on a phone that has looked around.
            let t = std::time::Instant::now();
            job.cached = cells.keys(mahere_tiles::publish::Layer::Base);
            let mut cache = cache.lock().unwrap();
            // A worker's cache of names: bounded by its bytes, the cells farthest from the view let go first (it was a thousand cells, whatever each held: half a gigabyte of name planes at the most).
            let found = mahere_engine::search::run(&job, &mut cache, &mahere_panel::labels::tier);
            // What a search did, on the console (2026-11-27: on ferros it found nothing the owner could see, and said nothing).
            eprintln!("search: \"{}\": {} cells kept, {} found, {} addresses, {} ms", job.query, job.cached.len(), found.len(), addresses.len(), t.elapsed().as_millis());
            mahere_engine::labels::trim_cache(&mut cache, SEARCH_NAMES_BYTES, job.cam.lat(), job.cam.lon());
            let _ = tx.send((found, addresses));
        });
        self.search_rx = Some(rx);
    }

    /// The places a finished search found, onto the card: what each is and how far from the view's centre.
    pub fn poll_search(&mut self) -> bool {
        let Some(rx) = &self.search_rx else { return false };
        let Ok((found, addresses)) = rx.try_recv() else { return false };
        self.search_rx = None;
        if let Some(next) = self.search_next.take() {
            self.start_search(next);
        }
        let (clat, clon) = (self.map.cam.lat(), self.map.cam.lon());
        let m_lon = 111_320.0 * clat.to_radians().cos();
        // Typed addresses first: the address as found, how it was found, how far.
        let mut rows: Vec<mahere_panel::SearchRow> = addresses
            .into_iter()
            .map(|f| {
                let d = (((f.lat - clat) * 111_320.0).powi(2) + ((f.lon - clon) * m_lon).powi(2)).sqrt();
                mahere_panel::SearchRow { name: f.label, detail: format!("{} \u{b7} {}", f.detail, mahere_panel::length_text(d)), lat: f.lat, lon: f.lon }
            })
            .collect();
        let names: Vec<mahere_panel::SearchRow> = found
            .into_iter()
            .map(|f| {
                let n = mahere_tiles::Named { kind: f.kind, rank: f.rank, name: f.name.clone(), reference: f.reference.clone() };
                let d = (((f.lat - clat) * 111_320.0).powi(2) + ((f.lon - clon) * m_lon).powi(2)).sqrt();
                let name = if f.reference.is_empty() || f.reference == f.name { f.name.clone() } else if f.name.is_empty() { f.reference.clone() } else { format!("{} ({})", f.name, f.reference) };
                mahere_panel::SearchRow { name, detail: format!("{} \u{b7} {}", mahere_engine::named_kind(&n), mahere_panel::length_text(d)), lat: f.lat, lon: f.lon }
            })
            .collect();
        rows.extend(names);
        self.panel.set_found(rows);
        true
    }

    pub fn controls(&self) -> Controls {
        Controls { real_sun: self.map.real_sun, real_light: self.map.real_light, follow_heading: self.map.follow_heading, lock_to_fix: self.map.lock_to_fix, cache_budget: self.cache_budget, theme: self.map.theme, compressed: self.map.compressed(), tool: self.map.tool as u8, pen_rgba: self.map.pen_colour, track_rgba: self.map.track_rgba, marker_on: self.map.marker_on, marker_style: self.map.marker_style, travel: self.travel_pref, route: match self.map.route_mode {
            mahere_engine::RouteMode::Off => 0,
            mahere_engine::RouteMode::Directions => 1,
            mahere_engine::RouteMode::Navigate => 2,
        }, search: self.searching, record: self.recording, clear_ink: false, clear_sel: false, locate: false, north: false, ruler: self.map.ruler, contour_auto: self.map.contour_hold.is_none(), contour_interval: self.map.contour_hold.unwrap_or(self.map.contour_interval) }
    }

    /// A pinch with the panel open: the finger distance's ratio to the last event's scales the interface when it began on the panel, the map's lettering when it began on the map (Nick 2026-10-25: by where the first finger came down).
    pub fn ui_pinch(&mut self, x0: f64, y0: f64, x1: f64, y1: f64) {
        let d = ((x1 - x0).powi(2) + (y1 - y0).powi(2)).sqrt().max(1.0);
        match self.ui_pinch {
            None => self.pinch_on_panel = self.panel.covers(self.first_down.0 as f32, self.first_down.1 as f32),
            Some(prev) if self.pinch_on_panel => {
                self.ui_ru = (self.ui_ru * (d / prev) as f32).clamp(mahere_panel::RU_MIN, mahere_panel::RU_MAX);
                self.panel.set_ru(self.ui_ru);
            }
            Some(prev) => {
                let t = self.panel.label_scale() * (d / prev) as f32;
                self.panel.set_label_scale(t);
            }
        }
        self.ui_pinch = Some(d);
    }

    /// The editor's requests: a built-in is copied before it is edited, a field change is live, and closing the editor writes the theme to the vault.
    pub fn apply_theme_edits(&mut self) {
        for e in self.panel.take_theme_edits() {
            let save_current = |me: &Self| {
                if let Some(store) = &me.store {
                    let (store, t) = (store.clone(), me.map.current_theme().clone());
                    me.persist.run(move || mahere_store::themes::save(&store, &t));
                }
            };
            match e {
                mahere_panel::ThemeEdit::Set(f, v) => self.map.edit_theme(f, v),
                mahere_panel::ThemeEdit::Done => save_current(self),
                mahere_panel::ThemeEdit::Duplicate => {
                    self.map.duplicate_theme();
                    save_current(self);
                    self.save_settings();
                }
                mahere_panel::ThemeEdit::Reset => {
                    if self.map.reset_theme() {
                        save_current(self);
                    }
                }
                mahere_panel::ThemeEdit::CaptureLight => {
                    if self.map.capture_light() {
                        save_current(self);
                    }
                }
                mahere_panel::ThemeEdit::ClearLight => {
                    self.map.clear_light();
                    save_current(self);
                }
                mahere_panel::ThemeEdit::Delete => {
                    if let Some(name) = self.map.delete_theme() {
                        if let Some(store) = &self.store {
                            let store = store.clone();
                            self.persist.run(move || mahere_store::themes::delete(&store, &name));
                        }
                        self.save_settings();
                    }
                }
            }
        }
    }

    /// Apply what the panel changed and keep it.
    pub fn apply_controls(&mut self, ctl: Controls, mask: mahere_engine::LayerMask) {
        self.map.set_layers(mask);
        if ctl.real_sun != self.map.real_sun {
            self.map.set_real_sun(ctl.real_sun);
        }
        if ctl.real_light != self.map.real_light {
            self.map.set_real_light(ctl.real_light);
        }
        if ctl.compressed != self.map.compressed() {
            self.map.set_compressed(ctl.compressed);
        }
        if ctl.follow_heading != self.map.follow_heading {
            self.map.set_follow_heading(ctl.follow_heading);
        }
        if ctl.lock_to_fix != self.map.lock_to_fix {
            self.map.set_lock_to_fix(ctl.lock_to_fix);
        }
        self.cache_budget = ctl.cache_budget;
        if ctl.theme != self.map.theme {
            self.map.set_theme(ctl.theme);
        }
        // Routes (Nick 2026-10-25): directions between two pins or navigation from the fix, by the way of travel kept.
        self.travel_pref = ctl.travel.max(1);
        self.searching = ctl.search;
        let mode = match ctl.route {
            1 => mahere_engine::RouteMode::Directions,
            2 => mahere_engine::RouteMode::Navigate,
            _ => mahere_engine::RouteMode::Off,
        };
        self.map.set_route_mode(mode);
        let travel = if mode == mahere_engine::RouteMode::Off { None } else { travel_of(self.travel_pref) };
        if travel != self.map.travel {
            self.map.set_travel(travel);
            self.map.reroute();
        }
        if self.panel.take_swap() {
            self.map.swap_pins();
        }
        if !self.searching && self.map.found_at.take().is_some() {
            self.map.mark_dirty();
        }
        if let Some(act) = self.panel.take_search_act() {
            use mahere_panel::SearchAct;
            match act {
                SearchAct::Show(lat, lon) => {
                    self.map.found_at = Some((lat, lon));
                    self.map.go_to(lat, lon, None, self.w, self.h);
                }
                SearchAct::Go(lat, lon) => self.map.route_to((lat, lon), false, self.w, self.h),
                SearchAct::Route(lat, lon) => self.map.route_to((lat, lon), true, self.w, self.h),
                SearchAct::From(lat, lon) => self.map.set_pin(mahere_engine::Pin::A, (lat, lon)),
                SearchAct::To(lat, lon) => self.map.set_pin(mahere_engine::Pin::B, (lat, lon)),
            }
        }
        // The marker and the track's colour as the panel has them.
        self.map.set_marker(ctl.marker_on, ctl.marker_style);
        self.map.set_track_colour(ctl.track_rgba);
        if ctl.record != self.recording {
            self.recording = ctl.record;
            if let Some(rec) = &self.recorder {
                let rec = rec.clone();
                if self.recording {
                    // A recording starts on a clear map, a track of its own.
                    self.map.track_clear();
                    self.track_live = Default::default();
                    self.track_shown = None;
                    self.persist.run(move || rec.lock().unwrap().begin());
                } else {
                    // Stopping keeps the track drawn and its numbers shown, writes its last fixes, and lists it with the saved ones.
                    self.persist.run(move || rec.lock().unwrap().flush());
                    self.reload_tracks(false);
                }
            }
        }
        self.map.set_tool(match ctl.tool {
            1 => mahere_engine::ink::Tool::Pen,
            3 => mahere_engine::ink::Tool::Erase,
            2 => mahere_engine::ink::Tool::Select,
            _ => mahere_engine::ink::Tool::None,
        });
        self.map.set_pen_colour(ctl.pen_rgba);
        if ctl.clear_ink {
            self.map.clear_ink();
        }
        if ctl.clear_sel {
            self.map.clear_selection();
        }
        self.map.ruler = ctl.ruler;
        // Auto fits each view; off, the interval holds at what the panel gives (the slider's step, or the interval in use when Auto was unticked).
        if ctl.contour_auto {
            if self.map.contour_hold.is_some() {
                self.map.hold_contours(false);
            }
        } else if ctl.contour_interval > 0.0 {
            if self.map.contour_hold != Some(ctl.contour_interval) {
                self.map.contour_hold = Some(ctl.contour_interval);
                self.map.mark_dirty();
            }
        } else if self.map.contour_hold.is_none() {
            self.map.hold_contours(true);
        }
        if ctl.locate {
            self.map.locate(self.w, self.h);
        }
        if ctl.north {
            self.map.set_bearing(0.0);
        }
        self.save_settings();
    }

    /// What the areas pages asked: save the selection, change an area's detail, download, share, show, delete.
    /// What the Updates page asked: check, get a channel's build, automatic on or off.
    pub fn apply_update_acts(&mut self) {
        use mahere_panel::UpdateAct;
        use mahere_update::Channel;
        for act in self.panel.take_update_acts() {
            match act {
                UpdateAct::Check => self.updater.check(),
                UpdateAct::Get(i) => self.updater.get(if i == 0 { Channel::Release } else { Channel::Dev }),
                UpdateAct::Auto(on) => {
                    self.updater.auto = on;
                    self.save_settings();
                }
            }
        }
        let view = self.updates_view();
        self.panel.set_updates(view);
    }

    /// The Updates page's view of the updater.
    pub fn updates_view(&self) -> mahere_panel::UpdatesView {
        use mahere_update::{Channel, Known};
        let u = &self.updater;
        let line = |c: Channel| -> (String, String, bool) {
            let what = c.label();
            // The version as people read it, nothing else (Nick 2026-10-26: no build numbers).
            let split = |r: &mahere_update::Row| -> (String, String) { (mahere_update::short_name(&r.name), String::new()) };
            match u.known(c) {
                Known::Unchecked | Known::Checking => (capital(what), "checking\u{2026}".into(), false),
                Known::Failed(_) => (capital(what), "unavailable".into(), false),
                Known::Has(None) => (capital(what), "none for this device yet".into(), false),
                Known::Has(Some(r)) if u.offer(c).is_none() => {
                    let (n, _) = split(r);
                    (format!("{} {n}", capital(what)), "this build".into(), false)
                }
                Known::Has(Some(r)) => {
                    let (n, _) = split(r);
                    (format!("Get {what} {n}"), "tap to install".into(), !u.busy())
                }
            }
        };
        mahere_panel::UpdatesView {
            this: mahere_update::short_name(mahere_update::our_name()),
            channels: [line(Channel::Release), line(Channel::Dev)],
            status: u.status.clone(),
            progress: u.progress.map(|(d, t)| if t > 0 { d as f32 / t as f32 } else { 0.0 }),
            auto: u.auto,
        }
    }

    pub fn apply_area_acts(&mut self) {
        use mahere_panel::AreaAct;
        for act in self.panel.take_area_acts() {
            match act {
                AreaAct::Save => {
                    let depth = self.map.area_depth();
                    if let Some(i) = self.areas.save_selection(&self.map.user, depth) {
                        self.panel.show_area(i, depth);
                    }
                }
                AreaAct::SetDepth(i, d) => self.areas.set_depth(i, d),
                AreaAct::Download(i) => self.areas.download(i, false),
                AreaAct::Refresh(i) => self.areas.download(i, true),
                AreaAct::Cancel(i) => self.areas.cancel(i),
                AreaAct::Share(i) => {
                    if let (Some(dir), Some((name, bytes))) = (&self.data_dir, self.areas.share_bytes(i)) {
                        let share = std::path::PathBuf::from(dir).join("share");
                        let _ = std::fs::create_dir_all(&share);
                        let path = share.join(format!("{}.vsf", name.replace(' ', "-")));
                        match std::fs::write(&path, &bytes) {
                            Ok(()) => self.share_file = Some(path.to_string_lossy().to_string()),
                            Err(e) => eprintln!("share: writing {}: {e}", path.display()),
                        }
                    }
                }
                AreaAct::Show(i) => {
                    if let Some(e) = self.areas.list.get(i) {
                        let planes = e.area.cells.clone();
                        self.map.show_selection(planes);
                        self.panel.close();
                    }
                }
                AreaAct::Delete(i) => self.areas.delete(i),
            }
        }
    }

    /// The saved tracks read again off the interface's thread, after whatever the persist queue holds (a stopped recording's last chunk); with `recover`, recordings from before the track index found first (once, its marker in the vault). The list lands in `tracks_fresh` for the next frame.
    pub fn reload_tracks(&mut self, recover: bool) {
        let (Some(store), fresh) = (self.store.clone(), self.tracks_fresh.clone()) else { return };
        self.persist.run(move || {
            if recover {
                let n = mahere_store::recover_tracks(&store);
                if n > 0 {
                    eprintln!("tracks: {n} recordings from before the index found again");
                }
            }
            let mut list: Vec<(i64, mahere_store::TrackStats)> = mahere_store::tracks(&store).into_iter().map(|s| (s, mahere_store::TrackStats::of(&mahere_store::track_fixes(&store, s)))).filter(|(_, st)| st.fixes > 0).collect();
            list.reverse();
            *fresh.lock().unwrap() = Some(list);
        });
    }

    /// Fixes the recorder was handed, counted into the recording's numbers.
    pub fn count_fixes(&mut self, fixes: &[mahere_store::Fix]) {
        for f in fixes {
            self.track_live.push(f);
        }
    }

    /// The tracks as the panel shows them, taken from a finished background load when there is one. Every frame, on either draw path.
    pub fn sync_tracks(&mut self) {
        if let Some(list) = self.tracks_fresh.lock().unwrap().take() {
            self.tracks = list;
        }
        let numbers = |s: &mahere_store::TrackStats| mahere_panel::TrackNumbers { metres: s.metres, seconds: s.seconds(), moving_s: s.moving_s, max_ms: s.max_ms, climb_m: s.climb_m, descent_m: s.descent_m, fixes: s.fixes };
        let view = mahere_panel::TracksView {
            tracks: self.tracks.iter().map(|(start, s)| mahere_panel::TrackView { when: when_text(*start), numbers: numbers(s) }).collect(),
            live: self.recording.then(|| numbers(&self.track_live)),
            shown: self.track_shown.and_then(|t| self.tracks.iter().position(|(s, _)| *s == t)),
        };
        self.panel.set_tracks(view);
    }

    /// What the tracks pages asked: a saved track drawn and framed, taken off, or deleted.
    pub fn apply_track_acts(&mut self) {
        use mahere_panel::TrackAct;
        for act in self.panel.take_track_acts() {
            match act {
                TrackAct::Show(i) => {
                    let (Some(store), Some(&(start, _))) = (&self.store, self.tracks.get(i)) else { continue };
                    let pts: Vec<(f64, f64)> = mahere_store::track_fixes(store, start).iter().map(mahere_store::Fix::lat_lon).collect();
                    if pts.is_empty() {
                        continue;
                    }
                    self.map.track_clear();
                    for &(lat, lon) in &pts {
                        self.map.track_push(lat, lon);
                    }
                    self.track_shown = Some(start);
                    // Framed: the track's box at the middle, as near as both its height and its width fit with an eighth to spare (the smaller scale of the two is the one where both fit).
                    let b = pts.iter().fold((90.0f64, 180.0f64, -90.0f64, -180.0f64), |b, &(la, lo)| (b.0.min(la), b.1.min(lo), b.2.max(la), b.3.max(lo)));
                    let (lat, lon) = ((b.0 + b.2) / 2.0, (b.1 + b.3) / 2.0);
                    let spare = 1. - 1. / ((1 << 3) as f64);
                    let fit_h = self.h as f64 * spare / (b.2 - b.0);
                    let fit_w = self.w as f64 * spare / ((b.3 - b.1) * lat.to_radians().cos());
                    let ppd = fit_h.min(fit_w);
                    self.map.go_to(lat, lon, ppd.is_finite().then_some(ppd), self.w, self.h);
                }
                TrackAct::Hide => {
                    if !self.recording {
                        self.map.track_clear();
                    }
                    self.track_shown = None;
                }
                TrackAct::Delete(i) => {
                    let (Some(store), Some(&(start, _))) = (self.store.clone(), self.tracks.get(i)) else { continue };
                    if self.track_shown == Some(start) {
                        self.track_shown = None;
                        self.map.track_clear();
                    }
                    self.tracks.remove(i);
                    self.persist.run(move || mahere_store::delete_track(&store, start));
                }
            }
        }
    }

    /// A shared area document taken in: kept, and opened.
    pub fn open_area(&mut self, bytes: &[u8]) {
        if let Some(i) = self.areas.import(bytes) {
            let depth = self.areas.list[i].area.depth;
            self.panel.show_area(i, depth);
        } else {
            eprintln!("area: not an area document ({} bytes)", bytes.len());
        }
    }

    pub fn save_settings(&self) {
        if let Some(store) = &self.store {
            let s = mahere_store::Settings { cache_budget: self.cache_budget, layer_bits: self.map.layers().bits() as u64, real_sun: self.map.real_sun, real_light: self.map.real_light, follow_heading: self.map.follow_heading, lock_to_fix: self.map.lock_to_fix, theme: self.map.theme as u64, compressed: self.map.compressed(), ui_ru: self.ui_ru, tool: self.map.tool as u8, pen_rgba: Some(self.map.pen_colour), travel: self.travel_pref, auto_update: self.updater.auto, record: self.recording, ruler: self.map.ruler, contour_hold: self.map.contour_hold, track_rgba: Some(self.map.track_rgba), marker_on: self.map.marker_on, marker_style: self.map.marker_style };
            self.persist.settings(store.clone(), s);
        }
    }

    /// The panel painted for a `w` × `h` frame, its readouts from the camera as it stands (what a frame composes in front of the map: the CPU path over its canvas, ferros's GPU kernel from `Panel::overlay_rgba`).
    pub fn paint_panel(&mut self, w: usize, h: usize) {
        let c = self.map.cam;
        let mut heading = c.bearing().to_degrees().rem_euclid(360.0);
        if heading > 180.0 {
            heading -= 360.0;
        }
        // The cache's figures show only on an open page: a closed panel, painted as the map moves, does not sum the cell index for them (thousands of entries, under the lock the loader writes it by).
        let cache = if self.panel.is_open() { self.cache_stats() } else { (0, 0) };
        let readouts = Readouts { lat: c.lat(), lon: c.lon(), gps_height: self.map.gps_sea_level(), elev: self.map.elevation_at(c.lat(), c.lon()), heading_deg: heading, m_per_px: 111_320.0 / c.ppd, frame_ms: self.map.last_frame_ms, resident: self.map.pool().map.len(), phone_heading: self.map.have_rotation.then(|| self.map.true_heading()), cache_used: cache.0, cache_max: cache.1, has_fix: self.map.gps.is_some(), contour_major_m: self.map.contour_major() };
        let measure = self.map.measure_view(w, h, Panel::strip_samples(w));
        self.sync_tracks();
        let (mask, ctl, areas) = (self.map.layers(), self.controls(), self.areas.view(self.map.user.has_selection()));
        let map = &self.map;
        let orb = |n: usize| map.orb(n);
        let t = Instant::now();
        self.panel.paint(w, h, mask, ctl, &readouts, measure.as_ref(), &map.themes, &areas, Some(&orb));
        self.panel_paint_us = t.elapsed().as_micros() as u64;
    }

    /// Whether the camera has rested a quarter second, when labels are laid out; a camera that moved since the last look starts the quarter second again.
    pub fn label_rest(&mut self) -> bool {
        let c = self.map.cam;
        let cam_key = (c.lat().to_bits(), c.lon().to_bits(), c.ppd.to_bits(), c.bearing().to_bits());
        if cam_key != self.label_cam.0 {
            self.label_cam = (cam_key, Instant::now());
        }
        self.label_cam.1.elapsed().as_millis() >= 250
    }

    /// What the cache holds and the most the slider may allow: what is held plus the free space.
    pub fn cache_stats(&self) -> (u64, u64) {
        let used = self.cells_cache.as_ref().map_or(0, |c| c.cached_bytes());
        let free = self.data_dir.as_deref().and_then(free_bytes).unwrap_or(0);
        (used, used + free)
    }

    /// When the touch being handled was reported: the host's time for it, else now.
    fn touch_time(&self) -> f64 {
        self.touch_at.unwrap_or_else(self.clock)
    }

    pub fn two_begin(&mut self, x0: f64, y0: f64, x1: f64, y1: f64) {
        // A finger landing takes the map back from any that go on, as a touch stops a fling.
        self.ghosts.clear();
        self.coast_run = 0.;
        // A second finger means a gesture, never a tap, however little the first one travelled; a stroke the first finger began is undone, the two fingers navigate, and the one left afterwards keeps navigating.
        if self.drawing {
            self.map.cancel_stroke();
            self.drawing = false;
        }
        self.had_two = true;
        // The ground under the screen midpoint, which the gesture keeps there: the mean of the two fingers' latitudes and longitudes is nowhere near it at a globe zoom, where the fingers can straddle a pole or the antimeridian (Nick 2026-10-09: the map jumped a region away on the second finger).
        let geo_mid = self.map.cam.screen_to_geo((x0 + x1) * 0.5, (y0 + y1) * 0.5, self.w, self.h);
        let d0 = ((x1 - x0).powi(2) + (y1 - y0).powi(2)).sqrt().max(1.0);
        self.two = Some(TwoFinger {
            geo_mid,
            d0,
            cam0: self.map.cam,
            alpha0: (y1 - y0).atan2(x1 - x0),
            ga: self.map.cam.screen_to_geo(x0, y0, self.w, self.h),
            gb: self.map.cam.screen_to_geo(x1, y1, self.w, self.h),
            recent: Vec::new(),
            la: ((x0, y0), self.touch_time()),
            lb: ((x1, y1), self.touch_time()),
            fa: coast::Speed::new(),
            fb: coast::Speed::new(),
        });
        self.dragging = false;
    }

    /// Full 4-DOF similarity solve: two finger correspondences determine pan+rotate+zoom. Scale from the distance ratio, the turn from the finger-vector angle's change, then the ground that was under the screen midpoint pinned under it.
    pub fn two_update(&mut self, x0: f64, y0: f64, x1: f64, y1: f64) {
        let Some(t) = &self.two else { return };
        let d = ((x1 - x0).powi(2) + (y1 - y0).powi(2)).sqrt().max(1.0);
        let alpha = (y1 - y0).atan2(x1 - x0);
        // From the view at the gesture's start every time, so nothing accumulates: the scale, the turn by the fingers' angle (a rotation of the ball about the view axis, never a bearing), then the anchor.
        let (geo_mid, cam0, d0, alpha0, ga, gb) = (t.geo_mid, t.cam0, t.d0, t.alpha0, t.ga, t.gb);
        self.map.cam = cam0;
        self.map.set_ppd(cam0.ppd * d / d0);
        self.map.rotate_view(alpha0 - alpha);
        // Each finger's ground held under it (2026-11-12: a turn about the camera point and the midpoint's ground put back left the fingers 5 pixels off theirs, a 45 degree twist a third of the screen from the view's centre at a region's scale; held, within a fiftieth of a pixel).
        let now = self.touch_time();
        self.map.hold_two(geo_mid, ga, gb, (x0, y0), (x1, y1), self.w, self.h);
        if let Some(t) = &mut self.two {
            // Each finger's own travel since it last moved and the time since: the speed it has when it lifts.
            // A finger's sample is taken when that finger moved (2026-12-22, komodo: the two fingers' records of one report come one after the other with one time, and taken together the second finger's travel always came with no time and was never kept, so it lifted with no speed).
            let ((ax, ay), wa) = t.la;
            if (x0, y0) != (ax, ay) {
                t.fa.push(x0 - ax, y0 - ay, now - wa);
                t.la = ((x0, y0), now);
            }
            let ((bx, by), wb) = t.lb;
            if (x1, y1) != (bx, by) {
                t.fb.push(x1 - bx, y1 - by, now - wb);
                t.lb = ((x1, y1), now);
            }
            if t.recent.len() == 4 {
                t.recent.remove(0);
            }
            t.recent.push((Instant::now(), self.map.cam));
        }
    }

    pub fn two_end(&mut self) {
        if let Some(t) = self.two.take() {
            // The gesture's last moves on the console: each one's turn, zoom and the centre's shift, and the time since the one before; a jump at the lift shows as a big last move.
            let (w, h) = (self.w, self.h);
            let moves: Vec<String> = t.recent.windows(2).map(|p| {
                let ((t0, a), (t1, b)) = (p[0], p[1]);
                let (x, y) = a.geo_to_screen(b.lat(), b.lon(), w, h);
                let (cx, cy) = Camera::centre(w, h);
                format!("{:.2} deg, x{:.3}, {:.1} px after {} ms", (b.bearing() - a.bearing()).to_degrees(), b.ppd / a.ppd, (x - cx).hypot(y - cy), (t1 - t0).as_millis())
            }).collect();
            eprintln!("two fingers lifted: the last moves {}; {} ms since the last", moves.join("; "), t.recent.last().map_or(0, |l| l.0.elapsed().as_millis()));
            // Keep panning with whichever finger remains, re-anchored: past the tap's slop already, so it pans from where it is, not from where the first finger pressed before the pinch (2026-11-29: "two finger orientation upon release jerks around", the map thrown by the whole way back to that press).
            self.dragging = true;
            self.suppress_move = true;
            self.travel = self.tap_slop();
        }
    }

    /// One of two fingers lifted, the other still down at (`x`, `y`): the gesture ends as `two_end` ends it, and the lifted finger goes on from where it left at the speed it had (coast.rs `Ghost`; the deck's rule, owner 2026-12-22: "Second finger coast is done. That should apply to the map too"), the map following it and the finger down together until it goes as that finger does.
    pub fn two_lift(&mut self, x: f64, y: f64) {
        let Some(t) = &self.two else { return };
        let now = self.touch_time();
        let (((ax, ay), wa), ((bx, by), wb)) = (t.la, t.lb);
        // The staying finger: the nearer of the two to where it is said to be. The other goes on.
        let a_stays = (x - ax).hypot(y - ay) <= (x - bx).hypot(y - by);
        let (stays, stayed, gone, at, was) = if a_stays { (t.fa, wa, t.fb, (bx, by), wb) } else { (t.fb, wb, t.fa, (ax, ay), wa) };
        // A finger that had stopped before the lift goes nowhere: each by when it last moved itself.
        let ghost = (now - was <= coast::STILL).then(|| {
            let (vx, vy) = gone.get();
            eprintln!("lift: one of two goes on from {:.0} {:.0} at {:.0} {:.0} px a second", at.0, at.1, vx, vy);
            coast::Ghost { x: at.0, y: at.1, vx, vy }
        });
        self.two_end();
        // The finger's place is known here, so its next move is its own travel whole: nothing to re-anchor. Its speed goes on from what it had beside the other.
        self.suppress_move = false;
        self.last_cursor = (x, y);
        self.cursor_at = now;
        self.speed = stays;
        self.moved_at = stayed;
        self.ghost_ref = (x, y);
        self.ghosts.extend(ghost);
        self.coast_at = (self.clock)();
    }

    /// The map moved as the points on it moved (`before` to `after`, the same point at the same place in both; the finger down and the ones going on alike): one point, the map follows it; more, their best-fit move, zoom and turn about their centroid (coast.rs `fit`), so what is under the fingers stays under them. Points with no spread move nothing, as on the deck.
    fn follow(&mut self, before: &[(f64, f64)], after: &[(f64, f64)]) {
        if before.len() == 1 {
            self.map.pan(after[0].0 - before[0].0, after[0].1 - before[0].1, self.w, self.h);
            return;
        }
        let Some((c0, c1, ratio, turn)) = coast::fit(before, after) else { return };
        let ground = self.map.cam.screen_to_geo(c0.0, c0.1, self.w, self.h);
        self.map.set_ppd(self.map.cam.ppd * ratio);
        self.map.rotate_view(-turn);
        self.map.place_anchor(ground.0, ground.1, c1.0, c1.1, self.w, self.h);
    }

    /// The fingers that lifted, to now (coast.rs `Ghost`): each toward the speed of the finger still down (its travel since the last step over the time) by the friction, toward rest with none down, and the map following them and the finger together. One that goes as the finger does is dropped; with none down they stay, a stopped one the others' still point, until all have stopped. True while any goes on.
    fn coast(&mut self) -> bool {
        if self.ghosts.is_empty() {
            return false;
        }
        let now = (self.clock)();
        let dt = now - self.coast_at;
        // WHY: a clock that has not moved since the last step (two ticks in one count) gives no time to move in, and the finger's speed below would be its travel over 0.
        if dt <= 0. {
            return true;
        }
        self.coast_at = now;
        // A finger is down on the map while a drag is on (the one left of a pinch); a second landing has dropped every ghost already.
        let down = self.dragging && self.two.is_none();
        let (mut before, mut after) = (Vec::with_capacity(3), Vec::with_capacity(3));
        let mut toward = (0., 0.);
        if down {
            let (was, is) = (self.ghost_ref, self.last_cursor);
            toward = ((is.0 - was.0) / dt, (is.1 - was.1) / dt);
            before.push(was);
            after.push(is);
            self.ghost_ref = is;
        }
        let mut going = false;
        let mut kept = Vec::with_capacity(self.ghosts.len());
        for mut g in std::mem::take(&mut self.ghosts) {
            before.push((g.x, g.y));
            let own = g.step(toward.0, toward.1, dt);
            after.push((g.x, g.y));
            going |= own;
            // With a finger down, one that goes as it does is one finger with it: dropped after this step's move.
            if own || !down {
                kept.push(g);
            }
        }
        self.follow(&before, &after);
        if !down {
            let n = before.len() as f64;
            let (mx, my) = before.iter().zip(&after).fold((0., 0.), |m, (b, a)| (m.0 + a.0 - b.0, m.1 + a.1 - b.1));
            self.coast_run += (mx / n).hypot(my / n);
            if !going {
                eprintln!("rest: the map went on {:.0} px after the lift", self.coast_run);
                self.coast_run = 0.;
            }
        }
        // None down: all stay until the last has stopped.
        self.ghosts = if down || going { kept } else { Vec::new() };
        !self.ghosts.is_empty()
    }

    pub fn on_gps(&mut self, fix: GpsFix) {
        if !self.centered_once {
            self.centered_once = true;
            let bearing = self.map.cam.bearing();
            self.map.cam.look_at(fix.lat, fix.lon, bearing);
            self.map.camera_moved(self.w, self.h);
        }
        self.map.set_gps(fix);
        // The session (camera and sun) refreshed every tenth fix; fixes are recorded by the track service's path while recording.
        self.fixes_since_save += 1;
        if self.fixes_since_save >= 10 {
            self.fixes_since_save = 0;
            self.save_session();
        }
    }

    /// How far a finger may wander and still tap: a 64th of the screen's span (its sides' harmonic mean), about 29 pixels on the Pro, 15 on a laptop. It was 12 pixels of path summed over every move (2026-11-27: on the Pro's 1344-pixel width that is a millimetre, and a finger held still wanders that far, so a tap to put a route's start down was taken for a pan, sometimes).
    fn tap_slop(&self) -> f64 {
        let (w, h) = (self.w as f64, self.h as f64);
        2. * w * h / (w + h) / ((1 << 6) as f64)
    }

    /// The finger at `(x, y)`: the farthest it has been from where it pressed.
    fn note_travel(&mut self, x: f64, y: f64) {
        let d = ((x - self.press_at.0).powi(2) + (y - self.press_at.1).powi(2)).sqrt();
        self.travel = self.travel.max(d);
    }

    /// The session saved once the view comes to rest somewhere new, or the pins or the route change: ferros has no pause to save on as Android does (2026-11-27: every relaunch on a new capsule started from the whole globe, the view never saved without a GPS fix).
    fn save_at_rest(&mut self) {
        use std::hash::{Hash, Hasher};
        if !self.label_rest() {
            return;
        }
        let c = self.map.cam;
        let mut hs = std::hash::DefaultHasher::new();
        (c.lat().to_bits(), c.lon().to_bits(), c.ppd.to_bits(), c.bearing().to_bits(), self.map.marks_state()).hash(&mut hs);
        let key = hs.finish();
        if key != self.session_saved {
            self.session_saved = key;
            self.save_session();
        }
    }

    pub fn save_session(&self) {
        if let Some(store) = &self.store {
            let c = &self.map.cam;
            let (route_mode, travel, pin_a, pin_b, nav_to) = self.map.route_state();
            let s = mahere_store::Session { lat: c.lat(), lon: c.lon(), ppd: c.ppd, bearing: c.bearing(), sun_az: self.map.sun_az as f64, sun_alt: self.map.sun_alt as f64, route_mode, travel, pin_a, pin_b, nav_to, window: None };
            let store = store.clone();
            self.persist.run(move || {
                let _ = mahere_store::save_session(&store, &s);
            });
        }
    }
}

impl<G: MapGpu> FluorApp for DeviceApp<G> {
    type UserEvent = ();

    fn title(&self) -> &str {
        mahere_panel::APP_NAME
    }

    fn init(&mut self, _ctx: &mut Context) {}

    fn on_resize(&mut self, width: u32, height: u32, _ctx: &mut Context) {
        self.w = width as usize;
        self.h = height as usize;
        self.map.camera_moved(self.w, self.h);
    }

    fn on_event(&mut self, event: &FEvent, ctx: &mut Context) -> EventResponse {
        match event {
            FEvent::MouseInput { state: ElementState::Pressed, button: MouseButton::Left } => {
                // A finger down stops the map where it is: it takes the map back from any that go on, and its speed is taken from here.
                // One that caught a map going on is no tap, however little it travels (2026-12-23, komodo: a touch that stopped a fling measured to the ground under it, far from where the fling began, and the map answered nothing for 27 seconds).
                let caught = !self.ghosts.is_empty();
                self.ghosts.clear();
                self.coast_run = 0.;
                self.speed = coast::Speed::new();
                self.cursor_at = self.touch_time();
                // The panel first: the gear and its rows take the tap; the map gets the rest.
                let mut mask = self.map.layers();
                let mut ctl = self.controls();
                let was_open = self.panel.is_open();
                if self.panel.tap(ctx.cursor_x as f32, ctx.cursor_y as f32, self.w, self.h, &mut mask, &mut ctl, &self.map.themes) {
                    self.apply_controls(ctl, mask);
                    self.apply_theme_edits();
                    self.apply_area_acts();
                    self.apply_track_acts();
                    self.apply_update_acts();
                    if self.panel.take_clear_measure() {
                        self.map.clear_measure();
                    }
                    self.dragging = false;
                    return EventResponse::Handled;
                }
                // With the panel open the map takes no gesture: a tap on it closes the panel and nothing else, decided when the finger lifts. On ferros the split leaves the top half the map's.
                if was_open && !self.panel.map_takes(ctx.cursor_x as f32, ctx.cursor_y as f32) {
                    self.close_on_lift = true;
                    self.pinched = false;
                    self.travel = 0.0;
                    self.press_at = (ctx.cursor_x as f64, ctx.cursor_y as f64);
                    self.last_cursor = self.press_at;
                    self.dragging = false;
                    return EventResponse::Handled;
                }
                // A route pin under the finger is picked up and moved, not the map; a press on it that never travels is a tap, as anywhere (2026-11-27: a tap near the end pin to put the start down picked the end pin up instead, and nothing was placed).
                if self.two.is_none() {
                    if let Some(pin) = self.map.pin_at(ctx.cursor_x as f64, ctx.cursor_y as f64, self.w, self.h) {
                        self.pin_drag = Some(pin);
                        self.dragging = true;
                        self.travel = 0.0;
                        self.had_two = false;
                        self.press_at = (ctx.cursor_x as f64, ctx.cursor_y as f64);
                        self.last_cursor = self.press_at;
                        return EventResponse::Handled;
                    }
                }
                if self.two.is_none() {
                    self.dragging = true;
                    self.travel = 0.0;
                    self.had_two = caught;
                    self.press_at = (ctx.cursor_x as f64, ctx.cursor_y as f64);
                    self.last_cursor = self.press_at;
                    // The S Pen always writes on the map: the tool picked, or the pen with none (Nick 2026-10-13).
                    // A finger draws only with a tool on, and not while the pen is out (a pen touched in the last few seconds), when fingers only navigate (Nick 2026-10-10).
                    use mahere_engine::ink::Tool;
                    let pen_out = self.pen_out.unwrap_or_else(|| self.stylus_seen.is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(3)));
                    let job = match (self.stylus, self.map.tool) {
                        _ if self.stylus && self.erasing => Tool::Erase,
                        (true, Tool::None) => Tool::Pen,
                        (true, t) => t,
                        (false, _) if pen_out => Tool::None,
                        (false, t) => t,
                    };
                    if job != Tool::None {
                        self.map.begin_stroke_as(job, ctx.cursor_x as f64, ctx.cursor_y as f64, self.pressure as f64, self.w, self.h);
                        self.drawing = true;
                        ctx.window.request_redraw();
                    }
                }
                EventResponse::Handled
            }
            FEvent::MouseInput { state: ElementState::Released, button: MouseButton::Left } => {
                // A press on the layer list acts when it lifts without having scrolled.
                let mut mask = self.map.layers();
                let mut ctl = self.controls();
                if self.panel.release(&mut mask, &mut ctl) {
                    self.apply_controls(ctl, mask);
                }
                self.apply_area_acts();
                self.apply_track_acts();
                self.apply_update_acts();
                if std::mem::take(&mut self.close_on_lift) {
                    if !self.pinched && self.travel < self.tap_slop() {
                        self.panel.close();
                        self.save_settings();
                    }
                    self.pinched = false;
                    return EventResponse::Handled;
                }
                if self.drawing {
                    self.map.end_stroke(self.w, self.h);
                    self.drawing = false;
                    self.dragging = false;
                    ctx.window.request_redraw();
                    return EventResponse::Handled;
                }
                // A pin put down: the route asked for again from where it lies. One that never moved was a tap.
                if self.pin_drag.take().is_some() && self.travel >= self.tap_slop() {
                    self.map.reroute();
                    self.dragging = false;
                    ctx.window.request_redraw();
                    return EventResponse::Handled;
                }
                // A press and release that never travelled is a tap: a new measurement to that point.
                if self.dragging && self.two.is_none() && !self.had_two && self.travel < self.tap_slop() && self.panel.is_open() {
                    // A tap on the map while the pages are up (ferros's split leaves the map its half) puts them away and does nothing else; a pan or a pinch there still moves the map (owner 2026-11-29: "tapping on the map whilist the menu is up should exit, pan and orient should still work tho").
                    self.panel.close();
                    self.save_settings();
                    ctx.window.request_redraw();
                } else if self.dragging && self.two.is_none() && !self.had_two && self.travel < self.tap_slop() {
                    // A label under the finger names what it letters first.
                    // The lettering drawn: the GPU host's where it letters the map, else this app's own (ferros, whose GPU map draws this app's labeller's lettering too).
                    let labeller = self.gpu.as_ref().map_or(&self.labeller, |g| g.labeller());
                    let label = labeller.hit(&self.map.cam, self.w, self.h, ctx.cursor_x as f32, ctx.cursor_y as f32).cloned();
                    let began = Instant::now();
                    self.map.tap_label(ctx.cursor_x as f64, ctx.cursor_y as f64, self.w, self.h, label.as_ref());
                    eprintln!("tap: read in {} ms", began.elapsed().as_millis());
                } else if self.dragging && self.two.is_none() {
                    // The map moved by the finger and let go: the finger goes on from here at the speed it had (coast.rs `Ghost`), the map following it; one that had stopped is a still point for any other going on.
                    let now = self.touch_time();
                    let (vx, vy) = if now - self.moved_at <= coast::STILL { self.speed.get() } else { (0., 0.) };
                    eprintln!("lift: the finger goes on from {:.0} {:.0} at {:.0} {:.0} px a second, {} going on before it; {:.0} ms since it last moved", self.last_cursor.0, self.last_cursor.1, vx, vy, self.ghosts.len(), (now - self.moved_at) * 1000.);
                    // The map as the finger left it first: its travel since the last step is the finger's still.
                    self.coast();
                    self.ghosts.push(coast::Ghost { x: self.last_cursor.0, y: self.last_cursor.1, vx, vy });
                    self.coast_at = (self.clock)();
                    ctx.window.request_redraw();
                }
                self.dragging = false;
                EventResponse::Handled
            }
            FEvent::CursorMoved { .. } => {
                let (x, y) = (ctx.cursor_x as f64, ctx.cursor_y as f64);
                let mut ctl = self.controls();
                if self.panel.drag(x as f32, y as f32, &mut ctl) {
                    let mask = self.map.layers();
                    self.apply_controls(ctl, mask);
                    self.apply_theme_edits();
                    self.apply_area_acts();
                    self.apply_track_acts();
                    self.apply_update_acts();
                    self.last_cursor = (x, y);
                    self.cursor_at = self.touch_time();
                    return EventResponse::Handled;
                }
                if self.close_on_lift {
                    self.note_travel(x, y);
                } else if let Some(pin) = self.pin_drag {
                    self.note_travel(x, y);
                    if self.travel >= self.tap_slop() {
                        self.map.move_pin(pin, x, y, self.w, self.h);
                        ctx.window.request_redraw();
                    }
                } else if self.suppress_move {
                    self.suppress_move = false;
                } else if self.drawing {
                    self.map.extend_stroke(x, y, self.pressure as f64, self.w, self.h);
                    ctx.window.request_redraw();
                } else if self.dragging && self.two.is_none() && (!self.panel.is_open() || self.panel.map_takes(x as f32, y as f32)) {
                    // Past the slop the map follows the finger from where it pressed, so nothing of the move is lost.
                    let was = self.travel;
                    self.note_travel(x, y);
                    let slop = self.tap_slop();
                    if self.travel >= slop {
                        let from = if was < slop { self.press_at } else { self.last_cursor };
                        // With a lifted finger going on, the map follows both at each tick (`coast`), this finger's travel in it; alone, the map follows it here.
                        if self.ghosts.is_empty() {
                            self.map.pan(x - from.0, y - from.1, self.w, self.h);
                        }
                        // The finger's own travel since its last report and the time between them, for the speed at its lift.
                        let now = self.touch_time();
                        self.speed.push(x - self.last_cursor.0, y - self.last_cursor.1, now - self.cursor_at);
                        self.moved_at = now;
                        ctx.window.request_redraw();
                    }
                }
                self.last_cursor = (x, y);
                self.cursor_at = self.touch_time();
                EventResponse::Handled
            }
            // The shell synthesizes MouseWheel from touch-drags for scrolly apps; swallowed — zoom is the two-finger solve's job.
            FEvent::MouseWheel { .. } => EventResponse::Handled,
            // The soft keyboard types into the search.
            FEvent::Ime(fluor::event::Ime::Commit(t)) if self.searching => {
                for c in t.chars() {
                    match c {
                        '\n' => self.panel.enter(),
                        c => self.panel.type_text(&c.to_string()),
                    }
                }
                let (ctl, mask) = (self.controls(), self.map.layers());
                self.apply_controls(ctl, mask);
                EventResponse::Handled
            }
            // Escape steps back, as Android's back button does (`nativeBack`): ferros's back tap arrives as Escape (ferros WINDOWS.md "The helm"). The panel one page up, then closed; with it closed already, nothing more here.
            FEvent::KeyboardInput { event } if event.state == ElementState::Pressed && event.logical_key == fluor::event::Key::Named(fluor::event::NamedKey::Escape) => {
                if self.panel.back() {
                    // Back with a readout up clears it (ferros's circle).
                    if self.panel.take_clear_measure() {
                        self.map.clear_measure();
                    }
                    EventResponse::Handled
                } else {
                    EventResponse::Pass
                }
            }
            FEvent::KeyboardInput { event } if self.searching && event.state == ElementState::Pressed => {
                use fluor::event::{Key, NamedKey};
                match &event.logical_key {
                    Key::Named(NamedKey::Backspace) => self.panel.backspace(),
                    Key::Named(NamedKey::Enter) => {
                        self.panel.enter();
                        let (ctl, mask) = (self.controls(), self.map.layers());
                        self.apply_controls(ctl, mask);
                    }
                    _ => return EventResponse::Pass,
                }
                EventResponse::Handled
            }
            _ => EventResponse::Pass,
        }
    }

    /// The CPU path draws on change only: a cell, the lettering or a font pack arriving, the camera, a touch (`tick` and the input say so).
    /// A frame every pass while the residency was unsettled redrew the same screen over and over while cells came in tens of seconds apart (ferros, 2026-11-11: frames of seconds, the four cores and the heap's one lock taken from the loaders and the network).
    /// A GPU host draws while unsettled as before: its frame is cheap.
    fn wake_at(&self) -> Option<Instant> {
        // A page of the circle turning or settling wants every frame, as the map does while it is unsettled on a GPU host.
        if self.panel.animating() || !self.ghosts.is_empty() || (self.gpu.is_some() && !self.map.converged()) { Some(Instant::now()) } else { None }
    }

    fn tick(&mut self, ctx: &mut Context) -> bool {
        // The map going on after a lift (coast.rs): stepped to now, and a frame asked while it moves.
        let coasting = self.coast();
        self.follow_loading();
        self.save_at_rest();
        if let Some(what) = self.panel.take_copy() {
            ctx.window.set_clipboard(&what);
        }
        // The search is on while its page is: closing the panel any way ends it (and takes the keyboard down).
        if self.searching != self.panel.is_searching() {
            let (mut ctl, mask) = (self.controls(), self.map.layers());
            ctl.search = self.panel.is_searching();
            self.apply_controls(ctl, mask);
        }
        if let Some(q) = self.panel.take_query() {
            self.start_search(q);
        }
        let found = self.poll_search();
        // On the CPU path the frame is this app's to draw, the panel and the lettering in it: what the GPU host polls before its frame is polled here (a download's progress a few times a second, a font pack arriving, the updater's news, labels laid out).
        let mut more = false;
        if self.gpu.is_none() {
            let finished = self.areas.poll();
            if self.panel.fonts_arrived() {
                self.panel.invalidate();
            }
            if self.panel.is_open() && (finished || (self.areas.downloading() && self.areas_shown.elapsed().as_millis() >= 250)) {
                self.panel.invalidate();
                self.areas_shown = Instant::now();
            }
            if self.updater.poll() {
                let view = self.updates_view();
                self.panel.set_updates(view);
            }
            // The lettering is asked for here as well as in the frame, so a view come to rest (a quarter second after the camera stopped) or cells arrived are lettered without a frame drawn to ask; the layout landing is the frame.
            if self.lettering && mahere_panel::labels::Labeller::wanted(&self.map) {
                let at_rest = self.label_rest();
                self.labeller.keep_clear(&self.panel, &self.map, self.w, self.h);
                self.labeller.ask(&mut self.map, self.w, self.h, self.panel.label_font_px(), at_rest);
            }
            let (dirty, lettered) = (self.panel.take_dirty(), self.lettering && self.labeller.poll());
            self.tick_why[1] += dirty as u64;
            self.panel_changed |= dirty;
            self.panel_gen += dirty as u64;
            self.tick_why[2] += lettered as u64;
            more = dirty || lettered;
        }
        self.tick_why[0] += found as u64;
        // A search under way is no frame: its result landing is (`found`).
        self.map.tick(self.w, self.h) || found || more || coasting
    }

    /// The keyboard up while the search page is, down when it goes (fluor's one-shot ask, read after every touch and every frame).
    fn wants_keyboard(&mut self) -> Option<bool> {
        if self.searching == self.keyboard_up {
            return None;
        }
        self.keyboard_up = self.searching;
        Some(self.searching)
    }

    fn render(&mut self, target: &mut [u32], ctx: &mut Context) {
        let w = ctx.viewport.width_px as usize;
        let h = ctx.viewport.height_px as usize;
        if self.map.needs_render(w, h) {
            self.map.render(w, h);
        }
        // The map's frame, then its lettering letter by letter over it (laid out a quarter second after the camera rests), then the panel over both: the desktop's CPU path.
        self.frame.clear();
        self.frame.extend_from_slice(&self.map.canvas);
        let at_rest = self.label_rest();
        if mahere_panel::labels::Labeller::wanted(&self.map) {
            self.labeller.keep_clear(&self.panel, &self.map, w, h);
            self.labeller.ask(&mut self.map, w, h, self.panel.label_font_px(), at_rest);
            self.labeller.draw_cpu(&mut self.frame, &self.map.cam, w, h);
        }
        self.paint_panel(w, h);
        self.panel.composite_rgb(&mut self.frame, w, h);
        // ANativeWindow RGBA_8888 lands R in the low byte: swap R/B vs the desktop path or Puget Sound renders brown and the pin orange. fluor's ferros host takes fluor's own order, as the desktop does.
        let n = (w * h).min(target.len()).min(self.frame.len());
        for (out, &rgb) in target[..n].iter_mut().zip(&self.frame[..n]) {
            #[cfg(target_os = "android")]
            {
                *out = pack_argb(rgb as u8, (rgb >> 8) as u8, (rgb >> 16) as u8, 255);
            }
            #[cfg(not(target_os = "android"))]
            {
                *out = pack_argb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8, 255);
            }
        }
    }

    fn cursor_for(&self, _x: Px, _y: Px, _ctx: &Context) -> CursorIcon {
        CursorIcon::Default
    }
}


/// The panel's way of travel (1 car, 2 bike, 3 foot) as the engine's.
fn travel_of(code: u8) -> Option<mahere_engine::route::Travel> {
    use mahere_engine::route::Travel;
    match code {
        1 => Some(Travel::Car),
        2 => Some(Travel::Bike),
        3 => Some(Travel::Foot),
        _ => None,
    }
}


fn capital(s: &str) -> String {
    let mut c = s.chars();
    c.next().map_or(String::new(), |f| f.to_uppercase().collect::<String>() + c.as_str())
}

/// A verified update the activity should install now, once; null when there is none.

impl<G: MapGpu> DeviceApp<G> {
    /// The app as a device starts it: the view, settings, themes, areas and fonts from `store` (the platform's vault: Android's under its files directory, ferros's the process's vault scope), and `dir`, the platform's own directory where it has one (Android's files directory: hand-pushed `cells-local`, the plain cell files of 2026-10-18 to 2026-10-25, the share sheet's files, staged updates; ferros has none).
    pub fn open(width: u32, height: u32, store: Option<std::sync::Arc<mahere_store::Store>>, dir: Option<&str>) -> DeviceApp<G> {
        // How long each step of the start takes, in the log (2026-10-18: 74 s of black screen before the first cell).
        let t0 = std::time::Instant::now();
        let lap = |what: &str| eprintln!("start: {what} at {} ms", t0.elapsed().as_millis());
        lap("vault open");
        // Cells stream from the bucket through the vault; `cells-local` (pushed by hand) overrides for offline development.
        let local = dir.map(|d| std::path::PathBuf::from(format!("{d}/cells-local"))).filter(|l| l.is_dir());
        let (cell_store, layer_stores, cells_cache) = mahere_store::cell_stores(local.as_deref(), store.as_ref().map(|s| s.vault().clone()));
        // The plain cell files of 2026-10-18 to 2026-10-25 move into the vault on a thread of their own.
        if let (Some(c), Some(d)) = (&cells_cache, dir) {
            c.take_files(&mahere_store::cells_dir(Some(d)));
        }
        lap("cell stores");
        let session = store.as_ref().and_then(|s| mahere_store::load_session(s));
        let settings = store.as_ref().and_then(|s| mahere_store::load_settings(s));
        let travel_pref = settings.as_ref().map_or(1, |s| s.travel.max(1));
        lap("session and settings");
        // A saved view only if it is a view (finite, on the globe, at a zoom the map has); without one, a fresh install's whole globe ([`MapCore::fresh_globe`]), which the first GPS fix turns to face.
        let restored = match session {
            Some(s) if s.lat.is_finite() && s.lon.is_finite() && s.ppd.is_finite() && s.bearing.is_finite() && s.lat.abs() <= 90.0 && s.lon.abs() <= 360.0 && (1.0..=4_000_000.0).contains(&s.ppd) => {
                Some(Camera::new(s.lat, s.lon, s.ppd, s.bearing))
            }
            _ => None,
        };
        let cam = restored.unwrap_or_else(|| Camera::new(0.0, 0.0, 1.0, 0.0));
        eprintln!("camera: {:.5} {:.5} ppd {:.1} bearing {:.3}", cam.lat(), cam.lon(), cam.ppd, cam.bearing());
        let mut areas = mahere_engine::areas::Areas::new(cell_store.clone());
        // Address documents: the vault's copies, else the bucket's; an area's download takes the ZIPs it covers.
        let docs = std::sync::Arc::new(mahere_store::VaultDocs::new(store.as_ref().map(|s| s.vault().clone())));
        areas.set_docs(docs.clone());
        if let Some(l) = &layer_stores {
            areas.set_layer_stores(vec![l.dem.clone(), l.img.clone()]);
        }
        let mut map = MapCore::layered(cell_store, layer_stores, cam);
        if restored.is_none() {
            map.fresh_globe(None);
        }
        // The route as it stood last session.
        if let Some(s) = session {
            map.restore_route(s.route_mode, s.travel, s.pin_a, s.pin_b, s.nav_to);
        }
        if let Some(v) = &store {
            map.set_user_store(std::sync::Arc::new(mahere_store::VaultUser::new(v.clone())));
            areas.set_store(std::sync::Arc::new(mahere_store::VaultAreas::new(v.clone())));
        }
        // The session's sun is not restored: the phone has no way to move the map's own sun, so it is always the default, and older sessions hold the real sun's last place in it.
        let _ = session.map(|s| (s.sun_az, s.sun_alt));
        // Themes from the vault (the built-ins written on first launch), then the saved choice, then the saved layers over the theme's defaults.
        lap("map, ink and areas");
        if let Some(v) = &store {
            let themes = mahere_store::themes::load_all(v);
            lap("themes read");
            map.set_themes(themes);
        }
        lap("themes");
        let mut ui_ru = 1.0f32;
        if let Some(s) = settings {
            map.set_theme(s.theme as usize);
            map.set_layers(mahere_engine::LayerMask::from_bits(s.layer_bits as u32));
            map.set_real_sun(s.real_sun);
            map.set_real_light(s.real_light);
            // On ferros the scale is the device's (preference 14, followed from the first frame), so a saved one would only flash before it, as Photon found.
            if !cfg!(target_os = "ferros") {
                ui_ru = s.ui_ru;
            }
            map.set_compressed(s.compressed);
            map.set_follow_heading(s.follow_heading);
            map.set_lock_to_fix(s.lock_to_fix);
            map.ruler = s.ruler;
            map.contour_hold = s.contour_hold;
            map.set_tool(match s.tool {
                1 => mahere_engine::ink::Tool::Pen,
                3 => mahere_engine::ink::Tool::Erase,
                2 => mahere_engine::ink::Tool::Select,
                _ => mahere_engine::ink::Tool::None,
            });
            if let Some(c) = s.pen_rgba {
                map.set_pen_colour(c);
            }
            if let Some(c) = s.track_rgba {
                map.set_track_colour(c);
            }
            map.set_marker(s.marker_on, s.marker_style);
        }
        let recorder = store.clone().map(|s| std::sync::Arc::new(std::sync::Mutex::new(mahere_store::TrackRecorder::new(s))));
        let fonts = mahere_panel::fonts::FontPacks::new(mahere_store::VaultFonts::new(store.as_ref().map(|s| s.vault().clone())), mahere_update::AUTHOR_PUBKEY);
        // Each renderer loads only the packs its own text wants; a document is let go once one has loaded it, read again from the vault for another that wants it later.
        fonts.set_renderers(1);
        let mut app = DeviceApp {
            map,
            travel_pref,
            searching: false,
            keyboard_up: false,
            search_rx: None,
            search_next: None,
            search_cache: Default::default(),
            docs: Some(docs.clone()),
            pin_drag: None,
            w: width as usize,
            h: height as usize,
            dragging: false,
            travel: 0.0,
            press_at: (0.0, 0.0),
            had_two: false,
            close_on_lift: false,
            pinched: false,
            drawing: false,
            stylus: false,
            erasing: false,
            pressure: 0.5,
            stylus_seen: None,
            pen_out: None,
            last_cursor: (0., 0.),
            two: None,
            speed: coast::Speed::new(),
            moved_at: 0.,
            cursor_at: 0.,
            ghosts: Vec::new(),
            coast_at: 0.,
            ghost_ref: (0., 0.),
            coast_run: 0.,
            touch_at: None,
            clock: since_start,
            suppress_move: false,
            // A restored session IS the view; don't let the first fix yank it. A fresh globe turns to face the first fix, keeping its zoom.
            centered_once: restored.is_some(),
            store,
            cells_cache,
            recorder,
            recording: settings.is_some_and(|s| s.record),
            fixes_since_save: 0,
            session_saved: 0,
            tracks: Vec::new(),
            track_live: Default::default(),
            track_shown: None,
            tracks_fresh: Default::default(),
            persist: Persist::new(),
            gpu: None,
            gpu_failed: false,
            gpu_panics: 0,
                probe_short: None,
                ui_ru,
                ui_pinch: None,
                first_down: (0.0, 0.0),
                pinch_on_panel: true,
            panel: Panel::new(),
            fonts,
            cache_budget: settings.map_or(DEFAULT_CACHE_BUDGET, |s| if s.cache_budget == 0 { DEFAULT_CACHE_BUDGET } else { s.cache_budget }),
            data_dir: dir.map(str::to_string),
            areas,
            share_file: None,
            areas_shown: Instant::now(),
            tick_why: [0; 3],
            load_began: None,
            load_got: (0, Instant::now()),
            load_ended: None,
            panel_changed: false,
            panel_paint_us: 0,
            panel_gen: 0,
            lettering: true,
            updater: {
                let mut u = mahere_update::Updater::new(std::path::PathBuf::from(dir.unwrap_or_default()));
                u.auto = settings.is_none_or(|s| s.auto_update);
                u
            },
            install: None,
            labeller: mahere_panel::labels::Labeller::new(),
            label_cam: ((0, 0, 0, 0), Instant::now()),
            frame: Vec::new(),
        };
        app.panel.set_ru(ui_ru);
        // A touch screen: the interface size is the pinch on the panel.
        app.panel.set_touch(true);
        if let Some(t) = app.store.as_ref().and_then(|v| mahere_store::load_label_scale(v)) {
            app.panel.set_label_scale(t);
        }
        app.panel.set_fonts(app.fonts.clone());
        // The CPU path's lettering in the faces the packs bring, as the GPU host's.
        app.labeller.set_fonts(app.fonts.clone());
        // The saved tracks listed, recordings from before the list found first.
        app.reload_tracks(true);
        app
    }
}

/// When a track began, for a person to read: the phone's own date and time where it keeps a time zone (Android), else UTC said so. Display only: the track itself is keyed by its Eagle Time.
fn when_text(et: i64) -> String {
    let secs = mahere_store::display_unix_secs(et);
    #[cfg(target_os = "android")]
    {
        let t = secs as libc::time_t;
        // SAFETY: localtime_r writes only the tm it is handed, which lives on this stack for the call.
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        if !unsafe { libc::localtime_r(&t, &mut tm) }.is_null() {
            return format!("{:04}-{:02}-{:02}  {:02}:{:02}", tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday, tm.tm_hour, tm.tm_min);
        }
    }
    // The civil date from a count of days (Howard Hinnant's days_from_civil, inverted).
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + (m <= 2) as i64;
    format!("{y:04}-{m:02}-{d:02}  {:02}:{:02} UTC", rem / 3600, rem % 3600 / 60)
}

impl<G: MapGpu> DeviceApp<G> {
    /// The loading ring's state from the view's cells (2026-11-27, the owner: "hard to know sometimes if the network is stuck or there just isn't coverage"): the share of the view's cells in while any are on their way; stalled when nothing has come for five seconds, with the last fetch's failure or the network's slowness as the reason; and for three seconds after a wait, where part of the view has nothing finer, that it has none.
    fn follow_loading(&mut self) {
        let l = self.map.loading();
        let now = Instant::now();
        let got = l.done + l.empty;
        if got != self.load_got.0 {
            self.load_got = (got, now);
        }
        // The ring moves in steps of a sixty-fourth, rounded down: every arrival repainted the whole panel (18 to 46 ms a paint on ferros, 2026-12-22), and a view of a few hundred cells moved it a few pixels a time.
        let step = (1 << 6) as f32;
        let fraction = (l.fraction() * step).floor() / step;
        let state = if l.pending + l.failing > 0 {
            self.load_ended = None;
            self.load_began.get_or_insert(now);
            if now - self.load_got.1 >= Duration::from_secs(5) {
                let why = match mahere_engine::residency::last_failure().filter(|_| l.failing > 0) {
                    Some(e) => format!("Network stalled: {}", e.chars().take(48).collect::<String>()),
                    None => "Waiting on the network".to_string(),
                };
                Some(mahere_panel::LoadState::Stalled(fraction, why))
            } else {
                Some(mahere_panel::LoadState::Loading(fraction))
            }
        } else {
            if self.load_began.take().is_some() {
                self.load_ended = Some(now);
            }
            let fresh = self.load_ended.is_some_and(|t| now - t < Duration::from_secs(3));
            (fresh && l.empty > 0).then_some(mahere_panel::LoadState::NoFiner)
        };
        self.panel.set_loading(state);
        self.panel.set_past_data(self.map.past_data());
    }
}
