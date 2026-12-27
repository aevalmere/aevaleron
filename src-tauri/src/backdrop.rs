//! What is behind the glass, live. Every glass surface is a picture (a
//! "plate") that the engine (the aeval-glass crate) makes from a grab of the
//! screen under the window; Slint draws it under the surface's content
//! (ui/glass.slint, src/ui/glass.rs). This file is the thread that keeps
//! those plates current, and the tier: "live" (plates from the desktop) or
//! "solid" (the same shapes over plain paper).
//!
//! Our own windows are hidden from capture (windows::flags::protect), so a
//! GDI grab of the rect under a window returns the desktop without us.
//!
//! Cost at rest: the thread ("aeval-glass") sleeps on a condition variable
//! while no glass surface is on screen. While one is, it grabs only the rect
//! under that window's surfaces, about ten times a second just after a show
//! or a move, easing down to twice a second (four times while something
//! keeps changing behind thin glass), and it makes plates again only when
//! the grab's fingerprint, the window's place or a surface changed. An
//! agent card that has sat for ten seconds is looked behind every two
//! seconds (one while something changes there), and at once when another
//! app comes to the front (`glance`). With nobody at the PC any window is
//! looked behind every thirty seconds, until somebody is back.
//!
//! The tone (light glass or dark) is decided here too, once a look for each
//! window, from the mean brightness behind its surfaces (`Toned`). It
//! travels in each plate's spec, and ui::glass turns the page's words with
//! the plate they came with.
//!
//! A look allocates no pixel buffer once the thread has warmed up: the grab
//! lands in one kept DIB section (capture::gdi::Grabber), is shrunk into one
//! kept backdrop, rendered with one kept workspace, and the plate is written
//! into a buffer the page has finished with (`give_back`).
//!
//! The contrast arithmetic (`contrast`) stays for the shot harness.

pub mod contrast;

use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use aeval_glass::{Backdrop, Behind, Plain, Spec, Tone, Workspace};
use serde_json::{json, Value};
use slint::{Rgba8Pixel, SharedPixelBuffer};

use crate::capture::gdi::Grabber;
use crate::shell::sys::Contrast;
use crate::shell::{AppHandle, Emitter};

/// The pages that said hello, which hear `glass:tier`.
static PAGES: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

fn pages() -> MutexGuard<'static, BTreeSet<String>> {
    PAGES.lock().unwrap_or_else(|e| e.into_inner())
}

// ------------------------------------------------------------------ tier

/// Grabs that failed in a row. Three make the tier solid.
static FAILS: AtomicU32 = AtomicU32::new(0);
const FAIL_LIMIT: u32 = 3;
/// After that many, one more try this often.
const RETRY: Duration = Duration::from_secs(30);

/// Settings' "Solid surfaces" choice (store key `surface`), read when
/// the tier is broadcast, which is what follows every change to it.
static SURFACE_SOLID: AtomicBool = AtomicBool::new(false);

/// Whether this build can keep its own windows out of a grab. Where it
/// cannot, a live plate would show the window it sits under.
fn can_hide() -> bool {
    crate::capture::can_hide_from_capture() && std::env::var_os("AEVAL_NO_PROTECT").is_none()
}

/// Windows' high contrast, remembered: 0 off, 1 on, 2 not read yet. The
/// setting is read once and again when Windows says a setting changed
/// (`note_high_contrast`), not on every pass of the thread.
static HIGH_CONTRAST: AtomicU8 = AtomicU8::new(2);

fn high_contrast() -> bool {
    match HIGH_CONTRAST.load(Ordering::Relaxed) {
        2 => {
            let on = !cfg!(test) && crate::shell::sys::high_contrast();
            HIGH_CONTRAST.store(u8::from(on), Ordering::Relaxed);
            *palette() = on.then(read_palette);
            on
        }
        v => v == 1,
    }
}

/// The contrast theme's colours, kept while high contrast is on.
static PALETTE: Mutex<Option<Contrast>> = Mutex::new(None);

fn palette() -> MutexGuard<'static, Option<Contrast>> {
    PALETTE.lock().unwrap_or_else(|e| e.into_inner())
}

fn read_palette() -> Contrast {
    if cfg!(test) {
        Contrast::default()
    } else {
        crate::shell::sys::contrast_colours()
    }
}

/// The colours of Windows' contrast theme while high contrast is on, None
/// while it is off. Glass is then no glass at all: every plate is the
/// theme's window colour with a line of its text colour at the edge, and
/// the pages take their own colours from here too (ui::glass sets them on
/// each window's `Glass` global).
pub fn contrast() -> Option<Contrast> {
    if high_contrast() {
        Some(palette().unwrap_or_default())
    } else {
        None
    }
}

/// Windows changed a setting and high contrast is `on` now
/// (shell::sys::settings_changed). True when that is news, which a change
/// from one contrast theme to another is too: the caller refreshes the
/// plates then, once, however many windows heard the message.
pub fn note_high_contrast(on: bool) -> bool {
    let colours = on.then(read_palette);
    let mut kept = palette();
    let recoloured = on && *kept != colours;
    *kept = colours;
    drop(kept);
    HIGH_CONTRAST.swap(u8::from(on), Ordering::Relaxed) != u8::from(on) || recoloured
}

/// The facts the tier is decided from, so the decision can be tested
/// without the screen.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Facts {
    can_hide: bool,
    high_contrast: bool,
    fails: u32,
    private_app: bool,
    surface_solid: bool,
    k: f64,
}

impl Facts {
    fn now() -> Facts {
        Facts::with(crate::privacy::check(crate::privacy::Read::Screen).is_err())
    }

    /// The facts, given the answer of the privacy gate: the thread asks
    /// the gate once a pass and uses the answer for the tier and the grab.
    fn with(private_app: bool) -> Facts {
        Facts {
            can_hide: can_hide(),
            high_contrast: high_contrast(),
            fails: FAILS.load(Ordering::Relaxed),
            private_app,
            surface_solid: SURFACE_SOLID.load(Ordering::Relaxed),
            k: intensity(),
        }
    }

    /// Solid until a setting changes (and a change wakes the thread), so
    /// there is nothing to look for meanwhile.
    fn settled(&self) -> bool {
        self.k <= 0.0 || self.surface_solid || !self.can_hide || self.high_contrast
    }

    /// Why the glass is solid, in the words the pages know.
    fn reasons(&self) -> Vec<&'static str> {
        let mut r = Vec::new();
        if !self.can_hide {
            r.push("capture-visible");
        }
        if self.high_contrast {
            r.push("high-contrast");
        }
        if self.fails >= FAIL_LIMIT {
            r.push("capture-failed");
        }
        if self.private_app {
            r.push("private-app");
        }
        r
    }

    fn tier(&self) -> &'static str {
        if self.k <= 0.0 || self.surface_solid || !self.reasons().is_empty() {
            "solid"
        } else {
            "live"
        }
    }
}

/// Why the glass is solid: "capture-visible" (this Windows cannot hide our
/// windows from a grab), "high-contrast", "capture-failed" (three grabs in
/// a row; tried again every 30 s) and "private-app" (one is in front). Empty
/// when it is live, or solid by the person's own choice.
pub fn reasons() -> Vec<&'static str> {
    Facts::now().reasons()
}

/// "live" or "solid".
pub fn tier() -> &'static str {
    Facts::now().tier()
}

/// The `glass:tier` payload.
pub fn tier_payload() -> Value {
    let f = Facts::now();
    json!({ "tier": f.tier(), "reasons": f.reasons(), "intensity": f.k })
}

/// Tier and intensity to every page that said hello. Also what follows a
/// change to Settings' surface choice, so that is read again here.
pub fn broadcast_tier() {
    if !cfg!(test) {
        SURFACE_SOLID.store(
            crate::store::get().get_surface() == "solid",
            Ordering::Relaxed,
        );
    }
    let labels: Vec<String> = pages().iter().cloned().collect();
    let payload = tier_payload();
    let app = AppHandle::get();
    for l in labels {
        let _ = app.emit_to(l.as_str(), "glass:tier", payload.clone());
    }
    // The plates follow: live to solid or back, and the new amount.
    refresh();
}

/// Stored `glassIntensity` (0..1, default 0.75), as bits. Settings owns the
/// value and calls `set_intensity`, which rebroadcasts the tier.
static INTENSITY: AtomicU64 = AtomicU64::new(0x3FE8_0000_0000_0000);

pub fn intensity() -> f64 {
    f64::from_bits(INTENSITY.load(Ordering::Relaxed))
}

pub fn set_intensity(k: f64) {
    let k = if k.is_finite() {
        (k.clamp(0.0, 1.0) * 100.0).round() / 100.0
    } else {
        crate::store::DEFAULT_GLASS_INTENSITY
    };
    INTENSITY.store(k.to_bits(), Ordering::Relaxed);
    broadcast_tier();
}

/// `glass:hello`: a page was built. It gets the tier now.
pub fn hello(label: &str) {
    pages().insert(label.to_string());
    let _ = AppHandle::get().emit_to(label, "glass:tier", tier_payload());
}

/// The window went (windows::on_destroyed).
pub fn forget(label: &str) {
    pages().remove(label);
}

/// The amount, the tier or a Windows setting changed: every surface is
/// worked out again on the UI thread, and the thread looks again.
pub fn refresh() {
    let _ = crate::shell::platform::post(Box::new(crate::ui::glass::refresh_all));
    let mut s = shared();
    for w in s.wins.values_mut() {
        w.dirty = true;
    }
    s.wake = true;
    drop(s);
    CHANGED.notify_all();
}

// ---------------------------------------------------------------- plates

/// One glass surface of a window, in device pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Surface {
    /// Which of the window's plates this is (ui::glass::SLOTS).
    pub slot: usize,
    pub spec: Spec,
    /// The shape's top-left pixel, in the window's client area.
    pub x: i32,
    pub y: i32,
}

/// A finished plate, on its way to the UI thread.
pub struct Rendered {
    pub slot: usize,
    /// What it was made for: a plate for a spec the surface no longer has
    /// is dropped.
    pub spec: Spec,
    pub buf: SharedPixelBuffer<Rgba8Pixel>,
}

/// What a plate is made from.
#[derive(Clone, Copy)]
pub enum Source<'a> {
    /// The shrunk grab, and the screen position of the window's client
    /// area: the live tier.
    Live(&'a Backdrop, (i32, i32)),
    /// Plain paper in the same shapes: the solid tier.
    Solid,
    /// Windows' high contrast: the contrast theme's two colours.
    Plain(Plain),
}

impl Source<'_> {
    /// The solid tier as it is drawn now: the contrast theme's colours
    /// while high contrast is on, paper otherwise.
    pub fn solid() -> Source<'static> {
        match contrast() {
            Some(c) => Source::Plain(c.plain()),
            None => Source::Solid,
        }
    }
}

/// Makes the plates of `surfaces`. `behind` is the shrunk grab and the
/// screen position of the window's client area; None is the solid tier.
#[cfg(test)]
pub fn render(surfaces: &[Surface], behind: Option<(&Backdrop, (i32, i32))>) -> Vec<Rendered> {
    let source = match behind {
        Some((backdrop, origin)) => Source::Live(backdrop, origin),
        None => Source::Solid,
    };
    render_with(&mut Workspace::default(), surfaces, source)
}

/// `render` with the caller's workspace, from any source. Each plate is
/// written into a buffer a page has handed back when there is one of its
/// size (`give_back`), so the live loop allocates nothing here.
pub fn render_with(ws: &mut Workspace, surfaces: &[Surface], source: Source<'_>) -> Vec<Rendered> {
    surfaces
        .iter()
        .filter_map(|s| {
            let (w, h) = aeval_glass::plate_size(&s.spec);
            if w == 0 || h == 0 {
                return None;
            }
            let mut buf = spare(w, h);
            match source {
                Source::Live(backdrop, (ox, oy)) => {
                    let at = Behind {
                        backdrop,
                        x: ox + s.x,
                        y: oy + s.y,
                    };
                    aeval_glass::render_with(ws, &s.spec, Some(at), buf.make_mut_bytes());
                }
                Source::Solid => {
                    aeval_glass::render_with(ws, &s.spec, None, buf.make_mut_bytes());
                }
                Source::Plain(plain) => {
                    aeval_glass::render_plain_into(&s.spec, &plain, buf.make_mut_bytes());
                }
            }
            Some(Rendered {
                slot: s.slot,
                spec: s.spec,
                buf,
            })
        })
        .collect()
}

/// Plate buffers no page shows any more, waiting to be written again.
static SPARE: Mutex<Vec<SharedPixelBuffer<Rgba8Pixel>>> = Mutex::new(Vec::new());

/// The most spare buffers kept, and the most bytes they may hold together.
const SPARE_MOST: usize = 8;
const SPARE_BYTES: usize = 24 << 20;

fn spares() -> MutexGuard<'static, Vec<SharedPixelBuffer<Rgba8Pixel>>> {
    SPARE.lock().unwrap_or_else(|e| e.into_inner())
}

/// A plate's buffer that no page draws any more (ui::glass hands back the
/// one a slot showed before its last one, once a newer plate is up). The
/// thread writes its next plate of that size into it instead of asking
/// for new memory. Should something still hold the buffer, writing to it
/// copies it first: nothing on screen can change under a page.
pub fn give_back(buf: SharedPixelBuffer<Rgba8Pixel>) {
    let mut kept = spares();
    kept.push(buf);
    trim(&mut kept);
}

/// Keeps the newest buffers, within the count and the bytes allowed.
fn trim(kept: &mut Vec<SharedPixelBuffer<Rgba8Pixel>>) {
    let bytes = |b: &SharedPixelBuffer<Rgba8Pixel>| b.width() as usize * b.height() as usize * 4;
    while kept.len() > SPARE_MOST || kept.iter().map(bytes).sum::<usize>() > SPARE_BYTES {
        kept.remove(0);
    }
}

/// A buffer of this size: a spare one when there is one, else a new one.
fn spare(w: u32, h: u32) -> SharedPixelBuffer<Rgba8Pixel> {
    let mut kept = spares();
    match kept.iter().rposition(|b| b.width() == w && b.height() == h) {
        Some(i) => kept.swap_remove(i),
        None => {
            drop(kept);
            SharedPixelBuffer::<Rgba8Pixel>::new(w, h)
        }
    }
}

/// The tone for a window: light or dark by the mean brightness of what is
/// behind its surfaces together, given the tone it has. With nothing of
/// them on the grab it stays as it is.
pub fn tone_behind(
    now: Tone,
    surfaces: &[Surface],
    backdrop: &Backdrop,
    origin: (i32, i32),
) -> Tone {
    let (mut sum, mut cells) = (0u64, 0u64);
    for s in surfaces {
        let (x, y) = (origin.0.saturating_add(s.x), origin.1.saturating_add(s.y));
        let (a, n) = backdrop.brightness(x, y, s.spec.width, s.spec.height);
        sum += a;
        cells += n;
    }
    if cells == 0 {
        now
    } else {
        now.next(sum as f32 / cells as f32)
    }
}

/// A window's tone never changes twice within this long, whatever plays
/// behind it.
const TONE_HOLD: Duration = Duration::from_millis(700);

/// A window's tone and when it last changed.
#[derive(Clone, Copy)]
struct Toned {
    tone: Tone,
    since: Option<Instant>,
}

impl Toned {
    /// Takes the tone wanted now, unless the last change is too recent: a
    /// later look asks again.
    fn turn(&mut self, want: Tone, now: Instant) -> Tone {
        let held = self
            .since
            .is_some_and(|t| now.saturating_duration_since(t) < TONE_HOLD);
        if want != self.tone && !held {
            self.tone = want;
            self.since = Some(now);
        }
        self.tone
    }
}

/// Whether two lists are the same surfaces, their tone aside: the thread
/// decides that itself, so hearing its own decision back is no change.
fn same_surfaces(a: &[Surface], b: &[Surface]) -> bool {
    let bare = |s: &Surface| Surface {
        spec: Spec {
            tone: Tone::Light,
            ..s.spec
        },
        ..*s
    };
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| bare(a) == bare(b))
}

/// The rect to grab for a window's surfaces: every shape and what the lens
/// and the blur reach past it, in client pixels (x0, y0, x1, y1). The
/// shadow's margin round a shape is not grabbed: a shadow shows nothing of
/// what is behind it.
fn grab_box(surfaces: &[Surface]) -> Option<(i32, i32, i32, i32)> {
    // Saturating all the way: a surface is whatever a page reported.
    let mut all: Option<(i32, i32, i32, i32)> = None;
    for s in surfaces {
        if s.spec.width == 0 || s.spec.height == 0 {
            continue;
        }
        let reach = aeval_glass::reach(&s.spec) as i32;
        let far = |v: u32| i32::try_from(v).unwrap_or(i32::MAX);
        let x0 = s.x.saturating_sub(reach);
        let y0 = s.y.saturating_sub(reach);
        let b = (
            x0,
            y0,
            x0.saturating_add(far(s.spec.width))
                .saturating_add(2 * reach),
            y0.saturating_add(far(s.spec.height))
                .saturating_add(2 * reach),
        );
        all = Some(match all {
            Some(a) => (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3)),
            None => b,
        });
    }
    all
}

/// How long to wait before the next look. `since` is how long ago one of
/// our own windows was shown, moved or changed: ten looks a second for the
/// first second after that, easing to two a second by the third. Something
/// that keeps changing behind the glass (a video, a caret) does not bring
/// the fast pace back, or it would hold the thread at ten a second for as
/// long as it lasts: while it is `moving`, thin glass looks four times a
/// second and reading surfaces twice.
fn pace(since: Duration, moving: bool, thin: bool) -> Duration {
    let t = since.as_secs_f32();
    let ms = if t < 1.0 {
        100.0
    } else if t < 3.0 {
        100.0 + (t - 1.0) * 200.0
    } else {
        500.0
    };
    let most = if moving && thin { 250.0 } else { 500.0 };
    Duration::from_millis(ms.min(most) as u64)
}

/// A card that has been up and left alone this long has settled.
const SETTLED: Duration = Duration::from_secs(10);

/// How long an app that came to the front may take to settle there.
const SWITCHING: Duration = Duration::from_secs(5);

/// How long to wait before the next look when agent cards are the only
/// glass on screen. A card can stay up for hours, over a terminal that
/// never stops printing, so once it has settled what moves behind it is
/// followed once a second and a still desktop every other second.
///
/// `switched` is how long ago another app came to the front. An app may
/// still be drawing itself then, or not yet be known for a private one, so
/// for a few seconds the looks stay at two a second.
fn card_pace(since: Duration, switched: Duration, moving: bool) -> Duration {
    if since < SETTLED {
        pace(since, moving, true)
    } else if switched < SWITCHING {
        Duration::from_millis(500)
    } else if moving {
        Duration::from_secs(1)
    } else {
        Duration::from_secs(2)
    }
}

/// Nobody has touched the PC for this long. Longer than the measure a
/// card's countdown pauses by (agents::nobody_here, 20 s): somebody who
/// reads an answer, or watches a video or an agent's output beside a
/// card, touches nothing either, and would see the glass stand still.
const GONE: Duration = Duration::from_secs(120);

/// Whether nobody is here, as far as the glass goes.
fn away() -> bool {
    crate::agents::idle_for() >= GONE
}

/// Between looks while nobody is here (see `away`).
const AWAY: Duration = Duration::from_secs(30);

/// How soon somebody coming back is noticed. Asking costs one call to
/// Windows and no grab.
const BACK: Duration = Duration::from_secs(1);

/// Whether looks nearly stop: nobody is here, and none of our own windows
/// showed, moved or changed in the last seconds. (A card that arrives
/// while nobody is here still gets its glass as it slides in.)
fn asleep(nobody: bool, since: Duration) -> bool {
    nobody && since >= Duration::from_secs(3)
}

struct Job {
    surfaces: Vec<Surface>,
    /// An agent card, which may stay up for hours (see `card_pace`).
    card: bool,
    /// A surface changed, or the window moved: make its plates again
    /// whatever the grab's fingerprint says.
    dirty: bool,
}

#[derive(Default)]
struct Shared {
    /// The windows with glass on screen.
    wins: HashMap<isize, Job>,
    wake: bool,
    /// Look once now, without going back to the fast pace.
    glance: bool,
    started: bool,
}

static SHARED: Mutex<Option<Shared>> = Mutex::new(None);
static CHANGED: Condvar = Condvar::new();

struct Guard(MutexGuard<'static, Option<Shared>>);

impl std::ops::Deref for Guard {
    type Target = Shared;
    fn deref(&self) -> &Shared {
        self.0.as_ref().expect("set by shared()")
    }
}

impl std::ops::DerefMut for Guard {
    fn deref_mut(&mut self) -> &mut Shared {
        self.0.as_mut().expect("set by shared()")
    }
}

fn shared() -> Guard {
    let mut g = SHARED.lock().unwrap_or_else(|e| e.into_inner());
    if g.is_none() {
        *g = Some(Shared::default());
    }
    Guard(g)
}

/// The glass surfaces a window shows now (UI thread). An empty list means
/// none: the window hid, or went. With no window left the thread sleeps.
/// `card` is whether the window is an agent card.
pub fn set_surfaces(hwnd: isize, surfaces: Vec<Surface>, card: bool) {
    let mut s = shared();
    if surfaces.is_empty() {
        if s.wins.remove(&hwnd).is_none() {
            return;
        }
    } else {
        match s.wins.get_mut(&hwnd) {
            Some(job) if same_surfaces(&job.surfaces, &surfaces) => return,
            Some(job) => {
                job.surfaces = surfaces;
                job.dirty = true;
            }
            None => {
                s.wins.insert(
                    hwnd,
                    Job {
                        surfaces,
                        card,
                        dirty: true,
                    },
                );
            }
        }
        if !s.started {
            s.started = true;
            let spawned = std::thread::Builder::new()
                .name("aeval-glass".into())
                .spawn(run);
            if spawned.is_err() {
                s.started = false;
            }
        }
    }
    s.wake = true;
    drop(s);
    CHANGED.notify_all();
}

/// A window with glass moved (the platform's WM_MOVE): what is behind it
/// is different now.
pub fn nudge(hwnd: isize) {
    let mut s = shared();
    let Some(job) = s.wins.get_mut(&hwnd) else {
        return;
    };
    job.dirty = true;
    s.wake = true;
    drop(s);
    CHANGED.notify_all();
}

/// Another app came to the front: what is behind the glass is probably
/// different now, however slow the pace is.
pub fn glance() {
    let mut s = shared();
    if s.wins.is_empty() {
        return;
    }
    s.glance = true;
    drop(s);
    CHANGED.notify_all();
}

/// What the thread remembers of a window between looks.
#[derive(Clone, Copy, Default, PartialEq)]
struct Seen {
    fingerprint: u64,
    origin: (i32, i32),
    live: bool,
    tone: Tone,
}

/// Looks no closer together than this, however fast a window moves.
const FLOOR: Duration = Duration::from_millis(16);

/// What is behind the glass counts as moving for this long after it last
/// changed (see `pace`).
const MOVING: Duration = Duration::from_secs(1);

/// The count of failed grabs after a pass. One pass is one mark at most,
/// however many windows it grabbed for; a grab that worked clears the
/// count; and the try made now and then while the tier is already solid
/// (`probing`) changes nothing unless it works.
fn count_fails(fails: u32, saw: bool, failed: bool, probing: bool) -> u32 {
    if saw {
        0
    } else if failed && !probing {
        fails.saturating_add(1).min(FAIL_LIMIT)
    } else {
        fails
    }
}

/// Asks Windows not to park the calling thread on the slow cores. A plate
/// takes twice as long there (3 ms for the bar in place of 1.5), and this
/// thread works for a few milliseconds a few times a second, so the fast
/// core costs next to nothing. False where Windows refuses (before
/// Windows 10 1709); the thread then runs wherever it is put.
fn prefer_fast_cores() -> bool {
    use windows_sys::Win32::System::Threading::{
        GetCurrentThread, SetThreadInformation, ThreadPowerThrottling,
        THREAD_POWER_THROTTLING_CURRENT_VERSION, THREAD_POWER_THROTTLING_EXECUTION_SPEED,
        THREAD_POWER_THROTTLING_STATE,
    };
    // The speed control is ours and it is off: never throttled.
    let state = THREAD_POWER_THROTTLING_STATE {
        Version: THREAD_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: THREAD_POWER_THROTTLING_EXECUTION_SPEED,
        StateMask: 0,
    };
    // SAFETY: the calling thread's own pseudo handle, and a structure of
    // the size given that lives through the call.
    unsafe {
        SetThreadInformation(
            GetCurrentThread(),
            ThreadPowerThrottling,
            std::ptr::from_ref(&state).cast(),
            std::mem::size_of::<THREAD_POWER_THROTTLING_STATE>() as u32,
        ) != 0
    }
}

/// The thread. A panic in a pass (a bug in the engine, a grab that goes
/// wrong) must not end glass for the session: the loop starts again with
/// nothing remembered, and every plate is made again.
fn run() {
    prefer_fast_cores();
    while std::panic::catch_unwind(looks).is_err() {
        crate::crash::write("glass", "the glass thread started again");
        {
            let mut s = shared();
            for w in s.wins.values_mut() {
                w.dirty = true;
            }
            s.wake = true;
        }
        // Not in a spin, if the same thing goes wrong every time.
        std::thread::sleep(Duration::from_secs(1));
    }
}

fn looks() {
    let mut seen: HashMap<isize, Seen> = HashMap::new();
    let mut tones: HashMap<isize, Toned> = HashMap::new();
    let mut last_tier = "";
    let mut active = Instant::now();
    let mut moved: Option<Instant> = None;
    let mut switched = Instant::now();
    let mut next = Instant::now();
    let mut retry_at: Option<Instant> = None;
    let mut last_pass: Option<Instant> = None;
    // Nobody is here: `next` is far off, and somebody coming back is
    // watched for meanwhile.
    let mut dozing = false;
    // Kept from look to look, so a look allocates no pixel buffer: the
    // screen copy, its shrunk picture and the engine's working planes.
    let mut grabber = Grabber::new();
    let mut backdrop = Backdrop::default();
    let mut ws = Workspace::default();
    loop {
        // Whether agent cards are all the glass there is on screen.
        let cards;
        let jobs: Vec<(isize, Vec<Surface>, bool)> = {
            let mut s = shared();
            loop {
                if s.wins.is_empty() {
                    // Nothing on screen: nothing to do until a window shows,
                    // and nothing kept for it but the small pictures.
                    s.wake = false;
                    s.glance = false;
                    seen.clear();
                    tones.clear();
                    grabber.release();
                    spares().clear();
                    s = Guard(CHANGED.wait(s.0).unwrap_or_else(|e| e.into_inner()));
                    continue;
                }
                let now = Instant::now();
                if s.wake || s.glance || now >= next {
                    break;
                }
                let wait = next - now;
                let (g, _) = CHANGED
                    .wait_timeout(s.0, if dozing { wait.min(BACK) } else { wait })
                    .unwrap_or_else(|e| e.into_inner());
                s = Guard(g);
                if dozing && !away() {
                    // Somebody is back: as if the window had just shown.
                    // Grabs that failed meanwhile (a locked PC) are tried
                    // again now, not at the next half minute.
                    dozing = false;
                    s.wake = true;
                    retry_at = retry_at.map(|_| Instant::now());
                }
            }
            // Only our own events (a show, a move, a resize, a setting)
            // and somebody coming back bring the fast pace back.
            if s.wake {
                active = Instant::now();
            }
            if s.glance {
                switched = Instant::now();
            }
            s.wake = false;
            s.glance = false;
            cards = s.wins.values().all(|j| j.card);
            s.wins
                .iter_mut()
                .map(|(h, j)| (*h, j.surfaces.clone(), std::mem::take(&mut j.dirty)))
                .collect()
        };
        if let Some(since) = last_pass.map(|t| t.elapsed()) {
            if since < FLOOR {
                std::thread::sleep(FLOOR - since);
            }
        }
        last_pass = Some(Instant::now());
        seen.retain(|h, _| jobs.iter().any(|(j, _, _)| j == h));
        tones.retain(|h, _| jobs.iter().any(|(j, _, _)| j == h));

        // One more try after a run of failures, now and then. The tier the
        // pages hear stays solid until that try works, so it does not blip
        // to live and back every time.
        let fails = FAILS.load(Ordering::Relaxed);
        let mut probing = false;
        if fails >= FAIL_LIMIT {
            let now = Instant::now();
            match retry_at {
                Some(at) if now >= at => {
                    probing = true;
                    retry_at = Some(now + RETRY);
                }
                Some(_) => {}
                None => retry_at = Some(now + RETRY),
            }
        } else {
            retry_at = None;
        }
        // The gate every screen read passes, asked once a pass: nothing is
        // grabbed while a private app is in front.
        let private = crate::privacy::check(crate::privacy::Read::Screen).is_err();
        let facts = Facts::with(private);
        let tier = facts.tier();
        if tier != last_tier {
            if !last_tier.is_empty() {
                tell_pages();
            }
            last_tier = tier;
        }
        let live = tier == "live" || (probing && Facts { fails: 0, ..facts }.tier() == "live");
        let (mut saw, mut failed, mut thin) = (false, false, false);
        // A window wants the other tone and turned too recently: it is
        // looked at again as soon as it may, whatever the pace.
        let mut owed = false;
        for (hwnd, mut surfaces, dirty) in jobs {
            thin |= surfaces
                .iter()
                .any(|s| s.spec.kind == aeval_glass::Kind::Thin);
            let before = seen.get(&hwnd).copied().unwrap_or_default();
            let mut now = Seen {
                live,
                ..Seen::default()
            };
            let mut plates = None;
            if live {
                match look(hwnd, &surfaces, &mut grabber, &mut backdrop) {
                    Look::Gone => continue,
                    Look::Skip => now.live = false,
                    Look::Failed => {
                        failed = true;
                        now.live = false;
                    }
                    Look::Saw(origin) => {
                        saw = true;
                        now.fingerprint = backdrop.fingerprint();
                        now.origin = origin;
                        // A window just shown starts from the tone it last
                        // wore, which its page is still in.
                        let worn = surfaces.first().map_or(Tone::Light, |s| s.spec.tone);
                        let toned = tones.entry(hwnd).or_insert(Toned {
                            tone: worn,
                            since: None,
                        });
                        let want = tone_behind(toned.tone, &surfaces, &backdrop, origin);
                        now.tone = toned.turn(want, Instant::now());
                        owed |= now.tone != want;
                        for s in &mut surfaces {
                            s.spec.tone = now.tone;
                        }
                        if dirty || now != before {
                            let source = Source::Live(&backdrop, origin);
                            plates = Some(render_with(&mut ws, &surfaces, source));
                        }
                    }
                }
            }
            if !now.live && (dirty || before.live || !seen.contains_key(&hwnd)) {
                // Paper is light, and so is the page on it.
                for s in &mut surfaces {
                    s.spec.tone = Tone::Light;
                }
                plates = Some(render_with(&mut ws, &surfaces, Source::solid()));
            }
            if now != before {
                moved = Some(Instant::now());
            }
            seen.insert(hwnd, now);
            if let Some(plates) = plates {
                let _ = crate::shell::platform::post(Box::new(move || {
                    crate::ui::glass::deliver(hwnd, plates);
                }));
            }
        }
        let counted = count_fails(fails, saw, failed, probing);
        if counted != fails {
            FAILS.store(counted, Ordering::Relaxed);
        }
        let moving = moved.is_some_and(|t| t.elapsed() < MOVING);
        let since = active.elapsed();
        // The try after a run of failures worked: the next look tells the
        // pages and takes the usual pace.
        let healed = probing && saw;
        dozing = !facts.settled() && !healed && !owed && asleep(away(), since);
        next = Instant::now()
            + if healed {
                Duration::from_millis(100)
            } else if dozing {
                AWAY
            } else if live && !probing {
                let wait = if cards {
                    card_pace(since, switched.elapsed(), moving)
                } else {
                    pace(since, moving, thin)
                };
                if owed {
                    wait.min(TONE_HOLD)
                } else {
                    wait
                }
            } else if facts.settled() {
                // Solid until a setting changes, and that wakes us.
                Duration::from_secs(3600)
            } else if facts.private_app {
                // A private app is in front: look again soon, which costs
                // no grab.
                Duration::from_millis(500)
            } else {
                // The grab keeps failing: nothing to do until the next try.
                retry_at
                    .map(|at| at.saturating_duration_since(Instant::now()))
                    .unwrap_or(RETRY)
                    .max(Duration::from_millis(500))
            };
    }
}

/// The tier changed under the pages: they hear it from the UI thread's
/// side of the shell, as every other event.
fn tell_pages() {
    let labels: Vec<String> = pages().iter().cloned().collect();
    let payload = tier_payload();
    let app = AppHandle::get();
    for l in labels {
        let _ = app.emit_to(l.as_str(), "glass:tier", payload.clone());
    }
}

enum Look {
    /// The window is no more.
    Gone,
    /// Nothing to grab just now (the window is off every screen): paper,
    /// and no mark against capture.
    Skip,
    Failed,
    /// The grab is in the thread's backdrop; this is where the window's
    /// client area is on screen.
    Saw((i32, i32)),
}

/// Grabs what is behind a window's surfaces. The caller has asked the
/// privacy gate in this same pass (`looks`): this is only reached while no
/// private app is in front.
fn look(hwnd: isize, surfaces: &[Surface], grabber: &mut Grabber, into: &mut Backdrop) -> Look {
    let Some(origin) = crate::shell::platform::client_origin(hwnd) else {
        return Look::Gone;
    };
    let Some(b) = grab_box(surfaces) else {
        return Look::Skip;
    };
    // Windows would not hide this window from capture: a grab would hold
    // the window itself, glass over its own picture. Paper instead.
    if crate::windows::flags::shows_in_capture(hwnd) {
        return Look::Skip;
    }
    // Only what is on a screen can be grabbed; the engine repeats the edge
    // for a surface that hangs off it.
    let (sx, sy, sw, sh) = crate::shell::sys::virtual_screen();
    let x0 = origin.0.saturating_add(b.0).max(sx);
    let y0 = origin.1.saturating_add(b.1).max(sy);
    let x1 = origin.0.saturating_add(b.2).min(sx + sw);
    let y1 = origin.1.saturating_add(b.3).min(sy + sh);
    if x1 <= x0 || y1 <= y0 {
        return Look::Skip;
    }
    let rect = crate::capture::PxRect {
        x: x0,
        y: y0,
        width: x1 - x0,
        height: y1 - y0,
    };
    match grabber.grab(rect) {
        Ok(v) => {
            into.refill_bgra(v.bgra, v.width, v.height, v.stride, x0, y0);
            Look::Saw(origin)
        }
        Err(_) => Look::Failed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aeval_glass::Kind;

    fn facts() -> Facts {
        Facts {
            can_hide: true,
            k: 0.75,
            ..Facts::default()
        }
    }

    #[test]
    fn the_glass_thread_may_ask_for_the_fast_cores() {
        // On its own thread, so the test runner's thread keeps its setting.
        let asked = std::thread::spawn(prefer_fast_cores).join().unwrap();
        assert!(asked, "Windows refused to lift the thread's speed throttle");
    }

    #[test]
    fn intensity_defaults_to_liquid() {
        assert_eq!(intensity(), 0.75);
    }

    #[test]
    fn live_when_nothing_stands_in_the_way() {
        let f = facts();
        assert_eq!(f.tier(), "live");
        assert!(f.reasons().is_empty());
    }

    #[test]
    fn each_reason_makes_it_solid() {
        let cases = [
            (
                Facts {
                    can_hide: false,
                    ..facts()
                },
                "capture-visible",
            ),
            (
                Facts {
                    high_contrast: true,
                    ..facts()
                },
                "high-contrast",
            ),
            (
                Facts {
                    fails: FAIL_LIMIT,
                    ..facts()
                },
                "capture-failed",
            ),
            (
                Facts {
                    private_app: true,
                    ..facts()
                },
                "private-app",
            ),
        ];
        for (f, why) in cases {
            assert_eq!(f.tier(), "solid", "{why}");
            assert_eq!(f.reasons(), vec![why]);
        }
        // Two failed grabs are not yet a reason.
        let two = Facts {
            fails: FAIL_LIMIT - 1,
            ..facts()
        };
        assert_eq!(two.tier(), "live");
    }

    #[test]
    fn none_and_the_solid_choice_are_solid_without_a_reason() {
        for f in [
            Facts { k: 0.0, ..facts() },
            Facts {
                surface_solid: true,
                ..facts()
            },
        ] {
            assert_eq!(f.tier(), "solid");
            assert!(f.reasons().is_empty());
        }
    }

    #[test]
    fn pages_are_remembered_until_forgotten() {
        pages().insert("test-page".into());
        assert!(pages().contains("test-page"));
        forget("test-page");
        assert!(!pages().contains("test-page"));
    }

    #[test]
    fn the_pace_eases_from_ten_a_second_to_two() {
        let ms = Duration::from_millis;
        for thin in [false, true] {
            assert_eq!(pace(ms(0), false, thin), ms(100));
            assert_eq!(pace(ms(900), false, thin), ms(100));
            assert_eq!(pace(ms(2000), false, thin), ms(300));
            assert_eq!(pace(ms(3000), false, thin), ms(500));
            assert_eq!(pace(ms(600_000), false, thin), ms(500));
        }
    }

    #[test]
    fn a_backdrop_that_keeps_changing_does_not_hold_ten_a_second() {
        let ms = Duration::from_millis;
        // A video behind the bar, long after the bar was shown: four looks
        // a second for thin glass, two for a reading surface. It used to
        // be ten for as long as the video ran.
        assert_eq!(pace(ms(600_000), true, true), ms(250));
        assert_eq!(pace(ms(600_000), true, false), ms(500));
        // Just after our own show or move it is still ten.
        assert_eq!(pace(ms(200), true, true), ms(100));
        assert_eq!(pace(ms(200), true, false), ms(100));
    }

    #[test]
    fn a_card_left_up_is_looked_behind_far_less() {
        let ms = Duration::from_millis;
        let long = ms(3_600_000);
        // As it arrives it is as quick as any other thin glass.
        for since in [0, 900, 2000, 3000, 9999] {
            for moving in [false, true] {
                let any = pace(ms(since), moving, true);
                assert_eq!(card_pace(ms(since), long, moving), any);
            }
        }
        // Settled: a caret or a log behind it used to hold it at four
        // looks a second for as long as it was up.
        assert_eq!(card_pace(SETTLED, long, true), ms(1000));
        assert_eq!(card_pace(long, long, true), ms(1000));
        assert_eq!(card_pace(SETTLED, long, false), ms(2000));
        // Another app has just come to the front.
        assert_eq!(card_pace(long, ms(250), false), ms(500));
        assert_eq!(card_pace(long, SWITCHING, false), ms(2000));
    }

    #[test]
    fn looks_nearly_stop_only_when_nobody_is_here() {
        let s = Duration::from_secs;
        assert!(asleep(true, s(3)));
        assert!(!asleep(false, s(36_000)));
        // A card that arrives while nobody is here still gets its glass.
        assert!(!asleep(true, s(1)));
    }

    #[test]
    fn a_pass_is_one_failure_however_many_windows_it_grabbed_for() {
        // Three windows failing in one pass used to reach the limit at
        // once: count_fails is called once a pass.
        assert_eq!(count_fails(0, false, true, false), 1);
        assert_eq!(count_fails(FAIL_LIMIT - 1, false, true, false), FAIL_LIMIT);
        assert_eq!(count_fails(FAIL_LIMIT, false, true, false), FAIL_LIMIT);
        // A grab that worked clears the count, also when another failed.
        assert_eq!(count_fails(2, true, true, false), 0);
        // Nothing grabbed (a private app, off screen): no change.
        assert_eq!(count_fails(2, false, false, false), 2);
    }

    #[test]
    fn the_retry_keeps_the_tier_solid_until_it_works() {
        // The try made every 30 s used to lower the count first, so the
        // pages heard "live" and then "solid" again each time.
        assert_eq!(count_fails(FAIL_LIMIT, false, true, true), FAIL_LIMIT);
        let failing = Facts {
            fails: count_fails(FAIL_LIMIT, false, true, true),
            ..facts()
        };
        assert_eq!(failing.tier(), "solid");
        assert_eq!(count_fails(FAIL_LIMIT, true, false, true), 0);
    }

    #[test]
    fn high_contrast_is_news_only_when_it_changes() {
        let was = high_contrast();
        assert!(!note_high_contrast(was));
        assert!(note_high_contrast(!was));
        assert_eq!(high_contrast(), !was);
        // The contrast theme's colours are there exactly while it is on.
        assert_eq!(contrast().is_some(), !was);
        assert!(!note_high_contrast(!was));
        assert!(note_high_contrast(was));
        assert_eq!(contrast().is_some(), was);
    }

    #[test]
    fn a_contrast_plate_is_the_theme_s_window_and_text_colours() {
        let c = Contrast {
            window: [0, 0, 0],
            text: [255, 255, 255],
            ..Contrast::default()
        };
        let s = surface(0, 0, 0, 120, 48, 10);
        let plates = render_with(&mut Workspace::default(), &[s], Source::Plain(c.plain()));
        let px = |x: u32, y: u32| {
            let i = ((y * plates[0].buf.width() + x) * 4) as usize;
            let b = plates[0].buf.as_bytes();
            [b[i], b[i + 1], b[i + 2], b[i + 3]]
        };
        // The margin holds no shadow, the edge is the text colour, the
        // inside the window colour.
        assert_eq!(px(2, 34), [0, 0, 0, 0]);
        assert_eq!(px(10, 34), [255, 255, 255, 255]);
        assert_eq!(px(70, 34), [0, 0, 0, 255]);
    }

    #[test]
    fn a_plate_is_written_into_a_buffer_handed_back() {
        // Sizes no other test renders, since the spare list is shared.
        let (w, h) = (613, 127);
        let mut kept = Vec::new();
        for _ in 0..3 {
            kept.push(SharedPixelBuffer::<Rgba8Pixel>::new(w, h));
        }
        // More than the list may hold: the oldest go.
        for n in 0..SPARE_MOST as u32 + 3 {
            kept.push(SharedPixelBuffer::<Rgba8Pixel>::new(600 + n, 9));
        }
        trim(&mut kept);
        assert_eq!(kept.len(), SPARE_MOST);
        assert!(kept.iter().all(|b| b.height() == 9), "the oldest went");
        // Nor more bytes than allowed: two 16 MB buffers do not both stay.
        let mut big = vec![
            SharedPixelBuffer::<Rgba8Pixel>::new(2048, 2048),
            SharedPixelBuffer::<Rgba8Pixel>::new(2048, 2048),
        ];
        trim(&mut big);
        assert_eq!(big.len(), 1);

        // A buffer handed back is the one the next plate of its size is
        // written into: the same memory, not new memory.
        let mut mine = SharedPixelBuffer::<Rgba8Pixel>::new(w, h);
        let at = mine.make_mut_bytes().as_ptr();
        give_back(mine);
        let mut again = spare(w, h);
        assert_eq!(again.make_mut_bytes().as_ptr(), at);
        // And it is gone from the list: a second ask gets new memory.
        let mut other = spare(w, h);
        assert_ne!(other.make_mut_bytes().as_ptr(), at);
    }

    #[test]
    fn what_only_a_setting_can_change_is_settled() {
        for f in [
            Facts { k: 0.0, ..facts() },
            Facts {
                surface_solid: true,
                ..facts()
            },
            Facts {
                can_hide: false,
                ..facts()
            },
            // High contrast used to be polled twice a second.
            Facts {
                high_contrast: true,
                ..facts()
            },
        ] {
            assert!(f.settled());
        }
        assert!(!facts().settled());
        assert!(!Facts {
            private_app: true,
            ..facts()
        }
        .settled());
    }

    fn surface(slot: usize, x: i32, y: i32, w: u32, h: u32, bleed: u32) -> Surface {
        Surface {
            slot,
            spec: Spec {
                width: w,
                height: h,
                radius: 12.0,
                kind: Kind::Thin,
                tone: Tone::Light,
                opaque: false,
                bleed: [bleed; 4],
                room: [bleed; 4],
                k: 0.75,
                scale: 1.0,
            },
            x,
            y,
        }
    }

    #[test]
    fn the_grab_covers_every_plate_and_its_reach() {
        let a = surface(0, 10, 20, 100, 40, 8);
        let b = surface(1, 200, 90, 60, 30, 0);
        let (ra, rb) = (
            aeval_glass::reach(&a.spec) as i32,
            aeval_glass::reach(&b.spec) as i32,
        );
        assert!(ra > 0);
        let g = grab_box(&[a, b]).unwrap();
        // The shape and its reach on every side. The 8 px of shadow round
        // the first one are not grabbed: the engine reads nothing there.
        assert_eq!(g.0, 10 - ra);
        assert_eq!(g.1, 20 - ra);
        assert_eq!(g.2, 260 + rb);
        assert_eq!(g.3, 120 + rb);
        assert_eq!(grab_box(&[]), None);
        // And that is all the engine reads: a grab of exactly this box
        // gives the plate a grab of the whole screen gives.
        let desk: Vec<u8> = (0..700 * 500 * 4).map(|i| (i * 31 % 253) as u8).collect();
        let whole = Backdrop::from_rgba(&desk, 700, 500, 0, 0);
        let one = grab_box(&[a]).unwrap();
        // The window sits where the box starts on the cell grid, so the cut
        // grab and the whole one shrink to the same cells.
        let origin = (240 - one.0.rem_euclid(4), 200 - one.1.rem_euclid(4));
        let (x0, y0) = (origin.0 + one.0, origin.1 + one.1);
        let (w, h) = ((one.2 - one.0) as usize, (one.3 - one.1) as usize);
        let mut crop = Vec::with_capacity(w * h * 4);
        for y in 0..h {
            let from = ((y0 as usize + y) * 700 + x0 as usize) * 4;
            crop.extend_from_slice(&desk[from..from + w * 4]);
        }
        let part = Backdrop::from_rgba(&crop, w, h, x0, y0);
        let full = render(&[a], Some((&whole, origin)));
        let cut = render(&[a], Some((&part, origin)));
        // (To a level or two: past the box only the far tail of the blur
        // can tell that the edge repeats.)
        let worst = full[0]
            .buf
            .as_bytes()
            .iter()
            .zip(cut[0].buf.as_bytes())
            .map(|(a, b)| a.abs_diff(*b))
            .max()
            .unwrap();
        assert!(worst <= 2, "the cut grab is off by {worst} levels");
    }

    #[test]
    fn the_tone_is_the_whole_window_s_and_does_not_flicker() {
        let grey = |v: u8| Backdrop::from_rgba(&vec![v; 400 * 300 * 4], 400, 300, 0, 0);
        let a = surface(0, 10, 10, 200, 60, 0);
        let b = surface(1, 10, 100, 200, 60, 0);
        let look = |now, v| tone_behind(now, &[a, b], &grey(v), (20, 20));
        assert_eq!(look(Tone::Light, 20), Tone::Dark);
        assert_eq!(look(Tone::Dark, 235), Tone::Light);
        // Round the middle it stays what it was, either way.
        for v in [112, 125, 128, 131, 143] {
            assert_eq!(look(Tone::Light, v), Tone::Light, "{v}");
            assert_eq!(look(Tone::Dark, v), Tone::Dark, "{v}");
        }
        // One tone for all its surfaces: a bright window behind one of two
        // and a dark one behind the other is one answer, from the mean.
        let mut desk = vec![255u8; 400 * 300 * 4];
        desk[..400 * 100 * 4].fill(0);
        let split = Backdrop::from_rgba(&desk, 400, 300, 0, 0);
        assert_eq!(tone_behind(Tone::Dark, &[b], &split, (20, 20)), Tone::Light);
        assert_eq!(
            tone_behind(Tone::Dark, &[a, b], &split, (20, 20)),
            Tone::Dark
        );
        // Off the grab there is nothing to go by.
        assert_eq!(
            tone_behind(Tone::Dark, &[a], &split, (9000, 9000)),
            Tone::Dark
        );
    }

    #[test]
    fn a_tone_is_held_for_a_moment() {
        let t0 = Instant::now();
        let ms = Duration::from_millis;
        let mut t = Toned {
            tone: Tone::Light,
            since: None,
        };
        // The first look after a show turns at once.
        assert_eq!(t.turn(Tone::Dark, t0), Tone::Dark);
        // A flash of white behind it does not turn it back and forth.
        assert_eq!(t.turn(Tone::Light, t0 + ms(100)), Tone::Dark);
        assert_eq!(t.turn(Tone::Light, t0 + TONE_HOLD - ms(1)), Tone::Dark);
        assert_eq!(t.turn(Tone::Light, t0 + TONE_HOLD), Tone::Light);
    }

    #[test]
    fn hearing_the_tone_back_is_no_new_surface() {
        let a = surface(0, 10, 10, 200, 60, 0);
        let mut dark = a;
        dark.spec.tone = Tone::Dark;
        assert!(same_surfaces(&[a], &[dark]));
        assert!(!same_surfaces(&[a], &[surface(0, 11, 10, 200, 60, 0)]));
        assert!(!same_surfaces(&[a], &[a, dark]));
    }

    #[test]
    fn plates_come_out_at_the_plate_size_for_both_tiers() {
        let s = surface(3, 40, 30, 120, 48, 10);
        let solid = render(&[s], None);
        assert_eq!(solid.len(), 1);
        assert_eq!(solid[0].slot, 3);
        assert_eq!((solid[0].buf.width(), solid[0].buf.height()), (140, 68));
        // The corner of the bleed holds nothing; the middle is whole.
        let px = |r: &Rendered, x: u32, y: u32| {
            let i = ((y * r.buf.width() + x) * 4) as usize;
            r.buf.as_bytes()[i + 3]
        };
        assert_eq!(px(&solid[0], 0, 0), 0);
        assert_eq!(px(&solid[0], 70, 34), 255);

        let desk = vec![200u8; 400 * 300 * 4];
        let back = Backdrop::from_rgba(&desk, 400, 300, 0, 0);
        let live = render(&[s], Some((&back, (100, 100))));
        assert_eq!((live[0].buf.width(), live[0].buf.height()), (140, 68));
        assert_eq!(px(&live[0], 70, 34), 255);
    }
}
