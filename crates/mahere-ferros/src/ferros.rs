//! The ferros side of Mahere: the grants, the vault's secret, the GPS fix, and the touch server's contacts into the device app's two-finger solve, the rest going to fluor's ferros shell as its pointer.

use fluor::host::EventResponse;
use fluor::host::app::{Context, FluorApp, SafeArea};
use fluor::host::ferros::{Caps, Contact, FerrosShell, run_app_with};
use mahere_device::{DeviceApp, NoGpu};
use mahere_engine::GpsFix;
use std::sync::{Arc, Mutex};

/// The grant slots, in the spawn's order (slot 0 is the console): the display endpoint, the touch endpoint, this process's surface, the ira. The vault scope (`--store`) and the entropy follow, found by kete and ferros_rt by asking each grant; then `--use gps`, when the person grants it, and `--use udp`, the ip server (the network: the cells from the bucket behind the vault).
const DISPLAY: u64 = 1;
const TOUCH: u64 = 2;
const SURFACE: u64 = 3;
const IRA: u64 = 4;
const GPS: u64 = 7;
const UDP: u64 = 8;
/// The GPU service and Mahere's block of the layer arena, after the network: the map drawn on the GPU (`gpu.rs`). As a kist these are the kernel's to hand every kist, the slots after its eight wants (ferros_sys::gpu `kist_slots(8)`, ferros GPU-KISTS.md plan step 1, 2026-11-12); a development spawn gives them with `--use gpu --dma layers`.
const GPU: u64 = 9;
const LAYERS: u64 = 10;
/// A second surface (the kernel's third GPU slot for a kist; `--dma surface` after the layers in a development spawn): the mailbox's other buffer, so the GPU draws one frame while the display shows the last (`gpu.rs`).
const SURFACE2: u64 = 11;

type Shell = FerrosShell<App>;

/// The touch-device app, its map drawn on the GPU when the GPU's grants are there (`FluorApp::render_own`: the kernel's frame, the panel and the marks composed in it, shown as it is), else on the CPU raster as before.
/// A GPU map that fails (a block of the arena too small for the screen, the service refusing, the kernel faulting) is said on the console and let go, and the CPU raster draws from that frame on: the map is never left black (2026-11-12, the 8a: a 32 MiB block, the circle black).
pub struct App {
    pub inner: DeviceApp<NoGpu>,
    gpu: Option<crate::gpu::GpuMap>,
    /// The ticks that asked for a frame and all of them since the last line, and when that line was said (`tick`): what keeps a still map drawing, on the console every ten seconds while it does.
    ticks: [u64; 2],
    ticks_said: std::time::Instant,
    /// The heap's most in MiB at the last line (a still map says it again only when it moved).
    heap_said: usize,
    /// The device's app scale as last followed (preference 14), None before the first frame; and whether the panel was being pinched at the last tick (its end writes the scale back).
    scale_seen: Option<u8>,
    panel_pinching: bool,
    /// The device's theme as last followed (preference 5), None before the first frame.
    theme_seen: Option<u8>,
    /// Which halves of the frame outside the circle the system holds (the display's word, `on_safe_area`; both until it comes, the controls up): no place name there.
    held: (bool, bool),
}

/// A device theme as fluor's look, as ferros_fluor::look_of makes it (ferros 8c6f2b51; that crate's own path to fluor does not resolve from beside this tree, so its mapping is followed here, the table itself taken from ferros_theme): the words in its text colours, the controls in its button row, a field on its plane (black while typed in), and its ground, accent and ring.
fn look_of(t: &ferros_theme::Theme) -> fluor::theme::Look {
    use fluor::theme::{dark, fmt, from_gamma2, vsf};
    let ink = |gamma2: u32| dark(fmt(vsf(from_gamma2(gamma2 & 0x00FF_FFFF))));
    let [fill, held, light, shadow] = t.button;
    fluor::theme::Look {
        text: ink(t.text),
        label: ink(t.text2),
        field: ink(t.plane),
        field_hover: ink(t.plane),
        field_active: ink(0),
        light_edge: ink(light),
        shadow_edge: ink(shadow),
        selection: ink(held),
        button: ink(fill),
        button_hover: ink(held),
        button_active: ink(fill),
        button_held: ink(held),
        ground: ink(0),
        accent: ink(t.lit),
        ring: ink(t.ring),
    }
}

impl App {
    /// The panel and the corner marks laid out round the app's circle, as the view stands in it (`place_view`'s guess, then the display's word, `on_safe_area`): the orb at its top, the column, the footer and the bottom row inside it, the compass, heading and zoom below its edge (the owner, 2026-11-22: "shit overlaps like crazy").
    fn follow_safe(&mut self) {
        let v = mahere_engine::view();
        let (w, h) = (self.inner.w as f32, self.inner.h as f32);
        if !v.radius.is_finite() || w <= 0.0 {
            return;
        }
        let c = mahere_panel::SafeCircle { cx: w * 0.5 + v.dx as f32, cy: h * 0.5 + v.dy as f32, r: v.radius as f32, top: self.held.0, bottom: self.held.1 };
        self.inner.panel.set_safe(Some(c));
        // The controls hidden (full screen: the top no longer the system's): the map alone, the panel's circles and words gone with them.
        self.inner.panel.set_bare(!self.held.0);
        self.inner.panel_changed = true;
        // The circle's compass bead shows the bearing: the map's own corner marks are not drawn.
        self.inner.map.marks = false;
        // The marks below the circle's edge over their column (the compass's left edge, its barbs at their widest).
        self.inner.map.marks_top = c.top_at(mahere_engine::MapCore::marks_left(self.inner.w, self.inner.h));
        self.inner.map.mark_dirty();
    }
}

impl FluorApp for App {
    type UserEvent = ();
    fn title(&self) -> &str {
        self.inner.title()
    }
    fn init(&mut self, ctx: &mut Context) {
        self.inner.init(ctx)
    }
    fn on_resize(&mut self, width: u32, height: u32, ctx: &mut Context) {
        self.inner.on_resize(width, height, ctx);
        self.follow_safe();
    }
    fn on_event(&mut self, event: &fluor::event::Event, ctx: &mut Context) -> EventResponse {
        self.inner.on_event(event, ctx)
    }
    fn wake_at(&self) -> Option<std::time::Instant> {
        // A frame planned and not yet drawn (the GPU pipeline's last): one more draw, now, so it reaches the glass when the map comes to rest.
        if self.gpu.as_ref().is_some_and(|g| g.owes_frame()) {
            return Some(std::time::Instant::now());
        }
        // The still frame (anti-aliased) when the camera has rested: its time, or the map's own wake if sooner.
        let still = self.gpu.as_ref().and_then(|g| g.still_at());
        match (still, self.inner.wake_at()) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }
    fn tick(&mut self, ctx: &mut Context) -> bool {
        let mut more = self.inner.tick(ctx);
        // The still frame is due: one more frame, drawn at `STILL_SAMPLES`.
        if self.gpu.as_ref().and_then(|g| g.still_at()).is_some_and(|t| t <= std::time::Instant::now()) {
            more = true;
        }
        // The person's app scale, followed as every kist follows it: the panel, its buttons and the map's lettering laid out at 2^(s/64), from the first frame and at every change (a settings page, a pinch in the deck).
        let s = sys::pref(sys::PREF_SCALE);
        if self.scale_seen != Some(s) {
            self.scale_seen = Some(s);
            let ru = (2.0f32).powf(s as i8 as f32 / 64.0);
            println!("mahere: the app scale {}/64 of an octave: the panel at {ru:.3}", s as i8);
            self.inner.ui_ru = ru;
            self.inner.panel.set_ru(ru);
            more = true;
        }
        // The device's theme, followed as every kist follows it: fluor's look from its row, which the panel's words, ground and controls are drawn in (`mahere_panel`'s `hue`).
        let t = sys::pref(sys::PREF_THEME);
        if self.theme_seen != Some(t) {
            self.theme_seen = Some(t);
            // WHY the bound: the preference is the kernel's byte, and a newer kernel may name a theme this build's table does not have yet; the last row stands in, as ferros_sys::theme::current reads it.
            let row = &ferros_theme::THEMES[(t as usize).min(ferros_theme::THEMES.len() - 1)];
            fluor::theme::set_look(look_of(row));
            println!("mahere: the device theme {} ({})", t, row.name);
            self.inner.panel.invalidate();
            more = true;
        }
        // A pinch on the panel is the person's app scale (owner, 2026-11-20: "settings pages should modify that, same with apps"): at its end, the nearest 64th of an octave written for every kist.
        let pinching = self.inner.ui_pinch.is_some() && self.inner.pinch_on_panel;
        if self.panel_pinching && !pinching {
            // WHY the bound: the kernel takes only ±64 (an octave each way, its pref_valid); a pinch past it is written as the reach, the kernel's own range.
            let to = (self.inner.ui_ru.log2() * (1 << 6) as f32).round().clamp(-64.0, 64.0) as i8;
            if Some(to as u8) != self.scale_seen {
                if sys::set_scale(to) == 0 {
                    self.scale_seen = Some(to as u8);
                    let ru = (2.0f32).powf(to as f32 / 64.0);
                    self.inner.ui_ru = ru;
                    self.inner.panel.set_ru(ru);
                } else {
                    println!("mahere: the pinch's scale stays in Mahere: the kernel took no app scale from it");
                }
            }
        }
        self.panel_pinching = pinching;
        self.ticks[0] += more as u64;
        self.ticks[1] += 1;
        if self.ticks_said.elapsed().as_secs() >= 10 {
            let (held, most) = crate::heap::take();
            let pool: usize = self.inner.map.pool().map.values().map(|e| e.bytes()).sum();
            // The loading ring's cells as it reads them (owner 2026-12-22: "The loading circle stays black on ferros"): wanted, in, known empty, failing, on their way, and the state the panel was given.
            let l = self.inner.map.loading();
            let heap = format!("the heap {} MiB held, {} at most since the last line; the pool's cells {} MiB; the loading ring: {} cells wanted, {} in, {} empty, {} failing, {} on their way, {} withheld by the budget, {:?}", held >> 20, most >> 20, pool >> 20, l.wanted, l.done, l.empty, l.failing, l.pending, l.withheld, self.inner.panel.loading());
            if self.ticks[0] > 0 {
                let (m, d) = (self.inner.map.tick_why, self.inner.tick_why);
                println!("mahere: {} of {} ticks asked for a frame in {} s (cells arrived {}, the map dirty {}, a route {}, the wants said again {}; a search {}, the panel {}, the lettering {}); {heap}", self.ticks[0], self.ticks[1], self.ticks_said.elapsed().as_secs(), m[0], m[1], m[2], m[3], d[0], d[1], d[2]);
            } else if most >> 20 != self.heap_said || l.pending + l.failing > 0 {
                println!("mahere: {heap}");
            }
            self.heap_said = most >> 20;
            self.ticks = [0; 2];
            self.inner.map.tick_why = [0; 4];
            self.inner.tick_why = [0; 3];
            self.ticks_said = std::time::Instant::now();
        }
        more
    }
    fn wants_keyboard(&mut self) -> Option<bool> {
        self.inner.wants_keyboard()
    }
    /// The display's word on the circle (ferros WINDOWS.md "Drawn under the controls"): the map's view centred in it, its radius the circle's, so the earth sits where the controls leave room whatever the board (`place_view` guessed it the same way until this came).
    fn on_safe_area(&mut self, area: SafeArea) {
        let (w, h) = (self.inner.w as f64, self.inner.h as f64);
        let (cx, cy, radius) = (area.cx as f64, area.cy as f64, area.r as f64);
        self.held = (area.top, area.bottom);
        let moved = mahere_engine::set_view(mahere_engine::View { dx: cx - w * 0.5, dy: cy - h * 0.5, radius });
        println!("mahere: the display's safe area: centre ({cx}, {cy}), radius {radius}{}", if moved { "; the view moved to it" } else { ", where the view already was" });
        self.follow_safe();
    }
    fn render(&mut self, target: &mut [u32], ctx: &mut Context) {
        self.inner.render(target, ctx)
    }
    fn render_own(&mut self, ctx: &mut Context) -> bool {
        let Some(g) = self.gpu.as_mut() else { return false };
        let (w, h) = (ctx.viewport.width_px as usize, ctx.viewport.height_px as usize);
        match g.draw(&mut self.inner, w, h) {
            Ok(()) => true,
            Err(e) => {
                // This frame and every one after on the CPU raster (fluor draws the scratch when this answers false, and the whole frame, the app saying no smaller damage).
                println!("mahere: the GPU map stopped: {e}; the map draws on the CPU from now on");
                self.gpu = None;
                // The planes that lived only in the GPU's slots are read again for the CPU raster, under its budget.
                self.inner.map.drop_released();
                self.inner.map.set_pool_budget(POOL_BUDGET);
                false
            }
        }
    }
    fn own_frame(&self) -> Option<&[u32]> {
        self.gpu.as_ref().and_then(|g| g.frame())
    }
    fn own_surface(&self) -> Option<u64> {
        self.gpu.as_ref().and_then(|g| g.own_surface())
    }
    /// What the GPU's draw changed on the glass: the whole frame for a map drawn, the overlay's box for a fold, nothing for a still frame's strip before its last (fluor's ferros host then shows nothing: each show was a compose of the whole window, which held the GPU the next strip waited on, ferros 2026-12-22).
    fn own_changed(&self) -> Option<fluor::canvas::PixelRect> {
        self.gpu.as_ref().and_then(|g| g.changed()).map(|b| fluor::canvas::PixelRect::new(b.x0, b.y0, b.x1, b.y1))
    }
    fn opaque(&self) -> bool {
        self.gpu.is_some()
    }
    fn own_baked(&self) -> bool {
        self.gpu.as_ref().is_some_and(|g| g.baked())
    }
    fn cursor_for(&self, x: fluor::coord::Coord, y: fluor::coord::Coord, ctx: &Context) -> fluor::event::CursorIcon {
        self.inner.cursor_for(x, y, ctx)
    }
}

/// The most the decoded cells may hold on the CPU path, 192 MiB (the heap has no ceiling of its own since 2026-11-23, the owner's "no fixed ceilings anywhere": the device's memory is the limit, and this budget keeps the cells to their share of it): a full screen on the Pro's panel wants 130 to 290 cells of about 2 MiB each (the terrain packed for the CPU raster 1 MiB, seven vector planes 128 KiB each), measured on the desktop 2026-11-11 (mahere-device example `ferros_mem`: the globe 134 cells and 252 MiB, a city 283 cells and 592 MiB). Past it the finest cells farthest from the view's centre wait, drawn from their parents (residency `set_budget`): 100 cells at the globe, 89 at the city. The rest of the heap is the rest of the app, and at the globe it is most of it: the frames (46 MiB), the glyph atlas (32 MiB, 64 while a layout copies it), font packs (60 to 100 MiB with five Han faces and their vault writes), names, the lettering, cells in flight, the thread stacks; 600 MiB in all at the globe on the desktop with this budget (750 at its peak), 340 at the city (385). A GPU host takes the planes off the CPU, and then they count for nothing here.
const POOL_BUDGET: usize = (1 << 27) + (1 << 26);
/// The decoded cells' most when the GPU draws the map, 256 MiB: a cell's planes leave the CPU once written into its GPU slot (arena.rs `Slots`; the owner on the 8a, 2026-11-13: "it's almost fuzzy now"), so the pool holds the cells on their way in (about 2 MiB each: the terrain packed with its normals, the vector planes) and, for every cell, its metadata and its elevation (256 KiB: the plan's elevation range and the readouts), and the GPU's 488 slots of 1 MiB at 1080 x 2400 are the cells' cache. Before, the planes stayed on the CPU too: at 192 MiB the pool held 101 cells and the map drew from coarse stand-ins, at 384 MiB 211 cells with the arc at 674 MiB of its 692 MiB ceiling.
/// Doubled from 128 MiB on the owner's word (2026-12-22: "I'd go for more memory. the fps is quite slow when it's high rez"): komodo's 0.7.42 line had the pool at 126 of its 128 MiB, 108 of the view's cells withheld by it, and all 445 GPU slots full.
const GPU_POOL_BUDGET: usize = 1 << 28;

/// The bottom of the camera cutout in panel rows, husky's then akita's: ferros_sys `CUTOUT_BOTTOM` and `CUTOUT_BOTTOM_AKITA`, measured on the glass (2026-11-08), copied as `sys` is because ferros_sys is not a published crate.
const CUTOUT_BOTTOM: f64 = 118.5610;
const CUTOUT_BOTTOM_AKITA: f64 = 101.8303;

/// The map's view in the circle an app lives in (owner, 2026-11-12, on the Pro: "the earth isn't centered in the app circle"): the circle is tangent to the bottom of the camera cutout and the bottom of the screen (ferros WINDOWS.md), while this app's frame is the whole panel, so its centre is half the cutout's height below the frame's middle.
/// The display tells the window that circle, its safe area (`FluorApp::on_safe_area`, ferros WINDOWS.md "Drawn under the controls", 2026-11-12: the frame reaches the glass's edge, the system's controls in front of its corners), and the view follows it (`App::on_safe_area`). That comes once the window has shown, so the first frame would sit at the frame's middle and jump: the circle is computed here first the same way the display does (ferros_sys `active_circle`: the panel's size from op 5, the board from the kernel's facts), which is also all a display from before the safe area gives.
fn place_view() {
    let mut r = [0u8; 16];
    if sys::call(DISPLAY, &[5], &mut r) < 4 {
        println!("mahere: the display did not say its size; the view stays at the frame's middle");
        return;
    }
    let (w, h) = (u16::from_le_bytes([r[0], r[1]]) as f64, u16::from_le_bytes([r[2], r[3]]) as f64);
    let board = sys::board();
    let cut = if board == 2 { CUTOUT_BOTTOM_AKITA } else { CUTOUT_BOTTOM };
    let radius = (h - cut) * 0.5;
    let (cx, cy) = (w * 0.5, cut + radius);
    mahere_engine::set_view(mahere_engine::View { dx: cx - w * 0.5, dy: cy - h * 0.5, radius });
    println!("mahere: the view in the app's circle on the {w} x {h} panel (board {board}): centre ({cx}, {cy}), radius {radius}");
}

/// The kernel, as this process reaches it (ferros KERNEL.md, the process ABI): the call, the ira key, the grants page. Inlined as fluor's and kete's are: ferros_sys is no_std and not a published crate.
pub(crate) mod sys {
    use core::arch::asm;

    pub const ERR: u64 = u64::MAX;
    const CALL: u64 = 1;
    const IRA: u64 = 23;

    #[inline(always)]
    fn svc(n: u64, a0: u64, a1: u64, a2: u64, a3: u64, a4: u64) -> u64 {
        let r: u64;
        unsafe { asm!("svc #0", inlateout("x0") a0 => r, in("x1") a1, in("x2") a2, in("x3") a3, in("x4") a4, in("x8") n, options(nostack)) };
        r
    }

    /// The arc base (x28, the kernel's, never written by compiled code on this target).
    #[inline(always)]
    fn arc_base() -> u64 {
        let b: u64;
        unsafe { asm!("mov {}, x28", out(reg) b, options(nomem, nostack, preserves_flags)) };
        b
    }

    /// The generic timer's count (EL0 may read it) and its ticks a second: the clock the touch driver stamps its reports by (fluor `Contact::at`).
    pub fn now() -> u64 {
        let t: u64;
        unsafe { asm!("isb", "mrs {}, cntvct_el0", out(reg) t, options(nomem, nostack, preserves_flags)) };
        t
    }

    pub fn freq() -> u64 {
        let f: u64;
        unsafe { asm!("mrs {}, cntfrq_el0", out(reg) f, options(nomem, nostack, preserves_flags)) };
        f
    }

    /// A device preference as this process's copy holds it now: the kernel keeps the first block of them at arc offset G#FC0, a byte each (ferros_sys `pref`), and every app sees a change on its next frame.
    pub fn pref(index: u64) -> u8 {
        // SAFETY: the preferences page is mapped in every process's arc for its life; index is one of the kernel's preference numbers (under 32), inside the block.
        unsafe { core::ptr::read_volatile((arc_base() + 0xFC0 + index) as *const u8) }
    }

    /// The person's app scale written (SYS_SET_PREF, 11) with the display grant, which the kernel takes for preference 14 alone (ferros 1ace323c): what a pinch on the panel ends at, for every kist. 0 when kept.
    pub fn set_scale(s: i8) -> u64 {
        svc(11, cap(super::DISPLAY), PREF_SCALE, s as u8 as u64, 0, 0)
    }

    /// Preference 5, the device's theme: a row of ferros_theme's table.
    pub const PREF_THEME: u64 = 5;

    /// Preference 14, the app scale every kist follows (ferros, owner 2026-11-20: "if the user sets the RU high, they want all their kists to render that"): a signed byte of 64ths of an octave, the factor 2^(s/64).
    pub const PREF_SCALE: u64 = 14;

    #[inline(always)]
    fn off<T: ?Sized>(p: *const T) -> u64 {
        (p as *const u8 as u64).wrapping_sub(arc_base())
    }

    /// The grants page is arc offset 0: the handle table in its first 512 bytes, the u32 count at G#200, the 32-byte tokens after it (ferros SANDBOX.md, "Handles").
    pub fn grant_count() -> u64 {
        unsafe { ((arc_base() + 0x200) as *const u32).read_volatile() as u64 }
    }

    fn cap(slot: u64) -> u64 {
        0x204 + 32 * slot
    }

    pub fn call(slot: u64, msg: &[u8], reply: &mut [u8]) -> u64 {
        svc(CALL, cap(slot), off(msg.as_ptr()), msg.len() as u64, off(reply.as_mut_ptr()), reply.len() as u64)
    }

    /// The spawn input from byte `start` into `buf`; how many bytes came (0 at its end).
    pub fn input(start: u64, buf: &mut [u8]) -> u64 {
        svc(8, start, off(buf.as_mut_ptr()), buf.len() as u64, 0, 0)
    }

    /// A DMA region's base as this process sees it (the kernel's SYS_DMA, 7): 0 or ERR without one.
    pub fn dma(slot: u64) -> u64 {
        svc(7, cap(slot), 0, 0, 0, 0)
    }

    /// A DMA region's size (SYS_DMA with x1 = 1, ferros since 2026-11-11), or None from a kernel before, which answers its base (past `most`).
    pub fn dma_size(slot: u64, most: u64) -> Option<u64> {
        let n = svc(7, cap(slot), 1, 0, 0, 0);
        (n != ERR && n <= most).then_some(n)
    }

    /// Ask the kernel to grow this process's GPU block (the grant at `slot`) to 2^`log` bytes in place, its base and contents kept (SYS_DMA with x1 = 2, ferros since 2026-11-13, ferros_sys `gpu_block_ask`): its size after, or None (more than the frame pool can give or past the kernel's ceiling, said on its console; or a kernel from before, which answers the base, past `most`).
    pub fn gpu_block_ask(slot: u64, log: u32, most: u64) -> Option<u64> {
        let n = svc(7, cap(slot), 2, log as u64, 0, 0);
        (n != ERR && n <= most).then_some(n)
    }

    /// The board (the kernel's SYS_FACTS, 12, fact 84: 1 husky, 2 akita), read as ferros_sys `akita` reads it: no capability, and the facts cost an I2C read of the battery gauge, so once.
    pub fn board() -> u64 {
        let mut b = [0u8; 85 * 8];
        svc(12, off(b.as_mut_ptr()), b.len() as u64, 0, 0, 0);
        u64::from_le_bytes(b[84 * 8..85 * 8].try_into().unwrap())
    }

    /// A 32-byte key for `domain` rooted in the device's ira (ferros_sys `ira_key`): the same on every boot, never the ira itself; None without an Ira grant or an ira this boot.
    pub fn ira_key(slot: u64, domain: &str) -> Option<[u8; 32]> {
        let mut out = [0u8; 32];
        let r = svc(IRA, cap(slot), off(domain.as_ptr()), domain.len() as u64, off(out.as_mut_ptr()), 0);
        (r == 32).then_some(out)
    }
}

pub fn run() {
    std::panic::set_hook(Box::new(|info| {
        let at = info.location().map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column())).unwrap_or_default();
        println!("mahere: PANIC at {at}: {info}");
    }));
    println!("mahere: {} on ferros, {} grants", env!("CARGO_PKG_VERSION"), sys::grant_count());
    // The vault: this process's scope of the kernel's, kete's secret for it the device's ira key for Mahere (nothing kept beside it: there is no beside).
    let store = match sys::ira_key(IRA, "mahere vault") {
        Some(secret) => match mahere_store::open_with_secret(secret) {
            Ok(s) => Some(s),
            Err(e) => {
                println!("mahere: {e}; the map runs without its vault (no session, settings, areas, or cells kept)");
                None
            }
        },
        None => {
            println!("mahere: no ira key at slot {IRA} (spawn with --ira); the map runs without its vault");
            None
        }
    };
    // The network before the app opens its cell stores: with it the cells come from the vault, then the bucket over plain HTTP, kept in the vault as they come (as on every other platform); without it from the vault alone.
    if sys::grant_count() > UDP {
        match crate::net::IpNet::open(UDP) {
            Ok(net) => {
                mahere_engine::plain_http::set_dial(Arc::new(net));
                println!("mahere: the network at slot {UDP}; cells from {} behind the vault", mahere_engine::residency::DEFAULT_CELLS_URL);
            }
            Err(e) => println!("mahere: no network: {e}; cells from the vault alone"),
        }
    } else {
        println!("mahere: no network grant (slot {UDP}); cells from the vault alone");
    }
    // The size comes from the shell at once (`on_resize` as it is made): the panel's, the frame being the whole panel; the view's centre, the app circle's, before any frame.
    place_view();
    let mut inner: DeviceApp<NoGpu> = DeviceApp::open(0, 0, store, None);
    inner.clock = timer_seconds;
    inner.map.set_pool_budget(POOL_BUDGET);
    // The development spawn's input byte: bits 0 and 1 the bench (below), bit 2 full screen; bit 3 (8) takes 32 MiB of the GPU's block whatever it is (one frame region at the 8a's or the Pro's screen, the frames not pipelined), bit 4 (16) 16 MiB (no frame region fits: the CPU raster draws), for proving on the device what a small block does.
    let mut first = [0u8; 1];
    let byte = if sys::input(0, &mut first) == 1 { first[0] } else { 0 };
    let most = if byte & 16 != 0 { 16 << 20 } else if byte & 8 != 0 { 32 << 20 } else { usize::MAX };
    if most != usize::MAX {
        println!("mahere: the GPU's block taken as {} MiB at most (the spawn's input byte)", most >> 20);
    }
    // The GPU map letters the map from the labeller as the CPU raster does (`letters.rs`).
    let mut app = App { inner, gpu: crate::gpu::GpuMap::open(GPU, LAYERS, SURFACE, SURFACE2, most), ticks: [0; 2], ticks_said: std::time::Instant::now(), heap_said: 0, scale_seen: None, panel_pinching: false, theme_seen: None, held: (true, true) };
    // The GPU map's cells hold their planes in its slots, the CPU only those on their way in (`GPU_POOL_BUDGET`).
    if app.gpu.is_some() {
        app.inner.map.set_pool_budget(GPU_POOL_BUDGET);
    }
    let fixes: Arc<Mutex<Option<GpsFix>>> = Arc::new(Mutex::new(None));
    if sys::grant_count() > GPS {
        let fixes = fixes.clone();
        std::thread::Builder::new().name("mahere-gps".into()).spawn(move || gps(fixes)).expect("gps thread");
    } else {
        println!("mahere: no gps grant; the map does not know where the device is");
    }
    let mut touch = Touch { fingers: Vec::with_capacity(16) };
    let caps = Caps { display: DISPLAY, touch: TOUCH, surface: SURFACE };
    // The bench, two fingers that pan and pinch the map on their own, a frame a pass (`bench_fingers`), for measuring frames while the map moves with nobody at the panel; 1 where the view is, 2 zoomed in to a town's scale (2^12 pixels a degree) first.
    // Bit 2 (4) with either: the window full screen first (the display's op 43, the person's own toggle on the quick row), the glass's circle and bars gone, for measuring the display's publish without them.
    let (mode, full) = (byte & 3, byte & 4 != 0);
    let bench = mode == 1 || mode == 2;
    if bench {
        println!("mahere: bench: two fingers pan and pinch the map every frame{}", if mode == 2 { ", zoomed in to a town's scale first" } else { "" });
    }
    let mut pass = 0u64;
    let r = run_app_with(app, caps, 1.0, None, move |shell: &mut Shell, contacts: &[Contact]| {
        let fix = fixes.lock().unwrap().take();
        if let Some(f) = fix {
            shell.app().inner.on_gps(f);
            shell.request_redraw();
        }
        for c in contacts {
            touch.contact(shell, c);
        }
        if bench {
            let app = &mut shell.app().inner;
            if pass == 1 && full {
                let mut r = [0u8; 4];
                sys::call(DISPLAY, &[43], &mut r);
                println!("mahere: bench: full screen {}", if r[0] == 0 { "toggled" } else { "refused (no app in front)" });
            }
            if pass == 0 && mode == 2 {
                let c = app.map.cam;
                app.map.cam = mahere_engine::Camera::new(c.lat(), c.lon(), (1u32 << 12) as f64, c.bearing());
                app.map.camera_moved(app.w, app.h);
            }
            let (w, h) = (app.w as f64, app.h as f64);
            for c in bench_fingers(pass, w, h) {
                touch.contact(shell, &c);
            }
            pass += 1;
        }
    });
    match r {
        Ok(()) => println!("mahere: closed"),
        Err(e) => println!("mahere: {e}"),
    }
}

/// The bench's two fingers at pass `k`: down at the first, then moving every pass along a closed path (a period of 2^9 passes, about four seconds at 120 frames a second) that pans the map across a quarter of the screen and pinches it between half and one and a half times its scale, as a hand would; up never.
fn bench_fingers(k: u64, w: f64, h: f64) -> Vec<Contact> {
    let t = (k % (1 << 9)) as f64 / (1 << 9) as f64 * core::f64::consts::TAU;
    let (cx, cy) = (w * (0.5 + 0.125 * t.sin()), h * (0.5 + 0.125 * (2.0 * t).sin()));
    let r = w * (0.25 + 0.125 * t.cos());
    let at = |id: u8, phase: u8, x: f64, y: f64| Contact { id, phase, x: x as u16, y: y as u16, at: sys::now() };
    let phase = if k == 0 { 0 } else { 1 };
    vec![at(40, phase, cx - r, cy), at(41, phase, cx + r, cy)]
}

/// The `gps` endpoint's fix, once a second: op 0 FIX, 33 bytes (ferros payloads/gps): valid, the fix count, its age, latitude and longitude in 2⁻²³ degrees, altitude (m), error (m), speed and track. A new fix (its count moved on) goes to the frame loop. The altitude goes nowhere: its datum (ellipsoid or sea level) is the chip's and not yet known.
fn gps(fixes: Arc<Mutex<Option<GpsFix>>>) {
    let mut last = 0u32;
    let mut r = [0u8; 33];
    loop {
        let n = sys::call(GPS, &[0], &mut r);
        if n == sys::ERR {
            println!("mahere: the gps endpoint refused the call; no more fixes");
            return;
        }
        let w = |k: usize| [r[k], r[k + 1], r[k + 2], r[k + 3]];
        let count = u32::from_le_bytes(w(1));
        if n >= 33 && r[0] == 1 && count != last {
            last = count;
            let deg = |v: i32| v as f64 / (1u64 << 23) as f64;
            let fix = GpsFix { lat: deg(i32::from_le_bytes(w(9))), lon: deg(i32::from_le_bytes(w(13))), accuracy_m: u32::from_le_bytes(w(21)) as f32, height_m: None, v_accuracy_m: None };
            *fixes.lock().unwrap() = Some(fix);
        }
        std::thread::sleep(std::time::Duration::from_secs(1));
    }
}

/// What a touch event is to the two-finger solve, in Android's MotionEvent terms (mahere-android's `nativeOnTouch` is the other caller of the same app methods).
#[derive(Clone, Copy, PartialEq)]
enum Action {
    Down,
    PointerDown,
    Move,
    PointerUp,
    Up,
}

/// The app's clock on ferros: the generic timer in seconds, the one the touch reports are stamped by.
fn timer_seconds() -> f64 {
    sys::now() as f64 / sys::freq() as f64
}

/// The fingers down, in the order they came: the first two are the solve's.
struct Touch {
    fingers: Vec<(u8, f64, f64)>,
}

impl Touch {
    /// One contact record (phase 0 enter, 1 move, 2 leave; frame pixels) as the Android shell's touch: two fingers to the solve (or, with the panel open, to the interface's size or the lettering's), one finger to fluor's shell as the pointer.
    fn contact(&mut self, shell: &mut Shell, c: &Contact) {
        let (x, y) = (c.x as f64, c.y as f64);
        let before = self.fingers.len();
        let (action, count) = match c.phase {
            0 => {
                self.fingers.retain(|f| f.0 != c.id);
                self.fingers.push((c.id, x, y));
                (if self.fingers.len() == 1 { Action::Down } else { Action::PointerDown }, self.fingers.len())
            }
            1 => {
                let Some(f) = self.fingers.iter_mut().find(|f| f.0 == c.id) else { return };
                (f.1, f.2) = (x, y);
                (Action::Move, before)
            }
            _ => {
                let Some(k) = self.fingers.iter().position(|f| f.0 == c.id) else { return };
                self.fingers[k] = (c.id, x, y);
                (if before >= 2 { Action::PointerUp } else { Action::Up }, before)
            }
        };
        let (x0, y0) = (self.fingers[0].1, self.fingers[0].2);
        let (x1, y1) = if count >= 2 { (self.fingers[1].1, self.fingers[1].2) } else { (x0, y0) };
        if c.phase == 2 {
            self.fingers.retain(|f| f.0 != c.id);
        }
        let app = &mut shell.app().inner;
        // The report's own time, on the timer the app's clock reads (`timer_seconds`): what a finger's speed at its lift is taken by.
        app.touch_at = Some(c.at as f64 / sys::freq() as f64);
        if action == Action::Down {
            app.first_down = (x0, y0);
        }
        // Two fingers (owner 2026-11-27: "pinch/zoom on the UI should scale the UI, pinch/zoom on the map should orient the map. First finger down calls the surface."): as the second lands, where the first came down decides for the whole gesture, the panel open or not: Mahere's own surface (the open pages, the orb, the beads, the readout) scales the interface, the map moves the map.
        if count >= 2 && action != Action::PointerUp {
            if app.ui_pinch.is_none() && app.two.is_none() {
                app.pinch_on_panel = app.panel.covers(app.first_down.0 as f32, app.first_down.1 as f32);
            }
            app.pinched = true;
            // A second finger means a gesture, never a tap: the last finger's lift sets no route's end (2026-11-27, the owner: "navigation endpoint sometimes triggers even tho two fingers are down").
            app.had_two = true;
            if app.pinch_on_panel {
                app.ui_pinch(x0, y0, x1, y1);
            } else if app.two.is_none() {
                app.two_begin(x0, y0, x1, y1);
            } else if action == Action::Move {
                app.two_update(x0, y0, x1, y1);
            }
            shell.request_redraw();
            return;
        }
        // A finger of a pinch lifted: the gesture ends, the interface's scale kept.
        if app.ui_pinch.take().is_some() {
            app.save_settings();
            return;
        }
        if count >= 2 {
            // One finger left of two: the map keeps what it had over that finger's own motion (`two_lift`); more left, the solve begins again from the first two.
            match self.fingers[..] {
                [(_, x, y)] => app.two_lift(x, y),
                _ => app.two_end(),
            }
            shell.request_redraw();
            return;
        }
        if app.two.is_some() {
            // The last finger of a pinch lifted or moved: the gesture closes first.
            app.two_end();
        }
        pointer(shell, action, x0, y0, c.at);
    }
}

/// One finger to fluor's shell as its pointer: pressed, moved, released.
fn pointer(shell: &mut Shell, action: Action, x: f64, y: f64, at: u64) {
    let phase = match action {
        Action::Down => 0,
        Action::Move => 1,
        Action::Up => 2,
        // Only one finger reaches the pointer: a second finger's coming and going is the solve's.
        Action::PointerDown | Action::PointerUp => unreachable!("a two-finger action at the pointer"),
    };
    shell.on_contacts(&[Contact { id: 0, phase, x: x as u16, y: y as u16, at }]);
}
