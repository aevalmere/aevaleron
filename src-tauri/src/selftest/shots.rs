//! The page shots: every page's Slint component, built with made-up data in
//! a window that never shows, drawn over a pretend desktop and written as
//! PNGs. They are how a design change is judged without running the app.
//!
//! Run it alone and on one thread (it owns the UI thread while it runs):
//!
//! ```text
//! powershell -NoProfile -Command "& '<scratchpad>/cargo-env.ps1' '<worktree>' test --color never --lib selftest::shots::pages '--' --ignored --exact --test-threads=1 --nocapture"
//! ```
//!
//! (`-Command` and the quoted `'--'`: with `-File`, PowerShell takes the
//! bare `--` for itself and the run fails before cargo starts.)
//!
//! Set `AEVAL_SHOT_ONLY` to part of a scene's name (`answer`, `settings-voice`)
//! to shoot only those.
//!
//! Set `AEVAL_SHOT_CONTRAST` to `night` or `desert` to shoot the pages in
//! one of Windows' contrast themes instead: `<scene>-<night|desert>.png`,
//! once each (the desktop behind makes no difference to them).
//!
//! Set `AEVAL_SHOT_GLASS` to shoot at another stop of the Glass slider
//! (`1.0` is Very liquid, 0.75 the default).
//!
//! The tone of every page (light glass or dark) is what the app itself would
//! decide over that desktop: nothing here asks for one.
//!
//! Beside the PNGs, in `a11y/<scene>.txt`, is what a screen reader is told
//! about each scene: the accessibility tree as an outline, then every
//! control in it that has no name.
//!
//! The PNGs go to `<cargo target dir>/shots/pages` (`C:\ct\native\shots\pages`
//! with the lane wrapper), or to `AEVAL_PAGE_SHOTS` when that is set. Each
//! scene is shot over a bright desktop and a dark one, at 100%, and the bar
//! and the answer window at 150% as well:
//! `<scene>-<bright|dark>-g<stop>[@150].png`, where the stop is the Glass
//! slider's in hundredths: `g75` is Liquid, what the app starts at, and
//! `g100` Very liquid.
//!
//! What it does not do: show a window (the platform makes every window
//! hidden and nothing here shows one), start the tray, the hotkeys, a pipe or
//! the store, or touch a page's Rust module. A page here is its Slint
//! component and the properties this file sets, so a property a page lane
//! renames is a compile error in the scene that sets it, and nowhere else.
//!
//! To add a scene: a builder that opens the component with `Stage::page`
//! (`Stage::open` for a component that is not one of the app's pages),
//! fills it and returns `live(..)`, and a line in `SCENES`.

#![cfg(test)]

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{
    ComponentHandle, Image, LogicalPosition, ModelRc, PhysicalSize, Rgba8Pixel, SharedPixelBuffer,
    SharedString, VecModel,
};

use crate::shell::platform::{self, Spec};
use crate::ui::a11y::{self, contrast::Palette};
use crate::ui::{
    AgentRow, AgentsWindow, BarWindow, BlankWindow, BuddyAction, BuddyWindow, HistRow,
    HistoryWindow, LensWindow, ModelRow, NoteWindow, OutButton, OutMenuRow, OutRow, OutputWindow,
    SetAppRow, SetChoice, SetCliRow, SetComboView, SetProvAction, SetProvRow, SetRoleRow,
    SetShortcutRow, SetToggle, SettingsState, SettingsWindow, Theme, VoicePillWindow,
};

/// The pretend desktop, in logical pixels.
const DESK: (f32, f32) = (1280.0, 800.0);
/// Desktop kept around a window in its PNG.
const MARGIN: f32 = 56.0;
/// After a page is built: its first size and scale arrive, and its
/// entrance (360 ms at most) ends.
const SETTLE: Duration = Duration::from_millis(520);
/// After a resize or a new plate.
const BEAT: Duration = Duration::from_millis(120);
/// After a poke: longer than the tooltip's delay and its fade.
const TIP_WAIT: Duration = Duration::from_millis(760);
const UI_WAIT: Duration = Duration::from_secs(30);

// ------------------------------------------------------------------ glass

/// What the shots ask of the glass engine.
enum GlassStep<'a> {
    /// The picture behind every window from now on; None goes back to the
    /// real screen.
    Desktop(Option<&'a Pic>),
    /// Where a window's top-left is on that picture, in physical pixels.
    Origin(isize, i32, i32),
    /// Render the plates of every surface now, on this thread.
    Flush,
    /// Pretend this contrast theme is on (None: off).
    Contrast(Option<Palette>),
}

/// The one place the shots meet the glass engine (`crate::ui::glass`).
/// Runs on the UI thread, before each snapshot, in this order: the desktop,
/// where the window is on it, then the flush that renders the plates.
fn glass(step: GlassStep<'_>) {
    use crate::ui::glass::{shot_desktop, shot_flush, shot_origin, ShotDesktop};
    match step {
        GlassStep::Desktop(desk) => shot_desktop(desk.map(|p| ShotDesktop {
            width: p.w,
            height: p.h,
            rgba: p.rgba.clone(),
        })),
        GlassStep::Origin(hwnd, x, y) => shot_origin(hwnd, x, y),
        GlassStep::Flush => shot_flush(),
        GlassStep::Contrast(p) => {
            crate::ui::glass::shot_contrast(p.map(|p| p.for_glass()));
        }
    }
}

// --------------------------------------------------------------- pictures

/// Straight-alpha RGBA, top row first.
#[derive(Clone)]
struct Pic {
    w: u32,
    h: u32,
    rgba: Vec<u8>,
}

impl Pic {
    fn at(&self, x: i32, y: i32) -> [u8; 4] {
        if x < 0 || y < 0 || x >= self.w as i32 || y >= self.h as i32 {
            return [0, 0, 0, 0];
        }
        let i = (y as usize * self.w as usize + x as usize) * 4;
        [
            self.rgba[i],
            self.rgba[i + 1],
            self.rgba[i + 2],
            self.rgba[i + 3],
        ]
    }
}

fn write_png(path: &Path, p: &Pic) -> Result<(), String> {
    let file = std::fs::File::create(path).map_err(|e| e.to_string())?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), p.w, p.h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut out = enc.write_header().map_err(|e| e.to_string())?;
    out.write_image_data(&p.rgba).map_err(|e| e.to_string())
}

fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// How far (px) a point is outside a rounded rectangle; negative inside.
fn round_rect_distance(x: f32, y: f32, rect: (f32, f32, f32, f32), radius: f32) -> f32 {
    let (rx, ry, rw, rh) = rect;
    let qx = (x - (rx + rw / 2.0)).abs() - (rw / 2.0 - radius);
    let qy = (y - (ry + rh / 2.0)).abs() - (rh / 2.0 - radius);
    let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
    outside + qx.max(qy).min(0.0) - radius
}

fn mix(under: [u8; 4], over: [f32; 3], alpha: f32) -> [u8; 4] {
    let ch = |u: u8, o: f32| (f32::from(u) + (o - f32::from(u)) * alpha).round() as u8;
    [
        ch(under[0], over[0]),
        ch(under[1], over[1]),
        ch(under[2], over[2]),
        255,
    ]
}

/// The part `crop` (x, y, w, h in desktop pixels) of the desktop with the
/// window's snapshot on it at `at`. A layered window is laid over by its
/// own alpha, since it draws its own shape and shadow. An opaque one gets
/// what DWM gives it on Windows 11: corners rounded at 8 DIP and the
/// system's soft shadow, here close enough to judge by, not exact.
fn compose(
    desk: &Pic,
    shot: &Pic,
    at: (i32, i32),
    layered: bool,
    crop: (i32, i32, u32, u32),
    scale: f32,
) -> Pic {
    let (cx, cy, cw, ch) = crop;
    let rect = (at.0 as f32, at.1 as f32, shot.w as f32, shot.h as f32);
    let radius = 8.0 * scale;
    let mut out = Vec::with_capacity(cw as usize * ch as usize * 4);
    for j in 0..ch as i32 {
        for i in 0..cw as i32 {
            let (x, y) = (cx + i, cy + j);
            let mut px = desk.at(x, y);
            px[3] = 255;
            let s = shot.at(x - at.0, y - at.1);
            if layered {
                let a = f32::from(s[3]) / 255.0;
                if a > 0.0 {
                    px = mix(px, [f32::from(s[0]), f32::from(s[1]), f32::from(s[2])], a);
                }
            } else {
                let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
                let d = round_rect_distance(fx, fy, rect, radius);
                if d > -1.0 {
                    let low = round_rect_distance(fx, fy - 14.0 * scale, rect, radius);
                    let wide = 0.24 * (1.0 - smoothstep(-12.0 * scale, 46.0 * scale, low));
                    let near = 0.12 * (1.0 - smoothstep(-1.0, 6.0 * scale, d));
                    let shade = 1.0 - (1.0 - wide) * (1.0 - near);
                    px = mix(px, [0.0, 0.0, 0.0], shade);
                }
                let cover = (0.5 - d).clamp(0.0, 1.0) * f32::from(s[3]) / 255.0;
                if cover > 0.0 {
                    px = mix(
                        px,
                        [f32::from(s[0]), f32::from(s[1]), f32::from(s[2])],
                        cover,
                    );
                }
            }
            out.extend_from_slice(&px);
        }
    }
    Pic {
        w: cw,
        h: ch,
        rgba: out,
    }
}

// ----------------------------------------------------------- the UI thread

/// A page that is up: its hidden window and what keeps it alive.
struct Live {
    hwnd: isize,
    held: Box<dyn Held>,
    /// Pointer or keys to send once the page has settled (a hover, a press,
    /// Tab), or a page's own function to call.
    poke: Option<Box<dyn Fn()>>,
}

trait Held {
    fn window(&self) -> &slint::Window;
    /// The height the page asks for, in logical pixels, when it sizes its
    /// own window.
    fn wants(&self) -> Option<f32>;
    /// Lets go of the component, so dropping it destroys the window.
    fn done(&self);
}

struct Page<T: ComponentHandle> {
    c: T,
    wants: Option<fn(&T) -> f32>,
}

impl<T: ComponentHandle + 'static> Held for Page<T> {
    fn window(&self) -> &slint::Window {
        self.c.window()
    }

    fn wants(&self) -> Option<f32> {
        self.wants.map(|f| f(&self.c))
    }

    fn done(&self) {
        let _ = self.c.hide();
    }
}

fn live<T: ComponentHandle + 'static>(c: T, hwnd: isize, wants: Option<fn(&T) -> f32>) -> Live {
    Live {
        hwnd,
        held: Box::new(Page { c, wants }),
        poke: None,
    }
}

/// Sets a window's tone: true is dark.
type TurnTone = Box<dyn Fn(bool)>;

thread_local! {
    /// The page being shot.
    static LIVE: RefCell<Option<Live>> = const { RefCell::new(None) };
    /// Turns the kit's tone while the kit is up. It has no glass surface to
    /// take one from.
    static KIT_TONE: RefCell<Option<TurnTone>> = const { RefCell::new(None) };
    /// A window that outlives every scene: the shell ends the loop when the
    /// last labelled window goes (shell::forget_label).
    static KEEPER: RefCell<Option<Live>> = const { RefCell::new(None) };
}

fn drop_live() {
    if let Some(l) = LIVE.with(|l| l.borrow_mut().take()) {
        l.held.done();
    }
}

/// Runs `f` on the UI thread and waits for what it returns. An error when
/// it panicked there or the loop did not get to it.
fn on_ui<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> Result<R, String> {
    let (tx, rx) = mpsc::channel();
    platform::post(Box::new(move || {
        let _ = tx.send(f());
    }))
    .map_err(|_| "the UI thread takes no tasks".to_string())?;
    rx.recv_timeout(UI_WAIT)
        .map_err(|_| "the UI thread did not answer (a panic there, or it is stuck)".to_string())
}

fn px(logical: f32, scale: f32) -> i32 {
    (logical * scale).round().max(1.0) as i32
}

/// What a scene's builder is handed.
struct Stage {
    scale: f32,
}

impl Stage {
    /// A hidden window of `size` logical pixels holding the component
    /// `new` makes. `layered` as the app makes that page's window
    /// (ui::kind_of): it decides how the shot is laid on the desktop.
    fn open<T: ComponentHandle + 'static>(
        &self,
        label: &str,
        layered: bool,
        size: (f32, f32),
        new: impl FnOnce() -> Result<T, slint::PlatformError>,
    ) -> Result<(T, isize), String> {
        let spec = Spec {
            label: format!("shot-{label}"),
            layered,
            rect: (0, 0, px(size.0, self.scale), px(size.1, self.scale)),
            maximizable: false,
            no_activate: true,
            title: "Aevaleron shot".into(),
        };
        crate::ui::create(spec, new)
    }

    /// The same for one of the app's pages: its glass surfaces are
    /// connected to the engine, as the page's own constructor does.
    fn page<T: ComponentHandle + 'static>(
        &self,
        label: &str,
        layered: bool,
        size: (f32, f32),
        new: impl FnOnce() -> Result<T, slint::PlatformError>,
    ) -> Result<(T, isize), String>
    where
        for<'a> crate::ui::Glass<'a>: slint::Global<'a, T>,
        for<'a> Theme<'a>: slint::Global<'a, T>,
    {
        let (c, hwnd) = self.open(label, layered, size, new)?;
        crate::ui::glass::attach(&c, hwnd);
        // The contrast theme the run pretends, if any (contrast_theme).
        a11y::contrast::apply(&c);
        Ok((c, hwnd))
    }
}

/// 100% text, motion on: the same for every shot, whatever this PC is set
/// to. The tone is left to the glass.
fn paper(t: &Theme<'_>) {
    t.set_text_scale(1.0);
    t.set_reduced_motion(false);
}

fn ss(s: &str) -> SharedString {
    s.into()
}

fn model<T: Clone + 'static>(v: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(v))
}

fn strs(v: &[&str]) -> ModelRc<SharedString> {
    model(v.iter().map(|s| ss(s)).collect())
}

fn point(x: f32, y: f32) -> LogicalPosition {
    LogicalPosition::new(x, y)
}

// ------------------------------------------------------------------ scenes

/// Where a window sits on the pretend desktop, in logical pixels.
#[derive(Clone, Copy)]
enum At {
    /// Centred across, its top at this y.
    Top(f32),
    /// Centred across, its bottom this far from the desktop's.
    Bottom(f32),
    Centre,
    Xy(f32, f32),
}

struct Scene {
    name: &'static str,
    /// Per-pixel alpha, as the app makes this page's window.
    layered: bool,
    at: At,
    /// Also shot at 150%.
    hi: bool,
    /// The tallest a page that sizes itself may get, in logical pixels.
    max_height: f32,
    /// For a window as big as the display: the part of it worth keeping
    /// (x, y, w, h in logical pixels of the window).
    crop: Option<(f32, f32, f32, f32)>,
    build: fn(&Stage) -> Result<Live, String>,
}

const fn scene(
    name: &'static str,
    layered: bool,
    at: At,
    build: fn(&Stage) -> Result<Live, String>,
) -> Scene {
    Scene {
        name,
        layered,
        at,
        hi: false,
        max_height: 720.0,
        crop: None,
        build,
    }
}

const fn hi(mut s: Scene) -> Scene {
    s.hi = true;
    s
}

const fn cropped(mut s: Scene, crop: (f32, f32, f32, f32)) -> Scene {
    s.crop = Some(crop);
    s
}

/// The bar opens over the document's edge, so half of it has busy text
/// behind it and half has wallpaper.
const BAR_AT: At = At::Top(132.0);
const ANSWER_AT: At = At::Xy(430.0, 40.0);
/// The agents card hangs 16 px under the top of the screen; its window is
/// 24 px larger on every side, for the card's shadow.
const CARD_AT: At = At::Top(-8.0);

static SCENES: &[Scene] = &[
    hi(scene("bar-first-run", true, BAR_AT, bar_first_run)),
    hi(scene("bar-typed-task", true, BAR_AT, bar_typed_task)),
    hi(scene("bar-model-list", true, BAR_AT, bar_model_list)),
    scene("bar-menu", true, BAR_AT, bar_menu),
    scene("bar-starting", true, BAR_AT, bar_starting),
    scene("bar-area-ring", true, BAR_AT, bar_area_ring),
    scene("bar-long", true, BAR_AT, bar_long),
    scene("bar-flipped", true, At::Bottom(20.0), bar_flipped),
    scene("bar-hud", true, BAR_AT, bar_hud),
    scene("orb", true, At::Xy(742.0, 250.0), orb),
    hi(scene("answer-waiting", false, ANSWER_AT, answer_waiting)),
    hi(scene(
        "answer-streaming",
        false,
        ANSWER_AT,
        answer_streaming,
    )),
    scene("answer-quiet", false, ANSWER_AT, answer_quiet),
    hi(scene("answer-done", false, ANSWER_AT, answer_done)),
    scene("answer-done-end", false, ANSWER_AT, answer_done_end),
    scene("answer-wide-keys", false, ANSWER_AT, answer_wide_keys),
    scene("answer-menu", false, ANSWER_AT, answer_menu),
    scene("answer-follow-up", false, ANSWER_AT, answer_follow_up),
    hi(scene("answer-error", false, ANSWER_AT, answer_error)),
    scene("answer-retrying", false, ANSWER_AT, answer_retrying),
    hi(scene("answer-task-confirm", false, ANSWER_AT, answer_task)),
    scene("answer-task-hold", false, ANSWER_AT, answer_task_hold),
    scene("answer-done-tip", false, ANSWER_AT, answer_tip),
    scene("history-rows", false, At::Centre, history_rows),
    scene("history-menu", false, At::Centre, history_menu),
    scene("history-empty", false, At::Centre, history_empty),
    scene("settings-providers", false, At::Centre, settings_providers),
    scene("settings-models", false, At::Centre, settings_models),
    scene("settings-answers", false, At::Centre, settings_answers),
    scene("settings-tasks", false, At::Centre, settings_tasks),
    scene("settings-voice", false, At::Centre, settings_voice),
    scene("settings-agents", false, At::Centre, settings_agents),
    scene("settings-privacy", false, At::Centre, settings_privacy),
    scene("settings-shortcuts", false, At::Centre, settings_shortcuts),
    scene("settings-general", false, At::Centre, settings_general),
    scene("settings-advanced", false, At::Centre, settings_advanced),
    scene(
        "settings-model-filter",
        false,
        At::Centre,
        settings_model_filter,
    ),
    scene(
        "settings-agents-replace",
        false,
        At::Centre,
        settings_agents_replace,
    ),
    scene(
        "settings-agents-replaced",
        false,
        At::Centre,
        settings_agents_replaced,
    ),
    scene(
        "settings-agents-off",
        false,
        At::Centre,
        settings_agents_off,
    ),
    scene(
        "settings-agents-apps",
        false,
        At::Centre,
        settings_agents_apps,
    ),
    scene(
        "settings-agents-awake",
        false,
        At::Centre,
        settings_agents_awake,
    ),
    scene(
        "settings-agents-may",
        false,
        At::Centre,
        settings_agents_may,
    ),
    scene(
        "settings-agents-notify",
        false,
        At::Centre,
        settings_agents_notify,
    ),
    scene(
        "settings-agents-sound",
        false,
        At::Centre,
        settings_agents_sound,
    ),
    scene(
        "settings-agents-time",
        false,
        At::Centre,
        settings_agents_time,
    ),
    scene("settings-quit-ask", false, At::Centre, settings_quit_ask),
    scene("settings-narrow", false, At::Centre, settings_narrow),
    scene("settings-focus", false, At::Centre, settings_focus),
    scene("agents-needs-you", true, CARD_AT, agents_needs_you),
    scene("agents-done", true, CARD_AT, agents_done),
    scene("agents-done-open", true, CARD_AT, agents_done_open),
    scene("agents-countdown", true, CARD_AT, agents_countdown),
    scene("agents-notify", true, CARD_AT, agents_notify),
    scene("agents-reminder", true, CARD_AT, agents_reminder),
    scene("note-copied", true, At::Xy(306.0, 396.0), note_copied),
    scene("note-error", true, At::Xy(306.0, 396.0), note_error),
    scene("voice-pill-listening", true, At::Bottom(0.0), voice_pill),
    scene("voice-pill-error", true, At::Bottom(0.0), voice_pill_error),
    scene(
        "voice-pill-error-text150",
        true,
        At::Bottom(0.0),
        voice_pill_error_large,
    ),
    cropped(
        scene("pointer-card", true, At::Xy(0.0, 0.0), pointer_card),
        (500.0, 250.0, 440.0, 260.0),
    ),
    cropped(
        scene("lens-chip", true, At::Xy(0.0, 0.0), lens_chip),
        (340.0, 0.0, 600.0, 120.0),
    ),
    scene("kit-rest", false, At::Centre, kit_rest),
    scene("kit-hover-tip", false, At::Centre, kit_hover_tip),
    scene("kit-corner-tip", false, At::Centre, kit_corner_tip),
    scene("kit-pressed", false, At::Centre, kit_pressed),
    scene("kit-focus", false, At::Centre, kit_focus),
    scene("kit-tip-no-layer", false, At::Centre, kit_tip_no_layer),
    scene("kit-strip-tip", false, At::Centre, kit_strip_tip),
];

// ----------------------------------------------------------------- the bar

/// The open bar's window as the app makes it: the stage
/// (`windows::layout::BAR_COLUMN`) plus the shadow's margin on every side.
const BAR_STAGE: (f32, f32) = (600.0 + 48.0, 480.0 + 48.0);
const HINT_EMPTY: &str = "Enter reads your screen, then answers or does it, whichever fits. Alt+Enter forces the other one. @ picks a model for this question.";

fn bar(stage: &Stage, fill: fn(&BarWindow)) -> Result<Live, String> {
    let (c, hwnd) = stage.page("bar", true, BAR_STAGE, BarWindow::new)?;
    paper(&c.global::<Theme>());
    c.set_mode(ss("panel"));
    fill(&c);
    // The stage never changes size, so the page asks for no height.
    Ok(live(c, hwnd, None))
}

fn bar_examples(c: &BarWindow) {
    c.set_examples(strs(&[
        "What does this error mean?",
        "Explain this function",
        "Save all open files",
    ]));
}

/// The first open ever: nothing typed and no AI service yet, so one line
/// and one button, with no examples or Enter hint beside them.
fn bar_first_run(stage: &Stage) -> Result<Live, String> {
    bar(stage, |c| {
        c.set_notice_text(ss(
            "Aevaleron needs an AI service to answer. OpenRouter is free and takes a minute.",
        ));
        c.set_notice_button(ss("Connect"));
    })
}

/// A line the guess reads as a task, with a conversation it would continue.
fn bar_typed_task(stage: &Stage) -> Result<Live, String> {
    bar(stage, |c| {
        c.set_text(ss("rename these files by date"));
        c.set_intent(ss("do"));
        c.set_token_name(ss("Do"));
        c.set_target_text(ss("Adds to your conversation: What does this error mean?"));
        c.set_hint_text(ss("Enter does it as a task. Alt+Enter answers instead."));
    })
}

fn bar_model_list(stage: &Stage) -> Result<Live, String> {
    bar(stage, |c| {
        c.set_text(ss("@son"));
        c.set_model_open(true);
        let row = |header: bool, text: &str, marked: bool| ModelRow {
            header,
            text: ss(text),
            marked,
        };
        c.set_model_rows(model(vec![
            // As the app lists them: one heading per AI service, and only
            // the models the typed letters match.
            row(true, "OpenRouter", false),
            row(false, "Claude Sonnet 4.5", true),
            row(false, "Claude Sonnet 4", false),
            row(true, "Claude Code", false),
            row(false, "Sonnet", false),
        ]));
    })
}

/// The token's menu, opened on a line that could be either.
fn bar_menu(stage: &Stage) -> Result<Live, String> {
    bar(stage, |c| {
        c.set_text(ss("save"));
        c.set_token_unsure(true);
        c.set_menu_open(true);
        c.set_menu_mark(1);
    })
}

/// Enter on a task: the words have left and the token says so.
fn bar_starting(stage: &Stage) -> Result<Live, String> {
    bar(stage, |c| {
        c.set_intent(ss("do"));
        c.set_token_name(ss("Starting"));
        c.set_token_wide(true);
        c.set_token_pending(true);
        c.set_token_locked(true);
        c.set_placeholder(ss(""));
    })
}

/// An area picked, something to say, and Tab on the whole-screen chip.
fn bar_area_ring(stage: &Stage) -> Result<Live, String> {
    bar(stage, |c| {
        c.set_region_active(true);
        c.set_region_text(ss("Asking about a 640 \u{00d7} 360 area"));
        // A status line stands alone: the Enter hint gives way to it.
        c.set_status_text(ss("A task is already running. Esc stops it."));
        c.set_ring(30);
    })
}

/// A question long enough to wrap, with a model chosen for it and Tab on
/// the token.
fn bar_long(stage: &Stage) -> Result<Live, String> {
    bar(stage, |c| {
        c.set_text(ss(
            "Why does this build fail on the runner when the same commit passes here, and what should I look at first in the log?",
        ));
        c.set_model_name(ss("Claude Sonnet 4.5"));
        c.set_token_locked(true);
        c.set_hint_text(ss(
            "Enter answers. Backspace before the first letter lets Aevaleron choose again.",
        ));
        c.set_ring(1);
    })
}

/// At the bottom of the display: the tray opens over the capsule.
fn bar_flipped(stage: &Stage) -> Result<Live, String> {
    bar(stage, |c| {
        c.set_flip(true);
        bar_examples(c);
        c.set_hint_text(ss(HINT_EMPTY));
        c.set_ring(11);
    })
}

/// The layout editor's card, standing in for the bar while it is placed.
fn bar_hud(stage: &Stage) -> Result<Live, String> {
    let size = (600.0 + 48.0, 140.0 + 48.0);
    let (c, hwnd) = stage.page("hud", true, size, BarWindow::new)?;
    paper(&c.global::<Theme>());
    c.set_mode(ss("hud"));
    Ok(live(c, hwnd, None))
}

fn orb(stage: &Stage) -> Result<Live, String> {
    let (c, hwnd) = stage.page("orb", true, (44.0 + 48.0, 44.0 + 48.0), BarWindow::new)?;
    paper(&c.global::<Theme>());
    c.set_mode(ss("pill"));
    c.set_button(true);
    Ok(live(c, hwnd, None))
}

// --------------------------------------------------------------- an answer

const QUESTION: &str = "What does this error mean?";

fn row(key: &str, kind: &str, text: &str) -> OutRow {
    OutRow {
        key: ss(key),
        kind: ss(kind),
        text: ss(text),
        ..OutRow::default()
    }
}

fn gap(mut r: OutRow, gap: f32) -> OutRow {
    r.gap = gap;
    r
}

fn button(id: &str, text: &str, glyph: &str) -> OutButton {
    OutButton {
        id: ss(id),
        text: ss(text),
        glyph: ss(glyph),
        enabled: true,
        ..OutButton::default()
    }
}

fn prominent(mut b: OutButton) -> OutButton {
    b.prominent = true;
    b
}

fn buttons(mut r: OutRow, list: Vec<OutButton>) -> OutRow {
    r.buttons = model(list);
    r
}

const G_COPY: &str = "\u{E8C8}";
const G_REFRESH: &str = "\u{E72C}";
const G_MORE: &str = "\u{E712}";
const G_INFO: &str = "\u{E946}";

/// The answer window as output.rs fills it: the rows, whether words are
/// still coming, and the field at the foot (hidden while a task runs).
fn answer(
    stage: &Stage,
    title: &str,
    task: bool,
    busy: bool,
    rows: Vec<OutRow>,
) -> Result<Live, String> {
    let c = answer_page(stage, title, task, busy, rows)?;
    Ok(answer_live(c.0, c.1))
}

fn answer_page(
    stage: &Stage,
    title: &str,
    task: bool,
    busy: bool,
    rows: Vec<OutRow>,
) -> Result<(OutputWindow, isize), String> {
    let (c, hwnd) = stage.page("answer", false, (420.0, 160.0), OutputWindow::new)?;
    paper(&c.global::<Theme>());
    c.set_sheet_title(ss(title));
    c.set_task_kind(task);
    c.set_busy(busy);
    c.set_follow_shown(!task);
    c.set_follow_enabled(!busy);
    c.set_rows(model(rows));
    Ok((c, hwnd))
}

fn answer_live(c: OutputWindow, hwnd: isize) -> Live {
    live(c, hwnd, Some(|c: &OutputWindow| c.get_content_height()))
}

/// The question, as the bubble every turn opens with.
fn asked(key: &str, text: &str) -> OutRow {
    gap(row(key, "user", text), 4.0)
}

/// Every block an answer is made of, with the styles a line can carry
/// (bold, italic, code, a link), a table too wide for the column and one
/// short line under another. Parsed and laid out by output.rs itself.
const ANSWER_MD: &str = "## The file is missing\n\n\
PowerShell stopped at **line 14** because `Get-Item` could not find *report.csv*. \
The folder comes from `TEMP`, which is empty in this session \
([about environment variables](https://learn.microsoft.com/powershell/about_environment_variables)).\n\n\
1. Check the variable with `echo $env:TEMP`\n\
2. Use a **fixed folder** while you test\n\
3. Run the script again\n\n\
```powershell\n\
$dir = Join-Path $env:LOCALAPPDATA 'Temp'\n\
if (-not (Test-Path $dir)) {\n    New-Item -ItemType Directory $dir | Out-Null   # make it once, quietly\n}\n\
Get-Item (Join-Path $dir 'report.csv')\n\
```\n\n\
| Variable | Holds | Length |\n\
|---|---|---:|\n\
| TEMP | nothing | 0 |\n\
| LOCALAPPDATA | C:\\Users\\you\\AppData\\Local | 27 |\n\n\
Where it looked:\n\
C:\\Users\\you\\report.csv\n\
C:\\Temp\\report.csv";

/// A markdown answer as rows. The window's own builder (ui/output.rs
/// md_rows) is private to its page, so this follows it block for block
/// with the same parser, styled source and column shapes.
fn sample_rows(id: u32, source: &str) -> Vec<OutRow> {
    use crate::ui::markdown::{self, Line};
    let rich = |src: &str, plain: &str| {
        markdown::drawn(src).unwrap_or_else(|| slint::StyledText::from_plain_text(plain))
    };
    let lines = markdown::lines(source);
    let mut out = Vec::new();
    for (n, line) in lines.iter().enumerate() {
        let key = format!("{id}.m{n}");
        let space = match (line, n.checked_sub(1).map(|p| &lines[p])) {
            (_, None) => 0.0,
            (Line::Item { .. }, Some(Line::Item { .. })) => 6.0,
            (Line::Heading { .. }, _) => 22.0,
            (_, Some(Line::Heading { .. })) => 8.0,
            _ => 12.0,
        };
        let mut r = match line {
            Line::Heading { level, text } => {
                let mut bold = text.clone();
                for run in &mut bold.runs {
                    run.bold = true;
                }
                let mut r = row(&key, "h", &text.text);
                r.level = *level as i32;
                r.rich = rich(&bold.styled(), &text.text);
                r
            }
            Line::Para { depth, text } => {
                let mut r = row(&key, "p", &text.text);
                r.level = *depth as i32;
                r.rich = rich(&text.styled(), &text.text);
                r
            }
            Line::Item {
                depth,
                marker,
                text,
            } => {
                let mut r = row(&key, "li", &text.text);
                r.level = *depth as i32;
                r.marker = ss(marker);
                r.rich = rich(&text.styled(), &text.text);
                r
            }
            Line::Quote(text) => {
                let mut r = row(&key, "quote", &text.text);
                r.rich = rich(&text.styled(), &text.text);
                r
            }
            Line::Rule => row(&key, "hr", ""),
            Line::Code { depth, lang, text } => {
                let mut r = row(&key, "code", text);
                r.level = *depth as i32;
                r.sub = ss(lang);
                buttons(r, vec![button("copy-code", "Copy", G_COPY)])
            }
            Line::Table { head, aligns, rows } => {
                let shape = markdown::column_shape(head, rows);
                let mut r = row(&key, "table", "");
                r.cols = head.len() as i32;
                let cells: Vec<SharedString> = head
                    .iter()
                    .chain(rows.iter().flatten())
                    .map(|c| ss(&c.text))
                    .collect();
                r.cells = model(cells);
                r.aligns = model(aligns.iter().map(|a| ss(a.as_str())).collect());
                r.weights = model(shape.iter().map(|s| s.0).collect());
                let widths: Vec<f32> = shape.iter().map(|s| s.1 * 7.4).collect();
                r.wide = widths.iter().sum::<f32>() + 16.0 * (shape.len().max(1) - 1) as f32;
                r.widths = model(widths);
                r
            }
        };
        r.gap = space;
        out.push(r);
    }
    out
}

fn answer_body() -> Vec<OutRow> {
    let mut rows = vec![asked("0.user", QUESTION)];
    let mut body = sample_rows(1, ANSWER_MD);
    if let Some(first) = body.first_mut() {
        first.gap = 16.0;
    }
    rows.extend(body);
    rows
}

fn answer_waiting(stage: &Stage) -> Result<Live, String> {
    let rows = vec![
        asked("0.user", QUESTION),
        gap(row("1.think", "thinking", "Reading the screen"), 16.0),
        gap(
            buttons(row("1.meta", "meta", ""), vec![button("stop", "Stop", "")]),
            12.0,
        ),
    ];
    answer(stage, QUESTION, false, true, rows)
}

/// Words still coming: the dot at the tail, and Stop beside Copy.
fn answer_streaming(stage: &Stage) -> Result<Live, String> {
    let mut rows = vec![asked("0.user", QUESTION)];
    let part = ANSWER_MD.split("\n\n1. ").next().unwrap_or(ANSWER_MD);
    let mut body = sample_rows(1, part);
    if let Some(first) = body.first_mut() {
        first.gap = 16.0;
    }
    rows.extend(body);
    rows.push(gap(row("1.pulse", "pulse", "Writing"), 8.0));
    rows.push(gap(
        buttons(
            row("1.meta", "meta", ""),
            vec![button("stop", "Stop", ""), button("copy", "Copy", G_COPY)],
        ),
        12.0,
    ));
    answer(stage, QUESTION, false, true, rows)
}

/// The stream went quiet for more than six seconds: the line that says
/// who is being waited for comes back under the words.
fn answer_quiet(stage: &Stage) -> Result<Live, String> {
    let mut rows = vec![asked("0.user", QUESTION)];
    let part = ANSWER_MD.split("\n\n1. ").next().unwrap_or(ANSWER_MD);
    let mut body = sample_rows(1, part);
    if let Some(first) = body.first_mut() {
        first.gap = 16.0;
    }
    rows.extend(body);
    rows.push(gap(
        row("1.pulse", "pulse", "Waiting for OpenRouter \u{b7} 9 s"),
        8.0,
    ));
    rows.push(gap(
        buttons(
            row("1.meta", "meta", ""),
            vec![button("stop", "Stop", ""), button("copy", "Copy", G_COPY)],
        ),
        12.0,
    ));
    answer(stage, QUESTION, false, true, rows)
}

fn tipped(mut b: OutButton, tip: &str) -> OutButton {
    b.tip = ss(tip);
    b
}

fn done_meta() -> OutRow {
    meta_row(true)
}

/// The row under a finished answer. "Do these steps" is there only under an
/// answer that reads as steps, as in the app.
fn meta_row(steps: bool) -> OutRow {
    let mut meta = row("1.meta", "meta", "");
    meta.sub = ss("Llama 3.3 70B via OpenRouter \u{b7} 3.2 s \u{b7} free");
    let mut list = vec![button("copy", "Copy", G_COPY)];
    if steps {
        list.push(button("do-it", "Do these steps", ""));
    }
    list.push(button("retry", "Retry", G_REFRESH));
    list.push(tipped(button("more", "", G_MORE), "More"));
    gap(buttons(meta, list), 12.0)
}

fn done_rows() -> Vec<OutRow> {
    let mut rows = answer_body();
    rows.push(done_meta());
    rows
}

/// A finished answer taller than the window. As output.rs does when the
/// turn becomes whole, the page is told which row the turn starts at and to
/// show it from there: the question and the heading are whole at the top.
fn answer_done(stage: &Stage) -> Result<Live, String> {
    let (c, hwnd) = answer_page(stage, QUESTION, false, false, done_rows())?;
    let poked = c.clone_strong();
    let mut l = answer_live(c, hwnd);
    l.poke = Some(Box::new(move || {
        poked.set_anchor(ss("0.user"));
        poked.invoke_land();
    }));
    Ok(l)
}

/// The same answer where the person scrolled to its end: the top fades out
/// under the title bar and the buttons and the usage line are in view.
fn answer_done_end(stage: &Stage) -> Result<Live, String> {
    let (c, hwnd) = answer_page(stage, QUESTION, false, false, done_rows())?;
    let poked = c.clone_strong();
    let mut l = answer_live(c, hwnd);
    l.poke = Some(Box::new(move || poked.invoke_scroll_end()));
    Ok(l)
}

/// Tab on a wide code block's Copy, then Right twice: the block has moved
/// sideways and its thumb shows.
fn answer_wide_keys(stage: &Stage) -> Result<Live, String> {
    use slint::Model as _;
    let mut rows = done_rows();
    let mut code = None;
    for r in rows.iter_mut().filter(|r| r.kind == "code") {
        code = Some(r.key.clone());
        let list: Vec<OutButton> = r
            .buttons
            .iter()
            .map(|mut b| {
                b.focused = true;
                b
            })
            .collect();
        r.buttons = model(list);
    }
    let (c, hwnd) = answer_page(stage, QUESTION, false, false, rows)?;
    let poked = c.clone_strong();
    let mut l = answer_live(c, hwnd);
    l.poke = Some(Box::new(move || {
        poked.set_side_key(code.clone().unwrap_or_default());
        poked.set_side_by(128.0);
        poked.set_side_poke(1);
    }));
    Ok(l)
}

/// The done answer with the pointer resting on "New conversation" in the title
/// bar, so the shot shows an icon button's tip on a real page.
fn answer_tip(stage: &Stage) -> Result<Live, String> {
    let (c, hwnd) = answer_page(stage, QUESTION, false, false, done_rows())?;
    let poked = c.clone_strong();
    let mut l = answer_live(c, hwnd);
    l.poke = Some(Box::new(move || {
        // The third button from the right: 32 px buttons, 4 px apart, 8 px
        // from the edge (output.slint's title bar).
        let x = poked.window().size().width as f32 / poked.window().scale_factor() - 96.0;
        poked.window().dispatch_event(WindowEvent::PointerMoved {
            position: point(x, 24.0),
        });
    }));
    Ok(l)
}

fn menu_row(text: &str) -> OutMenuRow {
    OutMenuRow {
        text: ss(text),
        ..OutMenuRow::default()
    }
}

/// A short answer with its More menu open: the window grows so the menu
/// is whole, where it used to be cut at the window's edge.
fn answer_menu(stage: &Stage) -> Result<Live, String> {
    let mut rows = vec![asked("0.user", "What is 12 times 12?")];
    let mut body = sample_rows(1, "12 times 12 is **144**.");
    if let Some(first) = body.first_mut() {
        first.gap = 16.0;
    }
    rows.extend(body);
    rows.push(meta_row(false));
    let (c, hwnd) = answer_page(stage, "What is 12 times 12?", false, false, rows)?;
    let mut head = menu_row("Ask again with another model");
    head.header = true;
    let mut free = menu_row("Llama 3.3 70B");
    free.note = ss("free");
    let mut paid = menu_row("Gemini 2.0 Flash");
    paid.note = ss("paid");
    let mut cli = menu_row("Claude Code");
    cli.note = ss("your sign-in");
    c.set_menu_rows(model(vec![
        menu_row("Copy as Markdown"),
        menu_row("Show what was sent to the AI"),
        head,
        free,
        paid,
        cli,
    ]));
    c.set_menu_mark(0);
    // Under the More button, as the page places it (the button's left
    // edge, top and bottom).
    c.set_menu_x(208.0);
    c.set_menu_top(183.0);
    c.set_menu_bottom(215.0);
    c.set_menu_open(true);
    Ok(answer_live(c, hwnd))
}

/// A second question asked from the field at the foot.
fn answer_follow_up(stage: &Stage) -> Result<Live, String> {
    let mut rows = vec![asked("0.user", "What is 12 times 12?")];
    let mut body = sample_rows(1, "12 times 12 is **144**.");
    if let Some(first) = body.first_mut() {
        first.gap = 16.0;
    }
    rows.extend(body);
    rows.push(meta_row(false));
    rows.push(gap(row("2.user", "user", "And 13 times 13?"), 16.0));
    let mut next = sample_rows(
        3,
        "13 times 13 is **169**. Each step up adds the next odd number: *144 + 25 = 169*.",
    );
    if let Some(first) = next.first_mut() {
        first.gap = 16.0;
    }
    rows.extend(next);
    let mut meta = meta_row(false);
    meta.key = ss("3.meta");
    rows.push(meta);
    answer(stage, "What is 12 times 12?", false, false, rows)
}

fn answer_error(stage: &Stage) -> Result<Live, String> {
    let mut err = row(
        "1.err",
        "error",
        "OpenRouter is busy right now, so nothing was answered. Try again in a moment, or \
         let Claude Code answer this one.",
    );
    err.state = ss("error");
    err.marker = ss(G_INFO);
    let err = buttons(
        err,
        vec![
            // No unnamed arrow beside a button that names the other service.
            button("retry", "Retry", G_REFRESH),
            prominent(button("a1", "Use Claude Code", "")),
            button("a2", "Copy error details", ""),
        ],
    );
    let rows = vec![asked("0.user", QUESTION), gap(err, 16.0)];
    answer(stage, QUESTION, false, false, rows)
}

/// Retry was pressed on the error: the row waits in its place.
fn answer_retrying(stage: &Stage) -> Result<Live, String> {
    let mut wait = row("1.err", "note", "Retrying");
    wait.state = ss("retrying");
    let rows = vec![asked("0.user", QUESTION), gap(wait, 16.0)];
    answer(stage, QUESTION, false, true, rows)
}

/// A task part-way through: the plan with what it did under each item, and
/// the card that asks before it changes anything (trail_rows). `hold` is
/// the first moment of the card, when its buttons cannot be pressed yet.
fn task_rows(hold: bool) -> Vec<OutRow> {
    let step = |key: &str, text: &str, state: &str, mark: &str, level: i32, space: f32| {
        let mut r = row(key, "step", text);
        r.state = ss(state);
        r.marker = ss(mark);
        r.level = level;
        r.strong = level == 0;
        gap(r, space)
    };
    let mut timed = step("2.s1", "Opened File Explorer", "done", "\u{2713}", 1, 4.0);
    timed.sub = ss("2 s");
    let mut card = row("2.card1", "card", "Rename 12 files in Downloads?");
    card.sub = ss("File Explorer");
    card.extra = ss(" \u{b7} Downloads");
    card.value = ss("report.csv  to  2026-12-24 report.csv\n\
         notes.txt  to  2026-12-23 notes.txt\n\
         and 10 more");
    card.note = ss("Aevaleron asks because renaming changes your files.");
    let held = |mut b: OutButton| {
        b.hold = hold;
        b.enabled = !hold;
        b
    };
    let mut allow = held(prominent(button("allow", "Allow once", "")));
    allow.focused = !hold;
    let card = buttons(
        card,
        vec![
            held(button("skip", "Skip this step", "")),
            held(button("similar", "Allow for the rest of this task", "")),
            allow,
        ],
    );
    vec![
        row("2.head", "trail-head", "Waiting for you"),
        step(
            "2.p0",
            "Open the Downloads folder",
            "done",
            "\u{2713}",
            0,
            6.0,
        ),
        timed,
        step(
            "2.p1",
            "Rename each file with its date",
            "running",
            "\u{25CF}",
            0,
            6.0,
        ),
        step("2.s2", "Read 12 file names", "done", "\u{2713}", 1, 4.0),
        step("2.p2", "Check the new names", "pending", "\u{25CB}", 0, 6.0),
        gap(card, 12.0),
        gap(
            buttons(
                row("2.meta", "meta", ""),
                vec![button("stop", "Stop task", "")],
            ),
            12.0,
        ),
    ]
}

fn answer_task(stage: &Stage) -> Result<Live, String> {
    answer(
        stage,
        "rename these files by date",
        true,
        true,
        task_rows(false),
    )
}

fn answer_task_hold(stage: &Stage) -> Result<Live, String> {
    answer(
        stage,
        "rename these files by date",
        true,
        true,
        task_rows(true),
    )
}

// ----------------------------------------------------------------- history

fn history(stage: &Stage, fill: fn(&HistoryWindow)) -> Result<Live, String> {
    let (c, hwnd) = stage.page("history", false, (460.0, 560.0), HistoryWindow::new)?;
    paper(&c.global::<Theme>());
    fill(&c);
    Ok(live(c, hwnd, None))
}

fn history_rows(stage: &Stage) -> Result<Live, String> {
    history(stage, fill_history)
}

/// The row menu over the list, as a right click opens it.
fn history_menu(stage: &Stage) -> Result<Live, String> {
    history(stage, |c| {
        fill_history(c);
        c.set_menu_x(190.0);
        c.set_menu_y(270.0);
        c.set_menu_open(true);
    })
}

fn fill_history(c: &HistoryWindow) {
    let day = |title: &str| HistRow {
        header: true,
        title: ss(title),
        ..HistRow::default()
    };
    let talk = |id: &str, title: &str, reply: &str, meta: &str| HistRow {
        header: false,
        id: ss(id),
        title: ss(title),
        reply: ss(reply),
        meta: ss(meta),
    };
    c.set_rows(model(vec![
        day("Today"),
        talk(
            "a",
            "What does this error mean?",
            "PowerShell stopped at line 14 because Get-Item could not find report.csv.",
            "12 minutes ago",
        ),
        talk(
            "b",
            "rename these files by date",
            "Renamed 12 files in Downloads.",
            "1 hour ago \u{b7} task",
        ),
        talk(
            "c",
            "Summarize this page",
            "The article argues that small teams ship faster when one person owns each decision.",
            "3 hours ago",
        ),
        day("Yesterday"),
        talk(
            "d",
            "Explain this formula",
            "It adds column C only where column A says Paid.",
            "Yesterday, 16:40",
        ),
        talk(
            "e",
            "What does this email want from me?",
            "A reply by Friday with the two dates you can do.",
            "Yesterday, 09:12",
        ),
        day("Earlier this week"),
        talk(
            "f",
            "What is the total of this column?",
            "4,812.50, over 37 rows.",
            "Monday",
        ),
    ]));
    c.set_mark(2);
    c.set_count_text(ss("6 conversations"));
    c.set_clear_shown(true);
}

fn history_empty(stage: &Stage) -> Result<Live, String> {
    history(stage, |c| {
        c.set_list_shown(false);
        c.set_empty_text(ss(
            "Your conversations show up here after you ask something.",
        ));
    })
}

// ---------------------------------------------------------------- settings

fn choice(id: &str, name: &str, note: &str, checked: bool) -> SetChoice {
    SetChoice {
        id: ss(id),
        name: ss(name),
        note: ss(note),
        checked,
        enabled: true,
    }
}

fn combo(label: &str, detail: &str) -> SetComboView {
    SetComboView {
        label: ss(label),
        detail: ss(detail),
        ..SetComboView::default()
    }
}

/// Settings as a person with one key and two command-line tools sees it.
fn settings_state(s: &SettingsState<'_>) {
    let prov = |id: &str, name: &str, sub: &str, word: &str, tone: &str| SetProvRow {
        id: ss(id),
        name: ss(name),
        sub: ss(sub),
        word: ss(word),
        tone: ss(tone),
        order: true,
        ..SetProvRow::default()
    };
    let mut first = prov(
        "openrouter",
        "OpenRouter",
        "Free models, no card needed",
        "Connected",
        "ok",
    );
    // Claude Code is first in the order and on, so it answers: the pill
    // is on its row, not here.
    first.main = true;
    first.actions = model(vec![
        SetProvAction {
            id: ss("test"),
            label: ss("Test"),
            ..SetProvAction::default()
        },
        SetProvAction {
            id: ss("replace"),
            label: ss("Replace key"),
            ..SetProvAction::default()
        },
        SetProvAction {
            id: ss("remove"),
            label: ss("Remove"),
            kind: ss("danger"),
            ..SetProvAction::default()
        },
    ]);
    let mut providers = vec![
        first,
        prov(
            "anthropic",
            "Anthropic",
            "Claude models, with your own key",
            "Not connected",
            "",
        ),
        prov(
            "openai",
            "OpenAI",
            "GPT models, with your own key",
            "Not connected",
            "",
        ),
        prov(
            "google",
            "Google Gemini",
            "Gemini models, with your own key",
            "Not connected",
            "",
        ),
    ];
    // The place in the order, as the page counts it: from 1.
    for (i, p) in providers.iter_mut().enumerate() {
        p.pos = i as i32 + 1;
    }
    s.set_providers(model(providers));
    s.set_ordered(true);
    s.set_cli_picker_shown(true);
    let cli = |id: &str, name: &str, installed: bool, enabled: bool, word: &str, detail: &str| {
        SetCliRow {
            id: ss(id),
            name: ss(name),
            installed,
            enabled,
            word: ss(word),
            detail: ss(detail),
            ..SetCliRow::default()
        }
    };
    let mut claude = cli(
        "claude",
        "Claude Code",
        true,
        true,
        "On",
        "Version 2.1.0 \u{b7} Signed in, no key needed",
    );
    claude.first = true;
    claude.tone = ss("ok");
    let mut gemini = cli("gemini", "Gemini CLI", false, false, "Not installed", "");
    gemini.how = ss("Install it from ai.google.dev, then choose Check again.");
    s.set_clis(model(vec![
        claude,
        cli(
            "codex",
            "Codex",
            true,
            false,
            "Off",
            "Version 0.48.0 \u{b7} Signed in, no key needed",
        ),
        gemini,
    ]));
    let role = |role: &str, title: &str, label: &str| SetRoleRow {
        role: ss(role),
        title: ss(title),
        label: ss(label),
        ..SetRoleRow::default()
    };
    s.set_roles(model(vec![
        role("vision", "Answers about the screen", "Automatic"),
        role("text", "Text answers", "Automatic"),
        role("agent", "Tasks", "Claude Code"),
        role("cleanup", "Voice cleanup", "Automatic"),
    ]));
    s.set_failover_shown(true);
    s.set_key_storage(ss("Keys are kept encrypted on this PC."));

    s.set_model_summary(ss("Automatic"));
    s.set_brain_summary(ss("Off"));
    s.set_agent_model_summary(ss("Automatic"));
    s.set_model_combo(combo("Llama 3.3 70B", "free"));
    s.set_brain_combo(combo("Claude Sonnet 4.5", "paid"));
    s.set_agent_combo(combo("Claude Sonnet 4.5", "paid"));

    s.set_skills(model(vec![
        choice(
            "auto",
            "Automatic",
            "Picks a style from what you ask.",
            true,
        ),
        choice("brief", "Brief", "The answer first, in a few lines.", false),
        choice("teach", "Step by step", "Explains as it goes.", false),
    ]));
    s.set_skill_summary(ss("Automatic"));

    s.set_permission(ss("risky"));
    s.set_agent_summary(ss("Asks before risky steps"));
    s.set_permission_note(ss("It asks before it deletes, sends or pays."));
    s.set_revoke_shown(true);

    s.set_dictation(true);
    s.set_dictation_summary(ss("On \u{b7} hold Ctrl+Win"));
    s.set_engines(model(vec![
        choice(
            "whisper-base",
            "Standard",
            "On this PC. Every language, with fuller punctuation. The model is Whisper base. Downloaded.",
            true,
        ),
        choice(
            "parakeet-110m",
            "Fastest, English only",
            "On this PC. Plainer punctuation. The model is Parakeet small. Downloads 126 MB the first time.",
            false,
        ),
    ]));
    s.set_lang_combo(combo("English", ""));
    s.set_mic_combo(combo("Windows default", "Microphone Array"));

    settings_agents_state(s);
    s.set_advanced_summary(ss("4 more services, and what to use when one is busy"));
    s.set_cli_found(true);
    s.set_glass(0.75);
    s.set_glass_name(ss("Liquid"));
    s.set_glass_note(ss(
        "How much of the desktop shows through Aevaleron's windows.",
    ));
    s.set_startup_note(ss("Starts in the tray, with no window."));
    s.set_button_note(ss("Drag it anywhere. A click opens the bar."));

    s.set_recipients(ss(
        "Your question and a screenshot go to OpenRouter. Nothing else leaves this PC.",
    ));
    s.set_history_summary(ss("On \u{b7} 6 conversations"));
    s.set_clear_shown(true);
    s.set_private_apps(model(vec![
        SetAppRow {
            name: ss("1Password"),
            exe: ss("1password.exe"),
        },
        SetAppRow {
            name: ss("Signal"),
            exe: ss("signal.exe"),
        },
    ]));
    s.set_private_summary(ss("2 apps"));
    s.set_front_enabled(true);
    s.set_share_line(ss("Aevaleron's windows stay out of a shared screen."));

    s.set_shortcuts(shortcut_rows(""));
    s.set_shortcut_summary(ss("Alt+. opens the bar"));

    s.set_launch(true);
    s.set_startup_summary(ss("On"));
    s.set_button_summary(ss("Off"));
    s.set_about_summary(ss("Up to date"));
    s.set_update_line(ss("Aevaleron 1.1.1 is the newest version."));
    s.set_layout_summary(ss("Top centre"));
    s.set_version(ss("1.1.1"));
}

/// The shortcut rows, the one for `changing` (an action, or "" for none)
/// waiting for its new keys.
fn shortcut_rows(changing: &str) -> ModelRc<SetShortcutRow> {
    let key = |action: &str, label: &str, current: &str| SetShortcutRow {
        action: ss(action),
        label: ss(label),
        current: ss(if action == changing {
            "Press keys"
        } else {
            current
        }),
        capturing: action == changing,
        ..SetShortcutRow::default()
    };
    model(vec![
        key("captureQuery", "Open the bar", "Alt+."),
        key("regionQuery", "Ask about an area", "Ctrl+Alt+R"),
        key("regionText", "Copy text from screen", "Ctrl+Alt+T"),
        key("agent", "Open the bar for a task", "Ctrl+Alt+D"),
        key("toggle", "Hide or show Aevaleron", "Ctrl+Alt+H"),
    ])
}

/// A segment's choices, the one at `at` chosen.
fn segs(names: &[&str], at: usize) -> ModelRc<SetChoice> {
    model(
        names
            .iter()
            .enumerate()
            .map(|(i, n)| choice(&i.to_string(), n, "", i == at))
            .collect(),
    )
}

fn toggle(id: &str, name: &str, note: &str, on: bool) -> SetToggle {
    SetToggle {
        id: ss(id),
        name: ss(name),
        note: ss(note),
        on,
        error: false,
    }
}

/// The Coding agents page as someone who came over from Aevalsistant sees
/// it: two agents working, Blender open, one hold, a day's times.
fn settings_agents_state(s: &SettingsState<'_>) {
    s.set_watch(true);
    s.set_watch_live(ss(
        "Keeping awake: 2 agents working, Blender open, rover asked to stay awake (render)",
    ));
    s.set_watch_summary(ss("2 of 3 connected"));
    s.set_watch_agents(model(vec![
        toggle("claude", "Claude Code", "Connected.", true),
        toggle(
            "codex",
            "Codex",
            "One more step: in Codex, type /hooks and approve Aevaleron's entry.",
            true,
        ),
        toggle("gemini", "Gemini CLI", "", false),
    ]));
    s.set_chats(true);
    s.set_freebuff(true);
    s.set_watch_apps_on(true);
    s.set_apps_summary(ss("Open now: Blender."));
    s.set_watch_apps(model(vec![
        toggle("blender", "Blender", "blender.exe, open now", true),
        toggle(
            "davinci-resolve",
            "DaVinci Resolve",
            "davinci-resolve.exe",
            true,
        ),
    ]));
    s.set_keep_awake(true);
    s.set_has_lid(true);
    s.set_lid_awake(true);
    s.set_awake_summary(ss("On, lid closed too"));
    s.set_awake_note(ss(
        "Windows will not sleep until the last agent stops. The screen can still turn off unless you keep it on.",
    ));
    s.set_hold_lengths(segs(
        &["30 min", "1 hour", "2 hours", "4 hours", "Until I stop"],
        2,
    ));
    s.set_holds(model(vec![
        toggle("pid:4120:17", "rover", "render, 1h 42m left", true),
        toggle("cwd:you", "You", "asked in Settings, until released", true),
    ]));
    s.set_hold_summary(ss("2 keeping it awake now"));
    s.set_agent_awake(true);
    s.set_agent_sleep(true);
    s.set_agent_guide(true);
    s.set_notify_modes(segs(
        &["Always", "When needed", "Agent decides", "Never"],
        0,
    ));
    s.set_notify_note(ss("When an agent finishes, and when one needs you."));
    s.set_notify_any(true);
    s.set_min_turns(segs(&["Any", "1 min", "5 min", "15 min"], 1));
    s.set_remind(true);
    s.set_remind_afters(segs(&["2 min", "5 min", "10 min"], 1));
    s.set_card_times(segs(&["Short", "Normal", "Long"], 1));
    s.set_cards_summary(ss("After 1 min of work, shown 8 seconds"));
    s.set_notify_done(true);
    s.set_notify_needs(true);
    s.set_notify_bg_needs(true);
    s.set_expand_hover(true);
    s.set_alt_tab(true);
    s.set_show_children(true);
    s.set_sound(true);
    s.set_sound_styles(segs(&["Glass", "Marimba", "Bell", "Harp", "Blip"], 1));
    s.set_volumes(segs(&["Quiet", "Soft", "Normal", "Loud", "Max"], 2));
    s.set_sound_summary(ss("Marimba, normal"));
    s.set_time_today(ss("Claude Code 2h 5m, Blender 1h 10m"));
    s.set_time_total(ss("Claude Code 212h, Codex 31h, Blender 64h"));
    s.set_time_rows(model(vec![
        SetAppRow {
            name: ss("Claude Code"),
            exe: ss("2h 5m today, 212h in all"),
        },
        SetAppRow {
            name: ss("Codex"),
            exe: ss("under a minute today, 31h in all"),
        },
        SetAppRow {
            name: ss("Blender"),
            exe: ss("1h 10m today, 64h in all"),
        },
    ]));
}

/// Settings scrolled to one page and, where a page keeps its controls in
/// a row that opens, with that row open.
fn settings(stage: &Stage, page: &'static str, open: &'static str) -> Result<Live, String> {
    settings_with(stage, 660.0, page, open, 0.0, |_| {})
}

/// The same `width` wide, scrolled `down` more logical pixels past the
/// page's top, after `set` has changed what the page shows. Motion is
/// reduced so that a row that opens is open in the picture, not on its way.
fn settings_with(
    stage: &Stage,
    width: f32,
    page: &'static str,
    open: &'static str,
    down: f32,
    set: fn(&SettingsWindow),
) -> Result<Live, String> {
    settings_then(stage, width, page, open, down, set, |_| {})
}

/// The same, with `then` run once the page is scrolled into place: what a
/// press on the page does afterwards (a picker opens and asks to be shown).
fn settings_then(
    stage: &Stage,
    width: f32,
    page: &'static str,
    open: &'static str,
    down: f32,
    set: fn(&SettingsWindow),
    then: fn(&SettingsWindow),
) -> Result<Live, String> {
    let (c, hwnd) = stage.page("settings", false, (width, 560.0), SettingsWindow::new)?;
    paper(&c.global::<Theme>());
    c.global::<Theme>().set_reduced_motion(true);
    settings_state(&c.global::<SettingsState>());
    set(&c);
    reveals(&c);
    let poked = c.clone_strong();
    let mut l = live(c, hwnd, None);
    l.poke = Some(Box::new(move || {
        poked.global::<SettingsState>().set_open_row(ss(open));
        poked.invoke_jump(ss(page));
        if down != 0.0 {
            poked.invoke_scroll_by(down);
        }
        then(&poked);
    }));
    Ok(l)
}

/// What the page does when a control asks to be shown (SettingsPage::wire):
/// the window scrolls it into view with room for its focus ring. Without
/// this a scene shows only Slint's own scroll, which stops at the edge.
fn reveals(c: &SettingsWindow) {
    let w = c.as_weak();
    c.global::<SettingsState>().on_reveal(move |y, h| {
        if let Some(c) = w.upgrade() {
            c.invoke_reveal(y, h);
        }
    });
}

/// Advanced open: the other services, the tools not installed, the
/// service for each job and the fallback switches.
fn settings_advanced(stage: &Stage) -> Result<Live, String> {
    settings_with(stage, 660.0, "pg-providers", "", 300.0, |c| {
        c.global::<SettingsState>().set_prov_advanced(true);
    })
}

/// A model picker open, with its filter field and a narrowed list. It is
/// opened after the page is in place, as a press opens it, so the picture
/// shows where the page scrolls to for the list.
fn settings_model_filter(stage: &Stage) -> Result<Live, String> {
    let set = |c: &SettingsWindow| {
        let s = c.global::<SettingsState>();
        s.set_models_mode(ss("custom"));
        let row = |header: bool, id: &str, name: &str, detail: &str, checked: bool| {
            crate::ui::SetComboRow {
                header,
                id: ss(id),
                name: ss(name),
                detail: ss(detail),
                checked,
            }
        };
        let mut view = combo("Llama 3.3 70B", "free");
        view.rows = model(vec![
            row(true, "", "Free", "", false),
            row(false, "llama", "Llama 3.3 70B", "Free. Sees images.", true),
            row(false, "gemma", "Gemma 3 27B", "Free. Sees images.", false),
            row(
                false,
                "qwen",
                "Qwen 2.5 VL 72B",
                "Free. Sees images.",
                false,
            ),
            row(true, "", "Paid", "", false),
            row(
                false,
                "sonnet",
                "Claude Sonnet 4.5",
                "Paid. Sees images.",
                false,
            ),
            row(false, "gpt", "GPT-4.1", "Paid. Sees images.", false),
            row(
                false,
                "gemini",
                "Gemini 2.5 Pro",
                "Paid. Sees images.",
                false,
            ),
            row(
                false,
                "haiku",
                "Claude Haiku 4.5",
                "Paid. Sees images.",
                false,
            ),
        ]);
        s.set_model_combo(view);
        s.set_model_summary(ss("Llama 3.3 70B"));
    };
    let then = |c: &SettingsWindow| {
        let s = c.global::<SettingsState>();
        s.set_combo_open(ss("model"));
        s.set_combo_mark(2);
    };
    settings_then(stage, 660.0, "pg-models", "sec-model", 60.0, set, then)
}

/// The top of Coding agents with Aevalsistant still on this PC.
fn settings_agents_replace(stage: &Stage) -> Result<Live, String> {
    settings_with(stage, 660.0, "pg-watch", "", 0.0, |c| {
        let s = c.global::<SettingsState>();
        s.set_takeover_shown(true);
        s.set_takeover_line(ss("Aevalsistant is running, starts with Windows and is called by Claude Code and Codex. Aevaleron does the same job."));
        s.set_takeover_does(strs(&[
            "Replace copies Aevalsistant's settings and times over your current Coding agents settings. What it brings can switch on what agents may do, such as putting this PC to sleep, so look at those settings afterwards.",
            "It then asks Aevalsistant to close and stops it starting with Windows. Aevalsistant's own files stay on disk.",
            "It swaps Aevalsistant's entries for Aevaleron's in these files. A copy of each is saved beside it first:",
        ]));
        s.set_takeover_files(strs(&[
            "~/.claude/settings.json",
            "~/.codex/hooks.json",
            "~/.claude/CLAUDE.md",
        ]));
        s.set_takeover_button(ss("Replace Aevalsistant"));
    })
}

/// After the takeover: each step and how it went.
fn settings_agents_replaced(stage: &Stage) -> Result<Live, String> {
    settings_with(stage, 660.0, "pg-watch", "", 0.0, |c| {
        let s = c.global::<SettingsState>();
        s.set_takeover_shown(true);
        s.set_takeover_line(ss("Aevaleron has taken over from Aevalsistant on this PC. Its files are still on disk; remove it from Windows' installed apps when you like."));
        // The takeover's note of what it changed is still there
        // (`canUndo`), so the button puts it all back.
        s.set_takeover_does(strs(&[
            "Undo replace puts the files, your settings and Aevalsistant's start with Windows back as they were before.",
        ]));
        s.set_takeover_button(ss("Undo replace"));
        let mut failed = toggle(
            "autostart",
            "Stop Aevalsistant starting with Windows",
            "Windows would not let the entry be removed. Turn it off in Task Manager, Startup apps.",
            false,
        );
        failed.error = true;
        s.set_takeover_steps(model(vec![
            toggle("quit", "Close Aevalsistant", "It closed.", true),
            toggle(
                "hooks",
                "Tell your coding agents to report to Aevaleron",
                "Claude Code and Codex now call Aevaleron.",
                true,
            ),
            toggle(
                "guide",
                "Update the instructions file for Claude Code",
                "Aevalsistant had no section in it.",
                false,
            ),
            failed,
            toggle(
                "settings",
                "Copy your settings from Aevalsistant",
                "18 settings came along.",
                true,
            ),
            toggle(
                "time",
                "Copy your time worked from Aevalsistant",
                "247 hours came along.",
                true,
            ),
        ]));
    })
}

/// Watching switched off: the page is its switch and one line.
fn settings_agents_off(stage: &Stage) -> Result<Live, String> {
    settings_with(stage, 660.0, "pg-watch", "", 0.0, |c| {
        let s = c.global::<SettingsState>();
        s.set_watch(false);
        s.set_watch_live(ss(""));
    })
}

/// The watched apps with the picker open and a search typed.
fn settings_agents_apps(stage: &Stage) -> Result<Live, String> {
    settings_with(stage, 660.0, "pg-watch", "", 470.0, |c| {
        let s = c.global::<SettingsState>();
        let row = |id: &str, name: &str, detail: &str, checked: bool| crate::ui::SetComboRow {
            header: false,
            id: ss(id),
            name: ss(name),
            detail: ss(detail),
            checked,
        };
        s.set_picker_open(true);
        s.set_picker_rows(model(vec![
            row("blender", "Blender", "blender.exe", true),
            row("code", "Visual Studio Code", "code.exe", false),
            row(
                "davinci-resolve",
                "DaVinci Resolve",
                "davinci-resolve.exe",
                true,
            ),
            row("ffmpeg", "ffmpeg", "ffmpeg.exe, no window", false),
        ]));
        s.set_picker_mark(1);
    })
}

fn settings_agents_awake(stage: &Stage) -> Result<Live, String> {
    settings_with(stage, 660.0, "pg-watch", "sec-watch-awake", 760.0, |_| {})
}

fn settings_agents_may(stage: &Stage) -> Result<Live, String> {
    settings_with(stage, 660.0, "pg-watch", "", 1010.0, |_| {})
}

fn settings_agents_notify(stage: &Stage) -> Result<Live, String> {
    settings_with(stage, 660.0, "pg-watch", "sec-watch-cards", 1500.0, |_| {})
}

fn settings_agents_sound(stage: &Stage) -> Result<Live, String> {
    settings_with(stage, 660.0, "pg-watch", "sec-watch-sound", 1720.0, |_| {})
}

fn settings_agents_time(stage: &Stage) -> Result<Live, String> {
    settings_with(stage, 660.0, "pg-watch", "sec-watch-time", 1900.0, |c| {
        c.global::<SettingsState>().set_time_confirm(true);
    })
}

/// Quit pressed while agents work: the footer asks first.
fn settings_quit_ask(stage: &Stage) -> Result<Live, String> {
    settings_with(stage, 660.0, "pg-general", "", 0.0, |c| {
        c.global::<SettingsState>().set_quit_ask(ss(
            "2 agents are working. Quitting stops the notifications and lets this PC sleep.",
        ));
    })
}

/// Under 560 px there is no rail: the column has the whole window.
fn settings_narrow(stage: &Stage) -> Result<Live, String> {
    settings_with(stage, 400.0, "pg-watch", "sec-watch-sound", 1500.0, |_| {})
}

/// Tab from the top of the window: past Close and the rail onto the first
/// rows, where the ring shows on a row's head.
fn settings_focus(stage: &Stage) -> Result<Live, String> {
    let (c, hwnd) = stage.page("settings", false, (660.0, 560.0), SettingsWindow::new)?;
    paper(&c.global::<Theme>());
    c.global::<Theme>().set_reduced_motion(true);
    settings_state(&c.global::<SettingsState>());
    reveals(&c);
    let poked = c.clone_strong();
    let mut l = live(c, hwnd, None);
    l.poke = Some(Box::new(move || {
        poked.invoke_jump(ss("pg-general"));
        poked
            .window()
            .dispatch_event(WindowEvent::WindowActiveChanged(true));
        for _ in 0..SETTINGS_TABS {
            poked.window().dispatch_event(WindowEvent::KeyPressed {
                text: Key::Tab.into(),
            });
            poked.window().dispatch_event(WindowEvent::KeyReleased {
                text: Key::Tab.into(),
            });
        }
    }));
    Ok(l)
}

/// How many Tabs `settings_focus` sends: Close, nine rail names, then
/// into the column.
const SETTINGS_TABS: usize = 12;

fn settings_providers(stage: &Stage) -> Result<Live, String> {
    settings(stage, "pg-providers", "")
}

fn settings_models(stage: &Stage) -> Result<Live, String> {
    settings(stage, "pg-models", "sec-model")
}

fn settings_answers(stage: &Stage) -> Result<Live, String> {
    settings(stage, "pg-answers", "sec-skill")
}

fn settings_tasks(stage: &Stage) -> Result<Live, String> {
    settings(stage, "pg-agent", "sec-agent")
}

fn settings_voice(stage: &Stage) -> Result<Live, String> {
    settings(stage, "pg-voice", "sec-voice-dictation")
}

fn settings_agents(stage: &Stage) -> Result<Live, String> {
    settings(stage, "pg-watch", "")
}

fn settings_privacy(stage: &Stage) -> Result<Live, String> {
    settings(stage, "pg-privacy", "sec-private")
}

/// A shortcut being changed after the keys pressed were taken: the row
/// waits, the reason shows, and the unused shortcuts are on offer.
fn settings_shortcuts(stage: &Stage) -> Result<Live, String> {
    settings_with(stage, 660.0, "pg-shortcuts", "sec-shortcuts", 150.0, |c| {
        let s = c.global::<SettingsState>();
        s.set_shortcuts(shortcut_rows("agent"));
        s.set_shortcut_error(ss("Another app already uses that shortcut. Try another."));
        s.set_free(strs(&["Alt+Space", "Ctrl+Alt+Space"]));
    })
}

fn settings_general(stage: &Stage) -> Result<Live, String> {
    settings(stage, "pg-general", "")
}

// ------------------------------------------------------------------- cards

fn agent(name: &str, place: &str, text: &str, state: &str) -> AgentRow {
    AgentRow {
        name: ss(name),
        place: ss(place),
        text: ss(text),
        state: ss(state),
        child: false,
    }
}

/// The card in place, in a window as the app makes it: the card and the
/// room for its shadow, as tall as the page asks.
fn agents(stage: &Stage, fill: fn(&AgentsWindow)) -> Result<Live, String> {
    let (c, hwnd) = stage.page("agents", true, (468.0, 144.0), AgentsWindow::new)?;
    paper(&c.global::<Theme>());
    fill(&c);
    c.set_shown(true);
    Ok(live(
        c,
        hwnd,
        Some(|c: &AgentsWindow| c.get_content_height() + 2.0 * c.get_margin()),
    ))
}

/// A session that needs an answer, with what it started set in under it,
/// another session, and the line for what does not fit.
fn agents_needs_you(stage: &Stage) -> Result<Live, String> {
    agents(stage, |c| {
        c.set_kind(ss("needs-you"));
        c.set_head_title(ss("aevalbuddy needs you"));
        c.set_place(ss("aevalbuddy"));
        c.set_detail(ss(
            "Allow it to run cargo test in src-tauri? It waits for your answer before it goes on.",
        ));
        c.set_alt_tab(true);
        let mut one = agent("explore the glass engine", "", "working 4m", "working");
        one.child = true;
        let mut two = agent("write the tests", "", "done 1m ago", "done");
        two.child = true;
        c.set_rows(model(vec![
            agent("Claude Code", "aevalbuddy", "needs you", "needs-you"),
            one,
            two,
            agent("Codex", "website", "working 12m", "working"),
        ]));
        c.set_foot(ss("1 more needs you \u{b7} 2 more in the tray menu"));
    })
}

fn agents_done(stage: &Stage) -> Result<Live, String> {
    agents(stage, |c| {
        c.set_kind(ss("done"));
        c.set_head_title(ss("Codex finished"));
        c.set_place(ss("website"));
        c.set_detail(ss("The pricing page builds and all 42 tests pass."));
    })
}

/// The pointer rests on a finished card: the whole message shows.
fn agents_done_open(stage: &Stage) -> Result<Live, String> {
    agents(stage, |c| {
        c.set_kind(ss("done"));
        c.set_head_title(ss("Claude Code finished"));
        c.set_place(ss("aevalbuddy"));
        c.set_detail(ss(
            "The glass card is in place. I moved the shadow into a margin round the card, \
             made the rows 32 px tall, and replaced the rule with a gap. All 807 tests pass; \
             the screenshots are in the shots folder if you want to look before merging.",
        ));
        c.set_alt_tab(true);
        c.set_expand(true);
        c.set_hover(true);
        c.set_open(true);
    })
}

/// A restart counting down: the card says how to call it off.
fn agents_countdown(stage: &Stage) -> Result<Live, String> {
    agents(stage, |c| {
        c.set_kind(ss("info"));
        c.set_countdown(true);
        c.set_head_title(ss("This PC restarts in 48 seconds"));
        c.set_detail(ss(
            "Claude Code (aevalbuddy) asked for it. Press Esc or click this card to cancel.",
        ));
    })
}

/// A card the agent sent itself (--notify --needs-you), with another
/// waiting under it.
fn agents_notify(stage: &Stage) -> Result<Live, String> {
    agents(stage, |c| {
        c.set_kind(ss("needs-you"));
        c.set_head_title(ss("Pick a release name"));
        c.set_place(ss("Claude Code \u{b7} Terminal"));
        c.set_detail(ss("The build is ready. I need a name before I tag it."));
        c.set_alt_tab(true);
        c.set_foot(ss("2 more need you"));
    })
}

fn agents_reminder(stage: &Stage) -> Result<Live, String> {
    agents(stage, |c| {
        c.set_kind(ss("needs-you"));
        c.set_head_title(ss("website still needs you"));
        c.set_place(ss("Terminal"));
        c.set_detail(ss("Claude Code has been waiting 5m."));
        c.set_rows(model(vec![agent(
            "website",
            "Terminal",
            "needs you",
            "needs-you",
        )]));
    })
}

fn note_copied(stage: &Stage) -> Result<Live, String> {
    let (c, hwnd) = stage.page("note", true, (428.0, 136.0), NoteWindow::new)?;
    paper(&c.global::<Theme>());
    c.set_kind(ss("copied"));
    c.set_note_title(ss("Copied 248 characters"));
    c.set_lead(ss(
        "Quarterly report. Revenue grew 18 percent on the year, led by",
    ));
    Ok(live(c, hwnd, None))
}

/// An explanation on two lines, over the rectangle: the card keeps to the
/// bottom of its window.
fn note_error(stage: &Stage) -> Result<Live, String> {
    let (c, hwnd) = stage.page("note", true, (428.0, 136.0), NoteWindow::new)?;
    paper(&c.global::<Theme>());
    c.set_kind(ss("error"));
    c.set_above(true);
    c.set_note_title(ss("Windows needs a language pack to read text"));
    c.set_lead(ss(
        "In Windows Settings, open Time & language and add a language that has text recognition.",
    ));
    Ok(live(c, hwnd, None))
}

// ---------------------------------------------------------------- overlays

fn voice_pill(stage: &Stage) -> Result<Live, String> {
    let (c, hwnd) = stage.page("pill", true, (384.0, 136.0), VoicePillWindow::new)?;
    paper(&c.global::<Theme>());
    c.set_state(ss("listening"));
    c.set_say(ss("Listening"));
    c.set_levels(model(vec![
        0.12, 0.3, 0.55, 0.8, 0.62, 0.9, 0.48, 0.7, 0.35, 0.58, 0.26, 0.4, 0.16,
    ]));
    Ok(live(c, hwnd, None))
}

/// The longest thing the pill says: the error with the most words, which
/// wraps, so the capsule grows upward to hold all of it.
fn voice_pill_error(stage: &Stage) -> Result<Live, String> {
    let (c, hwnd) = stage.page("pill", true, (384.0, 136.0), VoicePillWindow::new)?;
    paper(&c.global::<Theme>());
    c.set_state(ss("error"));
    c.set_say(ss(crate::voice::capture::MIC_BLOCKED));
    c.set_levels(model(vec![0.0; 13]));
    Ok(live(c, hwnd, None))
}

/// The same error with text at 150 percent, in the window voice/pill.rs
/// makes for that size: every line shows, none cut.
fn voice_pill_error_large(stage: &Stage) -> Result<Live, String> {
    let work = crate::capture::PxRect {
        x: 0,
        y: 0,
        width: 1920,
        height: 1040,
    };
    let room = crate::voice::pill::place_on(work, 1.0, 1.5);
    let size = (room.width as f32, room.height as f32);
    let (c, hwnd) = stage.page("pill", true, size, VoicePillWindow::new)?;
    let t = c.global::<Theme>();
    paper(&t);
    t.set_text_scale(1.5);
    c.set_state(ss("error"));
    c.set_say(ss(crate::voice::capture::MIC_BLOCKED));
    c.set_levels(model(vec![0.0; 13]));
    Ok(live(c, hwnd, None))
}

/// A stand-in for the pointer overlays.rs draws (its `arrow_image` is
/// private): the same 32 x 36 box with the tip at (5.4, 2.3), flat slate.
fn arrow() -> Image {
    const OUTLINE: [(f32, f32); 7] = [
        (5.4, 2.3),
        (5.4, 25.5),
        (11.2, 20.4),
        (15.6, 30.2),
        (19.4, 28.6),
        (15.1, 19.0),
        (23.2, 19.0),
    ];
    let inside = |x: f32, y: f32| {
        let mut hit = false;
        // Each edge, from the corner before it (the last one closes it).
        let mut from = OUTLINE[OUTLINE.len() - 1];
        for to in OUTLINE {
            let ((ax, ay), (bx, by)) = (to, from);
            if (ay > y) != (by > y) && x < ax + (y - ay) / (by - ay) * (bx - ax) {
                hit = !hit;
            }
            from = to;
        }
        hit
    };
    const RES: u32 = 3;
    let (w, h) = (32 * RES, 36 * RES);
    let mut buf = SharedPixelBuffer::<Rgba8Pixel>::new(w, h);
    let pixels = buf.make_mut_slice();
    for j in 0..h {
        for i in 0..w {
            let mut cover = 0u32;
            for (sx, sy) in [(0.25, 0.25), (0.75, 0.25), (0.25, 0.75), (0.75, 0.75)] {
                let x = (i as f32 + sx) / RES as f32;
                let y = (j as f32 + sy) / RES as f32;
                cover += u32::from(inside(x, y));
            }
            pixels[(j * w + i) as usize] = Rgba8Pixel {
                r: 70,
                g: 88,
                b: 106,
                a: (cover * 255 / 4) as u8,
            };
        }
    }
    Image::from_rgba8(buf)
}

/// The pointer on its target with a tour card beside it. The window spans
/// the display, as in the app; the shot keeps the part with the card.
fn pointer_card(stage: &Stage) -> Result<Live, String> {
    let (c, hwnd) = stage.page("buddy", true, DESK, BuddyWindow::new)?;
    paper(&c.global::<Theme>());
    c.set_arrow(arrow());
    c.set_away(false);
    c.set_arrow_shown(true);
    c.set_card_shown(true);
    c.set_tip_x(560.0);
    c.set_tip_y(300.0);
    c.set_card_x(588.0);
    c.set_card_y(324.0);
    c.set_kind(ss("step"));
    c.set_message(ss(
        "This is the bar. Type a question about your screen, or say what to do, then press Enter.",
    ));
    c.set_hint(ss("Alt+. opens it from anywhere."));
    c.set_pip_index(1);
    c.set_pip_count(4);
    c.set_actions(model(vec![
        BuddyAction {
            label: ss("Back"),
            primary: false,
        },
        BuddyAction {
            label: ss("Next"),
            primary: true,
        },
    ]));
    Ok(live(c, hwnd, None))
}

fn lens_chip(stage: &Stage) -> Result<Live, String> {
    let (c, hwnd) = stage.page("lens", true, DESK, LensWindow::new)?;
    paper(&c.global::<Theme>());
    c.set_frame_on(true);
    c.set_chip(ss("Aevaleron is working here \u{b7} Esc stops it"));
    Ok(live(c, hwnd, None))
}

// ----------------------------------------------- the kit and the desktops

/// Two things no page gives: every shared widget in one window, so a state
/// (hover, pressed, focus, a tooltip at the window's edge) can be looked at
/// whatever the pages are doing, and the pretend desktops, drawn with real
/// text so there is sharp detail behind the glass.
///
/// The macro warns that no edition is set. The app's build sets none either
/// (build.rs), and the kit has to compile the widgets as the app does.
#[allow(deprecated)]
mod kit {
    slint::slint! {
        import { Theme, Glyph, Tip, TipLayer, Plate, Keycap, Divider, IconButton, Chip, Button, MenuRow } from "ui/theme.slint";
        // For kit_contrast: a contrast theme is set from Rust.
        export { Theme }

        component Caption inherits Text {
            font-size: Theme.t-caption;
            color: Theme.label-3;
        }

        export component Kit inherits Window {
            in property <bool> with-layer: true;
            out property <length> close-x: close-btn.absolute-position.x + close-btn.width / 2;
            out property <length> close-y: close-btn.absolute-position.y + close-btn.height / 2;
            out property <length> copy-x: copy-btn.absolute-position.x + copy-btn.width / 2;
            out property <length> copy-y: copy-btn.absolute-position.y + copy-btn.height / 2;
            out property <length> corner-x: corner-btn.absolute-position.x + corner-btn.width / 2;
            out property <length> corner-y: corner-btn.absolute-position.y + corner-btn.height / 2;

            background: Theme.base;
            default-font-family: Theme.font;
            default-font-size: Theme.t-small;

            VerticalLayout {
                padding: Theme.sp-5;
                spacing: Theme.sp-3;
                alignment: start;

                Text {
                    text: "Shared widgets";
                    font-size: Theme.t-title;
                    font-weight: 600;
                    color: Theme.label;
                }

                Caption { text: "Button: plain, prominent, danger, disabled, disabled prominent, ring"; }
                HorizontalLayout {
                    spacing: Theme.sp-3;
                    alignment: start;
                    copy-btn := Button { text: "Copy"; }
                    Button { text: "Connect a provider"; prominent: true; }
                    Button { text: "Delete all"; danger: true; }
                    Button { text: "Stop"; enabled: false; }
                    Button { text: "Allow"; prominent: true; enabled: false; }
                    Button { text: "Continue"; focused: true; }
                }

                Caption { text: "IconButton: 28, 32 and 36 px drawn, each pressed over 32 or more; active; disabled"; }
                HorizontalLayout {
                    spacing: Theme.sp-1;
                    alignment: stretch;
                    VerticalLayout { alignment: center; IconButton { glyph: Glyph.history; tip: "History (Ctrl+H)"; size: 28px; glyph-size: 12px; } }
                    VerticalLayout { alignment: center; IconButton { glyph: Glyph.add; tip: "Start over"; size: 28px; glyph-size: 12px; } }
                    VerticalLayout { alignment: center; IconButton { glyph: Glyph.mic; tip: "Speak instead of typing"; } }
                    VerticalLayout { alignment: center; IconButton { glyph: Glyph.area; tip: "Ask about an area (Ctrl+R)"; active: true; size: 36px; } }
                    VerticalLayout { alignment: center; IconButton { glyph: Glyph.settings; tip: "Settings"; size: 36px; enabled: false; } }
                    Rectangle { horizontal-stretch: 1; }
                    VerticalLayout { alignment: center; close-btn := IconButton { glyph: Glyph.close; tip: "Close (Ctrl+W)"; size: 28px; glyph-size: 12px; } }
                }

                Caption { text: "Chip: plain, with a button, prominent, solid, disabled"; }
                HorizontalLayout {
                    spacing: Theme.sp-2;
                    alignment: start;
                    Chip { text: "Whole screen"; }
                    Chip { text: "Claude Sonnet 4.5"; trailing: Glyph.close; trailing-tip: "Use the usual model"; }
                    Chip { text: "Asking about an area"; glyph: Glyph.area; prominent: true; }
                    Chip { text: "Summarize this page"; solid: true; }
                    Chip { text: "Not now"; enabled: false; }
                }

                Caption { text: "MenuRow on a lifted Plate; a Plate with Keycaps and a Divider"; }
                HorizontalLayout {
                    spacing: Theme.sp-5;
                    alignment: start;
                    Plate {
                        lifted: true;
                        width: 300px;
                        height: menu.preferred-height;
                        border-radius: Theme.r-card;
                        menu := VerticalLayout {
                            padding: Theme.sp-1;
                            MenuRow { text: "Ask about the screen"; keys: "Ctrl+1"; checked: true; }
                            MenuRow { text: "Do it as a task"; keys: "Ctrl+2"; selected: true; }
                            MenuRow { text: "Needs a provider first"; enabled: false; }
                        }
                    }
                    Plate {
                        width: 280px;
                        height: note.preferred-height;
                        note := VerticalLayout {
                            padding: Theme.sp-3;
                            spacing: Theme.sp-2;
                            Text { text: "A plate is a tone step, never an outline."; color: Theme.label; wrap: word-wrap; }
                            HorizontalLayout {
                                spacing: Theme.sp-1;
                                alignment: start;
                                Keycap { text: "Alt"; }
                                Keycap { text: "Tab"; }
                            }
                            Divider { }
                            Text { text: "Caption, 12 px"; font-size: Theme.t-caption; color: Theme.label-2; }
                        }
                    }
                }
            }

            corner-btn := IconButton {
                x: Theme.sp-2;
                y: root.height - self.height - Theme.sp-2;
                glyph: Glyph.info;
                tip: "A tip in the corner stays inside";
            }

            if root.with-layer: TipLayer { }

            // Slint builds the layer when the window is made, before the
            // scene can say it wants none, and a layer that has been built
            // has already said the window has one.
            changed with-layer => {
                Tip.hosted = self.with-layer;
            }
        }

        // A window one row tall, as the bar is: a tooltip has no room under
        // or over its button, so it goes beside it.
        export component KitStrip inherits Window {
            out property <length> mid-x: mid-btn.absolute-position.x + mid-btn.width / 2;
            out property <length> mid-y: mid-btn.absolute-position.y + mid-btn.height / 2;

            background: Theme.base;
            default-font-family: Theme.font;
            default-font-size: Theme.t-small;

            HorizontalLayout {
                padding: Theme.sp-2;
                padding-left: Theme.sp-4;
                spacing: Theme.sp-2;
                Text { text: "A one-row window"; color: Theme.label-2; vertical-alignment: center; horizontal-stretch: 1; }
                IconButton { glyph: Glyph.mic; tip: "Speak instead of typing"; }
                mid-btn := IconButton { glyph: Glyph.area; tip: "Ask about an area"; }
                IconButton { glyph: Glyph.settings; tip: "Settings"; }
            }

            TipLayer { }
        }

        // A bright desktop: a document with real text, a chart, a strip of
        // hard edges, and a wallpaper that goes from sky to sunset.
        export component DeskBright inherits Window {
            background: @linear-gradient(135deg, rgb(104, 178, 255) 0%, rgb(255, 228, 190) 52%, rgb(255, 138, 96) 100%);
            default-font-family: "Segoe UI";

            Rectangle {
                x: 900px; y: -140px; width: 560px; height: 560px;
                border-radius: 280px;
                background: @radial-gradient(circle, rgba(255, 255, 255, 0.85) 0%, rgba(255, 255, 255, 0) 100%);
            }
            Rectangle {
                x: -120px; y: 520px; width: 460px; height: 460px;
                border-radius: 230px;
                background: @radial-gradient(circle, rgba(40, 90, 220, 0.55) 0%, rgba(40, 90, 220, 0) 100%);
            }

            Rectangle {
                x: 64px; y: 56px; width: 700px; height: 620px;
                border-radius: 8px;
                background: white;
                drop-shadow-blur: 36px;
                drop-shadow-offset-y: 10px;
                drop-shadow-color: rgba(0, 0, 0, 0.28);
                Rectangle { y: 0px; height: 36px; border-top-left-radius: 8px; border-top-right-radius: 8px; background: rgb(243, 243, 243);
                    Text { x: 14px; text: "Quarterly report.docx"; font-size: 12px; color: rgb(60, 60, 60); vertical-alignment: center; }
                }
                VerticalLayout {
                    y: 36px;
                    height: parent.height - 36px;
                    padding: 32px;
                    spacing: 12px;
                    alignment: start;
                    Text { text: "Quarterly report"; font-size: 30px; font-weight: 700; color: rgb(17, 17, 17); }
                    Text {
                        text: "Revenue grew 18 percent on the year, led by the northern region, where the new pricing went live in March. Costs held flat. The two open risks are the supplier contract, which ends in June, and the backlog in support, which doubled after the launch.";
                        wrap: word-wrap; font-size: 13px; color: rgb(28, 28, 28);
                    }
                    for r[i] in [
                        { a: "Region", b: "Revenue", c: "Change" },
                        { a: "North", b: "1,284,300", c: "+31%" },
                        { a: "South", b: "902,150", c: "+9%" },
                        { a: "East", b: "771,040", c: "+12%" },
                        { a: "West", b: "655,900", c: "-4%" },
                    ]: Rectangle {
                        height: 26px;
                        background: i == 0 ? rgb(32, 84, 200) : mod(i, 2) == 0 ? rgb(238, 243, 252) : white;
                        Text { x: 10px; width: 200px; text: r.a; font-size: 13px; font-weight: i == 0 ? 700 : 400; color: i == 0 ? white : rgb(20, 20, 20); vertical-alignment: center; }
                        Text { x: 240px; width: 160px; text: r.b; font-size: 13px; font-weight: i == 0 ? 700 : 400; color: i == 0 ? white : rgb(20, 20, 20); vertical-alignment: center; }
                        Text { x: 440px; width: 120px; text: r.c; font-size: 13px; font-weight: i == 0 ? 700 : 400; color: i == 0 ? white : rgb(190, 40, 40); vertical-alignment: center; }
                        Rectangle { y: parent.height - 1px; height: 1px; background: rgb(190, 200, 220); }
                    }
                    HorizontalLayout {
                        height: 150px;
                        spacing: 14px;
                        alignment: start;
                        for v[i] in [0.42, 0.66, 0.5, 0.92, 0.74, 0.58, 0.83, 0.36, 0.7, 0.96]: VerticalLayout {
                            alignment: end;
                            Rectangle {
                                width: 40px;
                                height: 150px * v;
                                background: mod(i, 3) == 0 ? rgb(230, 60, 60) : mod(i, 3) == 1 ? rgb(32, 84, 200) : rgb(250, 176, 5);
                            }
                        }
                    }
                    Text {
                        text: "Next steps: renew the supplier contract before June, hire two people into support, and bring the March pricing to the west.";
                        wrap: word-wrap; font-size: 13px; color: rgb(28, 28, 28);
                    }
                }
            }

            Rectangle {
                x: 800px; y: 330px; width: 420px; height: 330px;
                border-radius: 8px;
                background: rgb(250, 250, 250);
                drop-shadow-blur: 30px;
                drop-shadow-offset-y: 8px;
                drop-shadow-color: rgba(0, 0, 0, 0.25);
                Text { x: 16px; y: 12px; text: "Photos"; font-size: 15px; font-weight: 700; color: rgb(20, 20, 20); }
                for t[i] in 12: Rectangle {
                    x: 16px + mod(i, 4) * 98px;
                    y: 44px + floor(i / 4) * 92px;
                    width: 90px; height: 84px;
                    border-radius: 4px;
                    background: @linear-gradient(120deg, hsv(i * 31, 0.75, 0.95) 0%, hsv(i * 31 + 70, 0.7, 0.6) 100%);
                }
            }

            // Hard edges: one-pixel stripes, black on white.
            for s[i] in 80: Rectangle {
                x: 800px + i * 5px; y: 250px; width: 2px; height: 56px;
                background: mod(i, 2) == 0 ? rgb(0, 0, 0) : rgb(255, 255, 255);
            }

            Rectangle {
                y: root.height - 44px; height: 44px;
                background: rgba(243, 243, 243, 0.92);
                for b[i] in 9: Rectangle {
                    x: (root.width - 9 * 44px) / 2 + i * 44px + 10px; y: 10px; width: 24px; height: 24px;
                    border-radius: 5px;
                    background: hsv(i * 40, 0.65, 0.85);
                }
                Text { x: root.width - 92px; text: "14:32"; font-size: 12px; color: rgb(20, 20, 20); vertical-alignment: center; }
            }
        }

        component CodeLine inherits Text {
            font-family: "Cascadia Mono";
            font-size: 13px;
            height: 20px;
            vertical-alignment: center;
        }

        // A dark desktop: an editor and a terminal on a near-black wallpaper.
        export component DeskDark inherits Window {
            background: @linear-gradient(160deg, rgb(8, 12, 28) 0%, rgb(24, 14, 44) 60%, rgb(4, 6, 12) 100%);
            default-font-family: "Segoe UI";

            Rectangle {
                x: 820px; y: 380px; width: 620px; height: 620px;
                border-radius: 310px;
                background: @radial-gradient(circle, rgba(120, 70, 255, 0.5) 0%, rgba(120, 70, 255, 0) 100%);
            }

            Rectangle {
                x: 48px; y: 44px; width: 760px; height: 640px;
                border-radius: 8px;
                background: rgb(30, 30, 30);
                drop-shadow-blur: 36px;
                drop-shadow-offset-y: 10px;
                drop-shadow-color: rgba(0, 0, 0, 0.6);
                Rectangle { y: 0px; height: 34px; border-top-left-radius: 8px; border-top-right-radius: 8px; background: rgb(45, 45, 45);
                    Text { x: 14px; text: "plate.rs  -  aevaleron"; font-size: 12px; color: rgb(204, 204, 204); vertical-alignment: center; }
                }
                Rectangle { x: 0px; y: 34px; width: 52px; height: parent.height - 34px; background: rgb(37, 37, 38); }
                for l[i] in [
                    { t: "//! One glass plate: blur, lens, scrim, rim.", c: 0 },
                    { t: "use std::time::Instant;", c: 1 },
                    { t: "", c: 2 },
                    { t: "pub struct Plate {", c: 1 },
                    { t: "    pub width: u32,", c: 2 },
                    { t: "    pub height: u32,", c: 2 },
                    { t: "    pub rgba: Vec<u8>,", c: 2 },
                    { t: "}", c: 2 },
                    { t: "", c: 2 },
                    { t: "/// Shrinks the grab four times, then blurs it.", c: 0 },
                    { t: "pub fn render(grab: &Grab, k: f32) -> Plate {", c: 1 },
                    { t: "    let start = Instant::now();", c: 2 },
                    { t: "    let small = shrink(grab, 4);", c: 2 },
                    { t: "    let soft = blur(&small, 6.0 + 18.0 * k);", c: 2 },
                    { t: "    let mut out = Plate::new(grab.width, grab.height);", c: 2 },
                    { t: "    for y in 0..out.height {", c: 3 },
                    { t: "        for x in 0..out.width {", c: 3 },
                    { t: "            let lens = edge_lens(x, y, &out, k);", c: 2 },
                    { t: "            out.put(x, y, scrim(soft.sample(lens), k));", c: 2 },
                    { t: "        }", c: 2 },
                    { t: "    }", c: 2 },
                    { t: "    log::trace!(\"plate in {:?}\", start.elapsed());", c: 4 },
                    { t: "    out", c: 2 },
                    { t: "}", c: 2 },
                    { t: "", c: 2 },
                    { t: "#[test]", c: 0 },
                    { t: "fn a_bar_sized_plate_takes_under_two_milliseconds() {", c: 1 },
                    { t: "    assert!(time(|| render(&bar(), 0.75)) < 2.0);", c: 4 },
                    { t: "}", c: 2 },
                ]: Rectangle {
                    x: 0px; y: 44px + i * 20px; height: 20px;
                    CodeLine { x: 12px; width: 32px; text: i + 1; color: rgb(110, 118, 129); horizontal-alignment: right; }
                    CodeLine {
                        x: 64px;
                        text: l.t;
                        color: l.c == 0 ? rgb(106, 153, 85) : l.c == 1 ? rgb(86, 156, 214) : l.c == 3 ? rgb(197, 134, 192) : l.c == 4 ? rgb(206, 145, 120) : rgb(212, 212, 212);
                    }
                }
            }

            Rectangle {
                x: 836px; y: 96px; width: 400px; height: 250px;
                border-radius: 8px;
                background: rgb(12, 12, 12);
                drop-shadow-blur: 30px;
                drop-shadow-offset-y: 8px;
                drop-shadow-color: rgba(0, 0, 0, 0.6);
                for l[i] in [
                    { t: "PS C:\\dev\\aevaleron> cargo test glass::", c: 0 },
                    { t: "   Compiling aevaleron-glass v0.1.0", c: 1 },
                    { t: "    Finished test profile in 41.3s", c: 1 },
                    { t: "running 14 tests", c: 0 },
                    { t: "test plate::blur_keeps_the_mean ... ok", c: 2 },
                    { t: "test plate::rim_is_one_light ... ok", c: 2 },
                    { t: "test scrim::text_passes_4_5_to_1 ... ok", c: 2 },
                    { t: "test shadow::bleed_is_never_clipped ... FAILED", c: 3 },
                    { t: "test result: 13 passed; 1 failed", c: 0 },
                    { t: "PS C:\\dev\\aevaleron> _", c: 0 },
                ]: CodeLine {
                    x: 14px; y: 14px + i * 22px;
                    text: l.t;
                    color: l.c == 1 ? rgb(118, 185, 237) : l.c == 2 ? rgb(22, 198, 12) : l.c == 3 ? rgb(231, 72, 86) : rgb(242, 242, 242);
                }
            }

            Rectangle {
                y: root.height - 44px; height: 44px;
                background: rgba(28, 28, 32, 0.94);
                for b[i] in 9: Rectangle {
                    x: (root.width - 9 * 44px) / 2 + i * 44px + 10px; y: 10px; width: 24px; height: 24px;
                    border-radius: 5px;
                    background: hsv(i * 40 + 20, 0.6, 0.9);
                }
                Text { x: root.width - 92px; text: "23:47"; font-size: 12px; color: rgb(240, 240, 240); vertical-alignment: center; }
            }
        }
    }
}

fn kit_window(stage: &Stage, layer: bool) -> Result<(kit::Kit, isize), String> {
    let (c, hwnd) = stage.open("kit", false, (780.0, 468.0), kit::Kit::new)?;
    c.set_with_layer(layer);
    kit_contrast(&c);
    let weak = c.as_weak();
    KIT_TONE.with(|t| {
        *t.borrow_mut() = Some(Box::new(move |dark| {
            if let Some(c) = weak.upgrade() {
                c.global::<kit::Theme>().set_dark(dark);
            }
        }));
    });
    Ok((c, hwnd))
}

/// The kit has its own copy of the Theme global (it is compiled apart
/// from the pages), so the contrast theme the run pretends is set here,
/// as a11y::contrast::apply does for a page.
fn kit_contrast<T: ComponentHandle>(c: &T)
where
    for<'a> kit::Theme<'a>: slint::Global<'a, T>,
{
    let t = c.global::<kit::Theme>();
    let p = a11y::contrast::palette();
    if let Some(p) = p {
        use a11y::contrast::color;
        t.set_hc_window(color(p.window));
        t.set_hc_text(color(p.text));
        t.set_hc_highlight(color(p.highlight));
        t.set_hc_highlight_text(color(p.highlight_text));
        t.set_hc_gray(color(p.gray));
        t.set_hc_link(color(p.link));
    }
    t.set_high_contrast(p.is_some());
}

fn kit_rest(stage: &Stage) -> Result<Live, String> {
    let (c, hwnd) = kit_window(stage, true)?;
    Ok(live(c, hwnd, None))
}

fn kit_poked(stage: &Stage, layer: bool, poke: fn(&kit::Kit)) -> Result<Live, String> {
    let (c, hwnd) = kit_window(stage, layer)?;
    let poked = c.clone_strong();
    let mut l = live(c, hwnd, None);
    l.poke = Some(Box::new(move || poke(&poked)));
    Ok(l)
}

/// The pointer rests on the button at the right edge: its hover fill, and
/// its tip pulled back inside the window.
fn kit_hover_tip(stage: &Stage) -> Result<Live, String> {
    kit_poked(stage, true, |c| {
        c.window().dispatch_event(WindowEvent::PointerMoved {
            position: point(c.get_close_x(), c.get_close_y()),
        });
    })
}

/// The button in the bottom-left corner: no room under it, so the tip goes
/// over it, and no room to centre it, so it stops at the left edge.
fn kit_corner_tip(stage: &Stage) -> Result<Live, String> {
    kit_poked(stage, true, |c| {
        c.window().dispatch_event(WindowEvent::PointerMoved {
            position: point(c.get_corner_x(), c.get_corner_y()),
        });
    })
}

fn kit_pressed(stage: &Stage) -> Result<Live, String> {
    kit_poked(stage, true, |c| {
        let position = point(c.get_copy_x(), c.get_copy_y());
        c.window()
            .dispatch_event(WindowEvent::PointerMoved { position });
        c.window().dispatch_event(WindowEvent::PointerPressed {
            position,
            button: PointerEventButton::Left,
        });
    })
}

/// Tab five times: past the four buttons that can be pressed, onto the
/// first icon button, which gets the ring and shows its tip at once.
fn kit_focus(stage: &Stage) -> Result<Live, String> {
    kit_poked(stage, true, |c| {
        c.window()
            .dispatch_event(WindowEvent::WindowActiveChanged(true));
        for _ in 0..5 {
            c.window().dispatch_event(WindowEvent::KeyPressed {
                text: Key::Tab.into(),
            });
            c.window().dispatch_event(WindowEvent::KeyReleased {
                text: Key::Tab.into(),
            });
        }
    })
}

/// The same hover in a window with no TipLayer: the button draws its own
/// tip, flush with its right edge.
fn kit_tip_no_layer(stage: &Stage) -> Result<Live, String> {
    kit_poked(stage, false, |c| {
        c.window().dispatch_event(WindowEvent::PointerMoved {
            position: point(c.get_close_x(), c.get_close_y()),
        });
    })
}

/// A window too short for a tip under or over its button: the layer puts
/// it beside the button.
fn kit_strip_tip(stage: &Stage) -> Result<Live, String> {
    let (c, hwnd) = stage.open("kit-strip", false, (420.0, 48.0), kit::KitStrip::new)?;
    kit_contrast(&c);
    let poked = c.clone_strong();
    let mut l = live(c, hwnd, None);
    l.poke = Some(Box::new(move || {
        poked.window().dispatch_event(WindowEvent::PointerMoved {
            position: point(poked.get_mid_x(), poked.get_mid_y()),
        });
    }));
    Ok(l)
}

// ---------------------------------------------------------------- the run

/// A pretend desktop at `scale`, drawn by Slint in a hidden window.
fn desktop(scale: f32, bright: bool) -> Result<Pic, String> {
    on_ui(move || -> Result<(), String> {
        std::env::set_var("AEVAL_SHOT_SCALE", format!("{scale}"));
        let stage = Stage { scale };
        // Layered, so Windows does not hold a window bigger than this PC's
        // screen to the screen's size.
        let made = if bright {
            let (c, hwnd) = stage.open("desk", true, DESK, kit::DeskBright::new)?;
            live(c, hwnd, None)
        } else {
            let (c, hwnd) = stage.open("desk", true, DESK, kit::DeskDark::new)?;
            live(c, hwnd, None)
        };
        LIVE.with(|l| *l.borrow_mut() = Some(made));
        Ok(())
    })??;
    thread::sleep(SETTLE);
    let pic = on_ui(snapshot)?;
    on_ui(drop_live)?;
    let pic = pic?;
    let want = (px(DESK.0, scale) as u32, px(DESK.1, scale) as u32);
    if (pic.w, pic.h) != want {
        // Windows may hold a window to the size of this PC's screen.
        return Err(format!(
            "the desktop came out {}x{}, not {}x{}",
            pic.w, pic.h, want.0, want.1
        ));
    }
    Ok(pic)
}

/// UI thread: the live page as it draws now.
fn snapshot() -> Result<Pic, String> {
    let hwnd = LIVE
        .with(|l| l.borrow().as_ref().map(|l| l.hwnd))
        .ok_or("no page is up")?;
    let (w, h, rgba) = platform::snapshot(hwnd).ok_or("the page gave no snapshot")?;
    Ok(Pic { w, h, rgba })
}

/// The window's top-left on the desktop, in physical pixels.
fn place(at: At, size: PhysicalSize, desk: (u32, u32), scale: f32) -> (i32, i32) {
    let (w, h) = (size.width as f32, size.height as f32);
    let (dw, dh) = (desk.0 as f32, desk.1 as f32);
    let (x, y) = match at {
        At::Top(y) => ((dw - w) / 2.0, y * scale),
        At::Bottom(gap) => ((dw - w) / 2.0, dh - h - gap * scale),
        At::Centre => ((dw - w) / 2.0, (dh - h) / 2.0),
        At::Xy(x, y) => (x * scale, y * scale),
    };
    (x.round() as i32, y.round() as i32)
}

/// Whether a window here would wear the dark tone, by the engine's own rule.
fn dark_behind(desk: &Pic, at: (i32, i32), size: PhysicalSize) -> bool {
    use aeval_glass::{Backdrop, Tone};
    let b = Backdrop::from_rgba(&desk.rgba, desk.w as usize, desk.h as usize, 0, 0);
    let (sum, cells) = b.brightness(at.0, at.1, size.width, size.height);
    Tone::Light.next(sum as f32 / cells.max(1) as f32) == Tone::Dark
}

/// The contrast theme AEVAL_SHOT_CONTRAST names, and the word for it in
/// the file names.
fn contrast_theme() -> Option<(&'static str, Palette)> {
    match std::env::var("AEVAL_SHOT_CONTRAST").ok()?.as_str() {
        "night" => Some(("night", Palette::NIGHT_SKY)),
        "desert" => Some(("desert", Palette::DESERT)),
        _ => None,
    }
}

/// What a screen reader is told about the page that is up: its outline,
/// then the controls with no name. UI thread.
fn spoken() -> Option<String> {
    let hwnd = LIVE.with(|l| l.borrow().as_ref().map(|l| l.hwnd))?;
    let copy = a11y::copy_now(hwnd)?;
    let mut text = copy.outline();
    let problems = copy.problems();
    text.push_str(&format!("\nproblems: {}\n", problems.len()));
    for p in problems {
        text.push_str(&format!("  {p}\n"));
    }
    Some(text)
}

/// One scene at one scale: built, sized, poked, then shot over each desk.
fn shoot(
    scene: &'static Scene,
    scale: f32,
    desks: &[(&'static str, Arc<Pic>)],
    out: &Path,
) -> Result<Vec<String>, String> {
    on_ui(move || -> Result<(), String> {
        std::env::set_var("AEVAL_SHOT_SCALE", format!("{scale}"));
        let made = (scene.build)(&Stage { scale })?;
        LIVE.with(|l| *l.borrow_mut() = Some(made));
        Ok(())
    })??;
    thread::sleep(SETTLE);
    let limit = scene.max_height;
    // A page that sizes its own window says how tall it wants to be. Slint
    // makes the rows of an "if" or a "for" when it first draws them, and a
    // hidden window is never drawn, so the page is drawn once (and thrown
    // away) before it is asked. A new height can wrap text differently, so
    // ask again until the answer stays.
    for _ in 0..3 {
        let _ = on_ui(snapshot)?;
        let resized = on_ui(move || {
            LIVE.with(|l| {
                let l = l.borrow();
                let Some(live) = l.as_ref() else {
                    return false;
                };
                let Some(want) = live.held.wants() else {
                    return false;
                };
                let now = live.held.window().size();
                let height = px(want.min(limit), scale) as u32;
                if height == now.height {
                    return false;
                }
                live.held
                    .window()
                    .set_size(PhysicalSize::new(now.width, height));
                true
            })
        })?;
        if !resized {
            break;
        }
        thread::sleep(BEAT);
    }
    let poked = on_ui(|| {
        LIVE.with(
            |l| match l.borrow().as_ref().and_then(|l| l.poke.as_ref()) {
                Some(poke) => {
                    poke();
                    true
                }
                None => false,
            },
        )
    })?;
    if poked {
        thread::sleep(TIP_WAIT);
    }
    let theme = contrast_theme();
    // A page a screen reader finds nothing in fails its scene, after its
    // pictures are written.
    let mut silent = false;
    if scale == 1.0 && theme.is_none() {
        if let Some(text) = on_ui(spoken)? {
            let dir = out.join("a11y");
            std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            // The outline is one line a node, the window first, then
            // a blank line. A page with nothing under its window was
            // compiled without its accessible properties (ui::a11y docs).
            let nodes = text.lines().take_while(|l| !l.is_empty()).count();
            let unnamed = text.lines().filter(|l| l.contains("with no name")).count();
            println!(
                "[A11Y] {}: {} under the window, {unnamed} with no name{}",
                scene.name,
                nodes.saturating_sub(1),
                if nodes <= 1 { " (EMPTY TREE)" } else { "" }
            );
            silent = nodes <= 1;
            std::fs::write(dir.join(format!("{}.txt", scene.name)), text)
                .map_err(|e| e.to_string())?;
        }
    }
    let mut written = Vec::new();
    // A contrast theme looks the same over any desktop: one picture.
    let desks = if theme.is_some() {
        &desks[..desks.len().min(1)]
    } else {
        desks
    };
    for (tone, desk) in desks {
        let tone = theme.map_or(*tone, |(word, _)| word);
        // Which stop of the Glass slider this is: pictures of one stop say
        // nothing about another. A contrast theme has no glass.
        let stop = if theme.is_some() {
            String::new()
        } else {
            format!("-g{}", (crate::backdrop::intensity() * 100.0).round())
        };
        let behind = desk.clone();
        let at = on_ui(move || -> Result<(i32, i32), String> {
            LIVE.with(|l| {
                let l = l.borrow();
                let live = l.as_ref().ok_or("no page is up")?;
                let at = place(
                    scene.at,
                    live.held.window().size(),
                    (behind.w, behind.h),
                    scale,
                );
                glass(GlassStep::Desktop(Some(&behind)));
                glass(GlassStep::Contrast(theme.map(|(_, p)| p)));
                glass(GlassStep::Origin(live.hwnd, at.0, at.1));
                glass(GlassStep::Flush);
                let size = live.held.window().size();
                KIT_TONE.with(|t| {
                    if let Some(turn) = t.borrow().as_ref() {
                        turn(theme.is_none() && dark_behind(&behind, at, size));
                    }
                });
                Ok(at)
            })
        })??;
        thread::sleep(BEAT);
        let shot = on_ui(snapshot)??;
        let crop = match scene.crop {
            Some((x, y, w, h)) => (
                at.0 + px(x, scale),
                at.1 + px(y, scale),
                px(w, scale) as u32,
                px(h, scale) as u32,
            ),
            None => {
                let m = px(MARGIN, scale);
                let x0 = (at.0 - m).max(0);
                let y0 = (at.1 - m).max(0);
                let x1 = (at.0 + shot.w as i32 + m).min(desk.w as i32);
                let y1 = (at.1 + shot.h as i32 + m).min(desk.h as i32);
                (x0, y0, (x1 - x0).max(1) as u32, (y1 - y0).max(1) as u32)
            }
        };
        let pic = compose(desk, &shot, at, scene.layered, crop, scale);
        let name = if scale > 1.0 {
            format!(
                "{}-{tone}{stop}@{}.png",
                scene.name,
                (scale * 100.0).round()
            )
        } else {
            format!("{}-{tone}{stop}.png", scene.name)
        };
        write_png(&out.join(&name), &pic)?;
        println!(
            "[SHOT] {name} window {}x{} at {},{}",
            shot.w, shot.h, at.0, at.1
        );
        written.push(name);
    }
    if silent {
        return Err("a screen reader finds nothing under the window (ui::a11y docs)".into());
    }
    Ok(written)
}

/// Every scene, from a thread of its own while the test's thread runs the
/// UI loop. Returns the files written and what failed.
fn drive(out: &Path) -> (Vec<String>, Vec<String>) {
    let (mut written, mut failed) = (Vec::new(), Vec::new());
    // AEVAL_SHOT_ONLY=answer shoots only the scenes with that in their name.
    let only = std::env::var("AEVAL_SHOT_ONLY")
        .ok()
        .filter(|o| !o.is_empty());
    // Pages are themed as they are built (Stage::page), so the pretend
    // contrast theme is set before any is.
    a11y::contrast::force(Some(contrast_theme().map(|(_, p)| p)));
    if let Some(k) = std::env::var("AEVAL_SHOT_GLASS")
        .ok()
        .and_then(|v| v.parse().ok())
    {
        crate::backdrop::set_intensity(k);
    }
    for scale in [1.0f32, 1.5] {
        let mut desks = Vec::new();
        for (tone, bright) in [("bright", true), ("dark", false)] {
            match desktop(scale, bright) {
                Ok(p) => desks.push((tone, Arc::new(p))),
                Err(e) => failed.push(format!("desktop {tone} at {scale}: {e}")),
            }
        }
        for scene in SCENES
            .iter()
            .filter(|s| scale == 1.0 || s.hi)
            .filter(|s| only.as_deref().is_none_or(|o| s.name.contains(o)))
        {
            match shoot(scene, scale, &desks, out) {
                Ok(names) => written.extend(names),
                Err(e) => {
                    println!("[SHOT] {} failed: {e}", scene.name);
                    failed.push(format!("{} at {scale}: {e}", scene.name));
                }
            }
            let _ = on_ui(drop_live);
        }
    }
    let _ = on_ui(|| glass(GlassStep::Desktop(None)));
    a11y::contrast::force(None);
    (written, failed)
}

/// Where the PNGs go: `AEVAL_PAGE_SHOTS`, or `shots/pages` in the cargo
/// target folder this test was built into.
fn out_dir() -> PathBuf {
    let set = |name: &str| std::env::var_os(name).filter(|d| !d.is_empty());
    if let Some(dir) = set("AEVAL_PAGE_SHOTS") {
        return PathBuf::from(dir);
    }
    // A target folder set in the environment reaches the test as it was
    // set. Otherwise it is the folder above the profile folder this test's
    // exe is somewhere under (how deep has changed between cargo versions).
    let target = set("CARGO_TARGET_DIR").map(PathBuf::from).or_else(|| {
        let exe = std::env::current_exe().ok()?;
        exe.ancestors()
            .find(|p| {
                p.file_name()
                    .is_some_and(|n| n == "debug" || n == "release")
            })
            .and_then(Path::parent)
            .map(Path::to_path_buf)
    });
    target
        .unwrap_or_else(std::env::temp_dir)
        .join("shots")
        .join("pages")
}

/// Ends the UI loop when the driver is done, however it ends.
struct EndLoop;

impl Drop for EndLoop {
    fn drop(&mut self) {
        platform::request_exit(0);
    }
}

#[test]
#[ignore = "draws every page to PNGs; run it alone, see the module docs"]
fn pages() {
    let out = out_dir();
    std::fs::create_dir_all(&out).expect("the shots folder");
    // This thread is the UI thread from here on.
    platform::init();
    let stage = Stage { scale: 1.0 };
    let (keeper, hwnd) = stage
        .open("keeper", true, (1.0, 1.0), BlankWindow::new)
        .expect("the keeper window");
    KEEPER.with(|k| *k.borrow_mut() = Some(live(keeper, hwnd, None)));

    let to = out.clone();
    let driver = thread::spawn(move || {
        let _end = EndLoop;
        drive(&to)
    });
    platform::run_loop();
    let (written, failed) = driver.join().expect("the shots thread");
    drop_live();
    if let Some(k) = KEEPER.with(|k| k.borrow_mut().take()) {
        k.held.done();
    }
    println!(
        "[SHOT] done written={} failed={} in {}",
        written.len(),
        failed.len(),
        out.display()
    );
    assert!(failed.is_empty(), "shots that failed: {failed:#?}");
    assert!(!written.is_empty(), "no shot was written");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rounded_rectangle_knows_inside_from_outside() {
        let rect = (10.0, 10.0, 100.0, 60.0);
        assert!(round_rect_distance(60.0, 40.0, rect, 8.0) < 0.0);
        assert!(round_rect_distance(5.0, 40.0, rect, 8.0) > 0.0);
        // The very corner is outside once it is rounded.
        assert!(round_rect_distance(10.5, 10.5, rect, 8.0) > 0.0);
    }

    #[test]
    fn a_layered_shot_lets_the_desktop_through() {
        let desk = Pic {
            w: 2,
            h: 1,
            rgba: vec![10, 20, 30, 255, 10, 20, 30, 255],
        };
        let shot = Pic {
            w: 2,
            h: 1,
            rgba: vec![200, 200, 200, 0, 200, 200, 200, 255],
        };
        let out = compose(&desk, &shot, (0, 0), true, (0, 0, 2, 1), 1.0);
        assert_eq!(&out.rgba[..4], &[10, 20, 30, 255]);
        assert_eq!(&out.rgba[4..], &[200, 200, 200, 255]);
    }

    #[test]
    fn a_window_is_placed_where_the_scene_says() {
        let size = PhysicalSize::new(600, 76);
        assert_eq!(place(At::Top(132.0), size, (1280, 800), 1.0), (340, 132));
        assert_eq!(place(At::Bottom(20.0), size, (1280, 800), 1.0), (340, 704));
        assert_eq!(place(At::Xy(10.0, 20.0), size, (1920, 1200), 1.5), (15, 30));
    }
}
