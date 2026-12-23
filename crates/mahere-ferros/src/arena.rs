//! What the map kernel reads, laid out in the layer arena (`kernel.rs` for the layout's offsets): the cells' planes in slots, the faces in view and the page table of the frame's plan, the line, land and hypsometric tables, and the frame's constants. Plain words over a slice, so the host tests build the same arena the device does and run the kernel's words over it in valhall's emulator.

use crate::kernel::{self, Consts};
use mahere_engine::colour::lin;
use mahere_engine::plan::NONE;
use mahere_engine::viewplan::{ROLE_PLANES, ViewPlan};
use mahere_engine::raster::{FrameLuts, alpha, is_boundary, line_min_depth, rgb3};
use mahere_engine::residency::Pool;
use mahere_engine::PixelBox;
use mahere_coord::{FACE_COUNT, FaceFold, face_fold, face_map};
use mahere_tiles::{CellKey, ELEV_NODATA, TRI};

/// A cell plane's slot: 131072 texels of 8 bytes.
pub const SLOT: usize = 1 << 20;
/// The most words a kernel may have (ferros payloads/gpu: its code region, 32 pages, less its 16 words of padding).
pub const CODE_WORDS: usize = (32 << 12) / 8 - 16;

/// Where things are for a `w` × `h` frame in an arena of `bytes`: two frame regions (`regions`, the frames alternating between them, so the host writes the next frame's tables, faces, squares, overlay and code while the GPU runs this one's), or one when two leave too few cell slots for the globe's base set and two cells more (both `regions` 0, the frames then not pipelined); each its tables, faces and squares (from 0), the overlay (at `kernel::OVERLAY`) a screen's words with a workgroup's slack, the frame as many when it is the arena's (`Out::Argb8`; the surface is the frame otherwise) and the code, then the lettering's glyph atlas to the region's end (`letters.rs`); then the cells' slots, which the regions share. `frame_at`, `code_at` and `atlas_at` are within a region.
#[derive(Clone, Copy, Debug)]
pub struct Layout {
    pub w: usize,
    pub h: usize,
    pub out: kernel::Out,
    pub frame_at: usize,
    pub code_at: usize,
    /// The lettering's glyph atlas, and how many of its rows (`letters::ATLAS_ROW` bytes each) fit before the region's end.
    pub atlas_at: usize,
    pub atlas_rows: usize,
    pub slots_at: usize,
    pub slots: usize,
    /// Each frame region's start, bytes: the same twice when there is one.
    pub regions: [usize; 2],
    /// The map layer (`kernel::SLOT_LAYER`, 8 bytes a pixel: the map's working values kept between frames, so a frame that changes only the overlay folds it over them), after the regions; None where the block has no room for it beside the cells, or the output is not the surface.
    pub layer_at: Option<usize>,
}

/// The least room the glyph atlas has in a region (`Layout::atlas_at`): half a MiB, 2^18 texels, about the lettering of a city at the 8a's text size (a Seattle view at 37 px, 2026-11-13: 535 glyphs, 272547 texels, the atlas's 896 KiB in the region's last MiB holding them with a third to spare).
pub const ATLAS_LEAST: usize = 1 << 19;

/// The fewest cell slots a layout is made with: two cells, each its terrain's slot and its vector planes'.
pub const MIN_SLOTS: usize = 1 << 2;
/// The slots the globe's base set takes: its ten cells of depth 0, the whole ball, each its terrain and its vector planes.
pub const GLOBE_SLOTS: usize = 2 * 10;

impl Layout {
    /// Two frame regions when they leave `bytes` room for `GLOBE_SLOTS + MIN_SLOTS` cell slots, else one (the frames not pipelined: ferros gives a kist the largest block free, which can be 32 MiB while the system's clients and the kists started first hold theirs, and at the 8a's 1080 x 2400 a region is 12 MiB); None when one leaves no room for `MIN_SLOTS`: the block is too small for this screen, and the CPU raster draws.
    pub fn new(w: usize, h: usize, bytes: usize, out: kernel::Out) -> Option<Layout> {
        let px = (w * h).next_multiple_of(16);
        let round = |b: usize| b.next_multiple_of(1 << 20);
        let frame_at = round(kernel::OVERLAY + 4 * px);
        let code_at = if out == kernel::Out::Argb8 { round(frame_at + 4 * px) } else { frame_at };
        // The glyph atlas after the code, in what the region's last MiB leaves (896 KiB): at least `ATLAS_LEAST`, so the lettering never takes a cell slot from the globe's base set in a small block (32 MiB at 1080 x 2400 holds one region of 12 MiB and its 20 slots, 2026-11-12).
        let atlas_at = code_at + 8 * (CODE_WORDS + 16);
        let region = round(atlas_at + ATLAS_LEAST);
        let atlas_rows = (region - atlas_at) / crate::letters::ATLAS_ROW;
        // WHY: the frame's size comes from the display and the block's from the kernel; a screen whose regions leave no room for cells is one this layout cannot draw.
        // Two regions only when they leave the globe's base cells their slots and room for two cells more: a map drawn whole a frame later beats one pipelined with holes (`fit` holds the cells to what the slots hold, down to the globe's depth 0).
        let (slots_at, regions) = if 2 * region + (GLOBE_SLOTS + MIN_SLOTS) * SLOT <= bytes {
            (2 * region, [0, region])
        } else if region + MIN_SLOTS * SLOT <= bytes {
            (region, [0, 0])
        } else {
            return None;
        };
        // The map layer after the regions when the block still leaves the globe's base cells their slots and two cells more: the frames that only fold the overlay over the map need it, and it is never worth a map drawn with holes.
        let layer = round(8 * px);
        let (slots_at, layer_at) = if out == kernel::Out::Surface && slots_at + layer + (GLOBE_SLOTS + MIN_SLOTS) * SLOT <= bytes { (slots_at + layer, Some(slots_at)) } else { (slots_at, None) };
        Some(Layout { w, h, out, frame_at, code_at, atlas_at, atlas_rows, slots_at, slots: (bytes - slots_at) / SLOT, regions, layer_at })
    }

    /// Two frame regions: a frame can be planned while the GPU draws the last.
    pub fn two(&self) -> bool {
        self.regions[1] != self.regions[0]
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Plane {
    Dem,
    Vec,
}

impl Plane {
    fn vec(self) -> bool {
        self == Plane::Vec
    }
}

/// What a slot holds: the cell, its plane and the last frame that drew it (0 for a plane written ahead that no frame has drawn yet).
/// The slot is the plane's only copy once written (`Slots::write` releases the CPU's), so the slot is current while the cell's entry holds no CPU copy of the plane, and a copy there is a newer load (from the vault after the cell was let go, or a newer copy from the store) to write again.
#[derive(Clone, Copy)]
struct Held {
    key: CellKey,
    plane: Plane,
    frame: u64,
}

/// The slots' contents, and what the frames so far wrote and could not place.
/// `capped` counts the frames whose cells were held to a coarser depth to fit the slots (`fit`), `cap` the last such frame's depth.
/// `kept`: how many frames before this one keep their slots, 1 while frames are pipelined (the GPU may still be running the last frame's kernel over its cells while this one is planned), 0 when each frame waits for the GPU's last (one frame region), so every slot this frame does not use can be taken.
/// The slots are the cells' planes' home (the owner on the 8a, 2026-11-13: "it's almost fuzzy now"): a plane written into its slot leaves the CPU, so the pool holds the cells on their way in and each cell's metadata and elevation, and the slots, not the CPU's budget, decide how many cells draw.
/// `lost`: the cells a frame took a slot from whose plane lived only there; the host forgets them (`MapCore::forget_cells`), so the view asks for them again and they come from the vault whole.
pub struct Slots {
    held: Vec<Option<Held>>,
    /// The held slots by (cell, plane, slot), sorted: a slot found by a binary search, not a scan of every slot (957 of them in a GiB; the page table looked up each of a frame's 300 or so cells, and the planes written ahead each of the pool's, against all of them).
    index: Vec<(CellKey, Plane, usize)>,
    /// The µs spent writing planes into slots, so far.
    pub write_us: u64,
    pub frame: u64,
    pub written: u64,
    pub starved: u64,
    pub capped: u64,
    pub cap: u8,
    pub kept: u64,
    pub lost: Vec<CellKey>,
    /// The cells the view wants (`MapCore::desired_sorted`), set each frame by `view`: their slots go after those of cells no view wants (`victim`), and only theirs are written ahead.
    pub desired: Vec<CellKey>,
    /// Planes whose CPU copies went once written (`Entry::release_dem`, `release_vec`), cells forgotten with their slot, planes written ahead into free slots (`ahead`), slots freed when their cell left the pool.
    pub released: u64,
    pub forgotten: u64,
    pub ahead: u64,
    pub freed: u64,
    /// Planes a frame drew whose CPU copy and slot were both gone, written as no data and their cells forgotten: a broken invariant, said on the console, never expected.
    pub orphans: u64,
}

// The terrain's texels are copied into a slot as their bytes (`Slots::write`), which are its words low first only on a little-endian machine.
const _: () = assert!(cfg!(target_endian = "little"), "the slots take a texel's u64 as two words, low first");

/// The most planes written ahead a frame (`Slots::ahead`): a plane's write is a megabyte, 0.1 to 0.5 ms on the 8a's A715s.
const AHEAD: usize = 1 << 3;

impl Slots {
    pub fn new(n: usize) -> Slots {
        Slots { held: vec![None; n], index: Vec::new(), write_us: 0, frame: 0, written: 0, starved: 0, capped: 0, cap: 0, kept: 1, lost: Vec::new(), desired: Vec::new(), released: 0, forgotten: 0, ahead: 0, freed: 0, orphans: 0 }
    }

    /// The slot holding `key`'s `plane`, from the index.
    fn find(&self, key: CellKey, plane: Plane) -> Option<usize> {
        let j = self.index.partition_point(|e| (e.0, e.1) < (key, plane));
        // WHY the get: the search's point is past the last entry when every entry sorts before this one; PROOF: `partition_point` answers 0 to the length inclusive, and indexing at the length panics.
        self.index.get(j).filter(|e| (e.0, e.1) == (key, plane)).map(|e| e.2)
    }

    /// Slot `i` set to hold `v`, the index kept with it.
    fn set(&mut self, i: usize, v: Option<Held>) {
        if let Some(h) = self.held[i] {
            let j = self.index.binary_search(&(h.key, h.plane, i)).expect("a held slot is in the index");
            self.index.remove(j);
        }
        if let Some(h) = v {
            let j = self.index.binary_search(&(h.key, h.plane, i)).expect_err("a plane is held in one slot");
            self.index.insert(j, (h.key, h.plane, i));
        }
        self.held[i] = v;
    }

    /// Whether the cells in `want` (each a key and its plane, sorted, no repeats) can all be in a slot this frame: those not in one yet against the slots free or neither this frame's nor a kept one's (`kept`).
    fn fits(&self, want: &[(CellKey, Plane)]) -> bool {
        let frame = self.frame;
        let new = want.iter().filter(|w| self.find(w.0, w.1).is_none()).count();
        let free = self.held.iter().filter(|s| match s {
            None => true,
            Some(h) => h.frame + self.kept < frame && want.binary_search(&(h.key, h.plane)).is_err(),
        });
        new <= free.count()
    }

    /// A frame's start: the slots of its cells (`want`, sorted) marked as drawn now, so none of them is taken for another of its cells; the slots whose cell has left the pool, past the kept frames, freed (a cell loaded again is written again, so they hold nothing a frame can use).
    fn begin(&mut self, pool: &Pool, want: &[(CellKey, Plane)]) {
        let (frame, kept) = (self.frame, self.kept);
        for i in 0..self.held.len() {
            let Some(h) = self.held[i] else { continue };
            if want.binary_search(&(h.key, h.plane)).is_ok() {
                self.held[i].as_mut().unwrap().frame = frame;
            } else if h.frame + kept < frame && !pool.map.contains_key(&h.key) {
                self.set(i, None);
                self.freed += 1;
            }
        }
    }

    /// The slot holding `key`'s `plane`, written now if it is not there or the cell was loaded again since (taking a free slot, else the one whose loss costs least: `victim`); None when every slot is this frame's or a kept one's.
    pub fn slot_for(&mut self, pool: &mut Pool, key: CellKey, plane: Plane, lay: &Layout, arena: &mut [u32]) -> Option<usize> {
        let frame = self.frame;
        if let Some(i) = self.find(key, plane) {
            self.held[i].as_mut().unwrap().frame = frame;
            if pool.map[&key].holds(plane.vec()) {
                self.write(pool, i, key, plane, lay, arena);
            }
            return Some(i);
        }
        let i = self.victim(true)?;
        self.take(i, pool);
        self.set(i, Some(Held { key, plane, frame }));
        self.write(pool, i, key, plane, lay, arena);
        Some(i)
    }

    /// The slot a new plane takes: a free one, else of those neither this frame's nor a kept one's the one whose loss costs least: a cell no view wants (a coarse cell kept out of view) before one the view wants (gone, it is read again at once: on the 8a, 2026-11-13, a zoom from the globe to a town took the globe's base cells' slots, and they were read again and again), the globe's base set last (the stand-ins of last resort, always wanted); of each the one drawn longest ago. With `wanted` false, only a free slot or one of a cell no view wants.
    fn victim(&self, wanted: bool) -> Option<usize> {
        if let Some(i) = self.held.iter().position(|s| s.is_none()) {
            return Some(i);
        }
        let rank = |h: &Held| if h.key.depth == 0 { 2 } else { self.desired.binary_search(&h.key).is_ok() as u8 };
        let (frame, kept) = (self.frame, self.kept);
        let (i, h) = self.held.iter().enumerate().map(|(i, s)| (i, s.unwrap())).filter(|(_, h)| h.frame + kept < frame).min_by_key(|(_, h)| (rank(h), h.frame))?;
        (wanted || rank(&h) == 0).then_some(i)
    }

    /// Slot `i` taken from what it holds: when that plane lived only there, its cell is forgotten, and loads again from the vault when a view wants it.
    fn take(&mut self, i: usize, pool: &Pool) {
        if let Some(h) = self.held[i] {
            if pool.map.get(&h.key).is_some_and(|e| e.released(h.plane.vec())) {
                self.lost.push(h.key);
                self.forgotten += 1;
            }
        }
        self.set(i, None);
    }

    /// Planes of cells the view wants still on the CPU that no frame has drawn yet (a parent its children cover, a cell arriving that the next plan names), written ahead, at most `AHEAD` a frame, into a free slot or one of a cell no view wants, and their copies released: the pool's CPU memory is then the cells on their way in and little more.
    fn ahead(&mut self, pool: &mut Pool, lay: &Layout, arena: &mut [u32]) {
        let mut todo: Vec<(CellKey, Plane)> = Vec::with_capacity(AHEAD);
        'pool: for (k, e) in pool.map.iter() {
            for plane in [Plane::Dem, Plane::Vec] {
                if todo.len() == AHEAD {
                    break 'pool;
                }
                // A forgotten cell's other plane is not worth a slot: the cell goes from the pool after this frame.
                if e.holds(plane.vec()) && self.desired.binary_search(k).is_ok() && self.find(*k, plane).is_none() && !self.lost.contains(k) {
                    todo.push((*k, plane));
                }
            }
        }
        for (key, plane) in todo {
            let Some(i) = self.victim(false) else { break };
            self.take(i, pool);
            self.set(i, Some(Held { key, plane, frame: 0 }));
            self.write(pool, i, key, plane, lay, arena);
            self.ahead += 1;
        }
    }

    /// A cell's plane into slot `i`, and its CPU copy released (the slot is its home from now on): the terrain's packed texels as they are (elevation, then the normal's east, north and up, 16 bits each), or the vector planes packed two words a texel (line class, coverage, magnitude, the water's coverage; land class and coverage).
    fn write(&mut self, pool: &mut Pool, i: usize, key: CellKey, plane: Plane, lay: &Layout, arena: &mut [u32]) {
        let t0 = std::time::Instant::now();
        self.written += 1;
        let at = (lay.slots_at + i * SLOT) / 4;
        let out = &mut arena[at..at + 2 * TRI];
        let mut holes = false;
        let e = pool.map.get_mut(&key).expect("a cell a frame draws is in the pool (MapCore::plan_view)");
        // Released with no slot holding it: nothing to write it from. Drawn as no data this frame, and the cell forgotten so it loads again.
        if e.released(plane.vec()) {
            self.orphans += 1;
            self.lost.push(key);
        }
        match plane {
            Plane::Dem => match &e.dem {
                Some(d) => {
                    // Each texel's two words, low first, are its u64's bytes on a little-endian machine (asserted at the slots' constants): one copy.
                    // SAFETY: a u64 slice is u32-aligned and its bytes are twice as many u32s; they are read only, while `d` is borrowed.
                    let words = unsafe { core::slice::from_raw_parts(d.texel.as_ptr() as *const u32, 2 * d.texel.len()) };
                    out[..words.len()].copy_from_slice(words);
                    holes = d.texel.iter().any(|t| *t as u16 == ELEV_NODATA);
                }
                // No packed texels: no data everywhere.
                None => out.iter_mut().step_by(2).for_each(|w| *w = 0xFFFF),
            },
            Plane::Vec => {
                // Each component the cell carries a whole plane of, or none (zeros): the usual case, a texel's two words from six bytes with no test a byte.
                let comps = [e.line.as_ref().map(|c| &c.class), e.line.as_ref().map(|c| &c.cov), e.line.as_ref().map(|c| &c.mag), e.water.as_ref().map(|c| &c.cov), e.land.as_ref().map(|c| &c.class), e.land.as_ref().map(|c| &c.cov)];
                if comps.iter().all(|c| c.is_none_or(|v| v.len() >= TRI)) {
                    // A component the cell does not carry read as zeros (a plane of them only then).
                    let zeros = if comps.iter().any(|c| c.is_none()) { vec![0u8; TRI] } else { Vec::new() };
                    let [a, b, c, d, f, g] = comps.map(|c| c.map_or(&zeros[..], |v| &v[..TRI]));
                    for (k, o) in out.chunks_exact_mut(2).enumerate() {
                        o[0] = a[k] as u32 | (b[k] as u32) << 8 | (c[k] as u32) << 16 | (d[k] as u32) << 24;
                        o[1] = f[k] as u32 | (g[k] as u32) << 8;
                    }
                } else {
                    let z = |p: Option<&Vec<u8>>, k: usize| p.and_then(|v| v.get(k)).copied().unwrap_or(0) as u32;
                    let (line, land, water) = (e.line.as_ref(), e.land.as_ref(), e.water.as_ref());
                    for k in 0..TRI {
                        out[2 * k] = z(line.map(|c| &c.class), k) | z(line.map(|c| &c.cov), k) << 8 | z(line.map(|c| &c.mag), k) << 16 | z(water.map(|c| &c.cov), k) << 24;
                        out[2 * k + 1] = z(land.map(|c| &c.class), k) | z(land.map(|c| &c.cov), k) << 8;
                    }
                }
            }
        }
        if holes {
            self.fill(key, at, lay, arena);
        }
        if e.holds(plane.vec()) {
            self.released += 1;
        }
        match plane {
            Plane::Dem => e.release_dem(),
            Plane::Vec => e.release_vec(),
        }
        self.write_us += t0.elapsed().as_micros() as u64;
    }

    /// The slot holding `key`'s `plane`, and the last frame that drew it.
    pub fn slot_of(&self, key: CellKey, plane: Plane) -> Option<(usize, u64)> {
        self.find(key, plane).map(|i| (i, self.held[i].unwrap().frame))
    }

    /// A terrain plane's texels without data (slot words from `at`) taken from the finest coarser cell holding its terrain in a slot that has data there, as the CPU raster's `dem_texel` climbs: a cell can carry elevation only inside a newer bake's footprint while an older, coarser bake covers the rest (on the 8a, 2026-11-13, around Seattle a quarter to a half of the depth-9 cells' texels have data and some depth-10 cells have none, and drawn from them alone the map showed dark diamonds where the CPU raster draws the coarser terrain).
    /// A coarser cell written after this one leaves its holes as they were until this one is written again.
    fn fill(&self, key: CellKey, at: usize, lay: &Layout, arena: &mut [u32]) {
        let (cu, cv) = key.grid();
        let s = 22 - key.depth as u32;
        // The coarser cells holding their terrain in a slot, finest first: each its depth and its slot's first word.
        let up: Vec<(u32, usize)> = (0..key.depth).rev().filter_map(|d| self.slot_of(key.ancestor(d), Plane::Dem).map(|(i, _)| (d as u32, (lay.slots_at + i * SLOT) / 4))).collect();
        if up.is_empty() {
            return;
        }
        for k in 0..TRI {
            if arena[at + 2 * k] as u16 != ELEV_NODATA {
                continue;
            }
            // The texel's triangle's centroid in depth-30 units, in thirds of a texel: (1, 1) in the lower half, (2, 2) in the upper.
            let (tx, ty, half) = ((k >> 1) & 255, k >> 9, k & 1);
            let third = (1 + half as u64) << s;
            let u = ((cu << 8 | tx as u64) << s) * 3 + third;
            let v = ((cv << 8 | ty as u64) << s) * 3 + third;
            for &(d, base) in &up {
                // At depth d a texel is 2^(22 - d) units, 3 · 2^(22 - d) in thirds; its half the sum of the remainders past one texel.
                let t = 3u64 << (22 - d);
                let (ru, rv) = (u % t, v % t);
                let j = ((((v / t) & 255) << 8 | (u / t) & 255) << 1 | ((ru + rv) >= t) as u64) as usize;
                let w = arena[base + 2 * j];
                if w as u16 != ELEV_NODATA {
                    arena[at + 2 * k] = w;
                    arena[at + 2 * k + 1] = arena[base + 2 * j + 1];
                    break;
                }
            }
        }
    }

    /// How many slots hold a plane.
    pub fn used(&self) -> usize {
        self.held.iter().filter(|s| s.is_some()).count()
    }
}

/// What a frame drew where the screen shows, both roles: planes from a cell at its role's depth (`own`), from a coarser one standing in (`coarser`, at most `most` depths coarser), and with no slot (`none`, the loading mesh).
/// Coarser stand in while a cell is on its way, past the finest data (a cell confirmed absent: the sea far from a coast), and where the slots held the frame to a coarser depth (`fit`).
#[derive(Clone, Copy, Default, Debug)]
pub struct Drawn {
    pub own: usize,
    pub coarser: usize,
    pub most: u8,
    pub none: usize,
}

/// The page table in frame region `region`: each role's squares, each the slot of the cell standing in for it (written into its slot when it is not there yet, its CPU copy released), and the faces' rows when there is more than one face in view; then planes still on the CPU written ahead into free slots (`Slots::ahead`).
/// The cells it took a slot from whose planes lived only there are in `slots.lost`, for the host to forget.
pub fn view(slots: &mut Slots, pool: &mut Pool, plan: &ViewPlan, lay: &Layout, region: usize, arena: &mut [u32]) -> Result<Drawn, String> {
    slots.frame += 1;
    let total = plan.roles[0].squares.len() + plan.roles[1].squares.len();
    if total > kernel::MAX_SQUARES {
        return Err(format!("{total} squares in the page table, more than the arena's {}", kernel::MAX_SQUARES));
    }
    let base = lay.regions[region] / 4;
    let mut at = base + kernel::SQUARES / 4;
    let keys = fit(slots, pool, plan);
    let mut want: Vec<(CellKey, Plane)> = keys[0].iter().map(|k| (*k, Plane::Dem)).chain(keys[1].iter().map(|k| (*k, Plane::Vec))).collect();
    want.sort_unstable();
    want.dedup();
    slots.begin(pool, &want);
    let mut drawn = Drawn::default();
    for ((t, plane), keys) in plan.roles.iter().zip([Plane::Dem, Plane::Vec]).zip(&keys) {
        // Each stand-in's square word, the cells holding a point of the screen first: a full arena starves a box's margin before what shows.
        let mut word = vec![0u32; t.refs.len()];
        for shown in [true, false] {
            for (i, _) in t.refs.iter().enumerate().filter(|(_, r)| r.on_screen == shown) {
                let key = keys[i];
                match slots.slot_for(pool, key, plane, lay, arena) {
                    Some(s) => {
                        word[i] = ((lay.slots_at + s * SLOT) >> 20) as u32 | (22 - key.depth as u32) << kernel::SQUARE_SHIFT;
                        if shown {
                            let short = t.depth - key.depth.min(t.depth);
                            drawn.own += (short == 0) as usize;
                            drawn.coarser += (short > 0) as usize;
                            drawn.most = drawn.most.max(short);
                        }
                    }
                    None => {
                        slots.starved += 1;
                        drawn.none += shown as usize;
                    }
                }
            }
        }
        for (k, &sq) in t.squares.iter().enumerate() {
            arena[at + k] = if sq == NONE { 0 } else { word[sq as usize] };
        }
        at += t.squares.len();
    }
    slots.ahead(pool, lay, arena);
    let (faces, n, _, fold) = faces(plan, lay, region);
    let at = base + kernel::FACES / 4;
    match fold {
        // By fold: a row for each octant and centre, its face's.
        Some((_, rows)) => {
            for (e, &j) in rows.iter().enumerate() {
                arena[at + e * kernel::FACE_WORDS..at + (e + 1) * kernel::FACE_WORDS].copy_from_slice(&faces[j as usize].row);
            }
        }
        None if n > 1 => {
            for (j, f) in faces[..n].iter().enumerate() {
                arena[at + j * kernel::FACE_WORDS..at + (j + 1) * kernel::FACE_WORDS].copy_from_slice(&f.row);
            }
        }
        None => {}
    }
    Ok(drawn)
}

/// How many depths coarser than the scale asks the next plans are made (`MapCore::depth_short`), from `short` and the plan just made at it: the cells the screen names at the plan's depth, both roles (the plan's own wants at that depth), against the slots, one depth a frame.
/// A 1080 x 2400 screen names 114 to 376 planes at the scale's depth and a block of the arena holds 20 to 104 (2026-11-12), so without it the cells asked for and kept (190 MiB of them at the globe on the 8a) were ones `fit` could not draw.
/// Finer again only when the plan's planes, eight times over, still fit the slots: a depth finer names about four times as many, the growth varying about that, and a depth that flipped every few frames would turn the residency's wants over with it.
pub fn shortfall(short: u8, plan: &ViewPlan, slots: usize) -> u8 {
    let wanted = |d: u8| plan.want.iter().filter(|k| k.depth == d).count();
    let planes = wanted(plan.dem_depth) + wanted(plan.vec_depth);
    // WHY the depth above 0: at depth 0 a plan names the globe's base cells and no coarser exist; a block too small even for them (the Pro's 1344 x 2992 in 32 MiB, 14 slots) would raise the shortfall every frame without end.
    if planes > slots && plan.dem_depth.max(plan.vec_depth) > 0 {
        short + 1
    } else if short > 0 && planes << 3 <= slots {
        short - 1
    } else {
        short
    }
}

/// Each role's stand-ins as the slots can hold them this frame: the plan's own cells when every one shown fits, else each held to the finest cell the pool has for it at a depth no deeper than a cap, the cap the deepest that fits.
/// The 8a, 2026-11-12: Mahere's block of the arena held 26 slots (64 MiB, two frame regions of 19 at 1080 x 2400), the globe's plan named 264 squares' cells at depth 1 and 2, and every frame placed the first 26 planes and left the rest to the loading mesh (302111 planes wanted with no slot free in ten seconds): the globe stayed a patchwork of the mesh with a few cells in it, while the 10 cells of depth 0 the pool always holds (residency's `with_globe`) would have drawn all of it.
/// A coarser cell stands in as the plan's own stand-ins do (its depth in the square's word), so a capped frame is the whole map a little softer, never a hole; the cells the plan wants still load into the pool and draw once the slots hold them (a closer view needs fewer).
fn fit(slots: &mut Slots, pool: &Pool, plan: &ViewPlan) -> [Vec<CellKey>; 2] {
    let mut keys = [0, 1].map(|r| plan.roles[r].refs.iter().map(|s| s.key).collect::<Vec<_>>());
    let shown = |keys: &[Vec<CellKey>; 2]| {
        let mut w: Vec<(CellKey, Plane)> = Vec::new();
        for (r, plane) in [Plane::Dem, Plane::Vec].into_iter().enumerate() {
            for (k, s) in keys[r].iter().zip(&plan.roles[r].refs) {
                if s.on_screen {
                    w.push((*k, plane));
                }
            }
        }
        // Sorted, for `Slots::fits`; the repeats gone (a cell standing in for several squares).
        w.sort_unstable();
        w.dedup();
        w
    };
    if slots.fits(&shown(&keys)) {
        return keys;
    }
    let top = keys.iter().flatten().map(|k| k.depth).max().unwrap_or(0);
    for cap in (0..top).rev() {
        for (r, k) in keys.iter_mut().enumerate() {
            let need = ROLE_PLANES[r];
            for (key, s) in k.iter_mut().zip(&plan.roles[r].refs) {
                if s.key.depth <= cap {
                    continue;
                }
                // The finest ancestor at or above the cap the pool carries this role's planes for; none, the plan's own cell (it competes for a slot as before).
                *key = (0..=cap).rev().map(|d| s.key.ancestor(d)).find(|a| pool.map.get(a).is_some_and(|e| e.present & need != 0)).unwrap_or(s.key);
            }
        }
        if slots.fits(&shown(&keys)) {
            slots.capped += 1;
            slots.cap = cap;
            break;
        }
    }
    keys
}

/// The cosine of the farthest a face's centre may be from the camera point for the near form (50 degrees): there the camera point's (u, v) on the face lies within about half a diamond of it, so its whole part and every pixel's offset from it fit an i32.
const NEAR_COS: f64 = 0.64;

/// The faces in view as the kernel takes them, how many, and whether in the near form (`kernel::Consts::near`): each face's centroid and score offset, its (u, v) coefficients, its loading-mesh seed and its boxes, for frame region `region`.
/// A face whose diamond has no box (a sliver of it at the screen's edge holding none of the plan's points) is left out: its pixels take a neighbour's face, held inside that diamond.
/// Far from the camera point with more than `FOLD_FROM` faces, the fold too: its constants and each of its rows' face (an index into the faces).
pub fn faces(plan: &ViewPlan, lay: &Layout, region: usize) -> ([kernel::FaceConsts; kernel::MAX_FACES], usize, bool, Option<(kernel::Fold, [u8; kernel::FOLD_ROWS])>) {
    let units = (1u64 << 30) as f64;
    let kept: Vec<_> = plan.faces.iter().filter(|f| plan.roles[0].boxes[f.diamond as usize].is_some()).collect();
    let len = |v: [f64; 3]| (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    // The face plane's normal points in or out by the face's winding: its angle to the camera point either way.
    let near = kept.iter().all(|f| f.n[2].abs() / len(f.n) >= NEAR_COS);
    let top = kept.iter().map(|f| f.centroid[2]).fold(f64::MIN, f64::max);
    let squares = lay.regions[region] / 4 + kernel::SQUARES / 4;
    let starts = [squares, squares + plan.roles[0].squares.len()];
    let mut out = [kernel::FaceConsts { score: [0.; 4], row: [0; kernel::FACE_WORDS] }; kernel::MAX_FACES];
    let bits = |x: f64| (x as f32).to_bits();
    for (f, o) in kept.iter().zip(out.iter_mut()) {
        let c = f.centroid;
        if near {
            // Measured from the camera point C = (0, 0, 1): u(C + δ) − u(C) = (a · δ) / (1 + m · δ), a = (g (n · C) − n (g · C)) / (n · C)², m = n / (n · C); the score less the largest centroid's z, so the faces near C compare small numbers.
            let d = f.n[2];
            for (k, (at, g)) in [(kernel::F_U, f.gu), (kernel::F_V, f.gv)].into_iter().enumerate() {
                let gc = g[2];
                for j in 0..3 {
                    o.row[at + j] = bits((g[j] * d - f.n[j] * gc) / (d * d) * units);
                }
                let r = gc / d * units;
                let whole = r.floor();
                o.row[kernel::F_FRAC + k] = bits(r - whole);
                o.row[kernel::F_REF + k] = whole as i64 as i32 as u32;
            }
            for j in 0..3 {
                o.row[kernel::F_DEN + j] = bits(f.n[j] / d);
            }
            o.score = [c[0] as f32, c[1] as f32, c[2] as f32, (c[2] - top) as f32];
        } else {
            for j in 0..3 {
                o.row[kernel::F_U + j] = bits(f.gu[j] * units);
                o.row[kernel::F_V + j] = bits(f.gv[j] * units);
                o.row[kernel::F_DEN + j] = bits(f.n[j]);
            }
            o.score = [c[0] as f32, c[1] as f32, c[2] as f32, 0.];
        }
        o.row[kernel::F_SEED] = (f.diamond as u32).wrapping_mul(0x27D4_EB2F) ^ (plan.dem_depth as u32).wrapping_mul(0xC2B2_AE3D);
        for (role, t) in plan.roles.iter().enumerate() {
            let at = kernel::F_BOX + role * kernel::F_BOX_WORDS;
            // Both roles' boxes come from the same points, so a diamond with one has both; none, all its pixels outside.
            let b = t.boxes[f.diamond as usize].unwrap_or_default();
            o.row[at..at + kernel::F_BOX_WORDS].copy_from_slice(&[b.cu0, b.cv0, b.w, b.h, (starts[role] + b.at as usize) as u32]);
        }
    }
    let fold = (!near && kept.len() > FOLD_FROM).then(|| {
        // The fold's frame on view coordinates: view = basis · world, so world = basisᵀ · view, and the fold's turn after it.
        // The fold and the faces' centres in the world, made once (each frame's twice was 115 us of the 8a's planning at the globe).
        static FOLD: std::sync::OnceLock<(FaceFold, [[f64; 3]; FACE_COUNT])> = std::sync::OnceLock::new();
        let (fd, world) = FOLD.get_or_init(|| (face_fold(), core::array::from_fn(|f| face_map(f).centroid)));
        let b = plan.basis;
        let turn = core::array::from_fn(|i| core::array::from_fn(|j| (0..3).map(|k| fd.turn[i][k] * b[j][k]).sum::<f64>() as f32));
        let centres = fd.centres.map(|c| c.map(|x| x as f32));
        // Each row's face, or for a face out of view (or a sliver with no box) the face in view whose centre is nearest its centre: a neighbour across the edge its pixels lie along.
        let rows = fd.face.map(|f| {
            let c = world[f as usize];
            let dot = |j: usize| {
                let k = world[kept[j].face as usize];
                c[0] * k[0] + c[1] * k[1] + c[2] * k[2]
            };
            (0..kept.len()).max_by(|&a, &b| dot(a).total_cmp(&dot(b))).unwrap() as u8
        });
        (kernel::Fold { turn, centres }, rows)
    });
    (out, kept.len(), near, fold)
}

/// More faces in view than this, far from the camera point: the faces are found by fold (`kernel::Fold`: about 35 instructions a pixel, the search about six a face).
const FOLD_FROM: usize = 1 << 2;

/// The line and land tables (the line gates follow the depth and the mask, so every frame), and the hypsometric ramp when `ramp`, in frame region `region`.
pub fn tables(luts: &FrameLuts, plan: &ViewPlan, ramp: bool, lay: &Layout, region: usize, arena: &mut [u32]) {
    let base = lay.regions[region] / 4;
    let st = &luts.style;
    let mask = luts.mask;
    // A row in f16 pairs, as the kernel's colours are (`kernel::C`): (red, green), then (blue, the opacity over 255, which a coverage byte multiplies).
    let row = |l: [f32; 3], a: f32| [h2(l[0], l[1]), h2(l[2], a / 255.)];
    let at = base + kernel::LINE_TAB / 4;
    for cls in 0..22 {
        let c = st.line[cls];
        let l = lin(rgb3(c));
        // The class's opacity where it draws (raster.rs `compose_rgb`'s gate: lines on, boundaries on or not one, the depth past the class's least; a waterway's magnitude the kernel's to gate), a boundary's at 0.55.
        let shown = mask.line && (mask.boundaries || !is_boundary(cls)) && (cls == 12 || plan.dem_depth >= line_min_depth(cls, 0));
        let a = if shown { alpha(c) * if is_boundary(cls) { 0.55 } else { 1.0 } } else { 0.0 };
        arena[at + kernel::ROW * cls..at + kernel::ROW * (cls + 1)].copy_from_slice(&row(l, a));
    }
    let at = base + kernel::LAND_TAB / 4;
    for k in 0..14 {
        let c = st.land[k];
        arena[at + kernel::ROW * k..at + kernel::ROW * (k + 1)].copy_from_slice(&row(lin(rgb3(c)), alpha(c)));
    }
    if ramp {
        // The g2t codes' working values, fluor's table for its 8-bit pixels (host/panel.rs `q14_from_g2t8`): the overlay's codes as the surface takes them.
        let at = base + kernel::CODE_TAB / 4;
        for c in 0..256 {
            arena[at + c] = ((16384.0 * (c as f32 / 256.0).atanh() + 0.5) as u32 as f32).to_bits();
        }
        // The ramp's rows (red, green), (blue, blue): the kernel's colours as they are, no swizzle.
        let at = base + kernel::HYPSO_TAB / 4;
        for (k, c) in luts.hypso.iter().enumerate() {
            let l = lin(*c);
            arena[at + kernel::ROW * k..at + kernel::ROW * (k + 1)].copy_from_slice(&[h2(l[0], l[1]), h2(l[2], l[2])]);
        }
    }
}

/// Two f16 in a word, `lo` in its low half: a v2f16 the kernel reads as it is.
fn h2(lo: f32, hi: f32) -> u32 {
    valhall::f32_to_f16(lo) as u32 | (valhall::f32_to_f16(hi) as u32) << 16
}

/// The frame's constants for the kernel, its tables and overlay in frame region `region`.
pub fn consts(luts: &FrameLuts, plan: &ViewPlan, lay: &Layout, region: usize, overlay: bool, ring: Option<kernel::Ring>) -> Consts {
    let st = &luts.style;
    let l3 = |c: [u8; 4]| lin(rgb3(c));
    let l4 = |c: [u8; 4]| {
        let l = lin(rgb3(c));
        [l[0], l[1], l[2], alpha(c)]
    };
    let d = plan.dem_depth;
    let (faces, face_count, near, fold) = faces(plan, lay, region);
    let fold = fold.map(|f| f.0);
    let k = 1. / plan.radius;
    Consts {
        w: lay.w as u32,
        view: [k as f32, (-plan.centre[0] * k) as f32, (plan.centre[1] * k) as f32],
        near,
        faces,
        face_count,
        faces_at: ((lay.regions[region] + kernel::FACES) / 4) as u32,
        fold,
        dem_depth: plan.dem_depth as u32,
        vec_depth: plan.vec_depth as u32,
        mask: luts.mask.bits(),
        light: luts.light.k,
        sun: luts.sun,
        pole: [plan.pole[0], plan.pole[1], plan.pole[2]],
        disk: [plan.globe[0], plan.globe[1], plan.globe[2]],
        limb: plan.globe[3] > 0.5,
        no_dem: l3(st.no_dem),
        bg: l3(st.bg),
        sea: l3(st.sea),
        flat: l3(st.flat),
        water: l4(st.water),
        contour: l4(st.contour),
        contour_index: l4(st.contour_index),
        interval: luts.contours.interval,
        m_per_px: luts.contours.m_per_px,
        index_every: luts.contours.index_every,
        // raster.rs `line_min_depth`'s waterway rows: the least magnitude a waterway draws at, at this depth.
        waterway_mag: if d >= 8 {
            0
        } else if d >= 6 {
            64
        } else if d >= 3 {
            128
        } else {
            200
        },
        ring,
        overlay,
        overlay_at: ((lay.regions[region] + kernel::OVERLAY) / 4) as u32,
        region: (lay.regions[region] / 4) as u32,
        out: lay.out,
        // The display's bake and the lettering are the frame loop's to set (gpu.rs `prepare`).
        bake: None,
        letters: None,
        samples: 1,
        layer: false,
    }
}

/// The overlay's words over box `b` of a `w`-wide screen, the rest of `out` (a screen's words) untouched: the panel's pixels (fluor's; None when it has none) in front of the marks (0xRRGGBB over black, a mark's brightest channel its opacity), premultiplied RGBA bytes.
/// On the calling thread, not rayon's: on ferros a parallel section's wake and the A715s' 1 GHz cost more than the sum (ferros KERNEL.md Order item 8; 0.7.50 on komodo, 2026-12-22: 4 to 5 ms a box of about 150 k pixels, 25 to 30 ns a pixel, against 2.7 ns on one desktop core).
/// Most of a box shows nothing: a run of `RUN` pixels with no mark and no panel opacity is written empty whole, its test the words or'd together (vectorised).
pub fn overlay_sum(marks: &[u32], panel: Option<&[u32]>, w: usize, b: PixelBox, out: &mut [u32]) {
    const RUN: usize = 1 << 4;
    if b.is_empty() {
        return;
    }
    for y in b.y0..b.y1 {
        let (x0, x1) = (y * w + b.x0, y * w + b.x1);
        let (m_row, o_row) = (&marks[x0..x1], &mut out[x0..x1]);
        let p_row = panel.map(|p| &p[x0..x1]);
        for (c, (m_run, o_run)) in m_row.chunks(RUN).zip(o_row.chunks_mut(RUN)).enumerate() {
            let p_run = p_row.map(|p| &p[c * RUN..c * RUN + m_run.len()]);
            let shows = m_run.iter().fold(0, |a, m| a | m) | p_run.map_or(0, |p| p.iter().fold(0, |a, p| a | p) >> 24);
            if shows == 0 {
                o_run.fill(0);
                continue;
            }
            for (k, o) in o_run.iter_mut().enumerate() {
                let (m, p) = (m_run[k], p_run.map_or(0, |p| p[k]));
                if m == 0 && p >> 24 == 0 {
                    *o = 0;
                    continue;
                }
                // No mark, or the panel opaque over it: the panel's pixel alone (the sum below with nothing under it).
                if m == 0 || p >> 24 == 255 {
                    let (r, g, bl, a) = mahere_panel::Panel::premul_pub(p);
                    *o = r as u32 | (g as u32) << 8 | (bl as u32) << 16 | (a as u32) << 24;
                    continue;
                }
                // The marks are drawn in gamma-2 bytes (255 white); the overlay is read as `g2t` codes, where 255 is the most the display puts out (owner 2026-11-27: "ffffff is infinity"), so they go thru fluor's table into `g2t` first.
                let m = mahere_panel::Panel::g2t_of_gamma2(m);
                let (mr, mg, mb) = ((m >> 16) & 255, (m >> 8) & 255, m & 255);
                // Its opacity its own (the marks drawn front to back carry it in the top byte, so a dark casing is opaque), else its brightest channel (a mark drawn as a brightness alone).
                let ma = (m >> 24).max(mr).max(mg).max(mb);
                let (r, g, bl, a) = if p >> 24 == 0 { (0, 0, 0, 0) } else { mahere_panel::Panel::premul_pub(p) };
                let keep = 255 - a as u32;
                let ch = |c: u8, under: u32| c as u32 + under * keep / 255;
                *o = ch(r, mr) | ch(g, mg) << 8 | ch(bl, mb) << 16 | ch(a, ma) << 24;
            }
        }
    }
}

/// The box of the panel's pixels that show anything (opacity above zero), rows in bands on every core: what a repainted panel can have changed, with the box it had before.
pub fn panel_box(panel: &[u32], w: usize) -> PixelBox {
    use rayon::prelude::*;
    panel
        .par_chunks(w << 4)
        .enumerate()
        .map(|(band, rows)| {
            let mut b = PixelBox::EMPTY;
            for (k, row) in rows.chunks(w).enumerate() {
                // Most rows show nothing: the row's words or'd together (vectorised) say so before any search.
                if row.iter().fold(0, |a, p| a | p) >> 24 == 0 {
                    continue;
                }
                let x0 = row.iter().position(|p| p >> 24 != 0).unwrap();
                let x1 = row.iter().rposition(|p| p >> 24 != 0).unwrap() + 1;
                let y = (band << 4) + k;
                b = b.union(PixelBox { x0, y0: y, x1, y1: y + 1 });
            }
            b
        })
        .reduce(|| PixelBox::EMPTY, PixelBox::union)
}

