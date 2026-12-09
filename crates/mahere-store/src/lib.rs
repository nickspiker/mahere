//! mahere's database: the kete/manifestus stack photon rides — a crash-proof keyed object store (copy-on-write HAMT oself.vault.as_ref().is_some_and(|v| matches!(v.read_device(&Self::key(path)), Ok(Some(b)) if b.starts_with("RÅ<".as_bytes())))er mirrored VSF-sealed rings) with per-key encryption. Three verbs: write, read, delete; a kill at any byte leaves every entry committed-or-absent.
//!
//! mahere uses the device scope only (no identity layer): the vault opens from a device secret minted on first run. Today it holds the session (camera + sun, restored on launch) and recorded GPS tracks in chunked entries; the dymaxion tile repack lands here next — `demcell|{prefix}`
//! and `featcell|{prefix}` keys are the planned tile store.

use std::sync::Arc;

pub use kete::{FlatStorage, StorageError};
use vsf::VsfBuilder;
use rand::RngCore;
use vsf::types::{EtType, Tensor};
use vsf::VsfType;

mod cells;
mod store;
pub use store::Store;
#[cfg(not(any(target_os = "android", target_os = "ferros")))]
pub mod sync;
pub use cells::{VaultCellLayer, VaultCells};

/// Tests that open a vault take this first: kete's vault directory is one setting for the process, and two tests pointing it at their own directories at once open each other's vaults.
#[cfg(test)]
static VAULT_TESTS: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub const APP: kete::App<'static> = kete::App { id: "mahere", dir: "mahere" };

/// Open THE mahere vault as the [`Store`] (Nick 2026-10-22; ported 2026-11-23 from the vault branch that never reached main). Desktop: the vault's secret is the machine's own (tohu's device secret), and the person's data waits for Photon's attestation ([`attest_from_photon`]). Android passes filesDir, where Rust has no device fact to read, and keeps the minted key the app's private storage has always held, the person's data in the device scope.
/// A desktop vault from before (its secret a random `device.key` beside it) has its person's data brought into the store once someone is attested; its files are left as they are.
pub fn open(base: Option<&str>) -> Result<Arc<Store>, String> {
    if let Some(b) = base {
        kete::set_vault_dirs_override(format!("{b}/vault"), format!("{b}/vault-shadow"));
        let secret = load_or_mint_secret(&format!("{b}/device.key"))?;
        let vault = FlatStorage::open_device_shared(APP, secret).map_err(|e| format!("vault open: {e:?}"))?;
        return Ok(Store::device(vault));
    }
    open_desktop()
}

#[cfg(not(any(target_os = "android", target_os = "ferros")))]
fn open_desktop() -> Result<Arc<Store>, String> {
    let dir = dirs_config().ok_or("no config dir")?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let secret = tohu::device::device_secret().map_err(|e| format!("device secret: {e}"))?;
    let key_file = std::path::PathBuf::from(&dir).join("device.key");
    let older = std::fs::read(&key_file).ok().and_then(|b| <[u8; 32]>::try_from(b.as_slice()).ok()).filter(|s| *s != secret);
    let vault = FlatStorage::open_device_shared(APP, secret).map_err(|e| format!("vault open: {e:?}"))?;
    let store = Store::new(vault);
    store.set_older(older.map(|s| (s, key_file)));
    Ok(store)
}

#[cfg(any(target_os = "android", target_os = "ferros"))]
fn open_desktop() -> Result<Arc<Store>, String> {
    Err("a phone opens its vault with its own directory or secret".into())
}

/// Open THE mahere vault with a device secret the platform holds itself, where nothing is kept beside the rings: on ferros the vault is the process's scope of the kernel's, and the secret is derived from the device's ira for Mahere (mahere-ferros), the same every boot, never stored. The person's data in the device scope.
pub fn open_with_secret(secret: [u8; 32]) -> Result<Arc<Store>, String> {
    let vault = FlatStorage::open_device_shared(APP, secret).map_err(|e| format!("vault open: {e:?}"))?;
    Ok(Store::device(vault))
}

/// The older vault's cells into `cells` on a thread of their own ([`VaultCells::take_vault`]), when there is an older vault.
pub fn take_older_cells(store: &Store, cells: &Arc<VaultCells>) {
    let Some(secret) = store.older_secret() else { return };
    match FlatStorage::open_device_shared(APP, secret) {
        Ok(old) => cells.take_vault(old),
        Err(e) => eprintln!("cells: the older vault did not open ({e:?}); its cells are fetched again as they are needed"),
    }
}

/// Photon's attestation, if it has left one for the stack's apps (tohu's session): bind the store to that person, writing what this session held. Some(entries written) when the store is now attested; None while nobody is.
#[cfg(not(any(target_os = "android", target_os = "ferros")))]
pub fn attest_from_photon(store: &Store) -> Option<usize> {
    if store.attested() {
        return Some(0);
    }
    let session = tohu::session()?;
    match store.attest(session.vault_seed) {
        Ok(n) => {
            // The vault from before belongs to whoever uses this machine: its data comes in now, under them, and only now is it marked done.
            if let Some((old, key_file)) = store.take_older() {
                import_older(store, old, &key_file);
            }
            Some(n)
        }
        Err(e) => {
            eprintln!("store: attest refused: {e:?}");
            None
        }
    }
}

/// The older vault's person data into the attested store, once, where the person has nothing newer, and the key file renamed so the next start does not copy again. The older vault's files stay.
#[cfg(not(any(target_os = "android", target_os = "ferros")))]
fn import_older(store: &Store, old_secret: [u8; 32], key_file: &std::path::Path) {
    let Ok(old) = FlatStorage::open_device_shared(APP, old_secret) else {
        eprintln!("store: the older vault did not open; left as it is");
        return;
    };
    let mut copied = 0usize;
    let mut copy = |key: String| {
        if let Ok(Some(v)) = old.read_device(&key) {
            if !v.is_empty() && matches!(store.read(&key), Ok(None)) && store.write(&key, &v).is_ok() {
                copied += 1;
            }
        }
    };
    for key in [session_key(), settings_key(), ui_scale_key(), label_scale_key(), user_index_key(), area_index_key(), themes::index_key(), track_index_key()] {
        copy(key);
    }
    if let Ok(Some(ix)) = old.read_device(&user_index_key()) {
        for &(depth, raw) in decode_cell_index(&ix).keys() {
            copy(user_key(mahere_tiles::CellKey { depth, prefix: raw >> (60 - 2 * depth as u32) }));
        }
    }
    if let Ok(Some(ix)) = old.read_device(&area_index_key()) {
        for n in decode_names(&ix) {
            copy(area_key(&n));
        }
    }
    if let Ok(Some(ix)) = old.read_device(&themes::index_key()) {
        for n in themes::decode_index(&ix) {
            copy(themes::theme_key(&n));
        }
    }
    // Tracks: every indexed recording's chunks and count (since 2026-11-21 the recorder keeps an index).
    if let Ok(Some(ix)) = old.read_device(&track_index_key()) {
        for start in decode_track_index(&ix) {
            copy(track_count_key(start));
            let n = old.read_device(&track_count_key(start)).ok().flatten().and_then(|b| vsf::parse(&b, &mut 0).ok()).and_then(|v| v.as_u64()).unwrap_or(0);
            for c in 0..n as u32 {
                copy(track_chunk_key(start, c));
            }
        }
    }
    drop(copy);
    let _ = std::fs::rename(key_file, key_file.with_extension("key.imported"));
    eprintln!("store: {copied} entries brought in from the older vault (its files are kept)");
}

/// Where a desktop app keeps what lives only while it runs (the single-instance lock and the port a later launch knocks on), as Photon's storage::runtime_dir: never beside the vault (Rule -1: process-lifetime artifacts live in the runtime directory). The session's own XDG_RUNTIME_DIR on Linux; elsewhere the user's temporary directory (per user on macOS and Windows).
pub fn runtime_dir() -> std::path::PathBuf {
    #[cfg(unix)]
    if let Some(d) = std::env::var_os("XDG_RUNTIME_DIR").filter(|d| !d.is_empty()) {
        return std::path::PathBuf::from(d).join("mahere");
    }
    let who = std::env::var("USER").or_else(|_| std::env::var("USERNAME")).unwrap_or_default();
    std::env::temp_dir().join(if who.is_empty() { "mahere".to_string() } else { format!("mahere-{who}") })
}

fn dirs_config() -> Option<String> {
    // Windows has no HOME, as a rule: its per-user application data (2026-10-16, the first Windows build).
    std::env::var("XDG_CONFIG_HOME")
        .ok()
        .or_else(|| std::env::var("HOME").ok().map(|h| format!("{h}/.config")))
        .or_else(|| std::env::var("APPDATA").ok())
        .map(|c| format!("{c}/mahere"))
}

/// Where a desktop app keeps the user's own files (their cells, areas, staged updates): `data/user` in the source tree, where a developer runs it, else beside the vault in the user's config directory, never wherever the program happened to be started from.
pub fn user_dir() -> std::path::PathBuf {
    if std::path::Path::new("data").is_dir() {
        return std::path::PathBuf::from("data/user");
    }
    dirs_config().map(|c| std::path::PathBuf::from(c).join("user")).unwrap_or_else(|| std::path::PathBuf::from("data/user"))
}

/// The vault's value here is crash-proofness, not secrecy — but kete wants a device secret, so mint 32 random bytes once and keep them beside the rings.
fn load_or_mint_secret(path: &str) -> Result<[u8; 32], String> {
    if let Ok(bytes) = std::fs::read(path) {
        if bytes.len() == 32 {
            let mut s = [0u8; 32];
            s.copy_from_slice(&bytes);
            return Ok(s);
        }
    }
    let mut s = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut s);
    if let Some(parent) = std::path::Path::new(path).parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    std::fs::write(path, s).map_err(|e| format!("{path}: {e}"))?;
    Ok(s)
}

// ==================== SESSION ====================

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Session {
    pub lat: f64,
    pub lon: f64,
    pub ppd: f64,
    pub bearing: f64,
    pub sun_az: f64,
    pub sun_alt: f64,
    /// The route as it stood (Nick 2026-10-26: what was going on last session, back on launch): 0 none, 1 directions, 2 navigation; the way of travel (1 car, 2 bike, 3 foot); the pins.
    pub route_mode: u8,
    pub travel: u8,
    pub pin_a: Option<(f64, f64)>,
    pub pin_b: Option<(f64, f64)>,
    pub nav_to: Option<(f64, f64)>,
    /// The desktop window's outer position and inner size, physical pixels, as fluor reports and restores them.
    pub window: Option<(i32, i32, u32, u32)>,
}

// ==================== KEYS ====================

/// kete addresses an entry by hashing a logical key. Ours are VSF values — the type tags are the domain separation (`d` names a domain, `u` a depth or index, `wm` a world cell, `e` an instant) — flattened, hashed, and spelled base64url for kete's string parameter. No delimiter and no numeral ever appears in a key.
pub fn vault_key(parts: &[VsfType]) -> String {
    let mut bytes = Vec::new();
    for p in parts {
        bytes.extend(p.flatten());
    }
    mahere_tiles::base64url(blake3::hash(&bytes).as_bytes())
}

fn name(s: &str) -> VsfType {
    VsfType::d(vsf::Ascii::name(s))
}

fn session_key() -> String {
    vault_key(&[name("session")])
}

/// Eagle Time now, as the `e` value tracks are keyed by.
pub(crate) fn et_now() -> i64 {
    let d = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    vsf::types::eagle_time::from_unix_ns(d.as_secs() as i64, d.subsec_nanos())
}

fn track_chunk_key(start: i64, chunk: u32) -> String {
    vault_key(&[name("track"), VsfType::e(EtType::e6(start)), VsfType::u(chunk as usize, false)])
}

fn track_count_key(start: i64) -> String {
    vault_key(&[name("track"), VsfType::e(EtType::e6(start)), name("chunks")])
}

pub fn save_session(store: &Store, s: &Session) -> Result<(), StorageError> {
    // One tensor of floats: the view and sun, then the route and the window, a place or a rect that is not there as NaN (a session from before them is six long).
    let pt = |p: Option<(f64, f64)>| p.map_or([f64::NAN; 2], |(a, b)| [a, b]);
    let win = s.window.map_or([f64::NAN; 4], |(x, y, w, h)| [x as f64, y as f64, w as f64, h as f64]);
    let mut v = vec![s.lat, s.lon, s.ppd, s.bearing, s.sun_az, s.sun_alt, s.route_mode as f64, s.travel as f64];
    v.extend(pt(s.pin_a));
    v.extend(pt(s.pin_b));
    v.extend(pt(s.nav_to));
    v.extend(win);
    let t = VsfType::t_f6(Tensor::new(vec![v.len()], v));
    store.write(&session_key(), &t.flatten())
}

pub fn load_session(store: &Store) -> Option<Session> {
    let bytes = store.read(&session_key()).ok()??;
    let mut ptr = 0usize;
    let v = vsf::parse(&bytes, &mut ptr).ok()?;
    let d = tensor_f64(v)?;
    if d.len() < 6 {
        return None;
    }
    let pt = |k: usize| -> Option<(f64, f64)> {
        match (d.get(k), d.get(k + 1)) {
            (Some(&a), Some(&b)) if a.is_finite() && b.is_finite() => Some((a, b)),
            _ => None,
        }
    };
    let window = match (d.get(14), d.get(15), d.get(16), d.get(17)) {
        (Some(&x), Some(&y), Some(&w), Some(&h)) if x.is_finite() && y.is_finite() && w >= 1.0 && h >= 1.0 => Some((x as i32, y as i32, w as u32, h as u32)),
        _ => None,
    };
    Some(Session { lat: d[0], lon: d[1], ppd: d[2], bearing: d[3], sun_az: d[4], sun_alt: d[5], route_mode: d.get(6).map_or(0, |&m| m as u8).min(2), travel: d.get(7).map_or(0, |&t| t as u8).min(3), pin_a: pt(8), pin_b: pt(10), nav_to: pt(12), window })
}

/// The app's settings: the cache budget in bytes, the layer mask as bits, and the mode flags, as one tensor of integers in the vault under `d` settings.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Settings {
    pub cache_budget: u64,
    pub layer_bits: u64,
    pub real_sun: bool,
    pub real_light: bool,
    pub follow_heading: bool,
    pub lock_to_fix: bool,
    /// Index into the engine's themes.
    pub theme: u64,
    /// Highlights compressed rather than linear; stored as its absence (flag 8 = linear) so settings from before it load compressed.
    pub compressed: bool,
    /// The UI's scale, fluor's RU multiplier, kept to a thousandth; 1 when the settings predate it.
    pub ui_ru: f32,
    /// What a touch on the map does: 0 navigates, 1 the pen, 2 the selection; 0 when the settings predate it.
    pub tool: u8,
    /// The pen's colour and opacity, RGBA; None when the settings predate it, and the map keeps its default.
    pub pen_rgba: Option<[u8; 4]>,
    /// How a tap routes there: 0 it doesn't, 1 car, 2 bike, 3 foot; 0 when the settings predate it.
    pub travel: u8,
    /// Release updates install themselves; on when the settings predate it, as Photon's are.
    pub auto_update: bool,
    /// A track is being recorded, the screen on or off.
    pub record: bool,
    /// A tap measures (the ruler) rather than only telling what is there.
    pub ruler: bool,
    /// The contour interval held by hand, metres; None fits it to the view, as before the hold (Nick 2026-10-21).
    pub contour_hold: Option<f32>,
    /// The recorded track's colour, RGBA; None when the settings predate it.
    pub track_rgba: Option<[u8; 4]>,
    /// The where-I-am marker: shown (stored as its absence, so settings from before show it) and its style.
    pub marker_on: bool,
    pub marker_style: u8,
}

fn ui_scale_key() -> String {
    vault_key(&[name("ui scale")])
}

/// The desktop's UI scale (fluor's RU multiplier: its Cmd/Ctrl keys and scroll, and the panel's text size), kept between launches (Nick 2026-10-25). The phone keeps its own in its settings.
pub fn save_ui_scale(store: &Store, ru: f32) -> Result<(), StorageError> {
    store.write(&ui_scale_key(), &VsfType::f5(ru).flatten())
}

pub fn load_ui_scale(store: &Store) -> Option<f32> {
    let bytes = store.read(&ui_scale_key()).ok()??;
    let mut ptr = 0usize;
    match vsf::parse(&bytes, &mut ptr).ok()? {
        VsfType::f5(v) if v.is_finite() && v > 0.0 => Some(v),
        _ => None,
    }
}

fn label_scale_key() -> String {
    vault_key(&[name("label scale")])
}

/// The map's lettering's size over the UI scale, kept between launches on every platform (Nick 2026-10-25).
pub fn save_label_scale(store: &Store, t: f32) -> Result<(), StorageError> {
    store.write(&label_scale_key(), &VsfType::f5(t).flatten())
}

pub fn load_label_scale(store: &Store) -> Option<f32> {
    let bytes = store.read(&label_scale_key()).ok()??;
    let mut ptr = 0usize;
    match vsf::parse(&bytes, &mut ptr).ok()? {
        VsfType::f5(v) if v.is_finite() && v > 0.0 => Some(v),
        _ => None,
    }
}

fn settings_key() -> String {
    vault_key(&[name("settings")])
}

pub fn save_settings(store: &Store, s: &Settings) -> Result<(), StorageError> {
    let flags = (s.real_sun as u64) | (s.follow_heading as u64) << 1 | (s.lock_to_fix as u64) << 2 | (!s.compressed as u64) << 3 | (s.real_light as u64) << 4 | (s.ruler as u64) << 5 | (!s.marker_on as u64) << 6;
    // The pen's colour is stored one more than its packed RGBA, so 0 says there is none.
    let pen = s.pen_rgba.map_or(0, |c| u32::from_be_bytes(c) as u64 + 1);
    // The held contour interval in millimetres, 0 for none.
    let hold = s.contour_hold.map_or(0, |m| (m * 1000.0).round().max(1.0) as u64);
    let track = s.track_rgba.map_or(0, |c| u32::from_be_bytes(c) as u64 + 1);
    let t = VsfType::t_u6(Tensor::new(vec![13], vec![s.cache_budget, s.layer_bits, flags, s.theme, (s.ui_ru * 1000.0).round() as u64, s.tool as u64, pen, s.travel as u64, !s.auto_update as u64, s.record as u64, hold, track, s.marker_style as u64]));
    store.write(&settings_key(), &t.flatten())
}

pub fn load_settings(store: &Store) -> Option<Settings> {
    let bytes = store.read(&settings_key()).ok()??;
    let mut ptr = 0usize;
    let d = match vsf::parse(&bytes, &mut ptr).ok()? {
        VsfType::t_u6(t) => t.data,
        _ => return None,
    };
    if d.len() < 3 {
        return None;
    }
    Some(Settings { cache_budget: d[0], layer_bits: d[1], real_sun: d[2] & 1 != 0, follow_heading: d[2] & 2 != 0, lock_to_fix: d[2] & 4 != 0, theme: d.get(3).copied().unwrap_or(0), compressed: d[2] & 8 == 0, real_light: d[2] & 16 != 0, ui_ru: d.get(4).map_or(1.0, |&v| v as f32 / 1000.0), tool: d.get(5).map_or(0, |&v| v.min(3) as u8), pen_rgba: d.get(6).filter(|&&v| v != 0).map(|&v| ((v - 1) as u32).to_be_bytes()), travel: d.get(7).map_or(0, |&v| v.min(3) as u8), auto_update: d.get(8).is_none_or(|&v| v == 0), record: d.get(9).is_some_and(|&v| v != 0), ruler: d[2] & 32 != 0, contour_hold: d.get(10).filter(|&&v| v != 0).map(|&v| v as f32 / 1000.0), track_rgba: d.get(11).filter(|&&v| v != 0).map(|&v| ((v - 1) as u32).to_be_bytes()), marker_on: d[2] & 64 == 0, marker_style: d.get(12).map_or(0, |&v| (v % 4) as u8) })
}

/// Width-agnostic float-array read, per VSF doctrine.
fn tensor_f64(v: VsfType) -> Option<Vec<f64>> {
    Some(match v {
        VsfType::t_f5(t) => t.data.into_iter().map(|x| x as f64).collect(),
        VsfType::t_f6(t) => t.data,
        _ => return None,
    })
}

// ==================== TRACKS ====================

/// One GPS fix as the receiver measured it, nothing derived (Nick 2026-10-13: never store the map's height, never throw away the GPS's): the place as a dymaxion coordinate, when (Eagle Time, as the track's start), the height above the WGS84 ellipsoid, the horizontal and vertical accuracy, the speed and the bearing; None where the receiver gave none. Elevation above sea level is worked out when the track is shown: the map's terrain where the fix is on the ground, else the height less the geoid.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fix {
    pub coord: u64,
    pub et: i64,
    pub height_m: Option<f32>,
    pub accuracy_m: f32,
    pub v_accuracy_m: Option<f32>,
    pub speed_ms: Option<f32>,
    pub bearing_deg: Option<f32>,
}

/// Chunked track recorder: fixes flushed every CHUNK fixes as one VSF document of columns (coordinates, times, heights in centimetres, accuracies, speeds, bearings), the columns that change little from fix to fix coded in VSF as series, so a crash costs at most one chunk and a day's hike never rewrites more than a small object per flush.
pub struct TrackRecorder {
    store: Arc<Store>,
    /// Eagle Time of the recording's start: the track's identity.
    start: i64,
    buf: Vec<Fix>,
    chunk: u32,
}

const CHUNK_FIXES: usize = 64;

/// An absent column value in its 16-bit field.
const NONE16: u16 = u16::MAX;

/// A time the platform gives as UNIX milliseconds (Android's location time) as Eagle Time, where it comes in.
pub fn et_of_unix_ms(ms: i64) -> i64 {
    vsf::types::eagle_time::from_unix_ns(ms.div_euclid(1000), (ms.rem_euclid(1000) * 1_000_000) as u32)
}

/// A chunk's fixes as their document: VSF, the coordinates and Eagle Times as they are (64-bit, wider than VSF's codec takes), every other column a `vc` series; nothing around the file (Nick 2026-11-21: zstd was never approved).
fn chunk_doc(fixes: &[Fix]) -> Option<Vec<u8>> {
    let n = fixes.len();
    let cm16 = |v: Option<f32>| v.map_or(NONE16, |m| (m * 100.0).round().clamp(0.0, 65534.0) as u16);
    let series = |t: VsfType| vsf::codec::encode(&t, vsf::codec::Model::Series, None).unwrap_or(t);
    let u16s = |f: &dyn Fn(&Fix) -> u16| series(VsfType::t_u4(Tensor::new(vec![n], fixes.iter().map(f).collect())));
    VsfBuilder::new()
        .add_section(
            "fixes",
            vec![
                ("coord".to_string(), VsfType::t_u6(Tensor::new(vec![n], fixes.iter().map(|f| f.coord).collect()))),
                ("et".to_string(), VsfType::t_i6(Tensor::new(vec![n], fixes.iter().map(|f| f.et).collect()))),
                ("height".to_string(), series(VsfType::t_i5(Tensor::new(vec![n], fixes.iter().map(|f| f.height_m.map_or(i32::MIN, |h| (h * 100.0).round() as i32)).collect())))),
                ("accuracy".to_string(), u16s(&|f| cm16(Some(f.accuracy_m)))),
                ("vaccuracy".to_string(), u16s(&|f| cm16(f.v_accuracy_m))),
                ("speed".to_string(), u16s(&|f| cm16(f.speed_ms))),
                ("bearing".to_string(), u16s(&|f| f.bearing_deg.map_or(NONE16, |b| (b.rem_euclid(360.0) * 100.0).round() as u16 % 36000))),
            ],
        )
        .build()
        .ok()
}

/// A chunk document's fixes; `unix` for a chunk from before 2026-11-21, whose times were UNIX milliseconds in `ms`.
fn chunk_fixes(plain: &[u8], unix: bool) -> Option<Vec<Fix>> {
    let (header, end) = vsf::VsfHeader::decode(plain).ok()?;
    let s = header.sections(plain, end).ok()?.into_iter().find(|s| s.name == "fixes")?;
    // Columns read whatever way VSF hands them back (a one-dimensional tensor parses as a vector), a coded one decoded.
    let col = |name: &str| {
        let v = s.fields.iter().find(|f| f.name == name).and_then(|f| f.values.first().cloned())?;
        Some(if matches!(v, VsfType::v(vsf::codec::ENCODING, _)) { vsf::codec::decode(&v, None).ok()? } else { v })
    };
    let u64s = |v: Option<VsfType>| match v {
        Some(VsfType::t_u6(t)) => Some(t.data),
        _ => None,
    };
    let i64s = |v: Option<VsfType>| match v {
        Some(VsfType::t_i6(t)) => Some(t.data),
        _ => None,
    };
    let i32s = |v: Option<VsfType>| match v {
        Some(VsfType::t_i5(t)) => Some(t.data),
        _ => None,
    };
    let u16s = |v: Option<VsfType>| match v {
        Some(VsfType::t_u4(t)) => Some(t.data),
        _ => None,
    };
    let times = if unix { i64s(col("ms"))?.into_iter().map(et_of_unix_ms).collect() } else { i64s(col("et"))? };
    let (c, t, hh, a, va, sp, b) = (u64s(col("coord"))?, times, i32s(col("height"))?, u16s(col("accuracy"))?, u16s(col("vaccuracy"))?, u16s(col("speed"))?, u16s(col("bearing"))?);
    let n = c.len();
    if [t.len(), hh.len(), a.len(), va.len(), sp.len(), b.len()].iter().any(|&l| l != n) {
        return None;
    }
    let m16 = |v: u16| (v != NONE16).then_some(v as f32 / 100.0);
    Some((0..n).map(|i| Fix { coord: c[i], et: t[i], height_m: (hh[i] != i32::MIN).then_some(hh[i] as f32 / 100.0), accuracy_m: a[i] as f32 / 100.0, v_accuracy_m: m16(va[i]), speed_ms: m16(sp[i]), bearing_deg: m16(b[i]) }).collect())
}

impl TrackRecorder {
    pub fn new(store: Arc<Store>) -> TrackRecorder {
        TrackRecorder { store, start: et_now(), buf: Vec::new(), chunk: 0 }
    }

    pub fn on_gps(&mut self, fix: Fix) {
        self.buf.push(fix);
        if self.buf.len() >= CHUNK_FIXES {
            self.flush();
        }
    }

    pub fn flush(&mut self) {
        if self.buf.is_empty() {
            return;
        }
        let fixes = std::mem::take(&mut self.buf);
        let Some(doc) = chunk_doc(&fixes) else { return };
        if self.store.write(&track_chunk_key(self.start, self.chunk), &doc).is_ok() {
            // A track enters the index with its first chunk: a recording stopped before a fix leaves nothing to list.
            if self.chunk == 0 {
                index_track(&self.store, self.start);
            }
            self.chunk += 1;
            // VSF all the way down: the counter is a u, not naked LE bytes.
            let _ = self.store.write(&track_count_key(self.start), &VsfType::u(self.chunk as usize, false).flatten());
        }
    }

    /// A new track from here on: what is held of the last one written, the next fix the first of a track of its own.
    pub fn begin(&mut self) {
        self.flush();
        self.start = et_now();
        self.chunk = 0;
    }

    /// Chunks written so far (for readers listing a live session).
    pub fn chunks(&self) -> u32 {
        self.chunk
    }

    /// The track's identity: Eagle Time at recording start.
    pub fn start(&self) -> i64 {
        self.start
    }
}

/// One recorded chunk's fixes. A chunk in an older form is written again in today's as it is read, so the forms before die out on the devices that hold them: zstd around the document with UNIX times (to 2026-11-21; this reader is all that is left of zstd, and goes once the recordings are rewritten), and before that latitude, longitude, the map's elevation and unix seconds as f64s, read with the place and time only (its height was the map's, not the receiver's).
pub fn track_chunk(store: &Store, start: i64, chunk: u32) -> Option<Vec<Fix>> {
    let key = track_chunk_key(start, chunk);
    let bytes = store.read(&key).ok()??;
    if bytes.starts_with("RÅ<".as_bytes()) {
        return chunk_fixes(&bytes, false);
    }
    let fixes = if bytes.starts_with(&[0x28, 0xB5, 0x2F, 0xFD]) {
        chunk_fixes(&zstd::decode_all(&bytes[..]).ok()?, true)?
    } else {
        let mut ptr = 0usize;
        let old = tensor_f64(vsf::parse(&bytes, &mut ptr).ok()?)?;
        old.chunks_exact(4).map(|f| Fix { coord: mahere_coord::Coord::from_lat_lon(f[0], f[1]).raw(), et: et_of_unix_ms((f[3] * 1000.0) as i64), height_m: None, accuracy_m: 0.0, v_accuracy_m: None, speed_ms: None, bearing_deg: None }).collect()
    };
    if let Some(doc) = chunk_doc(&fixes) {
        let _ = store.write(&key, &doc);
    }
    Some(fixes)
}

/// Chunk count for a recorded track session (width-agnostic VSF read).
pub fn track_chunks(store: &Store, start: i64) -> Option<u32> {
    let bytes = store.read(&track_count_key(start)).ok()??;
    let mut ptr = 0usize;
    let v = vsf::parse(&bytes, &mut ptr).ok()?;
    v.as_u64().and_then(|n| u32::try_from(n).ok())
}

fn track_index_key() -> String {
    vault_key(&[name("track"), name("index")])
}

fn track_recovered_key() -> String {
    vault_key(&[name("track"), name("recovered")])
}

/// Every recorded track by its start (Eagle Time, its identity), oldest first: the index the recorder keeps (Nick 2026-11-21: a track "doesn't save to map and disappears when you're done"; the vault keys are hashes, so without it no track could be found again).
pub fn tracks(store: &Store) -> Vec<i64> {
    store.read(&track_index_key()).ok().flatten().map_or_else(Vec::new, |b| decode_track_index(&b))
}

/// The track index's starts from its document, oldest first.
fn decode_track_index(b: &[u8]) -> Vec<i64> {
    let Ok((header, end)) = vsf::VsfHeader::decode(b) else { return Vec::new() };
    let Ok(sections) = header.sections(b, end) else { return Vec::new() };
    let mut out: Vec<i64> = sections
        .into_iter()
        .filter(|s| s.name == "tracks")
        .flat_map(|s| s.fields)
        .filter(|f| f.name == "start")
        .flat_map(|f| f.values)
        .filter_map(|v| match v {
            VsfType::e(EtType::e6(t)) => Some(t),
            _ => None,
        })
        .collect();
    out.sort_unstable();
    out.dedup();
    out
}

fn write_track_index(store: &Store, starts: &[i64]) {
    // The starts as one field of many values, never a field a track.
    let mut s = vsf::VsfSection::new("tracks");
    s.add_field_multi("start", starts.iter().map(|&t| VsfType::e(EtType::e6(t))).collect());
    if let Ok(b) = VsfBuilder::new().add_section_direct(s).build() {
        let _ = store.write(&track_index_key(), &b);
    }
}

fn index_track(store: &Store, start: i64) {
    let mut starts = tracks(store);
    if !starts.contains(&start) {
        starts.push(start);
        starts.sort_unstable();
        write_track_index(store, &starts);
    }
}

impl Fix {
    /// Where the fix is, latitude and longitude.
    pub fn lat_lon(&self) -> (f64, f64) {
        mahere_coord::Coord::from_raw(self.coord).to_lat_lon()
    }
}

/// An Eagle Time as UNIX seconds, for showing a date to a person and nothing else (the platform's clock and time zone count in them).
pub fn display_unix_secs(et: i64) -> i64 {
    vsf::types::eagle_time::to_unix_ns(et).0
}

/// A recorded track's fixes, every chunk in order.
pub fn track_fixes(store: &Store, start: i64) -> Vec<Fix> {
    (0..track_chunks(store, start).unwrap_or(0)).filter_map(|c| track_chunk(store, start, c)).flatten().collect()
}

/// A recorded track gone: its chunks, its count and its place in the index.
pub fn delete_track(store: &Store, start: i64) {
    let mut keys: Vec<String> = (0..track_chunks(store, start).unwrap_or(0)).map(|c| track_chunk_key(start, c)).collect();
    keys.push(track_count_key(start));
    let _ = store.delete_batch(&keys);
    let starts: Vec<i64> = tracks(store).into_iter().filter(|&s| s != start).collect();
    write_track_index(store, &starts);
}

/// A track written whole from its fixes, under a start of its own: chunks, count and index, as the recorder would have written it.
fn write_track(store: &Store, start: i64, fixes: &[Fix]) -> bool {
    let mut n = 0u32;
    for part in fixes.chunks(CHUNK_FIXES) {
        let Some(doc) = chunk_doc(part) else { return false };
        if store.write(&track_chunk_key(start, n), &doc).is_err() {
            return false;
        }
        n += 1;
    }
    let _ = store.write(&track_count_key(start), &VsfType::u(n as usize, false).flatten());
    index_track(store, start);
    true
}

/// Recordings made before the index (to 2026-11-21) found again, once: every chunk in the vault that is a chunk of fixes and holds no fix an indexed track has, grouped into tracks where a fix follows the last within half an hour, each written as a track of its own under its first fix's time. Reads the whole vault, so it runs once (its marker in the vault) and off the interface's thread. The tracks found.
pub fn recover_tracks(store: &Store) -> usize {
    if matches!(store.read(&track_recovered_key()), Ok(Some(_))) {
        return 0;
    }
    let mut known: Vec<i64> = tracks(store).into_iter().flat_map(|s| track_fixes(store, s)).map(|f| f.et).collect();
    known.sort_unstable();
    let mut chunks: Vec<Vec<Fix>> = Vec::new();
    for addr in store.vault().live_addrs().unwrap_or_default() {
        let Ok(Some(b)) = store.vault().read_device_addr(&addr) else { continue };
        let fixes = if b.starts_with("RÅ<".as_bytes()) {
            chunk_fixes(&b, false)
        } else if b.starts_with(&[0x28, 0xB5, 0x2F, 0xFD]) {
            zstd::decode_all(&b[..]).ok().and_then(|p| chunk_fixes(&p, true))
        } else {
            None
        };
        if let Some(f) = fixes.filter(|f| !f.is_empty() && known.binary_search(&f[0].et).is_err()) {
            chunks.push(f);
        }
    }
    chunks.sort_by_key(|c| c[0].et);
    let gap = 30 * 60 * vsf::types::eagle_time::OSCILLATIONS_PER_SECOND as i64;
    let mut groups: Vec<Vec<Fix>> = Vec::new();
    for c in chunks {
        match groups.last_mut() {
            Some(g) if c[0].et - g.last().unwrap().et < gap => g.extend(c),
            _ => groups.push(c),
        }
    }
    let mut found = 0;
    for g in &mut groups {
        g.sort_by_key(|f| f.et);
        g.dedup_by_key(|f| f.et);
        if write_track(store, g[0].et, g) {
            found += 1;
        }
    }
    let _ = store.write(&track_recovered_key(), &VsfType::u(found, false).flatten());
    found
}

/// A track's numbers (Nick 2026-11-21: "distance, time, avg speed, etc"), built a fix at a time so a recording's can grow as it goes and a saved track's are the same sum.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TrackStats {
    pub fixes: u32,
    /// Eagle Time of the first and the last fix.
    pub first_et: i64,
    pub last_et: i64,
    /// Ground covered: a fix counts once it is farther from the last counted place than its own accuracy, so standing still with a wandering fix adds nothing.
    pub metres: f64,
    /// Seconds spent moving: between fixes at walking pace or faster (half a metre a second), by the receiver's speed where it gives one.
    pub moving_s: f64,
    /// The fastest the receiver measured, metres a second.
    pub max_ms: f32,
    /// Height gained and lost, counted in steps of CLIMB_STEP_M so the receiver's vertical wander is not climbed.
    pub climb_m: f32,
    pub descent_m: f32,
    anchor: Option<(f64, f64)>,
    last: Option<(f64, f64, i64)>,
    level: Option<f32>,
}

/// The step a height must change by to count as climbed or descended: a phone's height wanders by several metres standing still.
const CLIMB_STEP_M: f32 = (1 << 3) as f32;
/// Walking pace, the least speed that counts as moving.
const MOVING_MS: f64 = 1. / ((1 << 1) as f64);

impl TrackStats {
    pub fn of(fixes: &[Fix]) -> TrackStats {
        let mut s = TrackStats::default();
        for f in fixes {
            s.push(f);
        }
        s
    }

    /// Seconds from the first fix to the last.
    pub fn seconds(&self) -> f64 {
        (self.last_et - self.first_et) as f64 / vsf::types::eagle_time::OSCILLATIONS_PER_SECOND as f64
    }

    pub fn push(&mut self, f: &Fix) {
        let here = mahere_coord::Coord::from_raw(f.coord).to_lat_lon();
        if self.fixes == 0 {
            self.first_et = f.et;
        }
        self.fixes += 1;
        self.last_et = f.et;
        match self.anchor {
            None => self.anchor = Some(here),
            Some(a) => {
                let d = metres_between(a, here);
                if d > f.accuracy_m as f64 {
                    self.metres += d;
                    self.anchor = Some(here);
                }
            }
        }
        if let Some((lat, lon, et)) = self.last {
            let dt = (f.et - et) as f64 / vsf::types::eagle_time::OSCILLATIONS_PER_SECOND as f64;
            let speed = match f.speed_ms {
                Some(s) => s as f64,
                None if dt > 0.0 => metres_between((lat, lon), here) / dt,
                None => 0.0,
            };
            if speed >= MOVING_MS && dt > 0.0 {
                self.moving_s += dt;
            }
        }
        self.last = Some((here.0, here.1, f.et));
        if let Some(s) = f.speed_ms {
            self.max_ms = self.max_ms.max(s);
        }
        if let Some(h) = f.height_m {
            match self.level {
                None => self.level = Some(h),
                Some(l) if h - l >= CLIMB_STEP_M => {
                    self.climb_m += h - l;
                    self.level = Some(h);
                }
                Some(l) if l - h >= CLIMB_STEP_M => {
                    self.descent_m += l - h;
                    self.level = Some(h);
                }
                Some(_) => {}
            }
        }
    }
}

/// Metres between two places on the sphere (haversine), plenty for a walk's steps.
fn metres_between(a: (f64, f64), b: (f64, f64)) -> f64 {
    let (la1, la2) = (a.0.to_radians(), b.0.to_radians());
    let (dla, dlo) = (la2 - la1, (b.1 - a.1).to_radians());
    let h = (dla / 2.0).sin().powi(2) + la1.cos() * la2.cos() * (dlo / 2.0).sin().powi(2);
    2.0 * 6_371_000.0 * h.sqrt().asin()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One serial test: set_vault_dirs_override is process-global, so parallel vault tests would race each other's directories.
    #[test]
    fn vault_round_trips_and_persists() {
        let _one_at_a_time = crate::VAULT_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("mahere-store-{nanos}"));
        let base = dir.to_string_lossy().into_owned();
        std::fs::create_dir_all(&dir).unwrap();

        let store = open(Some(&base)).expect("open");
        let s = Session {
            lat: 46.2024,
            lon: -121.4909,
            ppd: 48_000.0,
            bearing: 0.7,
            sun_az: 315.0,
            sun_alt: 40.0,
            route_mode: 1,
            travel: 3,
            pin_a: Some((46.2, -121.49)),
            pin_b: None,
            nav_to: None,
            window: Some((-40, 120, 1280, 784)),
        };
        save_session(&store, &s).unwrap();
        assert_eq!(load_session(&store), Some(s));

        // The settings keep the tool and the pen's colour, a fully transparent black pen included.
        for pen in [Some([230, 40, 40, 255]), Some([0, 0, 0, 0]), None] {
            let set = Settings { cache_budget: 1 << 30, layer_bits: 0b1011, real_sun: true, compressed: true, ui_ru: 1.25, tool: 1, pen_rgba: pen, travel: 2, auto_update: true, record: true, ..Default::default() };
            save_settings(&store, &set).unwrap();
            assert_eq!(load_settings(&store), Some(set));
        }

        // Recorder pattern: big chunk blobs interleaved with rapid counter overwrites — the exact shape that looked flaky before the test harness itself was fixed (stale reused dirs + global override).
        let mut rec = TrackRecorder::new(store.clone());
        let key = rec.start();
        for i in 0..200 {
            rec.on_gps(Fix { coord: mahere_coord::Coord::from_lat_lon(46.2 + i as f64 * 1e-5, -121.49).raw(), et: et_of_unix_ms(1_791_900_000_000 + i * 1000), height_m: (i % 2 == 0).then_some(2000.0 + i as f32), accuracy_m: 3.5, v_accuracy_m: Some(6.0), speed_ms: None, bearing_deg: Some(359.99) });
        }
        rec.flush();
        assert_eq!(rec.chunks(), 4);
        assert_eq!(track_chunks(&store, key), Some(4));
        for c in 0..4u32 {
            assert!(track_chunk(&store, key, c).is_some(), "chunk {c} missing");
        }
        // A fix reads back as it was measured: heights where given and absent where not, to the centimetre.
        let first = track_chunk(&store, key, 0).unwrap();
        assert_eq!(first.len(), 64);
        assert_eq!(first[2].height_m, Some(2002.0));
        assert_eq!(first[3].height_m, None);
        assert_eq!((first[1].et, first[1].accuracy_m, first[1].v_accuracy_m, first[1].speed_ms, first[1].bearing_deg), (et_of_unix_ms(1_791_900_001_000), 3.5, Some(6.0), None, Some(359.99)));

        // Persistence across a real reopen: drop every handle, open again, read everything back.
        drop(rec);
        drop(store);
        let store2 = open(Some(&base)).expect("reopen");
        assert_eq!(load_session(&store2), Some(s), "session must survive reopen");
        assert_eq!(track_chunks(&store2, key), Some(4), "track counter must survive reopen");

        // A chunk recorded before 2026-11-21 (zstd around the document, UNIX milliseconds) reads with its times as Eagle Time and is written again in today's form.
        let old = VsfBuilder::new()
            .add_section(
                "fixes",
                vec![
                    ("coord".to_string(), VsfType::t_u6(Tensor::new(vec![1], vec![7]))),
                    ("ms".to_string(), VsfType::t_i6(Tensor::new(vec![1], vec![1_791_900_000_000]))),
                    ("height".to_string(), VsfType::t_i5(Tensor::new(vec![1], vec![i32::MIN]))),
                    ("accuracy".to_string(), VsfType::t_u4(Tensor::new(vec![1], vec![350]))),
                    ("vaccuracy".to_string(), VsfType::t_u4(Tensor::new(vec![1], vec![NONE16]))),
                    ("speed".to_string(), VsfType::t_u4(Tensor::new(vec![1], vec![NONE16]))),
                    ("bearing".to_string(), VsfType::t_u4(Tensor::new(vec![1], vec![NONE16]))),
                ],
            )
            .build()
            .unwrap();
        store2.write(&track_chunk_key(key, 9), &zstd::encode_all(&old[..], 3).unwrap()).unwrap();
        let fixes = track_chunk(&store2, key, 9).unwrap();
        assert_eq!((fixes[0].coord, fixes[0].et, fixes[0].accuracy_m), (7, et_of_unix_ms(1_791_900_000_000), 3.5));
        assert!(store2.read(&track_chunk_key(key, 9)).unwrap().unwrap().starts_with("RÅ<".as_bytes()), "rewritten as VSF");
        assert_eq!(track_chunk(&store2, key, 9), Some(fixes));

        // The recorded track is in the index and reads back whole; a recording from before the index is found once, as a track of its own under its first fix; a deleted track leaves the index and its chunks.
        assert_eq!(tracks(&store2), vec![key]);
        assert_eq!(track_fixes(&store2, key).len(), 200);
        let lost: Vec<Fix> = (0..3).map(|i| Fix { coord: mahere_coord::Coord::from_lat_lon(47.0, -121.0 + i as f64 * 1e-4).raw(), et: et_of_unix_ms(1_700_000_000_000 + i * 1000), height_m: None, accuracy_m: 4.0, v_accuracy_m: None, speed_ms: Some(1.0), bearing_deg: None }).collect();
        store2.write(&track_chunk_key(12345, 0), &chunk_doc(&lost).unwrap()).unwrap();
        assert_eq!(recover_tracks(&store2), 1);
        assert_eq!(recover_tracks(&store2), 0, "once");
        let first = lost[0].et;
        assert!(tracks(&store2).contains(&first));
        assert_eq!(track_fixes(&store2, first), lost);
        delete_track(&store2, first);
        assert_eq!(tracks(&store2), vec![key]);
        assert!(track_fixes(&store2, first).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

// ==================== CELL CACHE ====================

/// The vault as the on-device cell tier: every cell fetched from the bucket is written through here and served from here afterwards (offline included). Keyed by the VSF values (`d` cell, `u` depth, `wm` cell) through [`vault_key`], so cells, session and tracks share the vault with the type system as the namespace.
///
/// The vault's index of the cells it keeps (`d` cells, `d` index): last use and size of each, for the budget ([`VaultCells`]).
pub(crate) fn cells_index_key() -> String {
    vault_key(&[name("cells"), name("index")])
}

pub(crate) fn encode_cell_index(entries: &std::collections::HashMap<(u8, u64), (i64, u32)>) -> Option<Vec<u8>> {
    let mut depth = Vec::with_capacity(entries.len());
    let mut cell = Vec::with_capacity(entries.len());
    let mut seen = Vec::with_capacity(entries.len());
    let mut bytes = Vec::with_capacity(entries.len());
    for (&(d, raw), &(t, b)) in entries {
        depth.push(d);
        cell.push(raw);
        seen.push(t);
        bytes.push(b);
    }
    let n = entries.len();
    VsfBuilder::new()
        .add_section(
            "cells",
            vec![
                ("depth".to_string(), VsfType::t_u3(Tensor::new(vec![n], depth))),
                ("cell".to_string(), VsfType::t_u6(Tensor::new(vec![n], cell))),
                ("seen".to_string(), VsfType::t_i6(Tensor::new(vec![n], seen))),
                ("bytes".to_string(), VsfType::t_u5(Tensor::new(vec![n], bytes))),
            ],
        )
        .build()
        .ok()
}

pub(crate) fn decode_cell_index(data: &[u8]) -> std::collections::HashMap<(u8, u64), (i64, u32)> {
    let mut out = std::collections::HashMap::new();
    let Ok((header, end)) = vsf::VsfHeader::decode(data) else { return out };
    let Ok(sections) = header.sections(data, end) else { return out };
    for s in sections {
        if s.name != "cells" {
            continue;
        }
        let mut depth: Vec<u8> = Vec::new();
        let mut cell: Vec<u64> = Vec::new();
        let mut seen: Vec<i64> = Vec::new();
        let mut bytes: Vec<u32> = Vec::new();
        for f in s.fields {
            // A one-dimensional tensor comes back as a vector; both spellings are the same data.
            match (f.name.as_str(), f.values.into_iter().next()) {
                ("depth", Some(VsfType::t_u3(t))) => depth = t.data,
                ("cell", Some(VsfType::t_u6(t))) => cell = t.data,
                ("seen", Some(VsfType::t_i6(t))) => seen = t.data,
                ("bytes", Some(VsfType::t_u5(t))) => bytes = t.data,
                _ => {}
            }
        }
        let n = depth.len().min(cell.len()).min(seen.len()).min(bytes.len());
        for i in 0..n {
            out.insert((depth[i], cell[i]), (seen[i], bytes[i]));
        }
    }
    out
}

/// Where a kept cell's source tag (the bucket's ETag) lives, beside the cell.
/// What a cell's layer is called in its vault key: the base as cells always were, the image layers by name.
fn layer_name(word: &str, layer: u8) -> VsfType {
    match layer {
        0 => name(word),
        1 => name(&format!("{word}route")),
        2 => name(&format!("{word}img")),
        6 => name(&format!("{word}dem")),
        _ => name(&format!("{word}nir")),
    }
}

pub(crate) fn tag_key(key: mahere_tiles::CellKey, layer: u8) -> String {
    vault_key(&[
        layer_name("celltag", layer),
        VsfType::u(mahere_engine::residency::CELL_EPOCH as usize, false),
        VsfType::u(key.depth as usize, false),
        VsfType::wm(vsf::types::WorldCell::from_raw(key.raw())),
    ])
}

pub(crate) fn cell_key(key: mahere_tiles::CellKey, layer: u8) -> String {
    vault_key(&[
        layer_name("cell", layer),
        VsfType::u(mahere_engine::residency::CELL_EPOCH as usize, false),
        VsfType::u(key.depth as usize, false),
        VsfType::wm(vsf::types::WorldCell::from_raw(key.raw())),
    ])
}

/// Where a host's cells come from (the flag day's published layers): a local directory as it is, a published one by layer, or the bucket through the device's cells in the vault ([`VaultCells`]), each layer through a cache of its own. Returns the base store, the other layers' stores when cells come in layers, and the vault's cells for the budget and the areas' pins.
pub fn cell_stores(local: Option<&std::path::Path>, vault: Option<Arc<FlatStorage>>) -> (Arc<dyn mahere_engine::residency::CellStore>, Option<mahere_engine::residency::LayerStores>, Option<Arc<VaultCells>>) {
    use mahere_engine::residency::{DEFAULT_CELLS_URL, DirStore, HttpStore, LayerDir, LayerStores, TieredStore};
    use mahere_tiles::publish::Layer;
    if let Some(dir) = local {
        if dir.join("base").is_dir() {
            let layers = LayerStores { dem: Arc::new(LayerDir(dir.to_path_buf(), Layer::Dem)), img: Arc::new(LayerDir(dir.to_path_buf(), Layer::Img)), nir: Arc::new(LayerDir(dir.to_path_buf(), Layer::Nir)), route: Some(Arc::new(LayerDir(dir.to_path_buf(), Layer::Route))) };
            return (Arc::new(LayerDir(dir.to_path_buf(), Layer::Base)), Some(layers), None);
        }
        return (Arc::new(DirStore(dir.to_path_buf())), None, None);
    }
    // ferros: the bucket over plain HTTP behind the vault, as everywhere, once the shell has a way to the network (its `udp` grant to the ip server, plain_http's dial); without one the device's cells are the vault's alone, and a cell it lacks is absent rather than a fetch failing every few seconds.
    #[cfg(target_os = "ferros")]
    if let (Some(v), None) = (&vault, mahere_engine::plain_http::dial()) {
        let cache = VaultCells::open(v.clone());
        let layers = LayerStores { dem: cache.layer(Layer::Dem), img: cache.layer(Layer::Img), nir: cache.layer(Layer::Nir), route: Some(cache.layer(Layer::Route)) };
        return (cache.clone(), Some(layers), Some(cache));
    }
    let remote = |l: Layer| Arc::new(HttpStore::layer(DEFAULT_CELLS_URL, l));
    match vault {
        Some(v) => {
            let cache = VaultCells::open(v.clone());
            // Which cells are published finer than the planet's depth: none asked of the bucket that it does not list (Nick 2026-11-29: "The massive 404's are fucking annoying"). Every published cell has a base, so its layers go by the base's bits.
            let cover = load_coverage(v);
            let tiered = |l: Layer| TieredStore::new(cache.layer(l), remote(l)).with_coverage(cover.clone(), l == Layer::Route);
            let layers = LayerStores { dem: Arc::new(tiered(Layer::Dem)), img: Arc::new(tiered(Layer::Img)), nir: Arc::new(tiered(Layer::Nir)), route: Some(Arc::new(tiered(Layer::Route))) };
            (Arc::new(TieredStore::new(cache.clone(), remote(Layer::Base)).with_coverage(cover, false)), Some(layers), Some(cache))
        }
        None => (remote(Layer::Base), Some(LayerStores { dem: remote(Layer::Dem), img: remote(Layer::Img), nir: remote(Layer::Nir), route: Some(remote(Layer::Route)) }), None),
    }
}

/// Where the plain cell files of 2026-10-18 to 2026-10-25 lived ([`VaultCells::take_files`] moves them into the vault): under `base` on Android (its files directory), else the user's data directory (`$XDG_DATA_HOME`, `~/.local/share`, or Windows' application data), `mahere/cells`.
pub fn cells_dir(base: Option<&str>) -> std::path::PathBuf {
    if let Some(b) = base {
        return std::path::Path::new(b).join("cells");
    }
    let data = std::env::var("XDG_DATA_HOME")
        .ok()
        .or_else(|| std::env::var("HOME").ok().map(|h| format!("{h}/.local/share")))
        .or_else(|| std::env::var("APPDATA").ok())
        .unwrap_or_else(|| ".".into());
    std::path::Path::new(&data).join("mahere").join("cells")
}

/// What the vault holds, by kind (2026-10-19: with the cells moved out it still held 26,457 entries): every live entry read and named by its VSF sections (sorted, joined by `+`), or `zstd` (a whole cell from before the flag day), `etag` (a short quoted string, a cell's tag), `raw` (anything else), `unreadable`; each kind with its count and bytes, the most numerous first.
pub fn vault_census(vault: &FlatStorage) -> Result<Vec<(String, usize, u64)>, StorageError> {
    let mut kinds: std::collections::HashMap<String, (usize, u64)> = std::collections::HashMap::new();
    for addr in vault.live_addrs()? {
        let (kind, bytes) = match vault.read_device_addr(&addr) {
            Ok(Some(b)) => (signature(&b), b.len() as u64),
            Ok(None) => continue,
            Err(_) => ("unreadable".to_string(), 0),
        };
        let e = kinds.entry(kind).or_default();
        e.0 += 1;
        e.1 += bytes;
    }
    let mut out: Vec<(String, usize, u64)> = kinds.into_iter().map(|(k, (n, b))| (k, n, b)).collect();
    out.sort_by(|a, b| b.1.cmp(&a.1));
    Ok(out)
}

/// An entry's kind for [`vault_census`].
fn signature(b: &[u8]) -> String {
    if b.starts_with(&[0x28, 0xB5, 0x2F, 0xFD]) {
        return "zstd".into();
    }
    if b.len() < 80 && b.first() == Some(&b'"') && b.last() == Some(&b'"') {
        return "etag".into();
    }
    if let Ok((header, end)) = vsf::VsfHeader::decode(b) {
        if let Ok(sections) = header.sections(b, end) {
            let mut names: Vec<String> = sections.into_iter().map(|s| s.name).collect();
            names.sort();
            names.dedup();
            return if names.is_empty() { "vsf".into() } else { names.join("+") };
        }
    }
    "raw".into()
}

// ==================== USER CELLS ====================

/// The user's own cells (ink and selection) in the vault, keyed `d` user, `u` depth, `wm` cell, with an index document (`d` user, `d` index) naming every one, so they all load at start.
pub struct VaultUser {
    store: Arc<Store>,
    index: std::sync::Mutex<std::collections::HashMap<(u8, u64), (i64, u32)>>,
}

fn user_key(key: mahere_tiles::CellKey) -> String {
    vault_key(&[name("user"), VsfType::u(key.depth as usize, false), VsfType::wm(vsf::types::WorldCell::from_raw(key.raw()))])
}

fn user_index_key() -> String {
    vault_key(&[name("user"), name("index")])
}

impl VaultUser {
    pub fn new(store: Arc<Store>) -> VaultUser {
        let index = store.read(&user_index_key()).ok().flatten().map(|b| decode_cell_index(&b)).unwrap_or_default();
        VaultUser { store, index: std::sync::Mutex::new(index) }
    }

    fn flush(&self) {
        let bytes = encode_cell_index(&self.index.lock().unwrap());
        if let Some(b) = bytes {
            let _ = self.store.write(&user_index_key(), &b);
        }
    }
}

impl mahere_engine::ink::UserStore for VaultUser {
    fn put(&self, key: mahere_tiles::CellKey, bytes: &[u8]) {
        if self.store.write(&user_key(key), bytes).is_ok() {
            self.index.lock().unwrap().insert((key.depth, key.raw()), (et_now(), bytes.len() as u32));
            self.flush();
        }
    }

    fn delete(&self, key: mahere_tiles::CellKey) {
        let _ = self.store.write(&user_key(key), &[]);
        self.index.lock().unwrap().remove(&(key.depth, key.raw()));
        self.flush();
    }

    fn load_all(&self) -> Vec<(mahere_tiles::CellKey, Vec<u8>)> {
        let keys: Vec<(u8, u64)> = self.index.lock().unwrap().keys().copied().collect();
        keys.into_iter()
            .filter_map(|(depth, raw)| {
                let key = mahere_tiles::CellKey { depth, prefix: raw >> (60 - 2 * depth as u32) };
                let bytes = self.store.read(&user_key(key)).ok().flatten()?;
                (!bytes.is_empty()).then_some((key, bytes))
            })
            .collect()
    }
}

/// The desktop's ink, selections and areas from before they lived in the vault (plain files under `dir`: a cell each by its hex name, or its older base64url name, `.vsf` or `.vsf.zst`; areas under `areas/`), brought into the store under the person and the files removed. Only once attested: before, the store holds in RAM and the files would be lost with the session. How many came in.
pub fn adopt_user_files(store: &Arc<Store>, dir: &std::path::Path) -> usize {
    use mahere_engine::areas::AreaStore;
    use mahere_engine::ink::UserStore;
    if !store.attested() {
        return 0;
    }
    let mut n = 0;
    let user = VaultUser::new(store.clone());
    if let Ok(entries) = std::fs::read_dir(dir) {
        for e in entries.flatten() {
            let path = e.path();
            if !path.is_file() {
                continue;
            }
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else { continue };
            let key = mahere_tiles::CellKey::from_file_name(name).or_else(|| mahere_tiles::CellKey::from_name(name.trim_end_matches(".zst").trim_end_matches(".vsf")));
            let (Some(key), Ok(bytes)) = (key, std::fs::read(&path)) else { continue };
            user.put(key, &bytes);
            let _ = std::fs::remove_file(&path);
            n += 1;
        }
    }
    let areas = VaultAreas::new(store.clone());
    if let Ok(entries) = std::fs::read_dir(dir.join("areas")) {
        for e in entries.flatten() {
            let path = e.path();
            let Ok(bytes) = std::fs::read(&path) else { continue };
            let Some(area) = mahere_tiles::area::Area::decode(&bytes) else { continue };
            areas.put(&area.name, &bytes);
            let _ = std::fs::remove_file(&path);
            n += 1;
        }
    }
    n
}

// ==================== AREAS ====================

/// The user's areas in the vault: one document each under (`d` area, `x` name), an index document (`d` area, `d` index) naming them.
pub struct VaultAreas {
    store: Arc<Store>,
    names: std::sync::Mutex<Vec<String>>,
}

fn area_key(area_name: &str) -> String {
    vault_key(&[name("area"), VsfType::x(area_name.to_string())])
}

fn area_index_key() -> String {
    vault_key(&[name("area"), name("index")])
}

impl VaultAreas {
    pub fn new(store: Arc<Store>) -> VaultAreas {
        let names = store.read(&area_index_key()).ok().flatten().map(|b| decode_names(&b)).unwrap_or_default();
        VaultAreas { store, names: std::sync::Mutex::new(names) }
    }

    fn flush(&self) {
        let names = self.names.lock().unwrap().clone();
        if let Some(b) = encode_names(&names) {
            let _ = self.store.write(&area_index_key(), &b);
        }
    }
}

fn encode_names(names: &[String]) -> Option<Vec<u8>> {
    VsfBuilder::new().add_section("areas", names.iter().enumerate().map(|(i, n)| (format!("a{i}"), VsfType::x(n.clone()))).collect()).build().ok()
}

fn decode_names(data: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    let Ok((header, end)) = vsf::VsfHeader::decode(data) else { return out };
    let Ok(sections) = header.sections(data, end) else { return out };
    for s in sections {
        if s.name != "areas" {
            continue;
        }
        for f in s.fields {
            match f.values.into_iter().next() {
                Some(VsfType::x(n)) => out.push(n),
                Some(VsfType::a(n)) => out.push(n.to_string()),
                _ => {}
            }
        }
    }
    out
}

impl mahere_engine::areas::AreaStore for VaultAreas {
    fn put(&self, area_name: &str, bytes: &[u8]) {
        if self.store.write(&area_key(area_name), bytes).is_ok() {
            let mut names = self.names.lock().unwrap();
            if !names.iter().any(|n| n == area_name) {
                names.push(area_name.to_string());
            }
            drop(names);
            self.flush();
        }
    }

    fn delete(&self, area_name: &str) {
        let _ = self.store.write(&area_key(area_name), &[]);
        self.names.lock().unwrap().retain(|n| n != area_name);
        self.flush();
    }

    fn load_all(&self) -> Vec<Vec<u8>> {
        let names = self.names.lock().unwrap().clone();
        names.iter().filter_map(|n| self.store.read(&area_key(n)).ok().flatten()).filter(|b| !b.is_empty()).collect()
    }
}

#[cfg(test)]
mod index_tests {
    use super::*;

    /// Cells kept in the vault read back while queued and once landed, with their tags and layers; the purge takes the oldest unpinned ones out of the vault; a reopen finds what landed through the index; and the plain cell files of before are taken in and deleted.
    #[test]
    fn cells_live_in_the_vault() {
        let _one_at_a_time = crate::VAULT_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("mahere-vault-cells-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        kete::set_vault_dirs_override(dir.join("vault").to_string_lossy().into(), dir.join("shadow").to_string_lossy().into());
        use mahere_engine::residency::{CellCache, CellStore, Fetch};
        use mahere_tiles::{publish::Layer, CellKey};
        let (a, b, p) = (CellKey { depth: 14, prefix: 77 }, CellKey { depth: 9, prefix: 5 }, CellKey { depth: 12, prefix: 3 });
        // The old plain files, by case-free name, to be taken in.
        let old = CellKey { depth: 13, prefix: 41 };
        let old_dir = dir.join("cells").join(format!("e{}-hex", mahere_engine::residency::CELL_EPOCH)).join("base").join("13").join(old.ancestor(9).file_name());
        std::fs::create_dir_all(&old_dir).unwrap();
        std::fs::write(old_dir.join(format!("{}.vsf", old.file_name())), b"from a file").unwrap();
        std::fs::write(old_dir.join(format!("{}.tag", old.file_name())), b"\"f\"").unwrap();
        {
            let vault = FlatStorage::open_device_shared(APP, [9u8; 32]).unwrap();
            let cells = VaultCells::open(vault.clone());
            cells.put(a, b"base a");
            cells.set_tag(a, "\"t1\"");
            cells.layer(Layer::Dem).put(a, b"terrain a");
            assert!(matches!(cells.get(a), Fetch::Bytes(x) if x == b"base a"), "a queued write reads back");
            cells.put(b, &[7u8; 5000]);
            cells.put(p, &[1u8; 5000]);
            std::thread::sleep(std::time::Duration::from_millis(400));
            assert!(matches!(cells.get(a), Fetch::Bytes(x) if x == b"base a"), "and once landed");
            assert_eq!(cells.tag(a).as_deref(), Some("\"t1\""));
            assert!(matches!(cells.layer(Layer::Dem).get(a), Fetch::Bytes(x) if x == b"terrain a"));
            assert!(matches!(cells.layer(Layer::Img).get(a), Fetch::Absent));
            cells.set_pinned([p]);
            // Unpinned: a's base (6), a's terrain (9), b (5000). A byte over budget: the terrain goes before any base.
            assert_eq!(cells.purge_to(5000 + 6 + 9 - 1), 1, "one layer goes");
            assert!(matches!(cells.layer(Layer::Dem).get(a), Fetch::Absent), "the terrain first, out of the vault");
            assert!(matches!(cells.get(b), Fetch::Bytes(_)) && matches!(cells.get(p), Fetch::Bytes(_)));
            cells.take_files(&dir.join("cells"));
            std::thread::sleep(std::time::Duration::from_millis(400));
            assert!(matches!(cells.get(old), Fetch::Bytes(x) if x == b"from a file"), "the old files are taken in");
            assert_eq!(cells.tag(old).as_deref(), Some("\"f\""));
            assert!(!old_dir.exists(), "and deleted");
            cells.flush();
            std::thread::sleep(std::time::Duration::from_millis(400));
        }
        let vault = FlatStorage::open_device_shared(APP, [9u8; 32]).unwrap();
        let cells = VaultCells::open(vault);
        assert!(cells.has(a, 0) && !cells.has(a, crate::cells::layer_code(Layer::Dem)) && cells.has(b, 0) && cells.has(old, 0), "the index came back");
        assert!(matches!(cells.get(a), Fetch::Bytes(x) if x == b"base a"));
        // A vault under another secret takes this one's cells in as an older vault, the cell it has already left alone.
        let newer = VaultCells::open(FlatStorage::open_device_shared(APP, [10u8; 32]).unwrap());
        newer.put(b, b"newer b");
        newer.take_vault(FlatStorage::open_device_shared(APP, [9u8; 32]).unwrap());
        std::thread::sleep(std::time::Duration::from_millis(400));
        assert!(matches!(newer.get(a), Fetch::Bytes(x) if x == b"base a"), "the older vault's cells come in");
        assert_eq!(newer.tag(a).as_deref(), Some("\"t1\""));
        assert!(matches!(newer.get(b), Fetch::Bytes(x) if x == b"newer b"), "what it kept already stays");
        assert!(newer.has(old, 0) && !newer.has(a, crate::cells::layer_code(Layer::Dem)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cell_index_round_trips() {
        let mut entries = std::collections::HashMap::new();
        entries.insert((13u8, 0x3000_0000_0000_0000u64), (et_now(), 48_123u32));
        entries.insert((9u8, 0x7000_0000_0000_0000u64), (et_now() - 5, 1_024u32));
        let bytes = encode_cell_index(&entries).unwrap();
        assert_eq!(decode_cell_index(&bytes), entries);
    }
}

// ==================== THEMES ====================

/// Themes on disk: one VSF document per theme in the vault under (`d` theme, `x` name), colours authored in VSF RGB at gamma 2 as Photon authors its palette and kept that way: the renderers convert to the display at their one encode. The built-ins are written on first launch so a user can edit them in place; an index document (`d` theme, `d` index) lists the names.
pub mod themes {
    use super::{name, vault_key};
    use crate::Store;
    use mahere_engine::LayerMask;
    use mahere_engine::theme::Theme;
    use vsf::types::Tensor;
    use vsf::{VsfBuilder, VsfType};

    pub(crate) fn theme_key(theme_name: &str) -> String {
        vault_key(&[name("theme"), VsfType::x(theme_name.to_string())])
    }

    pub(crate) fn index_key() -> String {
        vault_key(&[name("theme"), name("index")])
    }

    fn rgb_t(c: [u8; 4]) -> VsfType {
        VsfType::t_u3(Tensor::new(vec![4], c.to_vec()))
    }

    fn table_t<const N: usize>(t: &[[u8; 4]; N]) -> VsfType {
        VsfType::t_u3(Tensor::new(vec![N, 4], t.iter().flatten().copied().collect()))
    }

    pub fn encode(t: &Theme) -> Option<Vec<u8>> {
        let stops: Vec<f32> = t.hypso.iter().map(|(m, _)| *m).collect();
        let stop_rgb: Vec<u8> = t.hypso.iter().flat_map(|(_, c)| c.to_vec()).collect();
        VsfBuilder::new()
            .add_section("theme", vec![("name".to_string(), VsfType::x(t.name.clone())), ("layers".to_string(), VsfType::u(t.layers.bits() as usize, false)), ("revision".to_string(), VsfType::u(t.revision as usize, false)), ("edited".to_string(), VsfType::u(t.edited as usize, false))])
            .add_section("hypso", vec![("metres".to_string(), VsfType::t_f5(Tensor::new(vec![stops.len()], stops))), ("rgb".to_string(), VsfType::t_u3(Tensor::new(vec![t.hypso.len(), 3], stop_rgb)))])
            .add_section("tables", vec![("land".to_string(), table_t(&t.land)), ("line".to_string(), table_t(&t.line)), ("ownership".to_string(), table_t(&t.own)), ("vehicleuse".to_string(), table_t(&t.mvum))])
            .add_section(
                "inks",
                vec![
                    ("sea".to_string(), rgb_t(t.sea)),
                    ("flat".to_string(), rgb_t(t.flat)),
                    ("background".to_string(), rgb_t(t.bg)),
                    ("noterrain".to_string(), rgb_t(t.no_dem)),
                    ("water".to_string(), rgb_t(t.water)),
                    ("contour".to_string(), rgb_t(t.contour)),
                    ("index".to_string(), rgb_t(t.contour_index)),
                    ("wilderness".to_string(), rgb_t(t.wild)),
                ],
            )
            .add_section("light", {
                let mut f = vec![("sun".to_string(), VsfType::t_f5(Tensor::new(vec![3], t.sun.to_vec()))), ("sky".to_string(), VsfType::t_f5(Tensor::new(vec![3], t.sky.to_vec())))];
                // The theme's own light, absolute: nine coefficients for each of red, green and blue.
                if let Some(p) = &t.probe {
                    f.push(("probe".to_string(), VsfType::t_f5(Tensor::new(vec![3, 9], p.l.iter().flatten().copied().collect()))));
                }
                f
            })
            .add_section("labels", vec![("colours".to_string(), table_t(&t.label)), ("look".to_string(), VsfType::t_f5(Tensor::new(vec![4], t.label_look.to_vec()))), ("amount".to_string(), VsfType::t_f5(Tensor::new(vec![2], t.label_amount.to_vec()))), ("font".to_string(), VsfType::x(t.label_font.clone()))])
            .build()
            .ok()
    }

    fn bytes_of(v: &VsfType) -> Option<Vec<u8>> {
        match v {
            VsfType::t_u3(t) => Some(t.data.clone()),
            _ => None,
        }
    }

    fn floats_of(v: &VsfType) -> Option<Vec<f32>> {
        match v {
            VsfType::t_f5(t) => Some(t.data.clone()),
            VsfType::t_f6(t) => Some(t.data.iter().map(|&x| x as f32).collect()),
            _ => None,
        }
    }

    /// A colour with its opacity; a colour saved before opacities (three bytes) takes `alpha`.
    fn rgba(v: &VsfType, alpha: u8) -> Option<[u8; 4]> {
        let b = bytes_of(v)?;
        match b.len() {
            4 => Some([b[0], b[1], b[2], b[3]]),
            3 => Some([b[0], b[1], b[2], alpha]),
            _ => None,
        }
    }

    fn table<const N: usize>(v: &VsfType, alpha: u8) -> Option<[[u8; 4]; N]> {
        let b = bytes_of(v)?;
        if b.len() == N * 4 {
            return Some(std::array::from_fn(|i| [b[4 * i], b[4 * i + 1], b[4 * i + 2], b[4 * i + 3]]));
        }
        if b.len() == N * 3 {
            // Saved before opacities: the empty class clear, the rest at the default.
            return Some(std::array::from_fn(|i| [b[3 * i], b[3 * i + 1], b[3 * i + 2], if i == 0 { 0 } else { alpha }]));
        }
        None
    }

    pub fn decode(data: &[u8]) -> Option<Theme> {
        let (header, end) = vsf::VsfHeader::decode(data).ok()?;
        let sections = header.sections(data, end).ok()?;
        let mut fields: std::collections::HashMap<(String, String), VsfType> = std::collections::HashMap::new();
        for s in sections {
            for f in s.fields {
                if let Some(v) = f.values.into_iter().next() {
                    fields.insert((s.name.clone(), f.name), v);
                }
            }
        }
        let get = |s: &str, f: &str| fields.get(&(s.to_string(), f.to_string()));
        let theme_name = match get("theme", "name")? {
            VsfType::x(s) => s.clone(),
            VsfType::a(s) => s.to_string(),
            _ => return None,
        };
        let layers = match get("theme", "layers")? {
            VsfType::u(b, _) => LayerMask::from_bits(*b as u32),
            VsfType::u3(b) => LayerMask::from_bits(*b as u32),
            VsfType::u4(b) => LayerMask::from_bits(*b as u32),
            VsfType::u5(b) => LayerMask::from_bits(*b),
            VsfType::u6(b) => LayerMask::from_bits(*b as u32),
            _ => LayerMask::default(),
        };
        let metres = floats_of(get("hypso", "metres")?)?;
        let rgb = bytes_of(get("hypso", "rgb")?)?;
        if metres.len() != 5 || rgb.len() != 15 {
            return None;
        }
        let hypso: [(f32, [u8; 3]); 5] = std::array::from_fn(|i| (metres[i], [rgb[3 * i], rgb[3 * i + 1], rgb[3 * i + 2]]));
        let revision = match get("theme", "revision") {
            Some(VsfType::u(r, _)) => *r as u32,
            Some(VsfType::u3(r)) => *r as u32,
            _ => 0,
        };
        let edited = match get("theme", "edited") {
            Some(VsfType::u(r, _)) => *r != 0,
            Some(VsfType::u3(r)) => *r != 0,
            // A theme saved before the flag with a name no built-in has is the user's own.
            _ => !mahere_engine::theme::BUILTIN_NAMES.contains(&theme_name.as_str()),
        };
        // Contour opacities from a theme saved before they lived in the colours.
        let contour_alpha = get("inks", "contouralpha").and_then(floats_of).filter(|a| a.len() == 2).map_or([0.85, 0.85], |a| [a[0], a[1]]);
        let sun = floats_of(get("light", "sun")?)?;
        let sky = floats_of(get("light", "sky")?)?;
        if sun.len() != 3 || sky.len() != 3 {
            return None;
        }
        Some(Theme {
            name: theme_name,
            revision,
            edited,
            hypso,
            sea: rgba(get("inks", "sea")?, 255)?,
            flat: rgba(get("inks", "flat")?, 255)?,
            bg: rgba(get("inks", "background")?, 255)?,
            no_dem: rgba(get("inks", "noterrain")?, 255)?,
            land: table(get("tables", "land")?, 217)?,
            line: table(get("tables", "line")?, 255)?,
            water: rgba(get("inks", "water")?, 255)?,
            contour: rgba(get("inks", "contour")?, (contour_alpha[0] * 255.0).round() as u8)?,
            contour_index: rgba(get("inks", "index")?, (contour_alpha[1] * 255.0).round() as u8)?,
            // Saved before the overlays: the shipped colours.
            own: get("tables", "ownership").and_then(|v| table(v, 200)).unwrap_or(mahere_engine::theme::OWN),
            wild: get("inks", "wilderness").and_then(|v| rgba(v, 230)).unwrap_or(mahere_engine::theme::WILD),
            mvum: get("tables", "vehicleuse").and_then(|v| table(v, 220)).unwrap_or(mahere_engine::theme::MVUM),
            sun: [sun[0], sun[1], sun[2]],
            sky: [sky[0], sky[1], sky[2]],
            probe: get("light", "probe").and_then(floats_of).filter(|v| v.len() == 27).map(|v| mahere_engine::sh::Sh9 { l: std::array::from_fn(|c| std::array::from_fn(|k| v[c * 9 + k])) }),
            layers,
            // Saved before labels had a look of their own: the palette for its ground (set below) and the shipped look.
            label: get("labels", "colours").and_then(|v| table(v, 255)).unwrap_or([[0; 4]; 11]),
            label_look: get("labels", "look").and_then(floats_of).filter(|v| v.len() == 4).map_or(mahere_engine::theme::LABEL_LOOK, |v| [v[0], v[1], v[2], v[3]]),
            label_amount: get("labels", "amount").and_then(floats_of).filter(|v| v.len() == 2).map_or(mahere_engine::theme::LABEL_AMOUNT, |v| [v[0], v[1]]),
            label_font: match get("labels", "font") {
                Some(VsfType::x(f)) if mahere_engine::theme::LABEL_FONTS.contains(&f.as_str()) => f.clone(),
                Some(VsfType::a(f)) if mahere_engine::theme::LABEL_FONTS.contains(&&**f) => f.to_string(),
                _ => mahere_engine::theme::LABEL_FONTS[0].to_string(),
            },
        })
        .map(|mut t| {
            if get("labels", "colours").is_none() {
                t.label = t.default_labels();
            }
            t
        })
    }

    fn write_index(store: &Store, names: &[String]) {
        let joined: Vec<VsfType> = names.iter().map(|n| VsfType::x(n.clone())).collect();
        let mut section = vsf::VsfSection::new("themes");
        section.add_field_multi("names", joined);
        if let Ok(b) = VsfBuilder::new().add_section_direct(section).build() {
            let _ = store.write(&index_key(), &b);
        }
    }

    pub fn names(store: &Store) -> Vec<String> {
        let Ok(Some(bytes)) = store.read(&index_key()) else { return Vec::new() };
        decode_index(&bytes)
    }

    /// The theme index's names from its document.
    pub(crate) fn decode_index(bytes: &[u8]) -> Vec<String> {
        let Ok((header, end)) = vsf::VsfHeader::decode(bytes) else { return Vec::new() };
        let Ok(sections) = header.sections(bytes, end) else { return Vec::new() };
        let mut out = Vec::new();
        for s in sections {
            for f in s.fields {
                if f.name == "names" {
                    for v in f.values {
                        match v {
                            VsfType::x(n) => out.push(n),
                            VsfType::a(n) => out.push(n.to_string()),
                            _ => {}
                        }
                    }
                }
            }
        }
        out
    }

    pub fn save(store: &Store, t: &Theme) {
        if let Some(b) = encode(t) {
            let _ = store.write(&theme_key(&t.name), &b);
            let mut list = names(store);
            if !list.iter().any(|n| *n == t.name) {
                list.push(t.name.clone());
                write_index(store, &list);
            }
        }
    }

    pub fn load(store: &Store, theme_name: &str) -> Option<Theme> {
        let bytes = store.read(&theme_key(theme_name)).ok()??;
        decode(&bytes)
    }

    /// The built-ins into the vault where they are missing or an older revision, then every theme the vault holds, in index order, as authored (VSF RGB): the renderers convert to the display at their one encode.
    pub fn load_all(store: &Store) -> Vec<Theme> {
        // Each theme read once (2026-10-21: themes took 2.9 s of a Pixel 3a's start, each read twice), a built-in written back only when a newer revision ships.
        let t0 = std::time::Instant::now();
        let listed = names(store);
        let t_names = t0.elapsed().as_millis();
        let mut have: std::collections::HashMap<String, Theme> = listed.into_iter().filter_map(|n| load(store, &n).map(|t| (n, t))).collect();
        // Where a slow start goes (2026-10-22: themes 3.4 s of a Pixel 3a's): the index read, then each theme's.
        eprintln!("themes: index read in {t_names} ms, {} themes read and parsed in {} ms", have.len(), t0.elapsed().as_millis() - t_names);
        let mut written = 0;
        for t in mahere_engine::theme::builtin() {
            // A newer shipped revision replaces the stored one unless the user has edited it; theirs stays until they reset.
            if have.get(&t.name).is_none_or(|old| old.revision < t.revision && !old.edited) {
                save(store, &t);
                have.insert(t.name.clone(), t);
                written += 1;
            }
        }
        if written > 0 {
            eprintln!("themes: {written} built-in written");
        }
        names(store).into_iter().filter_map(|n| have.remove(&n)).collect()
    }

    /// Remove a theme document and its index entry.
    pub fn delete(store: &Store, theme_name: &str) {
        let _ = store.delete(&theme_key(theme_name));
        let list: Vec<String> = names(store).into_iter().filter(|n| n != theme_name).collect();
        write_index(store, &list);
    }
}

#[cfg(test)]
mod theme_tests {
    #[test]
    fn a_theme_survives_the_document() {
        let t = mahere_engine::theme::night();
        let bytes = super::themes::encode(&t).unwrap();
        let back = super::themes::decode(&bytes).unwrap();
        assert_eq!(back.name, "Night");
        assert_eq!(back.line, t.line);
        assert_eq!(back.hypso, t.hypso);
        assert_eq!(back.layers.bits(), t.layers.bits());
        assert_eq!(back.contour_index, t.contour_index);
    }

    #[test]
    fn every_builtin_survives_with_its_light_and_overlays() {
        for t in mahere_engine::theme::builtin() {
            let back = super::themes::decode(&super::themes::encode(&t).unwrap()).unwrap();
            assert_eq!(back.probe, t.probe, "{}", t.name);
            assert!(back.probe.is_some(), "{} ships a light", t.name);
            assert_eq!((back.own, back.wild, back.mvum, back.land, back.flat), (t.own, t.wild, t.mvum, t.land, t.flat), "{}", t.name);
        }
        // A theme without its own light keeps none.
        let mut t = mahere_engine::theme::trail();
        t.probe = None;
        assert_eq!(super::themes::decode(&super::themes::encode(&t).unwrap()).unwrap().probe, None);
    }
}

// ==================== FONT PACKS ====================

/// Where font packs are served (Nick 2026-10-16), shared with Photon: `<id>.vsf` under each, the bucket first, the GitHub release its mirror.
pub const FONT_PACK_URLS: [&str; 2] = ["https://brobdingnagian.holdmyoscilloscope.com/fonts", "https://github.com/nickspiker/fluor/releases/download/fonts-v1"];

/// Where a device without TLS fetches them (ferros, 2026-11-11: ureq has no sockets there, "Dns Failed: resolve dns name 'github.com:443'"): the bucket over plain HTTP, as its cells, which serves every pack at `/fonts` on port 80 as on 443, the same bytes as the GitHub release (checked 2026-11-11, all 32). GitHub is not one: it answers HTTPS only, and redirects to its CDN. A pack is checked against its author's signature whichever way it came ([`mahere_panel::fonts::load_into`]).
pub const FONT_PACK_URLS_PLAIN: [&str; 1] = ["http://brobdingnagian.holdmyoscilloscope.com/fonts"];

fn font_key(id: &str) -> String {
    vault_key(&[name("font"), VsfType::x(id.to_string())])
}

/// Font packs from the vault's copy, else fetched and kept in the vault (one download a device per script); without a vault, fetched each time the app starts.
/// Read and written as BULK values (kete's `read_device_bulk`, `write_device_bulk`), kept out of kete's read cache as the map's cells are: the panel's `FontPacks` holds each pack once it came, and the cache held a second copy of every one (up to its 64 MiB), the Chinese, Korean and Japanese packs alone 37 MiB (ferros, 2026-11-12: Mahere's heap at its ceiling on the 8a, an 11.9 MB allocation failing, and on the Pro a 32 MiB one).
pub struct VaultFonts {
    store: Option<Arc<FlatStorage>>,
    /// Where packs are fetched from, each tried in turn: `<base>/<id>.vsf`.
    urls: Vec<String>,
    #[cfg(not(target_os = "ferros"))]
    agent: ureq::Agent,
}

impl VaultFonts {
    /// Packs from the platform's sources: [`FONT_PACK_URLS`], or on ferros [`FONT_PACK_URLS_PLAIN`].
    pub fn new(store: Option<Arc<FlatStorage>>) -> Arc<VaultFonts> {
        #[cfg(not(target_os = "ferros"))]
        let urls = FONT_PACK_URLS;
        #[cfg(target_os = "ferros")]
        let urls = FONT_PACK_URLS_PLAIN;
        VaultFonts::with_urls(store, urls.iter().map(|u| u.to_string()).collect())
    }

    /// Packs from `urls`, each tried in turn (on ferros plain `http://` ones, over the shell's network).
    pub fn with_urls(store: Option<Arc<FlatStorage>>, urls: Vec<String>) -> Arc<VaultFonts> {
        Arc::new(VaultFonts {
            store,
            urls,
            #[cfg(not(target_os = "ferros"))]
            agent: ureq::AgentBuilder::new().timeout_connect(std::time::Duration::from_secs(10)).timeout_read(std::time::Duration::from_secs(120)).build(),
        })
    }

    /// A pack over plain HTTP (mahere-engine plain_http, the ferros shell's connections): the body of a 200, whole by its length.
    #[cfg(target_os = "ferros")]
    fn fetch(&self, id: &str) -> Result<Vec<u8>, String> {
        let mut last = String::from("no font pack source");
        for base in &self.urls {
            let url = format!("{base}/{id}.vsf");
            match mahere_engine::plain_http::get(&url, None) {
                Ok(g) if g.status == 200 => return Ok(g.body),
                Ok(g) => last = format!("{url}: HTTP {}", g.status),
                Err(e) => last = format!("{url}: {e}"),
            }
        }
        Err(last)
    }

    #[cfg(not(target_os = "ferros"))]
    fn fetch(&self, id: &str) -> Result<Vec<u8>, String> {
        let mut last = String::new();
        for base in &self.urls {
            let url = format!("{base}/{id}.vsf");
            match self.agent.get(&url).call() {
                Ok(resp) => {
                    let expect: Option<usize> = resp.header("Content-Length").and_then(|v| v.parse().ok());
                    let mut buf = Vec::new();
                    if let Err(e) = std::io::Read::read_to_end(&mut resp.into_reader(), &mut buf) {
                        last = format!("{url}: {e}");
                        continue;
                    }
                    if expect.is_some_and(|n| n != buf.len()) {
                        last = format!("{url}: short body, {} of {expect:?} bytes", buf.len());
                        continue;
                    }
                    return Ok(buf);
                }
                Err(e) => last = format!("{url}: {e}"),
            }
        }
        Err(last)
    }
}

impl mahere_panel::fonts::PackSource for VaultFonts {
    fn get(&self, id: &str) -> Result<Vec<u8>, String> {
        let t = std::time::Instant::now();
        if let Some(s) = &self.store {
            if let Ok(Some(b)) = s.read_device_bulk(&font_key(id)) {
                if !b.is_empty() {
                    eprintln!("font pack {id}: {} KB from the vault in {} ms", b.len() / 1024, t.elapsed().as_millis());
                    return Ok(b);
                }
            }
        }
        let doc = self.fetch(id)?;
        eprintln!("font pack {id}: {} KB from the bucket in {} ms", doc.len() / 1024, t.elapsed().as_millis());
        if let Some(s) = &self.store {
            let _ = s.write_device_bulk(&[(font_key(id), doc.clone())]);
        }
        Ok(doc)
    }

    fn forget(&self, id: &str) {
        if let Some(s) = &self.store {
            let _ = s.write_device_bulk(&[(font_key(id), Vec::new())]);
        }
    }
}

/// Address documents (`addr/<zip>.vsf`, the ZIP index `addr/zips.vsf`) for the geocoder: the device's copy in the vault, else the bucket's, kept in the vault for the next time and for offline (Nick 2026-10-27). Without a vault, the bucket alone.
pub struct VaultDocs {
    vault: Option<Arc<FlatStorage>>,
    http: mahere_engine::residency::HttpStore,
}

impl VaultDocs {
    pub fn new(vault: Option<Arc<FlatStorage>>) -> VaultDocs {
        VaultDocs { vault, http: mahere_engine::residency::HttpStore::new(mahere_engine::residency::DEFAULT_CELLS_URL) }
    }

    fn key(path: &str) -> String {
        vault_key(&[name("doc"), name(path)])
    }

    /// Whether the device holds a document already (an area's download fetches what it lacks).
    pub fn has(&self, path: &str) -> bool {
        self.vault.as_ref().is_some_and(|v| matches!(v.read_device(&Self::key(path)), Ok(Some(b)) if b.starts_with("RÅ<".as_bytes())))
    }
}

impl mahere_engine::geocode::DocStore for VaultDocs {
    fn doc(&self, path: &str) -> Option<Vec<u8>> {
        if let Some(v) = &self.vault {
            // A copy in the form before 2026-11-21 (zstd around it, never approved) is not VSF: dropped and fetched again, never read.
            if let Ok(Some(b)) = v.read_device(&Self::key(path)) {
                if b.starts_with("RÅ<".as_bytes()) {
                    return Some(b);
                }
            }
        }
        let b = self.http.fetch_path(&format!("{path}?e={}", mahere_tiles::addr::FORM))?;
        if let Some(v) = &self.vault {
            let _ = v.write_device(&Self::key(path), &b);
        }
        Some(b)
    }
}

#[cfg(test)]
mod track_stats_tests {
    use super::*;

    /// A walk due east, a fix every 4 s, 8 m apart (2 m/s), climbing 2 m a fix, with a minute standing still at the end whose fixes wander a metre: 40 steps are 320 m and 160 s moving, the climb counted in whole steps, the standing adds no distance and no moving time.
    #[test]
    fn a_walk_sums_as_walked() {
        let osc = vsf::types::eagle_time::OSCILLATIONS_PER_SECOND as i64;
        let m_per_deg_lon = 111_320.0 * 47f64.to_radians().cos();
        let fix = |i: i64, east_m: f64, h: f32, speed: f32| Fix { coord: mahere_coord::Coord::from_lat_lon(47.0, -121.0 + east_m / m_per_deg_lon).raw(), et: i * 4 * osc, height_m: Some(h), accuracy_m: 3.0, v_accuracy_m: None, speed_ms: Some(speed), bearing_deg: None };
        let mut fixes: Vec<Fix> = (0..=40).map(|i| fix(i, i as f64 * 8.0, i as f32 * 2.0, 2.0)).collect();
        fixes.extend((41..=55).map(|i| fix(i, 320.0 + (i % 2) as f64, 80.0, 0.1)));
        let s = TrackStats::of(&fixes);
        assert_eq!(s.fixes, 56);
        assert!((s.metres - 320.0).abs() < 1.0, "{}", s.metres);
        assert!((s.moving_s - 160.0).abs() < 1e-6, "{}", s.moving_s);
        assert!((s.seconds() - 220.0).abs() < 1e-6);
        assert_eq!(s.max_ms, 2.0);
        assert_eq!((s.climb_m, s.descent_m), (80.0, 0.0));
    }
}

/// The coverage ([`mahere_tiles::coverage`]) as the device has it: the vault's copy at once, then the bucket's (`base/coverage.vsf`, as fresh as the bases at the edge) on a thread of its own, kept in the vault for the next start and for offline. Until either is read the cells are asked for as before.
fn load_coverage(vault: Arc<FlatStorage>) -> Arc<mahere_engine::residency::CoverageSlot> {
    use mahere_tiles::coverage::Coverage;
    let slot = Arc::new(mahere_engine::residency::CoverageSlot::default());
    let key = vault_key(&[name("coverage"), VsfType::u(mahere_engine::residency::CELL_EPOCH as usize, false)]);
    let s = slot.clone();
    let spawned = std::thread::Builder::new().name("the cells' coverage".into()).spawn(move || {
        if let Some(c) = vault.read_device(&key).ok().flatten().and_then(|b| Coverage::decode(&b)) {
            s.set(c);
        }
        let http = mahere_engine::residency::HttpStore::new(mahere_engine::residency::DEFAULT_CELLS_URL);
        match http.fetch_path(&format!("base/coverage.vsf?e={}", mahere_engine::residency::CELL_EPOCH)) {
            Some(b) => match Coverage::decode(&b) {
                Some(c) => {
                    eprintln!("cells: the coverage, {} roots, {} KB", c.roots(), b.len() >> 10);
                    s.set(c);
                    let _ = vault.write_device(&key, &b);
                }
                None => eprintln!("cells: the coverage from the bucket did not read; the cells asked for as before"),
            },
            None => eprintln!("cells: no coverage from the bucket (offline, or none published); the vault's copy if any"),
        }
    });
    if let Err(e) = spawned {
        eprintln!("cells: the coverage's thread did not start ({e}); the cells asked for as before");
    }
    slot
}
