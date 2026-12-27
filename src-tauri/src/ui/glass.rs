//! The glass controller: one per window, on the UI thread. A page's
//! GlassSurface (ui/glass.slint) reports where it is; this works out the
//! surface in device pixels exactly as the renderer will round it, asks the
//! backdrop thread for its plate (src/backdrop.rs), and hands the plate to
//! the page when it comes back. It renders again when the window moves, a
//! surface changes size, the liquid amount, the tier or the scale changes,
//! and it frees the plates when the window hides.
//!
//! The page's own tone (Theme.dark) is set here and nowhere else: each
//! plate says which tone it was made in, and the words turn in the same
//! turn of the UI thread as the plates, so in the same frame.
//!
//! A page's constructor calls `attach` once; after that the page only has
//! to wrap a surface in GlassSurface.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use aeval_glass::{Backdrop, Kind, Spec, Tone};
use slint::{ComponentHandle, Image, Model, ModelRc, Rgba8Pixel, SharedPixelBuffer, VecModel};

use super::{Glass, GlassPlate, Theme};
use crate::backdrop::{self, Rendered, Source, Surface};
use crate::shell::platform;
use crate::shell::sys::Contrast;

/// Plates a window can hold: GlassSurface's `slot` is 0..SLOTS.
pub const SLOTS: usize = 8;

/// The margin a shaped plate keeps for its soft shadow, in logical pixels,
/// where the window has that much room round the surface.
const BLEED: f32 = 24.0;

/// The most pixels a plate may have. A reading window made as large as a
/// 4K screen would be a 33 MB grab, a 33 MB plate and some 85 ms of work
/// on every look; past this a surface gets no plate and shows its paper
/// (ui/glass.slint), which costs nothing. A window maximised on a 1080p
/// screen is still under it.
const MOST_PIXELS: i64 = 2_500_000;

/// A surface as its page reported it, in logical pixels of the window.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Told {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
    thick: bool,
}

/// A plate on the page, kept for the hit test: only layered windows need it.
struct Held {
    spec: Spec,
    buf: SharedPixelBuffer<Rgba8Pixel>,
}

struct WinGlass {
    hwnd: isize,
    model: Rc<VecModel<GlassPlate>>,
    told: RefCell<[Option<Told>; SLOTS]>,
    /// The same surfaces in device pixels, as last worked out.
    surfaces: RefCell<Vec<Surface>>,
    held: RefCell<[Option<Held>; SLOTS]>,
    /// The buffer each slot shows, and the one it showed before that. When
    /// a newer plate lands the older of the two is on no page any more and
    /// goes back to the thread to be written again (backdrop::give_back).
    bufs: RefCell<[Shown; SLOTS]>,
    shown: Cell<bool>,
    /// An agent card: once it has settled, what is behind it is looked at
    /// less often (backdrop::set_surfaces).
    card: Cell<bool>,
    /// The tone of the plates the page shows, and of its words.
    tone: Cell<Tone>,
    /// Puts the page's words in a tone.
    set_tone: Box<dyn Fn(Tone)>,
    /// Turns the page's 120 ms crossfade off (shots) or back on.
    set_instant: Box<dyn Fn(bool)>,
    /// Hands the page the contrast theme's colours, or None for its own.
    set_contrast: Box<dyn Fn(Option<Contrast>)>,
}

type Buf = SharedPixelBuffer<Rgba8Pixel>;

/// A slot's current plate buffer and the one before it.
type Shown = (Option<Buf>, Option<Buf>);

/// A new plate is up in a slot: remembers its buffer, and returns the one
/// that is now two plates old. The page drew the plate between them for at
/// least a frame, so nothing holds that one any more.
fn turn(slot: &mut Shown, new: Buf) -> Option<Buf> {
    let old = slot.1.take();
    slot.1 = slot.0.replace(new);
    old
}

/// The pretend screen of the shot harness.
struct Shot {
    backdrop: Backdrop,
    origins: HashMap<isize, (i32, i32)>,
    /// A pretend contrast theme (`shot_contrast`).
    contrast: Option<Contrast>,
}

/// The contrast theme the pages are drawn in now: Windows' own while high
/// contrast is on, or the one a shot pretends.
fn contrast_now() -> Option<Contrast> {
    let shot = SHOT.with(|s| {
        s.try_borrow()
            .ok()
            .and_then(|s| s.as_ref().map(|s| s.contrast))
    });
    match shot {
        Some(pretend) => pretend,
        None => backdrop::contrast(),
    }
}

fn colour(c: [u8; 3]) -> slint::Color {
    slint::Color::from_rgb_u8(c[0], c[1], c[2])
}

thread_local! {
    static WINS: RefCell<HashMap<isize, Rc<WinGlass>>> = RefCell::new(HashMap::new());
    static SHOT: RefCell<Option<Shot>> = const { RefCell::new(None) };
    /// The tone the last window turned to, which a new one starts in: what
    /// is behind it is most likely the same desktop, and it would otherwise
    /// open as a sheet of light paper for the moment before its first plate.
    static LAST_TONE: Cell<Option<Tone>> = const { Cell::new(None) };
}

fn win(hwnd: isize) -> Option<Rc<WinGlass>> {
    WINS.with(|w| w.try_borrow().ok()?.get(&hwnd).cloned())
}

fn all() -> Vec<Rc<WinGlass>> {
    WINS.with(|w| {
        w.try_borrow()
            .map(|w| w.values().cloned().collect())
            .unwrap_or_default()
    })
}

/// The tone a new window opens in: the last one any window had, else the
/// one Windows' own theme suggests. Paper (no live glass) is light.
fn first_tone() -> Tone {
    if cfg!(test) || backdrop::tier() != "live" {
        return Tone::Light;
    }
    LAST_TONE.with(Cell::get).unwrap_or_else(|| {
        if crate::shell::sys::dark_mode() {
            Tone::Dark
        } else {
            Tone::Light
        }
    })
}

fn shooting() -> bool {
    SHOT.with(|s| s.borrow().is_some())
}

/// Connects a new window's Glass global to the controller. A page's
/// constructor calls it once, right after `ui::create`.
pub fn attach<T: ComponentHandle + 'static>(ui: &T, hwnd: isize)
where
    for<'a> Glass<'a>: slint::Global<'a, T>,
    for<'a> Theme<'a>: slint::Global<'a, T>,
{
    let model = Rc::new(VecModel::from(vec![GlassPlate::default(); SLOTS]));
    let g = ui.global::<Glass>();
    g.set_plates(ModelRc::from(model.clone()));
    g.set_instant(shooting());
    g.on_report(move |slot, x, y, w, h, radius, thick, on| {
        let told = (on && w > 0.0 && h > 0.0).then_some(Told {
            x,
            y,
            w,
            h,
            radius,
            thick,
        });
        report(hwnd, slot, told);
    });
    let weak = ui.as_weak();
    let set_instant = Box::new(move |on: bool| {
        if let Some(ui) = weak.upgrade() {
            ui.global::<Glass>().set_instant(on);
        }
    });
    let weak = ui.as_weak();
    let set_contrast = Box::new(move |c: Option<Contrast>| {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let g = ui.global::<Glass>();
        if let Some(c) = c {
            g.set_hc_base(colour(c.window));
            g.set_hc_text(colour(c.text));
        }
        g.set_high_contrast(c.is_some());
    });
    set_contrast(contrast_now());
    let weak = ui.as_weak();
    let set_tone = Box::new(move |tone: Tone| {
        if let Some(ui) = weak.upgrade() {
            ui.global::<Theme>().set_dark(tone == Tone::Dark);
        }
    });
    let tone = first_tone();
    set_tone(tone);
    let w = Rc::new(WinGlass {
        hwnd,
        model,
        tone: Cell::new(tone),
        set_tone,
        told: RefCell::new([None; SLOTS]),
        surfaces: RefCell::new(Vec::new()),
        held: RefCell::new(std::array::from_fn(|_| None)),
        bufs: RefCell::new(std::array::from_fn(|_| (None, None))),
        shown: Cell::new(platform::is_visible(hwnd)),
        card: Cell::new(false),
        set_instant,
        set_contrast,
    });
    WINS.with(|m| m.borrow_mut().insert(hwnd, w));
}

/// Says a window is an agent card, right after `attach`.
pub fn is_card(hwnd: isize) {
    if let Some(w) = win(hwnd) {
        w.card.set(true);
    }
}

/// A GlassSurface said where it is, or that it is not shown (None).
fn report(hwnd: isize, slot: i32, told: Option<Told>) {
    let Some(w) = win(hwnd) else {
        return;
    };
    let Ok(slot) = usize::try_from(slot) else {
        return;
    };
    if slot >= SLOTS {
        return;
    }
    {
        let mut all = w.told.borrow_mut();
        if all[slot] == told {
            return;
        }
        all[slot] = told;
    }
    if told.is_none() {
        // Gone from the page: its plate is not kept for a later return.
        w.model.set_row_data(slot, GlassPlate::default());
        w.held.borrow_mut()[slot] = None;
        w.bufs.borrow_mut()[slot] = (None, None);
    }
    work_out(&w);
}

/// Where a logical edge lands in device pixels: the software renderer
/// rounds a rectangle's edges, each to the nearest pixel, so the plate's
/// edges are rounded the same way and it is drawn one to one.
fn edge(v: f32, scale: f32) -> i32 {
    (v * scale).round() as i32
}

/// Whether a surface is past the pixel budget and shows paper.
fn too_large(t: &Told, scale: f32) -> bool {
    // In 64 bits: a page can report anything, and `edge` saturates.
    let long = |a: f32, b: f32| i64::from(edge(a + b, scale)) - i64::from(edge(a, scale));
    let (w, h) = (long(t.x, t.w), long(t.y, t.h));
    w > 0 && h > 0 && w.saturating_mul(h) > MOST_PIXELS
}

/// One surface in device pixels, for a window of `client` pixels.
fn surface(
    slot: usize,
    t: &Told,
    scale: f32,
    client: (u32, u32),
    layered: bool,
    k: f32,
) -> Option<Surface> {
    let (x0, y0) = (edge(t.x, scale), edge(t.y, scale));
    let (x1, y1) = (edge(t.x + t.w, scale), edge(t.y + t.h, scale));
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    if too_large(t, scale) {
        return None;
    }
    // In an opaque window the surface that fills it is square (DWM rounds
    // the window). One with corners of its own is a pane on that one, a
    // menu: it is cut to its shape and brings its shadow, as in a
    // see-through window.
    let shaped = layered || t.radius > 0.0;
    // The shadow gets what room the window has round the surface, up to
    // BLEED. The shadow of an opaque window itself is DWM's.
    let want = (BLEED * scale).ceil() as i32;
    let room = |have: i32| -> u32 {
        if shaped {
            have.clamp(0, want) as u32
        } else {
            0
        }
    };
    let bleed = [
        room(x0),
        room(y0),
        room(client.0 as i32 - x1),
        room(client.1 as i32 - y1),
    ];
    Some(Surface {
        slot,
        spec: Spec {
            width: (x1 - x0) as u32,
            height: (y1 - y0) as u32,
            radius: t.radius.max(0.0) * scale,
            kind: if t.thick { Kind::Thick } else { Kind::Thin },
            // The page's own: work_out fills it in.
            tone: Tone::Light,
            opaque: !shaped,
            bleed,
            room: bleed,
            k,
            scale,
        },
        x: x0,
        y: y0,
    })
}

/// Works the window's surfaces out again and asks for what changed.
fn work_out(w: &Rc<WinGlass>) {
    let scale = platform::scale_of(w.hwnd);
    let client = platform::client_px(w.hwnd);
    let layered = platform::is_layered(w.hwnd);
    let k = backdrop::intensity() as f32;
    // A window with a surface past the budget is a sheet of paper, and
    // paper is light. No plate will arrive to turn the page back, so it
    // turns here, and nothing else on it is glass either: a menu's plate
    // would bring a tone of its own.
    let paper = w
        .told
        .borrow()
        .iter()
        .flatten()
        .any(|t| too_large(t, scale));
    if paper && w.tone.replace(Tone::Light) != Tone::Light {
        (w.set_tone)(Tone::Light);
    }
    let list: Vec<Surface> = w
        .told
        .borrow()
        .iter()
        .enumerate()
        .filter(|_| !paper)
        .filter_map(|(slot, t)| surface(slot, t.as_ref()?, scale, client, layered, k))
        .map(|mut s| {
            s.spec.tone = w.tone.get();
            s
        })
        .collect();
    // A surface that has no plate any more (it grew past the budget) does
    // not keep its old one.
    let stale: Vec<usize> = (0..SLOTS)
        .filter(|slot| {
            !list.iter().any(|s| s.slot == *slot)
                && w.model.row_data(*slot).is_some_and(|p| p.w > 0.0)
        })
        .collect();
    for slot in stale {
        w.model.set_row_data(slot, GlassPlate::default());
        w.held.borrow_mut()[slot] = None;
        w.bufs.borrow_mut()[slot] = (None, None);
    }
    *w.surfaces.borrow_mut() = list.clone();
    // The shots render on this thread when they ask (shot_flush).
    if shooting() {
        return;
    }
    let list = if w.shown.get() { list } else { Vec::new() };
    backdrop::set_surfaces(w.hwnd, list, w.card.get());
}

/// Whether two specs are the same shape of the same glass: everything but
/// the shadow's margin and the tone, which the plate brings with it.
fn same_shape(a: &Spec, b: &Spec) -> bool {
    let bare = |s: &Spec| Spec {
        bleed: [0; 4],
        room: [0; 4],
        tone: Tone::Light,
        ..*s
    };
    bare(a) == bare(b)
}

/// The page takes the tone of the plates that are about to land. A plate
/// still up in the other tone, with no new one in this batch, goes: that
/// surface shows its paper, which is in the new tone, until its own plate
/// comes. Light words never stand on a light plate.
fn turn_tone(w: &WinGlass, plates: &[Rendered]) {
    let Some(tone) = plates.first().map(|p| p.spec.tone) else {
        return;
    };
    LAST_TONE.with(|t| t.set(Some(tone)));
    if w.tone.replace(tone) == tone {
        return;
    }
    (w.set_tone)(tone);
    for s in w.surfaces.borrow_mut().iter_mut() {
        s.spec.tone = tone;
    }
    for slot in 0..SLOTS {
        w.held.borrow_mut()[slot] = None;
        if w.model.row_data(slot).is_some_and(|p| p.w > 0.0) {
            w.model.set_row_data(slot, GlassPlate::default());
        }
    }
}

/// Plates from the backdrop thread (or a shot), onto the page.
pub fn deliver(hwnd: isize, plates: Vec<Rendered>) {
    let Some(w) = win(hwnd) else {
        return;
    };
    if !w.shown.get() && !shooting() {
        return;
    }
    let scale = platform::scale_of(hwnd);
    let layered = platform::is_layered(hwnd);
    turn_tone(&w, &plates);
    for p in plates {
        // A plate for a shape the surface no longer has is dropped: a newer
        // one is on its way. One whose shape still holds is drawn even if
        // the shadow's room changed since (a surface gliding into place
        // would otherwise wait on paper until it stopped).
        let now = w
            .surfaces
            .borrow()
            .iter()
            .find(|s| s.slot == p.slot)
            .copied();
        let Some(now) = now.filter(|s| same_shape(&s.spec, &p.spec)) else {
            continue;
        };
        let Some(told) = w.told.borrow()[p.slot] else {
            continue;
        };
        let bleed = if p.spec.opaque { [0; 4] } else { p.spec.bleed };
        let (pw, ph) = (p.buf.width() as f32, p.buf.height() as f32);
        // Where the plate's first pixel is, from the surface's own corner.
        // The picture's size in logical pixels times the scale is a whole
        // number of pixels again, so it is never resampled.
        let plate = GlassPlate {
            image: Image::from_rgba8_premultiplied(p.buf.clone()),
            dx: (now.x - bleed[0] as i32) as f32 / scale - told.x,
            dy: (now.y - bleed[1] as i32) as f32 / scale - told.y,
            w: pw / scale,
            h: ph / scale,
            sw: told.w,
            sh: told.h,
        };
        w.model.set_row_data(p.slot, plate);
        if let Some(old) = turn(&mut w.bufs.borrow_mut()[p.slot], p.buf.clone()) {
            backdrop::give_back(old);
        }
        w.held.borrow_mut()[p.slot] = layered.then_some(Held {
            spec: p.spec,
            buf: p.buf,
        });
    }
}

/// The platform: the window was shown or hidden. Hidden, its plates are
/// freed and nothing is grabbed for it.
pub fn window_shown(hwnd: isize, shown: bool) {
    let Some(w) = win(hwnd) else {
        return;
    };
    w.shown.set(shown);
    if shooting() {
        return;
    }
    if shown {
        work_out(&w);
    } else {
        backdrop::set_surfaces(hwnd, Vec::new(), false);
        for slot in 0..SLOTS {
            w.bufs.borrow_mut()[slot] = (None, None);
            if w.held.borrow_mut()[slot].take().is_some()
                || w.model.row_data(slot).is_some_and(|p| p.w > 0.0)
            {
                w.model.set_row_data(slot, GlassPlate::default());
            }
        }
    }
}

/// The platform: the window moved. What is behind it changed.
pub fn window_moved(hwnd: isize) {
    if win(hwnd).is_some() {
        backdrop::nudge(hwnd);
    }
}

/// The platform: the window's size or scale changed. Surfaces are worked
/// out again: their pixels and the shadow's room both follow.
pub fn window_resized(hwnd: isize) {
    if let Some(w) = win(hwnd) {
        work_out(&w);
    }
}

/// The platform: the window is gone.
pub fn window_gone(hwnd: isize) {
    let had = WINS.with(|m| m.try_borrow_mut().ok().and_then(|mut m| m.remove(&hwnd)));
    if had.is_some() {
        backdrop::set_surfaces(hwnd, Vec::new(), false);
        SHOT.with(|s| {
            if let Ok(mut s) = s.try_borrow_mut() {
                if let Some(s) = s.as_mut() {
                    s.origins.remove(&hwnd);
                }
            }
        });
    }
}

/// The liquid amount or the tier changed (backdrop::refresh).
pub fn refresh_all() {
    let contrast = contrast_now();
    for w in all() {
        (w.set_contrast)(contrast);
        work_out(&w);
    }
}

/// The platform's hit test for a layered window: whether the pixel at
/// (x, y) of the client area, which the window holds as `pixel`
/// (premultiplied 0xAARRGGBB), is nothing but a plate's soft shadow. Such a
/// pixel must not take a click.
pub fn only_shadow(hwnd: isize, x: i32, y: i32, pixel: u32) -> bool {
    let Some(w) = win(hwnd) else {
        return false;
    };
    let (Ok(surfaces), Ok(held)) = (w.surfaces.try_borrow(), w.held.try_borrow()) else {
        return false;
    };
    shadow_at(&surfaces, &held, x, y, pixel)
}

fn shadow_at(
    surfaces: &[Surface],
    held: &[Option<Held>; SLOTS],
    x: i32,
    y: i32,
    pixel: u32,
) -> bool {
    // The shadows that cover this pixel, one over the other.
    let mut over = [0u32; 4];
    let mut any = false;
    for s in surfaces {
        let Some(h) = held[s.slot]
            .as_ref()
            .filter(|h| same_shape(&h.spec, &s.spec))
        else {
            continue;
        };
        if s.spec.opaque {
            continue;
        }
        // The plate is drawn from the surface's corner, with the margin it
        // was made with.
        let (px, py) = (
            x - (s.x - h.spec.bleed[0] as i32),
            y - (s.y - h.spec.bleed[1] as i32),
        );
        if px < 0 || py < 0 || px >= h.buf.width() as i32 || py >= h.buf.height() as i32 {
            continue;
        }
        let inside =
            x >= s.x && y >= s.y && x < s.x + s.spec.width as i32 && y < s.y + s.spec.height as i32;
        let i = (py as usize * h.buf.width() as usize + px as usize) * 4;
        let p = &h.buf.as_bytes()[i..i + 4];
        if inside && p[3] > 0 {
            // On the glass itself (a corner's clear pixel is not).
            if rounded_inside(s, x, y) {
                return false;
            }
        }
        if p[3] == 0 {
            continue;
        }
        any = true;
        let keep = 255 - u32::from(p[3]);
        for c in 0..4 {
            over[c] = (over[c] * keep + 127) / 255 + u32::from(p[c]);
        }
    }
    if !any {
        return false;
    }
    // The window's pixel is that shadow and nothing else: anything a page
    // drew there (a tray under the bar, a menu) makes it differ.
    let got = [
        (pixel >> 16) & 0xFF,
        (pixel >> 8) & 0xFF,
        pixel & 0xFF,
        pixel >> 24,
    ];
    (0..4).all(|c| got[c].abs_diff(over[c].min(255)) <= 2)
}

/// Whether a pixel inside a surface's box is inside its rounded shape.
fn rounded_inside(s: &Surface, x: i32, y: i32) -> bool {
    let (w, h) = (s.spec.width as f32, s.spec.height as f32);
    let r = s.spec.radius.clamp(0.0, w.min(h) / 2.0);
    let (fx, fy) = ((x - s.x) as f32 + 0.5, (y - s.y) as f32 + 0.5);
    let qx = (fx - w / 2.0).abs() - (w / 2.0 - r);
    let qy = (fy - h / 2.0).abs() - (h / 2.0 - r);
    if qx <= 0.0 || qy <= 0.0 {
        return true;
    }
    qx * qx + qy * qy <= r * r
}

// ------------------------------------------------------------ shot hooks

/// A pretend screen: straight RGBA, opaque, device pixels, top-left at
/// (0, 0).
pub struct ShotDesktop {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// While Some: nothing is captured, the thread is left alone, and plates
/// come from this picture when `shot_flush` is called. Pages draw their
/// plates at once, with no crossfade. None goes back to the real screen.
pub fn shot_desktop(desktop: Option<ShotDesktop>) {
    let on = desktop.is_some();
    SHOT.with(|s| {
        let mut s = s.borrow_mut();
        let was = s.take();
        let contrast = was.as_ref().and_then(|s| s.contrast);
        let origins = was.map(|s| s.origins).unwrap_or_default();
        *s = desktop.map(|d| Shot {
            backdrop: Backdrop::from_rgba(&d.rgba, d.width as usize, d.height as usize, 0, 0),
            origins,
            contrast,
        });
    });
    let contrast = contrast_now();
    for w in all() {
        (w.set_instant)(on);
        (w.set_contrast)(contrast);
        if on {
            backdrop::set_surfaces(w.hwnd, Vec::new(), false);
        } else {
            work_out(&w);
        }
    }
}

/// Pretend this window's top-left sits at (x, y) on the pretend screen.
pub fn shot_origin(hwnd: isize, x: i32, y: i32) {
    SHOT.with(|s| {
        if let Some(s) = s.borrow_mut().as_mut() {
            s.origins.insert(hwnd, (x, y));
        }
    });
}

/// Pretend Windows' high contrast is on with these colours (None: off),
/// for pictures of the pages in a contrast theme. Only while a
/// `shot_desktop` is set; the next `shot_flush` draws the plates in them.
pub fn shot_contrast(contrast: Option<Contrast>) {
    let set = SHOT.with(|s| match s.borrow_mut().as_mut() {
        Some(s) => {
            s.contrast = contrast;
            true
        }
        None => false,
    });
    if set {
        for w in all() {
            (w.set_contrast)(contrast);
        }
    }
}

/// Renders and sets every window's plates now, on the calling (UI) thread,
/// shown or not. Nothing happens without a `shot_desktop`.
pub fn shot_flush() {
    if !shooting() {
        return;
    }
    // The amount alone decides the tier here, and `shot_contrast` the
    // contrast theme: a shot must not depend on this PC's contrast setting
    // or on what is in front.
    let live = backdrop::intensity() > 0.0;
    let mut ws = aeval_glass::Workspace::default();
    for w in all() {
        work_out(&w);
        let mut list = w.surfaces.borrow().clone();
        let plates = SHOT.with(|s| {
            let s = s.borrow();
            let shot = s.as_ref()?;
            let origin = shot.origins.get(&w.hwnd).copied().unwrap_or((0, 0));
            let source = match shot.contrast {
                Some(c) => Source::Plain(c.plain()),
                None if live => Source::Live(&shot.backdrop, origin),
                None => Source::Solid,
            };
            // The tone as the thread decides it, from the same picture.
            let tone = match source {
                Source::Live(b, _) => backdrop::tone_behind(w.tone.get(), &list, b, origin),
                _ => Tone::Light,
            };
            for s in &mut list {
                s.spec.tone = tone;
            }
            Some(backdrop::render_with(&mut ws, &list, source))
        });
        if let Some(plates) = plates {
            deliver(w.hwnd, plates);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn told(x: f32, y: f32, w: f32, h: f32) -> Told {
        Told {
            x,
            y,
            w,
            h,
            radius: 14.0,
            thick: false,
        }
    }

    #[test]
    fn edges_round_as_the_renderer_rounds_them() {
        // 10.4 logical at 125% is 13 px; 10.4 + 99.9 is 137.875, so 138.
        let s = surface(
            0,
            &told(10.4, 0.0, 99.9, 20.0),
            1.25,
            (400, 100),
            true,
            0.75,
        )
        .unwrap();
        assert_eq!((s.x, s.spec.width), (13, 125));
        // The same surface a little to the right keeps whole pixels.
        for scale in [1.0f32, 1.25, 1.5, 1.75, 2.0] {
            for i in 0..40 {
                let x = 7.0 + i as f32 * 0.37;
                let s = surface(
                    0,
                    &told(x, 3.3, 180.6, 44.2),
                    scale,
                    (2000, 400),
                    true,
                    0.75,
                )
                .unwrap();
                assert_eq!(s.x, (x * scale).round() as i32);
                assert_eq!(
                    s.x + s.spec.width as i32,
                    ((x + 180.6) * scale).round() as i32
                );
            }
        }
    }

    #[test]
    fn the_shadow_gets_only_the_room_the_window_has() {
        // Flush with the left and top edges, 10 px from the right, plenty
        // below.
        let s = surface(0, &told(0.0, 0.0, 190.0, 40.0), 1.0, (200, 200), true, 0.75).unwrap();
        assert_eq!(s.spec.bleed, [0, 0, 10, 24]);
        assert_eq!(s.spec.room, s.spec.bleed);
        assert!(!s.spec.opaque);
        // At 150% the margin is 36 px.
        let s = surface(
            0,
            &told(40.0, 40.0, 100.0, 40.0),
            1.5,
            (600, 600),
            true,
            0.75,
        )
        .unwrap();
        assert_eq!(s.spec.bleed, [36; 4]);
        assert_eq!(s.spec.radius, 21.0);
    }

    #[test]
    fn an_opaque_window_has_no_bleed() {
        let s = surface(
            2,
            &Told {
                radius: 0.0,
                ..told(0.0, 0.0, 300.0, 200.0)
            },
            1.0,
            (300, 200),
            false,
            0.5,
        )
        .unwrap();
        assert!(s.spec.opaque);
        assert_eq!(s.spec.bleed, [0; 4]);
        assert_eq!((s.slot, s.spec.k), (2, 0.5));
        // A menu in it has corners, so it has its shape and its shadow,
        // kept to the room the window has.
        let menu = told(30.0, 40.0, 250.0, 100.0);
        let s = surface(1, &menu, 1.0, (300, 200), false, 0.5).unwrap();
        assert!(!s.spec.opaque);
        assert_eq!(s.spec.bleed, [24, 24, 20, 24]);
    }

    #[test]
    fn a_window_too_large_for_glass_is_light_paper() {
        // Dark glass, then maximised on a 2560 x 1440 screen: no plate will
        // ever come to turn its tone, so it stayed a dark sheet for good.
        let turned = Rc::new(RefCell::new(Vec::new()));
        let heard = turned.clone();
        let w = Rc::new(WinGlass {
            hwnd: 0,
            model: Rc::new(VecModel::from(vec![GlassPlate::default(); SLOTS])),
            told: RefCell::new([None; SLOTS]),
            surfaces: RefCell::new(Vec::new()),
            held: RefCell::new(std::array::from_fn(|_| None)),
            bufs: RefCell::new(std::array::from_fn(|_| (None, None))),
            shown: Cell::new(false),
            card: Cell::new(false),
            tone: Cell::new(Tone::Dark),
            set_tone: Box::new(move |t| heard.borrow_mut().push(t)),
            set_instant: Box::new(|_| ()),
            set_contrast: Box::new(|_| ()),
        });
        // While it fits, the tone is the plates' business.
        let fits = told(0.0, 0.0, 1200.0, 800.0);
        w.told.borrow_mut()[0] = Some(fits);
        w.told.borrow_mut()[1] = Some(told(20.0, 20.0, 200.0, 100.0));
        work_out(&w);
        assert_eq!(w.surfaces.borrow().len(), 2);
        assert_eq!(w.tone.get(), Tone::Dark);
        assert!(turned.borrow().is_empty());
        // Too large: paper, in the light tone, menu and all, said once.
        w.told.borrow_mut()[0] = Some(told(0.0, 0.0, 2560.0, 1440.0));
        work_out(&w);
        work_out(&w);
        assert!(w.surfaces.borrow().is_empty());
        assert_eq!(w.tone.get(), Tone::Light);
        assert_eq!(*turned.borrow(), [Tone::Light]);
        // Back to a size that has glass: surfaces again, from light.
        w.told.borrow_mut()[0] = Some(fits);
        work_out(&w);
        assert_eq!(w.surfaces.borrow().len(), 2);
        assert_eq!(w.surfaces.borrow()[0].spec.tone, Tone::Light);
    }

    #[test]
    fn a_surface_past_the_pixel_budget_gets_no_plate() {
        // Settings maximised on a 4K screen: paper, not a 33 MB plate.
        let big = told(0.0, 0.0, 3840.0, 2160.0);
        assert!(surface(0, &big, 1.0, (3840, 2160), false, 0.75).is_none());
        // The same on a 1080p screen is still glass.
        let hd = told(0.0, 0.0, 1920.0, 1080.0);
        assert!(surface(0, &hd, 1.0, (1920, 1080), false, 0.75).is_some());
        // Nonsense sizes do not overflow.
        let huge = told(-1.0e12, -1.0e12, 4.0e12, 4.0e12);
        assert!(surface(0, &huge, 2.0, (800, 600), true, 0.75).is_none());
    }

    #[test]
    fn an_empty_surface_is_no_surface() {
        assert!(surface(0, &told(5.0, 5.0, 0.2, 10.0), 1.0, (100, 100), true, 0.75).is_none());
    }

    fn held_for(s: &Surface) -> [Option<Held>; SLOTS] {
        let plates = backdrop::render(&[*s], None);
        let mut held: [Option<Held>; SLOTS] = std::array::from_fn(|_| None);
        for p in plates {
            held[p.slot] = Some(Held {
                spec: p.spec,
                buf: p.buf,
            });
        }
        held
    }

    fn plate_pixel(s: &Surface, held: &[Option<Held>; SLOTS], x: i32, y: i32) -> u32 {
        let h = held[s.slot].as_ref().unwrap();
        let (px, py) = (
            x - (s.x - s.spec.bleed[0] as i32),
            y - (s.y - s.spec.bleed[1] as i32),
        );
        let i = (py as usize * h.buf.width() as usize + px as usize) * 4;
        let p = &h.buf.as_bytes()[i..i + 4];
        u32::from(p[3]) << 24 | u32::from(p[0]) << 16 | u32::from(p[1]) << 8 | u32::from(p[2])
    }

    #[test]
    fn a_click_falls_through_the_shadow_and_lands_on_the_glass() {
        let s = surface(
            0,
            &told(40.0, 40.0, 200.0, 60.0),
            1.0,
            (300, 200),
            true,
            0.75,
        )
        .unwrap();
        let held = held_for(&s);
        let list = [s];
        // Just under the bottom edge: shadow, and the window shows exactly
        // the plate there.
        let (x, y) = (140, 104);
        let p = plate_pixel(&s, &held, x, y);
        assert!(p >> 24 > 0 && p >> 24 < 255, "expected shadow, got {p:08x}");
        assert!(shadow_at(&list, &held, x, y, p));
        // Something a page drew over the shadow takes the click.
        assert!(!shadow_at(&list, &held, x, y, 0xFFFF_F6F1));
        // The glass itself takes it.
        let p = plate_pixel(&s, &held, 140, 70);
        assert_eq!(p >> 24, 255);
        assert!(!shadow_at(&list, &held, 140, 70, p));
        // Far from any plate there is nothing to say: the window's own
        // alpha decides, as before.
        assert!(!shadow_at(&list, &held, 2, 2, 0));
        // The clear corner of the surface's box is shadow too.
        let p = plate_pixel(&s, &held, 40, 40);
        assert!(p >> 24 < 255);
        if p >> 24 > 0 {
            assert!(shadow_at(&list, &held, 40, 40, p));
        }
    }

    #[test]
    fn a_plate_s_buffer_goes_back_once_it_is_two_plates_old() {
        let buf = |w: u32| SharedPixelBuffer::<Rgba8Pixel>::new(w, 2);
        let mut slot: Shown = (None, None);
        // The first two plates: nothing is old enough yet. The one before
        // the newest may still be held by the page until its next frame.
        assert!(turn(&mut slot, buf(1)).is_none());
        assert!(turn(&mut slot, buf(2)).is_none());
        // From the third on, the one from two plates ago comes out.
        assert_eq!(turn(&mut slot, buf(3)).map(|b| b.width()), Some(1));
        assert_eq!(turn(&mut slot, buf(4)).map(|b| b.width()), Some(2));
        assert_eq!(slot.0.as_ref().map(|b| b.width()), Some(4));
        assert_eq!(slot.1.as_ref().map(|b| b.width()), Some(3));
    }

    #[test]
    fn the_rounded_shape_knows_its_corners() {
        let s = surface(0, &told(0.0, 0.0, 100.0, 40.0), 1.0, (100, 40), true, 0.75).unwrap();
        assert!(rounded_inside(&s, 50, 20));
        assert!(rounded_inside(&s, 50, 0));
        assert!(!rounded_inside(&s, 0, 0));
        assert!(rounded_inside(&s, 5, 5));
    }
}

/// The whole path, from a page's GlassSurface to the pixels the window
/// draws, without showing a window: the bar, the orb and the voice pill are
/// built hidden at four scales over a pretend desktop, and the plate each
/// one draws is compared with the plate the engine made, pixel for pixel.
/// It owns the UI thread while it runs, so it is run alone:
///
/// ```text
/// cargo test --lib ui::glass::whole_path::pages_draw_their_plates -- --ignored --exact --test-threads=1 --nocapture
/// ```
///
/// It writes `<target>/shots/glass/page-*.png` to look at.
#[cfg(test)]
mod whole_path {
    use std::path::PathBuf;
    use std::sync::mpsc;
    use std::time::Duration;

    use super::*;
    use crate::shell::platform::Spec as WinSpec;
    use crate::ui::{BarWindow, Theme, VoicePillWindow};

    const DESK: (u32, u32) = (1500, 420);

    /// A bright desktop with hard edges and text-like rows, so a plate a
    /// pixel out of place cannot pass for the right one.
    fn desk() -> Vec<u8> {
        let (w, h) = (DESK.0 as usize, DESK.1 as usize);
        let mut px = vec![0u8; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                let stripe = ((x + 2 * y) / 23) % 2 == 0;
                let mut c = if x < w / 3 {
                    if stripe {
                        [250, 250, 250]
                    } else {
                        [24, 28, 40]
                    }
                } else if x < 2 * w / 3 {
                    [(x % 256) as u8, 120, (255 - y % 256) as u8]
                } else if stripe {
                    [240, 90, 60]
                } else {
                    [40, 110, 220]
                };
                if y % 14 < 5 && (x / 9) % 5 != 0 && x > w / 4 && x < w * 3 / 4 {
                    c = [20, 20, 24];
                }
                let i = (y * w + x) * 4;
                px[i..i + 4].copy_from_slice(&[c[0], c[1], c[2], 255]);
            }
        }
        px
    }

    fn on_ui<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> R {
        let (tx, rx) = mpsc::channel();
        platform::post(Box::new(move || {
            let _ = tx.send(f());
        }))
        .expect("the UI thread takes tasks");
        rx.recv_timeout(Duration::from_secs(30))
            .expect("the UI thread answers")
    }

    thread_local! {
        static UP: RefCell<Vec<Box<dyn std::any::Any>>> = const { RefCell::new(Vec::new()) };
        /// Whether the words of the window that is up are in the dark tone.
        static WORDS: RefCell<Option<Box<dyn Fn() -> bool>>> = const { RefCell::new(None) };
    }

    fn open<T: ComponentHandle + 'static>(
        label: &str,
        size: (f32, f32),
        scale: f32,
        new: fn() -> Result<T, slint::PlatformError>,
    ) -> (T, isize)
    where
        for<'a> Glass<'a>: slint::Global<'a, T>,
        for<'a> Theme<'a>: slint::Global<'a, T>,
    {
        let px = |v: f32| (v * scale).round().max(1.0) as i32;
        let spec = WinSpec {
            label: format!("glass-test-{label}-{scale}"),
            layered: true,
            rect: (0, 0, px(size.0), px(size.1)),
            maximizable: false,
            no_activate: true,
            title: "Aevaleron glass test".into(),
        };
        let (ui, hwnd) = crate::ui::create(spec, new).expect("the window");
        attach(&ui, hwnd);
        let weak = ui.as_weak();
        WORDS.with(|w| {
            *w.borrow_mut() = Some(Box::new(move || {
                weak.upgrade()
                    .is_some_and(|ui| ui.global::<Theme>().get_dark())
            }));
        });
        let t = ui.global::<Theme>();
        t.set_text_scale(1.0);
        t.set_reduced_motion(false);
        (ui, hwnd)
    }

    fn build(what: &'static str, scale: f32) -> isize {
        std::env::set_var("AEVAL_SHOT_SCALE", format!("{scale}"));
        let (hwnd, keep): (isize, Box<dyn std::any::Any>) = match what {
            "bar" => {
                // The capsule (56) inside the stage's clear margin (24 a side).
                let (c, h) = open(what, (608.0, 104.0), scale, BarWindow::new);
                c.set_mode("panel".into());
                c.set_button(true);
                c.set_text("what does this error mean".into());
                (h, Box::new(c))
            }
            "orb" => {
                let (c, h) = open(what, (92.0, 92.0), scale, BarWindow::new);
                c.set_mode("pill".into());
                c.set_button(true);
                (h, Box::new(c))
            }
            _ => {
                let (c, h) = open(what, (328.0, 92.0), scale, VoicePillWindow::new);
                c.set_state("listening".into());
                c.set_say("Listening".into());
                (h, Box::new(c))
            }
        };
        UP.with(|u| u.borrow_mut().push(keep));
        hwnd
    }

    /// The window's picture over the desktop, as a PNG to look at.
    fn write(name: &str, desk: &[u8], shot: &[u8], size: (u32, u32), at: (i32, i32)) {
        let m = 40i32;
        let (cw, ch) = (size.0 as i32 + 2 * m, size.1 as i32 + 2 * m);
        let mut out = Vec::with_capacity((cw * ch * 4) as usize);
        for j in 0..ch {
            for i in 0..cw {
                let (x, y) = (at.0 - m + i, at.1 - m + j);
                let mut c = [0u8, 0, 0, 255];
                if x >= 0 && y >= 0 && x < DESK.0 as i32 && y < DESK.1 as i32 {
                    let k = (y as usize * DESK.0 as usize + x as usize) * 4;
                    c[..3].copy_from_slice(&desk[k..k + 3]);
                }
                let (sx, sy) = (i - m, j - m);
                if sx >= 0 && sy >= 0 && sx < size.0 as i32 && sy < size.1 as i32 {
                    let k = (sy as usize * size.0 as usize + sx as usize) * 4;
                    // The snapshot is straight alpha.
                    let a = u32::from(shot[k + 3]);
                    for n in 0..3 {
                        c[n] = ((u32::from(shot[k + n]) * a + u32::from(c[n]) * (255 - a) + 127)
                            / 255) as u8;
                    }
                }
                out.extend_from_slice(&c);
            }
        }
        let dir = std::env::current_exe()
            .ok()
            .and_then(|exe| {
                exe.ancestors()
                    .find(|p| {
                        p.file_name()
                            .is_some_and(|n| n == "debug" || n == "release")
                    })
                    .and_then(|p| p.parent())
                    .map(PathBuf::from)
            })
            .unwrap_or_else(std::env::temp_dir)
            .join("shots")
            .join("glass");
        std::fs::create_dir_all(&dir).expect("the shots folder");
        let file = std::fs::File::create(dir.join(name)).expect("the png");
        let mut enc = png::Encoder::new(std::io::BufWriter::new(file), cw as u32, ch as u32);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header()
            .and_then(|mut w| w.write_image_data(&out))
            .expect("the png's pixels");
    }

    /// UI thread: over a dark desktop and back over a bright one, the words
    /// and every plate of the window are in the same tone the moment the
    /// plates land, and a page themed again keeps it.
    fn check_tone(what: &str, hwnd: isize) {
        let (w, h) = (DESK.0 as usize, DESK.1 as usize);
        for (grey, dark) in [(18u8, true), (240, false), (128, false), (30, true)] {
            shot_desktop(Some(ShotDesktop {
                width: DESK.0,
                height: DESK.1,
                rgba: [grey, grey, grey, 255].repeat(w * h),
            }));
            shot_flush();
            let words = WORDS.with(|w| w.borrow().as_ref().is_some_and(|f| f()));
            assert_eq!(words, dark, "{what} over {grey}: the words");
            let win = win(hwnd).expect("the window is attached");
            let held = win.held.borrow();
            let plates: Vec<&Held> = held.iter().flatten().collect();
            assert!(!plates.is_empty(), "{what} over {grey}: no plate");
            for p in plates {
                assert_eq!(
                    p.spec.tone == Tone::Dark,
                    words,
                    "{what} over {grey}: a plate in the other tone"
                );
            }
        }
    }

    /// UI thread: the window's surface drew the engine's plate, unscaled
    /// and in the right place. Returns what was checked.
    fn check(what: &str, scale: f32, hwnd: isize, desk: &[u8], at: (i32, i32)) -> String {
        let w = win(hwnd).expect("the window is attached");
        let surfaces = w.surfaces.borrow().clone();
        assert_eq!(
            surfaces.len(),
            1,
            "{what} x{scale}: one glass surface, got {surfaces:?}"
        );
        let s = surfaces[0];
        let held = w.held.borrow();
        let h = held[s.slot]
            .as_ref()
            .unwrap_or_else(|| panic!("{what} x{scale}: no plate was set"));
        assert_eq!(h.spec, s.spec);
        let row = w.model.row_data(s.slot).expect("the slot's row");
        assert!(row.w > 0.0, "{what} x{scale}: the page holds no plate");
        let (cw, ch, shot) = platform::snapshot(hwnd).expect("a snapshot");
        assert_eq!((cw, ch), platform::client_px(hwnd));
        write(
            &format!("page-{what}-x{}.png", (scale * 100.0).round()),
            desk,
            &shot,
            (cw, ch),
            at,
        );
        let plate = |x: i32, y: i32| -> [u8; 4] {
            let (px, py) = (
                x - (s.x - s.spec.bleed[0] as i32),
                y - (s.y - s.spec.bleed[1] as i32),
            );
            let i = (py as usize * h.buf.width() as usize + px as usize) * 4;
            let p = &h.buf.as_bytes()[i..i + 4];
            [p[0], p[1], p[2], p[3]]
        };
        let drawn = |x: i32, y: i32| -> [u8; 4] {
            let i = (y as usize * cw as usize + x as usize) * 4;
            [shot[i], shot[i + 1], shot[i + 2], shot[i + 3]]
        };
        // The rim, where the page draws nothing over the plate and the
        // plate changes from pixel to pixel: left and right at mid height,
        // top and bottom at mid width, three pixels deep.
        let (x0, y0) = (s.x, s.y);
        let (x1, y1) = (
            s.x + s.spec.width as i32 - 1,
            s.y + s.spec.height as i32 - 1,
        );
        let (cx, cy) = ((x0 + x1) / 2, (y0 + y1) / 2);
        let mut same = 0;
        let mut distinct = std::collections::BTreeSet::new();
        for d in 0..3 {
            for (x, y) in [(x0 + d, cy), (x1 - d, cy), (cx, y0 + d), (cx, y1 - d)] {
                let p = plate(x, y);
                if p[3] != 255 {
                    continue;
                }
                assert_eq!(
                    drawn(x, y),
                    p,
                    "{what} x{scale}: the pixel at {x},{y} is not the plate's"
                );
                same += 1;
                distinct.insert(p);
            }
        }
        assert!(
            same >= 8,
            "{what} x{scale}: only {same} rim pixels to compare"
        );
        assert!(
            distinct.len() >= 3,
            "{what} x{scale}: the rim is flat, the check proves nothing"
        );
        format!(
            "{what} x{scale}: surface {}x{} at {},{} bleed {:?}, {same} rim pixels equal",
            s.spec.width, s.spec.height, s.x, s.y, s.spec.bleed
        )
    }

    struct EndLoop;

    impl Drop for EndLoop {
        fn drop(&mut self) {
            platform::request_exit(0);
        }
    }

    #[test]
    #[ignore = "owns the UI thread; run it alone, see the module docs"]
    fn pages_draw_their_plates() {
        platform::init();
        let driver = std::thread::spawn(|| {
            let _end = EndLoop;
            let picture = std::sync::Arc::new(desk());
            let mut said = Vec::new();
            for scale in [1.0f32, 1.25, 1.5, 1.75] {
                for what in ["bar", "orb", "pill"] {
                    let hwnd = on_ui(move || build(what, scale));
                    // The first size and scale arrive, the page lays out.
                    std::thread::sleep(Duration::from_millis(250));
                    let at = (((300.0 + 40.0 * scale) as i32), 150);
                    let d = picture.clone();
                    on_ui(move || {
                        shot_desktop(Some(ShotDesktop {
                            width: DESK.0,
                            height: DESK.1,
                            rgba: d.to_vec(),
                        }));
                        shot_origin(hwnd, at.0, at.1);
                        shot_flush();
                    });
                    // A hidden window's entrance only moves when the loop
                    // wakes: let the bar glide the last pixels into place,
                    // then render for where it ended.
                    for _ in 0..6 {
                        std::thread::sleep(Duration::from_millis(60));
                        on_ui(|| ());
                    }
                    on_ui(shot_flush);
                    std::thread::sleep(Duration::from_millis(60));
                    let d = picture.clone();
                    said.push(on_ui(move || check(what, scale, hwnd, &d, at)));
                    on_ui(move || check_tone(what, hwnd));
                    on_ui(|| {
                        shot_desktop(None);
                        UP.with(|u| u.borrow_mut().clear());
                    });
                }
            }
            said
        });
        platform::run_loop();
        let said = driver.join().expect("the checks");
        for line in &said {
            println!("[GLASS] {line}");
        }
        assert_eq!(said.len(), 12);
    }
}
