//! The map on ferros's GPU (ferros GPU-KISTS.md; the owner, 2026-11-11: "Obviously get mahere on GPU proper and flawless at 120fps"): each frame the view's plan (the faces in view and a page table of the cells standing in, mahere-engine viewplan.rs) and the cells it draws go to the layer arena (`arena.rs`), the compose kernel (`kernel.rs`) is recorded with the frame's constants and run by the GPU service over every pixel, and fluor's ferros host shows what it wrote (`FluorApp::render_own`).
//!
//! The arena (`layers`, slot 10, CPU write-back and GPU coherent: what Mahere writes the GPU reads, and the other way, with no copy and no cache maintenance) holds the tables, the faces' rows, the page table's squares, the overlay, the frame, the kernel's words, and the cells' planes in slots of 1 MiB, each written once when its cell is first drawn and kept until a frame needs the slot for a cell it draws and this one it does not.
//! The GPU service (`gpu`, slot 9) runs a kernel and answers when it is done: one held call a frame, no polling, made on a thread of its own (`GpuThread`) so the next frame is planned while the GPU draws this one.
//!
//! With a second surface (slot 11) the frames are a pipeline over a mailbox (ferros GPU-KISTS.md 1.4): frame K is planned into arena region K mod 2 while the GPU draws frame K − 1 into its buffer, and the display shows each buffer as it is finished; the show answers once the display has taken the frame, so the buffer shown before it, the one frame K + 1 draws into, is no longer read. A frame is on the glass a frame later than it was planned, and the planning, the GPU and the display's publish each get a whole frame's time.
//!
//! The arena is Mahere's own block of ferros's layer arena (ferros GPU-KISTS.md plan step 1, 2026-11-12): the kernel gives every kist the largest block free at its launch (128 MiB when nothing else holds one, 64 or 32 when the wallpaper's maker or the attest mark holds theirs), and a development spawn's `--dma layers` the same. The GPU service runs Mahere's kernel in an address space of Mahere's alone, which maps that block at `ARENA_VA` and Mahere's surfaces where they lie from `SURFACES_VA`, nothing else: an address outside them faults Mahere's job, never another app's memory.
//!
//! As a kist the GPU is handed, not asked for (the owner, 2026-11-12: "I feel like GPU should be implicit"): the kernel's three slots after its eight wants (ferros_sys::gpu `kist_slots`), 9 the service, 10 its block, 11 a second surface, the same slots a development spawn gives. On a production build they are empty slots until ferros checks GPU code, and the map draws on the CPU.

use crate::arena::{self, Layout, Slots};
use crate::kernel;
use mahere_device::{DeviceApp, NoGpu};
use mahere_engine::PixelBox;

/// Mahere's block in the GPU's address space (ferros_sys::gpu `ARENA_VA`), and the most it can be: ferros's ceiling a client's GPU block (ferros_sys `GPU_BLOCK_MOST`, 512 MiB since 2026-11-13; 128 MiB, the whole fixed arena, before). A kernel that cannot say a region's size (before ferros 2026-11-11) gave the whole 64 MiB arena and fenced no surface in for the GPU.
const ARENA_VA: u64 = 0x8000_0000;
const ARENA_MOST: usize = 1 << 30;
/// How long the camera rests before the still frame: as the desktop host waits (mahere-app gpu.rs `QUIET`).
const QUIET: std::time::Duration = std::time::Duration::from_millis(250);

/// What Mahere asks for (ferros 2026-11-13, SYS_DMA x1 = 2): 2^30, a GiB (2^29, 512 MiB, until 2026-12-22: at 1344 x 2992 its 445 slots were all held at a city, cells forgotten with their slot and read again; the owner: "I'd go for more memory", ferros 374e805e). The 8a's 1080 x 2400 names 114 to 376 cells' planes of a MiB at the scale's depth (2026-11-12), and its frame regions take 24 MiB more; 256 MiB would hold the plans two or three depths short at a city, 512 the whole of them. Halved while the pool cannot give it, down to `BLOCK_LEAST_LOG` (32 MiB, what a kist holds at launch).
const ASK_LOG: u32 = 30;
const BLOCK_LEAST_LOG: u32 = 25;
const ARENA_BEFORE: usize = 64 << 20;
/// The apps' surfaces in the GPU's address space (payloads/gpu `SURFACES_VA`) and where they start in memory (ferros cachemap SURFACES): an app's surface is its physical base's offset from there.
const SURFACES_VA: u64 = 0xC000_0000;
const SURFACES_PA: u64 = 0xCA00_0000;

pub struct GpuMap {
    gpu: GpuThread,
    arena: *mut u32,
    bytes: usize,
    /// The app's surfaces, (its `dma` base, its address on the GPU), when the kernel draws into them (`Out::Surface`): the window's own, and with a second surface grant the mailbox's other buffer.
    surfaces: Option<[(u64, u64); 2]>,
    /// Two surfaces and two frame regions (`Layout::two`): the frames pipelined over the mailbox.
    pipelined: bool,
    lay: Option<Layout>,
    slots: Slots,
    /// By frame region: the style its ramp was written for.
    style: [Option<u64>; 2],
    /// What the overlay shows (the panel's and the marks' keys), the boxes the panel's pixels lie in, and whether the overlay holds anything.
    panel_key: Option<u64>,
    marks_key: Option<u64>,
    panel_boxes: Vec<PixelBox>,
    overlay_on: bool,
    /// By frame region: the boxes of the overlay that changed since that region's copy was last summed (each region's copy is a resident layer in the arena, updated by these boxes alone; one box round the panel's orb and its scale was most of the screen, 2026-12-22).
    stale: [Vec<PixelBox>; 2],
    /// The frame planned and recorded by the last draw and not yet run (pipelined).
    ready: Option<Ready>,
    /// The region (and buffer) the next frame is planned into, and the one the last finished frame is in.
    next: usize,
    shown: usize,
    /// What the last draw changed on the glass (fluor's `own_changed`): None the whole frame, else a box, empty when no frame finished (a still frame's strip between its first and its last, a frame planned and not yet run), so the window is not shown again for nothing.
    changed: Option<PixelBox>,
    /// The display's bake the last frame was planned with: a fold planned with another changes every pixel, not only the overlay's.
    bake_last: Option<kernel::Bake>,
    /// A frame has been drawn into a buffer since the layout was made: until then a frame runs at once, so nothing unmade is shown.
    drawn: bool,
    /// By frame region: whether the frame planned there was made with the display's bake (kernel.rs `Bake`), so the window shows it baked (`baked`).
    baked: [bool; 2],
    /// The kernels compiled, by their recording's key (valhall `Recording::key`), the most recently used first: a frame of a structure met before binds its params into that one's words (`kernel`).
    kernels: Vec<(u64, valhall::ssa::Compiled)>,
    /// The place names' GPU side (`letters.rs`): its atlas and the frame's tiles, made with the layout.
    letters: Option<crate::letters::Letters>,
    stats: Stats,
    report_at: std::time::Instant,
    /// The camera when it last moved and since when, and whether the frames since have been said sharp (`sharpness`).
    moved: (u64, std::time::Instant),
    /// The camera's key when it last moved and when, and whether the still frame (anti-aliased, `STILL_SAMPLES`) has been drawn since: a camera at rest `QUIET` gets it.
    still: (u64, std::time::Instant, bool),
    /// The map key ([`GpuMap::map_key`] with its sampling) of the map the layer holds, written by the last full frame planned; frames with the same key only fold the overlay over it. None: no layer, or nothing in it yet.
    layer_key: Option<u64>,
    /// The samples a side the frame being planned takes (`draw` chooses them).
    samples: u32,
    sharp_said: bool,
}

/// The compiled kernels kept: a handful of structures in a session (the layers, one face or several or the fold, the ring, the overlay), each about 4 KiB of words; a linear search over these few.
const KERNELS: usize = 1 << 3;

/// A frame planned and recorded: its region, the service's message, its kernel's size, and what it shows (`view_key`).
struct Ready {
    region: usize,
    /// What the GPU runs for it: 0 a moving frame (one sample), 1 a still one ([`kernel::STILL_SAMPLES`]), 2 the overlay folded over the map kept.
    kind: usize,
    /// The service's messages: one, or a still frame's strips in order (`kernel::STILL_STRIPS`), the next of them `job`, their GPU µs so far `us`.
    msgs: Vec<Vec<u8>>,
    job: usize,
    us: u64,
    words: usize,
    nodes: usize,
    key: u64,
    /// What it changes on the glass against the frame shown before it: None the whole frame (a map drawn), else the box the overlay changed in (a fold over the map kept).
    changed: Option<PixelBox>,
}

/// The GPU service's held call on a thread of its own: a job's message in, its answer (its times, or why not) out.
struct GpuThread {
    jobs: std::sync::mpsc::Sender<Vec<u8>>,
    done: std::sync::mpsc::Receiver<Result<Run, String>>,
}

/// A run's times, µs (ferros payloads/gpu serve.rs, op 10's reply): from the job's submit to its landing as the service saw it (reply 1..5), the GPU's own from its timestamps (reply 5..9, 0 where the stream has no timestamp registers), and the call's whole wall time on this thread (the service copying the kernel's words, the call, the wake).
#[derive(Clone, Copy, Default)]
struct Run {
    land: u64,
    own: u64,
    wall: u64,
}

impl GpuThread {
    fn new(slot: u64) -> GpuThread {
        let (jobs, rx) = std::sync::mpsc::channel::<Vec<u8>>();
        let (tx, done) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name(String::from("mahere-gpu"))
            .stack_size(1 << 16)
            .spawn(move || {
                for msg in rx {
                    let mut reply = [1u8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
                    let t = std::time::Instant::now();
                    let n = crate::ferros::sys::call(slot, &msg, &mut reply);
                    let wall = t.elapsed().as_micros() as u64;
                    let r = if n == crate::ferros::sys::ERR {
                        Err(String::from("no GPU service receiving"))
                    } else if reply[0] == 4 {
                        // ferros_sys::gpu::OUTSIDE: the kernel reached outside Mahere's own memory, and the GPU MMU stopped it in Mahere's own address space.
                        Err(format!("the map kernel reached outside Mahere's memory, at GPU address {:#X} (fault status {:#X})", u64::from_le_bytes(reply[5..13].try_into().unwrap()), u32::from_le_bytes(reply[13..17].try_into().unwrap())))
                    } else if reply[0] == 5 {
                        Err(String::from("a production build runs no unchecked GPU code"))
                    } else if reply[0] != 0 {
                        Err(format!("the GPU service answered {} to the map kernel", reply[0]))
                    } else {
                        Ok(Run { land: u32::from_le_bytes([reply[1], reply[2], reply[3], reply[4]]) as u64, own: u32::from_le_bytes([reply[5], reply[6], reply[7], reply[8]]) as u64, wall })
                    };
                    if tx.send(r).is_err() {
                        return;
                    }
                }
            })
            .expect("the GPU thread");
        GpuThread { jobs, done }
    }

    fn submit(&self, msg: Vec<u8>) -> Result<(), String> {
        self.jobs.send(msg).map_err(|_| String::from("the GPU thread ended"))
    }

    fn wait(&self) -> Result<Run, String> {
        self.done.recv().map_err(|_| String::from("the GPU thread ended"))?
    }
}

/// Per report: frames, the GPU's own µs (as the service measures each job), the host's µs by stage, the kernel's size.
#[derive(Default)]
struct Stats {
    frames: u64,
    /// Of them, the frames that only folded the overlay over the map layer (`GpuMap::smash`).
    smashed: u64,
    /// The decoded cells in the pool at the last frame planned, and their bytes (the residency budget's count, `Entry::bytes`).
    pool: (usize, usize),
    /// Of them, the cells holding a plane on the CPU not yet written into a slot, and their bytes.
    staged: (usize, usize),
    /// What the last frame drew where the screen shows (`arena::Drawn`).
    drawn: arena::Drawn,
    /// The cells the view wants, those asked for and not arrived, those the budget kept from being asked for.
    wants: (usize, usize, usize),
    /// The terrain's squares in the last page table with no cell at any depth (the loading mesh).
    empty: usize,
    /// How many depths coarser than the scale asks the last plan was made (`MapCore::depth_short`).
    short: u8,
    gpu_us: u64,
    gpu_max: u64,
    /// By [`Ready::kind`]: the frames, their GPU µs, the longest.
    by_kind: [(u64, u64, u64); 3],
    /// By [`Ready::kind`]: the runs (a still frame's strips each one), and their µs: the GPU's own, the service's submit to landing, the call's wall time ([`Run`]).
    runs: [(u64, u64, u64, u64); 3],
    plan_us: u64,
    /// The page table (its squares, and the cells first drawn written into their slots), then the line, land and hypsometric tables.
    table_us: u64,
    /// Of it, writing cells' planes into their slots.
    table_write_us: u64,
    luts_us: u64,
    overlay_us: u64,
    /// Recording the kernel, finding it among those compiled (and binding its params) or compiling it, writing its words; compiles and binds over the report.
    record_us: u64,
    kernel_us: u64,
    compile_us: u64,
    code_us: u64,
    compiled: u64,
    bound: u64,
    call_us: u64,
    /// Waiting for the GPU's last frame once this one was planned (pipelined; the GPU's share of a frame past the planning's).
    wait_us: u64,
    words: usize,
    nodes: usize,
    /// Overlay boxes summed into the arena, the panels and the marks painted again, and their µs over the report: the panel (painted, its box found), the marks, the sums.
    overlays: u64,
    /// The plan's µs: preparing the view, the plan itself, the residency's want (`MapCore::plan_us`).
    plan_parts: [u64; 3],
    /// Inside the plan (`ViewPlan::us`): the faces and the points, the desired set, the boxes and their stand-ins, the elevation range.
    plan_inner: [u64; 4],
    /// The last frame's faces in view, whether they were measured from the camera point, its squares and points.
    faces: usize,
    near: bool,
    squares: usize,
    samples: usize,
    panels: u64,
    marks: u64,
    overlay_parts: [u64; 3],
    /// Overlay pixels summed into the arena, all the sums together.
    summed: u64,
    /// Of the panel's µs, the panel's own paint (`DeviceApp::panel_paint_us`).
    panel_own_us: u64,
    /// Of the panel's µs, finding the box its pixels cover.
    panel_box_us: u64,
    /// Still frames' strips drawn, and still frames dropped part drawn for a moving one.
    strips: u64,
    strips_dropped: u64,
    /// The last frame's letters handed over by the labeller, and the side of the labeller's atlas.
    lettered: (usize, usize),
}

impl GpuMap {
    /// The GPU path when both grants are there: the service at `gpu_slot`, the arena at `arena_slot`, of which it takes at most `most` bytes (a development spawn's test of a small block, `ferros::run`). None (said) otherwise: the CPU raster then draws.
    pub fn open(gpu_slot: u64, arena_slot: u64, surface_slot: u64, second_slot: u64, most: usize) -> Option<GpuMap> {
        if crate::ferros::sys::grant_count() <= arena_slot {
            println!("mahere: no GPU grants (slots {gpu_slot} gpu and {arena_slot} layers): the map draws on the CPU");
            return None;
        }
        let base = crate::ferros::sys::dma(arena_slot);
        if base == 0 || base == crate::ferros::sys::ERR {
            println!("mahere: no layer arena at slot {arena_slot}: the map draws on the CPU");
            return None;
        }
        // The block as large as a full-detail screen wants (ferros 2026-11-13: GPU memory is frames of the pool on demand, the kist given 32 MiB at launch and asking for more): `ASK_LOG`, halved while the pool cannot give it, never below what is held; a smaller block is the same map a few depths softer (`arena::shortfall`). Not when a development spawn asked to test a small block.
        if most == usize::MAX {
            let had = crate::ferros::sys::dma_size(arena_slot, ARENA_MOST as u64).unwrap_or(0);
            let got = (BLOCK_LEAST_LOG..=ASK_LOG).rev().find_map(|log| if 1u64 << log <= had { Some(had) } else { crate::ferros::sys::gpu_block_ask(arena_slot, log, ARENA_MOST as u64) });
            println!("mahere: the GPU block asked for {} MiB: {} MiB (held {} MiB at launch)", (1u64 << ASK_LOG) >> 20, got.unwrap_or(had) >> 20, had >> 20);
        }
        // A kernel that says the block's size fences the apps' surfaces in for the GPU too (ferros 2026-11-11 on): the kernel then writes the surface, no copy.
        let sized = crate::ferros::sys::dma_size(arena_slot, ARENA_MOST as u64);
        // WHY the min: not a guard, the test itself: a development spawn asks for a smaller block than the kernel gave, to see on the device what a small one does (`ferros::run`); usize::MAX otherwise, which leaves the block as it is.
        let bytes = sized.map_or(ARENA_BEFORE, |n| n as usize).min(most);
        let surface = crate::ferros::sys::dma(surface_slot);
        let usable = |b: u64| b != 0 && b != crate::ferros::sys::ERR && b >= SURFACES_PA;
        let second = if crate::ferros::sys::grant_count() > second_slot { crate::ferros::sys::dma(second_slot) } else { 0 };
        let surfaces = (sized.is_some() && usable(surface)).then(|| {
            let other = if usable(second) { second } else { surface };
            [(surface, SURFACES_VA + (surface - SURFACES_PA)), (other, SURFACES_VA + (other - SURFACES_PA))]
        });
        let pipelined = surfaces.is_some_and(|s| s[0].0 != s[1].0);
        println!(
            "mahere: the map draws on the GPU (the service at slot {gpu_slot}, the layer arena at slot {arena_slot}, {} MiB; surfaces G#{surface:X} G#{second:X}), {}",
            bytes >> 20,
            if pipelined {
                "straight into two surfaces, a mailbox, the next frame planned while the GPU draws this one"
            } else if surfaces.is_some() {
                "straight into the surface"
            } else {
                "fluor's pixels in the arena, presented by the CPU"
            }
        );
        Some(GpuMap {
            gpu: GpuThread::new(gpu_slot),
            arena: base as *mut u32,
            bytes,
            surfaces,
            pipelined,
            lay: None,
            slots: Slots::new(0),
            style: [None; 2],
            panel_key: None,
            marks_key: None,
            panel_boxes: Vec::new(),
            overlay_on: false,
            stale: [Vec::new(), Vec::new()],
            ready: None,
            next: 0,
            shown: 0,
            changed: None,
            bake_last: None,
            drawn: false,
            baked: [false; 2],
            kernels: Vec::with_capacity(KERNELS),
            letters: None,
            stats: Stats::default(),
            report_at: std::time::Instant::now(),
            moved: (0, std::time::Instant::now()),
            still: (0, std::time::Instant::now(), true),
            layer_key: None,
            samples: 1,
            sharp_said: true,
        })
    }

    fn arena(&mut self) -> &mut [u32] {
        // SAFETY: the arena is this process's mapping of a DMA region of ARENA_BYTES it was granted for its whole life; only the frame thread touches it, and the GPU only while the service's call is held.
        unsafe { core::slice::from_raw_parts_mut(self.arena, self.bytes / 4) }
    }

    /// The frame the last draw made, fluor's pixels; None when the kernel drew into the surface itself.
    pub fn frame(&self) -> Option<&[u32]> {
        let lay = self.lay.as_ref()?;
        if lay.out == kernel::Out::Surface {
            return None;
        }
        // SAFETY: as `arena`; the GPU wrote it before the service answered.
        Some(unsafe { core::slice::from_raw_parts(self.arena.add((lay.regions[self.shown] + lay.frame_at) / 4), lay.w * lay.h) })
    }

    /// The buffer the last finished frame is in, when it is the mailbox's other one (fluor's `own_surface`): its `dma` base.
    pub fn own_surface(&self) -> Option<u64> {
        if !self.pipelined {
            return None;
        }
        self.surfaces.map(|s| s[self.shown].0)
    }

    /// What the last draw changed on the glass (fluor's `own_changed`): None the whole frame; an empty box when it finished no frame.
    pub fn changed(&self) -> Option<PixelBox> {
        self.changed
    }

    /// A finished frame now the one on the glass: its region shown, what it changed added to the draw's.
    fn show(&mut self, region: usize, changed: Option<PixelBox>) {
        self.shown = region;
        self.changed = match (self.changed, changed) {
            (Some(a), Some(b)) => Some(a.union(b)),
            _ => None,
        };
    }

    /// The last finished frame was made with the display's bake (fluor's `own_baked`).
    pub fn baked(&self) -> bool {
        self.lay.is_some_and(|l| l.out == kernel::Out::Surface) && self.baked[self.shown]
    }

    /// A frame planned and not yet drawn (the last draw's, pipelined): the host should draw once more, so it reaches the glass when the map comes to rest.
    pub fn owes_frame(&self) -> bool {
        self.ready.is_some()
    }

    /// When the still frame is due: a camera come to rest gets one anti-aliased frame `QUIET` after its last move (as the desktop's host); None once it is drawn.
    pub fn still_at(&self) -> Option<std::time::Instant> {
        (!self.still.2).then(|| self.still.1 + QUIET)
    }

    /// What the map layer shows, as far as a map drawn again would differ: the view, the cells, the style and layers, the lettering, the globe's loading ring and where the view sits in the frame. A frame whose map key is the kept layer's only folds the overlay over it (`kernel::recording_smash`).
    fn map_key(app: &DeviceApp<NoGpu>, w: usize, h: usize) -> u64 {
        use std::hash::{Hash, Hasher};
        let map = &app.map;
        let c = map.cam;
        let mut hs = std::collections::hash_map::DefaultHasher::new();
        (w, h, c.lat().to_bits(), c.lon().to_bits(), c.ppd.to_bits(), c.bearing().to_bits(), map.pool_version(), map.style_version(), map.layers().bits()).hash(&mut hs);
        map.globe_loading().map(|d| d.to_bits()).hash(&mut hs);
        // A layout of the place names landed: the frame waiting has the last one's.
        app.labeller.landed().hash(&mut hs);
        // The view's place in the frame: the display's safe area moves it (`App::on_safe_area`).
        let v = mahere_engine::view();
        (v.dx.to_bits(), v.dy.to_bits(), v.radius.to_bits()).hash(&mut hs);
        hs.finish()
    }

    /// What a frame shows, as far as a frame planned again would differ: the map ([`Self::map_key`]), then the panel, the marks and the bake.
    fn view_key(app: &DeviceApp<NoGpu>, w: usize, h: usize) -> u64 {
        use std::hash::{Hash, Hasher};
        let map = &app.map;
        let mut hs = std::collections::hash_map::DefaultHasher::new();
        Self::map_key(app, w, h).hash(&mut hs);
        (app.panel.is_open(), app.panel.ru().to_bits(), map.gps.is_some()).hash(&mut hs);
        // The pins, the tapped point, the route: a frame waiting from before a tap is not shown as it is (2026-11-27: a tap showed only once the map moved).
        map.marks_state().hash(&mut hs);
        // The panel asking to be painted again: a frame waiting is not drawn as it is, its overlay predates the change.
        app.panel_gen.hash(&mut hs);
        // The display's bake: a brightness change plans the frame again with the new one.
        fluor::host::ferros::bake().map(|b| b.generation).hash(&mut hs);
        hs.finish()
    }
    /// One frame of `app`'s map, `w` × `h`, drawn on the GPU into the arena's frame. Err: the service did not run it.
    /// Pipelined: the frame planned by the last draw goes to the GPU first (its buffer is free, the show of the frame before it having answered), this frame is planned into the other region meanwhile, and the GPU's frame is waited for: that one is the frame the host shows. When nothing changed since the frame waiting, it is only drawn.
    pub fn draw(&mut self, app: &mut DeviceApp<NoGpu>, w: usize, h: usize) -> Result<(), String> {
        if self.lay.is_none_or(|l| (l.w, l.h) != (w, h)) {
            let out = if self.surfaces.is_some() { kernel::Out::Surface } else { kernel::Out::Argb8 };
            let l = Layout::new(w, h, self.bytes, out).ok_or_else(|| format!("its block of the layer arena ({} MiB) leaves a {w} x {h} frame's region no room for {} cell slots", self.bytes >> 20, arena::MIN_SLOTS))?;
            self.pipelined = l.two() && self.surfaces.is_some_and(|s| s[0].0 != s[1].0);
            if l.two() {
                println!("mahere: GPU layout for {w} x {h}: two frame regions of {} MiB, the overlay at {} MiB in each, the code at {} MiB, {} cell slots of 1 MiB from {} MiB", l.regions[1] >> 20, kernel::OVERLAY >> 20, l.code_at >> 20, l.slots, l.slots_at >> 20);
            } else {
                println!("mahere: GPU layout for {w} x {h}: its block of the layer arena ({} MiB) holds one frame region of {} MiB, not two, so the frames are not pipelined (each waits for the GPU's last); the overlay at {} MiB, the code at {} MiB, {} cell slots of 1 MiB from {} MiB", self.bytes >> 20, l.slots_at >> 20, kernel::OVERLAY >> 20, l.code_at >> 20, l.slots, l.slots_at >> 20);
            }
            self.slots = Slots::new(l.slots);
            // Planes that lived only in the slots of the layout before: their cells loaded again whole.
            let n = app.map.drop_released();
            if n > 0 {
                println!("mahere: {n} cells whose planes were only in the GPU's slots load again from the vault (a new layout)");
            }
            self.letters = Some(crate::letters::Letters::new(&l));
            self.slots.kept = self.pipelined as u64;
            self.lay = Some(l);
            // Both regions' overlays made whole once, from the panel and marks painted afresh.
            self.panel_key = None;
            self.marks_key = None;
            self.panel_boxes.clear();
            self.stale = [vec![PixelBox::screen(w, h)], vec![PixelBox::screen(w, h)]];
            self.style = [None; 2];
            self.ready = None;
            self.drawn = false;
            self.layer_key = None;
            // Region 0 first, as one region always is (its frame in the window's own surface).
            (self.next, self.shown) = (0, 0);
        }
        // Moving or still: the camera's place against the last frame's; still for `QUIET`, the frame takes `STILL_SAMPLES` a side.
        let cam = {
            use std::hash::{Hash, Hasher};
            let c = app.map.cam;
            let mut hs = std::collections::hash_map::DefaultHasher::new();
            (c.lat().to_bits(), c.lon().to_bits(), c.ppd.to_bits(), c.bearing().to_bits()).hash(&mut hs);
            hs.finish()
        };
        // Nothing changed on the glass until a frame finishes in this draw.
        self.changed = Some(PixelBox::EMPTY);
        let moved = cam != self.still.0;
        if moved {
            self.still = (cam, std::time::Instant::now(), false);
        }
        // A still frame drawn a strip a draw (`kernel::STILL_STRIPS`), the host taking its input between them: its next strip, or, the camera having moved, dropped for the moving frame (owner 2026-12-22, "very sticky/laggy": a touch waited behind the whole nine-sample frame, 76 to 92 ms on komodo).
        if self.ready.as_ref().is_some_and(|r| r.msgs.len() > 1) {
            let mut r = self.ready.take().unwrap();
            if moved {
                // Its region is neither shown nor running: the next frame is planned into it. The layer holds part of it, so nothing is folded over the layer until a whole frame is drawn again.
                self.next = r.region;
                self.layer_key = None;
                self.stats.strips_dropped += 1;
            } else {
                self.gpu.submit(r.msgs[r.job].clone())?;
                let us = self.waited(r.kind)?;
                r.us += us;
                r.job += 1;
                self.stats.strips += 1;
                if r.job == r.msgs.len() {
                    self.show(r.region, r.changed);
                    self.drawn = true;
                    self.count(r.us, r.words, r.nodes, r.kind);
                } else {
                    self.ready = Some(r);
                }
                return Ok(());
            }
        }
        let samples = if self.still.1.elapsed() >= QUIET { kernel::STILL_SAMPLES } else { 1 };
        self.samples = samples;
        // A frame at another sampling is another frame: the one waiting is not shown as this one.
        let key = Self::view_key(app, w, h) ^ samples as u64;
        let map_key = Self::map_key(app, w, h) ^ samples as u64;
        let d = |a: std::time::Instant, b: std::time::Instant| (b - a).as_micros() as u64;
        let inflight = match self.ready.take() {
            Some(r) => {
                self.gpu.submit(r.msgs[0].clone())?;
                if r.key == key {
                    let us = self.waited(r.kind)?;
                    self.show(r.region, r.changed);
                    self.count(us, r.words, r.nodes, r.kind);
                    return Ok(());
                }
                Some(r)
            }
            None => None,
        };
        let region = self.next;
        let ready = match self.prepare(app, w, h, region, key, map_key) {
            Ok(r) => r,
            Err(e) => {
                // The frame submitted above still draws into its surface and reads the arena: waited for, so nothing writes either once this says the map stopped.
                if inflight.is_some() {
                    let _ = self.gpu.wait();
                }
                return Err(e);
            }
        };
        // One region: every frame is planned into it, after the GPU's last.
        if self.lay.unwrap().two() {
            self.next ^= 1;
        }
        let t = std::time::Instant::now();
        let strips = ready.msgs.len() > 1;
        match inflight {
            Some(r) if self.pipelined => {
                let us = self.waited(r.kind)?;
                self.show(r.region, r.changed);
                self.stats.wait_us += d(t, std::time::Instant::now());
                self.count(us, r.words, r.nodes, r.kind);
                self.ready = Some(ready);
            }
            // The first frame of a motion, and a still frame (drawn a strip a draw from the next): kept for the next draw, which the host makes at once (`owes_frame`); the glass keeps the last finished frame meanwhile.
            None if (self.pipelined && self.drawn) || strips => self.ready = Some(ready),
            _ => {
                if let Some(r) = inflight {
                    self.waited(r.kind)?;
                    self.show(r.region, r.changed);
                }
                let (words, nodes, kind, changed) = (ready.words, ready.nodes, ready.kind, ready.changed);
                self.gpu.submit(ready.msgs[0].clone())?;
                let us = self.waited(kind)?;
                self.show(region, changed);
                self.stats.call_us += d(t, std::time::Instant::now());
                self.drawn = true;
                self.count(us, words, nodes, kind);
            }
        }
        Ok(())
    }

    /// A run waited for, its times counted by what it drew ([`Ready::kind`]; a still frame's strips each a run): the service's submit-to-landing µs, which the frames count.
    fn waited(&mut self, kind: usize) -> Result<u64, String> {
        let r = self.gpu.wait()?;
        let k = &mut self.stats.runs[kind];
        *k = (k.0 + 1, k.1 + r.own, k.2 + r.land, k.3 + r.wall);
        Ok(r.land)
    }

    /// A frame drawn by the GPU: counted, and the report every ten seconds.
    fn count(&mut self, us: u64, words: usize, nodes: usize, kind: usize) {
        let s = &mut self.stats;
        s.frames += 1;
        let k = &mut s.by_kind[kind];
        *k = (k.0 + 1, k.1 + us, k.2.max(us));
        s.gpu_us += us;
        s.gpu_max = s.gpu_max.max(us);
        s.words = words;
        s.nodes = nodes;
        if self.report_at.elapsed().as_secs() >= 10 {
            self.report_at = std::time::Instant::now();
            let s = &self.stats;
            let n = s.frames.max(1);
            let lay = self.lay.unwrap();
            println!(
                "mahere: GPU {} frames ({} of them the overlay folded over the map kept), the kernel {} us a frame on the GPU (longest {}; moving {} at {} us, longest {}; still {} at {} us, longest {}, in {} strips, {} dropped part drawn; folds {} at {} us), {} words from {} nodes, {} faces in view ({}), {} squares, {} points; host per frame: plan {} us (view {}, plan {} [faces and points {}, desired {}, boxes and stand-ins {}, range {}], want {}), page table {} us ({} of it writing planes), tables {} us, overlay {} us, record {} us, the kernel {} us ({} compiled at {} us each, {} bound), its words {} us, the call {} us, the wait for the GPU's frame {} us; the overlay a frame: panel {} us, marks {} us, sum {} us; {} panels painted ({} us each, {} of it the panel's own paint, {} finding its box), {} marks ({} us each), {} boxes summed ({} pixels and {} us each); {} cell planes written so far, {} wanted with no slot free ({} slots), {} frames held to a coarser depth to fit them (the last to depth {}); the pool {} cells, {} MiB ({} cells, {} MiB, holding planes not yet in a slot), the view wanting {} cells, {} on their way, {} withheld by the budget, {} of the terrain's squares with no cell (the loading mesh); the plans {} depths short of the scale's; the last frame's planes on screen {} from cells at the plan's depth, {} from coarser ones (at most {} depths), {} with no slot; {} slots holding a plane; so far {} planes taken off the CPU once written, {} cells forgotten with their slot (read again from the vault), {} planes written ahead into free slots, {} slots freed with their cell gone from the pool, {} planes found with neither a CPU copy nor a slot",
                s.frames, s.smashed, s.gpu_us / n, s.gpu_max, s.by_kind[0].0, s.by_kind[0].1 / s.by_kind[0].0.max(1), s.by_kind[0].2, s.by_kind[1].0, s.by_kind[1].1 / s.by_kind[1].0.max(1), s.by_kind[1].2, s.strips, s.strips_dropped, s.by_kind[2].0, s.by_kind[2].1 / s.by_kind[2].0.max(1), s.words, s.nodes, s.faces, if s.near { "near" } else { "far" }, s.squares, s.samples, s.plan_us / n, s.plan_parts[0] / n, s.plan_parts[1] / n, s.plan_inner[0] / n, s.plan_inner[1] / n, s.plan_inner[2] / n, s.plan_inner[3] / n, s.plan_parts[2] / n, s.table_us / n, s.table_write_us / n, s.luts_us / n, s.overlay_us / n, s.record_us / n, s.kernel_us / n, s.compiled, s.compile_us / s.compiled.max(1), s.bound, s.code_us / n, s.call_us / n, s.wait_us / n, s.overlay_parts[0] / n, s.overlay_parts[1] / n, s.overlay_parts[2] / n, s.panels, s.overlay_parts[0] / s.panels.max(1), s.panel_own_us / s.panels.max(1), s.panel_box_us / s.panels.max(1), s.marks, s.overlay_parts[1] / s.marks.max(1), s.overlays, s.summed / s.overlays.max(1), s.overlay_parts[2] / s.overlays.max(1), self.slots.written, self.slots.starved, lay.slots, self.slots.capped, self.slots.cap, s.pool.0, s.pool.1 >> 20, s.staged.0, s.staged.1 >> 20, s.wants.0, s.wants.1, s.wants.2, s.empty, s.short, s.drawn.own, s.drawn.coarser, s.drawn.most, s.drawn.none, self.slots.used(), self.slots.released, self.slots.forgotten, self.slots.ahead, self.slots.freed, self.slots.orphans
            );
            // Each run three ways, by what it drew: where a run's time goes (owner 2026-12-22, "work the timings down": eight strips of a still frame were about 40 ms more than the one run).
            let run = |k: usize| {
                let (n, own, land, wall) = s.runs[k];
                let m = n.max(1);
                format!("{n} at the GPU's own {} us, submit to landing {}, the call {}", own / m, land / m, wall / m)
            };
            println!("mahere: GPU runs: moving {}; still strips {}; folds {}", run(0), run(1), run(2));
            if let Some(l) = self.letters.as_mut() {
                let t = l.take_stats();
                let n = t.frames.max(1);
                let (used, most) = l.atlas_bytes();
                let side = s.lettered.1;
                println!(
                    "mahere: GPU lettering: {} of {} frames lettered, {} letters a frame ({} left out in all), {} tile entries a frame, the host's {} us a frame; its atlas {} KiB of the {} a region holds ({} glyphs averaged into it, started again {} times, copied into a region {} times, {} us each); the labeller's atlas {side} x {side}, {} MiB; {} letters handed over the last frame",
                    t.frames, s.frames, t.letters / n, t.left_out, t.entries / n, t.us / n, used >> 10, most >> 10, t.glyphs, t.resets, t.copies, t.copy_us / t.copies.max(1), (side * side * 2) >> 20, s.lettered.0
                );
            }
            self.stats = Stats::default();
        }
    }

    /// Frame planning into region `region`: the plan, its page table and cells, the tables, the overlay, the kernel recorded and its words in the region's code; the service's message for it.
    fn prepare(&mut self, app: &mut DeviceApp<NoGpu>, w: usize, h: usize, region: usize, key: u64, map_key: u64) -> Result<Ready, String> {
        let lay = self.lay.unwrap();
        // The map as the layer holds it: only the overlay folded over it, nothing of the map planned or drawn again.
        if lay.layer_at.is_some() && self.layer_key == Some(map_key) {
            return self.smash(app, w, h, region, key);
        }
        let t0 = std::time::Instant::now();
        let plan = app.map.plan_view(w, h);
        for (a, b) in self.stats.plan_parts.iter_mut().zip(app.map.plan_us) {
            *a += b;
        }
        for (a, b) in self.stats.plan_inner.iter_mut().zip(plan.us) {
            *a += b as u64;
        }
        let t1 = std::time::Instant::now();
        let arena = unsafe { core::slice::from_raw_parts_mut(self.arena, self.bytes / 4) };
        let capped = self.slots.capped;
        self.slots.desired = app.map.desired_sorted();
        let written_before = self.slots.write_us;
        let drawn = arena::view(&mut self.slots, app.map.pool_mut(), &plan, &lay, region, arena)?;
        self.stats.table_write_us += self.slots.write_us - written_before;
        // The cells whose plane lived only in a slot this frame took: out of the pool, read again from the vault when a view wants them.
        let lost = std::mem::take(&mut self.slots.lost);
        app.map.forget_cells(&lost);
        let pool = app.map.pool();
        self.stats.pool = (pool.map.len(), pool.map.values().map(|e| e.bytes()).sum());
        self.stats.staged = pool.map.values().filter(|e| e.holds(false) || e.holds(true)).fold((0, 0), |(n, b), e| (n + 1, b + e.bytes()));
        self.stats.drawn = drawn;
        self.stats.wants = (self.slots.desired.len(), app.map.pending_cells(), app.map.withheld());
        // The terrain's squares in the page table no cell at any depth stands in for (the loading mesh).
        self.stats.empty = plan.roles[0].squares.iter().filter(|&&s| s == mahere_engine::plan::NONE).count();
        app.map.set_drawn_range(plan.range);
        // The depth the next plans are made at, held to what the slots can draw (`arena::shortfall`).
        app.map.depth_short = arena::shortfall(app.map.depth_short, &plan, lay.slots);
        self.stats.short = app.map.depth_short;
        self.sharpness(app, plan.dem_depth, drawn, capped != self.slots.capped);
        let t2 = std::time::Instant::now();
        let ramp = self.style[region] != Some(app.map.style_version());
        self.style[region] = Some(app.map.style_version());
        arena::tables(app.map.luts(), &plan, ramp, &lay, region, arena);
        let t3 = std::time::Instant::now();
        self.overlay(app, w, h, region);
        // The place names as the labeller laid them out, where the camera has them now.
        let quads = app.labeller.glyphs(&app.map.cam, w, h);
        let lettered = self.letters.as_mut().unwrap().frame(app.labeller.atlas().into(), &quads, &lay, region, arena);
        self.stats.lettered = (quads.len(), app.labeller.atlas().side);
        let t4 = std::time::Instant::now();
        let ring = app.map.globe_ring(w, h).map(|g| kernel::Ring::from_globe(&g));
        let mut c = arena::consts(app.map.luts(), &plan, &lay, region, self.overlay_on, ring);
        // Into the surface, the display's bake last when it has one (fluor's ferros host asks it, op 65): the window is then shown baked and the display only dithers it (ferros COMPOSITOR.md "Baked").
        if lay.out == kernel::Out::Surface {
            c.bake = fluor::host::ferros::bake().map(|b| kernel::Bake { k: b.k, m: b.m, g: b.g });
        }
        self.baked[region] = c.bake.is_some();
        self.bake_last = c.bake;
        c.letters = lettered.map(|f| f.consts);
        c.samples = self.samples;
        // The map kept as the layer, for the frames after it that change only the overlay.
        c.layer = lay.layer_at.is_some();
        self.layer_key = lay.layer_at.map(|_| map_key);
        if self.samples > 1 {
            self.still.2 = true;
        }
        let rec = kernel::recording(&c);
        let t5 = std::time::Instant::now();
        self.kernel(rec);
        let t6 = std::time::Instant::now();
        let k = &self.kernels[0].1;
        if k.words.len() > arena::CODE_WORDS {
            return Err(format!("the map kernel is {} words, more than the GPU service's {}", k.words.len(), arena::CODE_WORDS));
        }
        let code_at = lay.regions[region] + lay.code_at;
        // SAFETY: as `arena`: the region's code, inside the block (`Layout::new`), read by the GPU only in the frame planned here.
        let code = unsafe { core::slice::from_raw_parts_mut(self.arena.add(code_at / 4), 2 * k.words.len()) };
        for (j, w) in k.words.iter().enumerate() {
            code[2 * j] = *w as u32;
            code[2 * j + 1] = (*w >> 32) as u32;
        }
        let frame = match self.surfaces {
            Some(s) => s[region].1,
            None => ARENA_VA + (lay.regions[region] + lay.frame_at) as u64,
        };
        // A still frame in strips, a run each, the first pixel of each in `kernel::SLOT_BASE` (warps whole: a strip starts on a multiple of 16).
        let groups = (w * h).div_ceil(16) as u32;
        let msgs = if self.samples > 1 {
            let each = groups.div_ceil(kernel::STILL_STRIPS);
            (0..groups).step_by(each as usize).map(|g0| kernel::run_request(k, code_at as u64, &[frame, ARENA_VA, Self::layer_va(&lay), (g0 as u64) << 4], each.min(groups - g0))).collect()
        } else {
            vec![kernel::run_request(k, code_at as u64, &[frame, ARENA_VA, Self::layer_va(&lay)], groups)]
        };
        let (words, nodes) = (k.words.len(), k.kept);
        let t7 = std::time::Instant::now();
        let s = &mut self.stats;
        let d = |a: std::time::Instant, b: std::time::Instant| (b - a).as_micros() as u64;
        s.plan_us += d(t0, t1);
        s.table_us += d(t1, t2);
        s.luts_us += d(t2, t3);
        s.overlay_us += d(t3, t4);
        s.record_us += d(t4, t5);
        s.kernel_us += d(t5, t6);
        s.code_us += d(t6, t7);
        (s.faces, s.near, s.squares, s.samples) = (c.face_count, c.near, plan.roles[0].squares.len() + plan.roles[1].squares.len(), plan.samples);
        Ok(Ready { region, kind: (self.samples > 1) as usize, msgs, job: 0, us: 0, words, nodes, key, changed: None })
    }

    /// A frame that changes only the overlay (the panel, the marks, the bake): the overlay brought up to date in this region and folded over the map the layer holds (`kernel::recording_smash`), nothing of the map planned or drawn again (2026-11-29: a press on the panel over a still map ran the nine-sample map kernel, about 80 ms on the Pro).
    fn smash(&mut self, app: &mut DeviceApp<NoGpu>, w: usize, h: usize, region: usize, key: u64) -> Result<Ready, String> {
        let lay = self.lay.unwrap();
        let t0 = std::time::Instant::now();
        let boxes = self.overlay(app, w, h, region);
        app.map.drawn();
        let t1 = std::time::Instant::now();
        let bake = fluor::host::ferros::bake().map(|b| kernel::Bake { k: b.k, m: b.m, g: b.g });
        // On the glass the fold differs from the frame before it only where the overlay changed: this region's copy was summed again over every box changed since its last frame, which holds every change since the frame shown (planned after it). Under another bake, every pixel.
        let changed = (bake == self.bake_last).then_some(boxes);
        self.bake_last = bake;
        self.baked[region] = bake.is_some();
        let s = kernel::Smash { w: w as u32, overlay: self.overlay_on, overlay_at: ((lay.regions[region] + kernel::OVERLAY) / 4) as u32, region: (lay.regions[region] / 4) as u32, bake };
        self.kernel(kernel::recording_smash(&s));
        let k = &self.kernels[0].1;
        let code_at = lay.regions[region] + lay.code_at;
        // SAFETY: as `prepare`'s: the region's code, inside the block (`Layout::new`), read by the GPU only in the frame planned here.
        let code = unsafe { core::slice::from_raw_parts_mut(self.arena.add(code_at / 4), 2 * k.words.len()) };
        for (j, w) in k.words.iter().enumerate() {
            code[2 * j] = *w as u32;
            code[2 * j + 1] = (*w >> 32) as u32;
        }
        let frame = match self.surfaces {
            Some(s) => s[region].1,
            None => ARENA_VA + (lay.regions[region] + lay.frame_at) as u64,
        };
        let msg = kernel::run_request(k, code_at as u64, &[frame, ARENA_VA, Self::layer_va(&lay)], (w * h).div_ceil(16) as u32);
        let (words, nodes) = (k.words.len(), k.kept);
        let d = |a: std::time::Instant, b: std::time::Instant| (b - a).as_micros() as u64;
        self.stats.overlay_us += d(t0, t1);
        self.stats.smashed += 1;
        Ok(Ready { region, kind: 2, msgs: vec![msg], job: 0, us: 0, words, nodes, key, changed })
    }

    /// The map layer's address in the GPU's view of the arena; the arena's start where there is none (a kernel without the layer never reads it).
    fn layer_va(lay: &Layout) -> u64 {
        ARENA_VA + lay.layer_at.unwrap_or(0) as u64
    }

    /// Sharp: a frame that drew every shown plane from a slot, its plan at the scale's depth and not held coarser to fit the slots, with the pool asking for nothing more (no cell pending, none withheld by its budget). Said once a view, with the time since the camera last moved: the time to sharp after a pan or a zoom.
    /// Squares past the finest data (the sea far from a coast, a cell confirmed absent) draw from coarser cells for good, so `coarser` need not reach zero.
    fn sharpness(&mut self, app: &DeviceApp<NoGpu>, depth: u8, drawn: arena::Drawn, capped: bool) {
        // The camera to a pixel's move, a 2^-6 step of the zoom's octave and a 2^-8 radian turn: a view still to the eye is still here (the motion after a gesture settles over many frames of less).
        let c = app.map.cam;
        let px = |deg: f64| (deg * c.ppd).round() as i64;
        let cam = [px(c.lat()), px(c.lon()), (c.ppd.log2() * (1 << 6) as f64).round() as i64, (c.bearing() * (1 << 8) as f64).round() as i64].iter().fold(0u64, |h, x| (h ^ *x as u64).wrapping_mul(0x100_0000_01B3));
        if cam != self.moved.0 {
            self.moved = (cam, std::time::Instant::now());
            self.sharp_said = false;
        }
        if self.sharp_said || drawn.none > 0 || capped || app.map.depth_short > 0 || !app.map.converged() || app.map.withheld() > 0 {
            return;
        }
        self.sharp_said = true;
        let s = &self.stats;
        println!(
            "mahere: sharp {} ms after the view last moved: of the planes on screen {} from cells at the plan's depth {}, {} from coarser ones (at most {} depths), the pool {} cells, {} MiB ({} cells, {} MiB, holding planes not yet in a slot), {} of {} slots holding a plane",
            self.moved.1.elapsed().as_millis(),
            drawn.own,
            depth,
            drawn.coarser,
            drawn.most,
            s.pool.0,
            s.pool.1 >> 20,
            s.staged.0,
            s.staged.1 >> 20,
            self.slots.used(),
            self.lay.map_or(0, |l| l.slots)
        );
    }

    /// The compiled kernel for this frame's recording, at `kernels[0]`: the one of its key with this frame's params bound into it (valhall `Compiled::bind`: no compile), else compiled now and kept. The most recently used first; past `KERNELS` the least recently used goes (a frame's structure is its layers, one face or several or the fold, the ring and the overlay: a handful in a session).
    fn kernel(&mut self, rec: valhall::ssa::Recording) {
        let key = rec.key();
        match self.kernels.iter().position(|e| e.0 == key) {
            Some(j) => {
                let mut e = self.kernels.remove(j);
                e.1.bind(rec.params());
                self.kernels.insert(0, e);
                self.stats.bound += 1;
            }
            None => {
                let t = std::time::Instant::now();
                let k = rec.compile();
                self.stats.compile_us += t.elapsed().as_micros() as u64;
                self.stats.compiled += 1;
                self.kernels.truncate(KERNELS - 1);
                self.kernels.insert(0, (key, k));
            }
        }
    }

    /// The panel and the screen's marks (compass, pins, the GPS) as the overlay, a resident layer in each frame region: painted again only when what they show changed, and only the box that changed summed into the region's copy. The globe's loading ring is the kernel's own (`kernel::Ring`), so it is not here.
    /// The box round what it summed into this region's copy (empty when nothing).
    fn overlay(&mut self, app: &mut DeviceApp<NoGpu>, w: usize, h: usize, region: usize) -> PixelBox {
        use std::hash::{Hash, Hasher};
        // The route's line and the recorded track go with the marks: this map draws the lettering's glyphs, not its strokes (2026-11-28: "The route itself doesn't show"). As wide as the lettering draws them elsewhere (labels.rs: a third of its font).
        app.map.marks_lines = Some((app.panel.label_font_px() * 0.32).max(3.) * 0.5);
        let map = &app.map;
        let c = map.cam;
        let hash = |f: &dyn Fn(&mut std::collections::hash_map::DefaultHasher)| {
            let mut hs = std::collections::hash_map::DefaultHasher::new();
            f(&mut hs);
            hs.finish()
        };
        // What the marks show (`MapCore::overlay_marks`: the compass with its heading and zoom, the GPS, the pins), and what the panel shows (its rows, its readouts, the zoom and the contours' spacing); each painted again only when its own changed.
        // Anything placed on the ground (the fix, a pin, the route, the track) moves with the camera, so the marks are painted again as it moves.
        let pinned = map.gps.is_some() || [map.pin_a, map.pin_b, map.nav_to, map.found_at].iter().any(|p| p.is_some()) || map.route_points().is_some() || map.track.len() > 1;
        let marks_key = hash(&|hs| {
            // The bearing as the compass can show it (2^-8 radians turn its arrow's tip a tenth of a pixel): the two-finger solve moves it by less every frame, and each was a repaint.
            (w, h, (c.bearing() * (1u32 << 8) as f64).round() as i64, map.zoom_depth(), map.past_data(), map.layers().bits()).hash(hs);
            map.marks_lines.map(f32::to_bits).hash(hs);
            map.marks_state().hash(hs);
            if pinned {
                (c.lat().to_bits(), c.lon().to_bits(), c.ppd.to_bits()).hash(hs);
            }
        });
        let panel_key = hash(&|hs| {
            (w, h, app.panel.is_open(), map.layers().bits(), app.panel.ru().to_bits(), map.view_depth(), map.zoom_depth(), map.marks_state(), map.contour_major().map(f32::to_bits)).hash(hs);
            // The readout in the cap measures from the view's centre, so it follows the camera as the open pages do.
            if app.panel.is_open() || map.has_measure() {
                (c.lat().to_bits(), c.lon().to_bits(), c.ppd.to_bits(), c.bearing().to_bits()).hash(hs);
            }
        });
        let t0 = std::time::Instant::now();
        // A change goes into both regions' stale boxes: this region's copy is brought up to date now, the other's when its next frame comes.
        let mut changed: Vec<PixelBox> = Vec::new();
        // Its key moved, or the panel asked (`DeviceApp::panel_changed`: a font pack loaded, a press, a card's text; the key holds none of them).
        if self.panel_key != Some(panel_key) || std::mem::take(&mut app.panel_changed) {
            self.panel_key = Some(panel_key);
            app.paint_panel(w, h);
            self.stats.panel_own_us += app.panel_paint_us;
            let tb = std::time::Instant::now();
            // The boxes the panel drew in, as it names them (the circle's screen); else the box of its pixels that show, found.
            let boxes = match app.panel.painted() {
                Some(b) => b.to_vec(),
                None => {
                    let p = app.panel.pixels();
                    vec![if p.len() == w * h { arena::panel_box(p, w) } else { PixelBox::EMPTY }]
                }
            };
            self.stats.panel_box_us += tb.elapsed().as_micros() as u64;
            changed.append(&mut self.panel_boxes);
            changed.extend_from_slice(&boxes);
            self.panel_boxes = PixelBox::merged(boxes);
            self.stats.panels += 1;
        }
        let t1 = std::time::Instant::now();
        if self.marks_key != Some(marks_key) {
            self.marks_key = Some(marks_key);
            changed.push(app.map.overlay_marks(w, h, true, false).1);
            self.stats.marks += 1;
        }
        let t2 = std::time::Instant::now();
        let us = |a: std::time::Instant, b: std::time::Instant| (b - a).as_micros() as u64;
        self.stats.overlay_parts[0] += us(t0, t1);
        self.stats.overlay_parts[1] += us(t1, t2);
        if !changed.is_empty() {
            for s in &mut self.stale {
                s.extend_from_slice(&changed);
                *s = PixelBox::merged(std::mem::take(s));
            }
        }
        self.overlay_on = !(self.panel_boxes.is_empty() && app.map.marks_box().is_empty());
        let boxes = std::mem::take(&mut self.stale[region]);
        if boxes.is_empty() {
            return PixelBox::EMPTY;
        }
        let mut all = PixelBox::EMPTY;
        // The panel's pixels with the marks under them (premultiplied RGBA bytes), straight into the arena over the stale box alone. The marks are a screen's (both keys are new together after a layout, so the marks are drawn before any sum).
        let marks = app.map.marks_canvas();
        let panel = app.panel.pixels();
        let panel = (panel.len() == w * h).then_some(panel);
        let at = self.lay.unwrap().regions[region] + kernel::OVERLAY;
        // SAFETY: as `arena`: the region's overlay, a screen's words inside the block (`Layout::new`); the GPU reads this region only in the frame planned here, run after this returns.
        let out = unsafe { core::slice::from_raw_parts_mut(self.arena.add(at / 4), w * h) };
        for b in boxes {
            all = all.union(b);
            arena::overlay_sum(marks, panel, w, b, out);
            self.stats.overlays += 1;
            self.stats.summed += b.area() as u64;
        }
        self.stats.overlay_parts[2] += us(t2, std::time::Instant::now());
        all
    }
}

