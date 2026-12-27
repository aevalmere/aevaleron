//! The pages, native (lane native-ui). Each window that held an HTML page
//! holds a Slint component now, driven by a Rust page module that does
//! what the page's script did: it hears the same channels (`on_event`,
//! with the same JSON payloads) and calls the same `ipc` channels
//! (`bridge`), so the core did not change shape.
//!
//! Everything here runs on the UI thread. A page lives in `PAGES` under its
//! window's label from `build` until its window is destroyed.

#[path = "../a11y/mod.rs"]
pub mod a11y;
pub mod bridge;
pub mod glass;
pub mod intent;
pub mod markdown;

mod bar;
mod cards;
mod history;
mod output;
mod overlays;
mod settings;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::mpsc;
use std::time::Duration;

use serde_json::Value;
use slint::ComponentHandle;

use crate::shell::platform::{self, KeyPress, Spec};
use crate::shell::{self, webview, BuildSpec, Window};
use crate::state::Rect;

slint::include_modules!();

/// A page that only draws its component and hears nothing yet: the stubs
/// of pages still to be ported, and the blank fallback.
/// `simple_page!(Name, Component)` makes `Name::new(label, spec)`.
#[macro_export]
macro_rules! simple_page {
    ($name:ident, $component:ty) => {
        pub struct $name {
            hwnd: isize,
            ui: $component,
        }

        impl $name {
            pub fn new(
                _label: &str,
                spec: $crate::shell::platform::Spec,
            ) -> Result<std::rc::Rc<Self>, String> {
                let (ui, hwnd) = $crate::ui::create(spec, <$component>::new)?;
                $crate::ui::glass::attach(&ui, hwnd);
                Ok(std::rc::Rc::new($name { hwnd, ui }))
            }
        }

        impl $crate::ui::Page for $name {
            fn hwnd(&self) -> isize {
                self.hwnd
            }

            fn on_event(&self, _channel: &str, _payload: &serde_json::Value) {}

            fn theme(&self, _dark: bool, text_scale: f32) {
                $crate::ui::apply_theme(&self.ui, text_scale);
            }
        }
    };
}

/// What a page module does for its window.
pub trait Page {
    /// The window this page draws into.
    fn hwnd(&self) -> isize;
    /// An event Rust sent this window (`emit_to(label, channel, payload)`).
    fn on_event(&self, channel: &str, payload: &Value);
    /// The theme or the text size changed. `dark` is the app's own choice,
    /// for what is drawn on no glass (the pointer's arrow); the colours on
    /// glass follow the glass (`glass::deliver`).
    fn theme(&self, dark: bool, text_scale: f32);
    /// What the smoke run asks about the page (`selftest::Cx::probe`):
    /// a named fact, as JSON; Null for one the page does not know.
    fn probe(&self, _key: &str) -> Value {
        Value::Null
    }
    /// The window is going: stop timers, drop what holds the component.
    fn close(&self) {}
}

thread_local! {
    static PAGES: RefCell<HashMap<String, Rc<dyn Page>>> = RefCell::new(HashMap::new());
    static DARK: Cell<bool> = const { Cell::new(false) };
    static SCALES: RefCell<HashMap<String, f32>> = RefCell::new(HashMap::new());
}

/// The page under `label`, if it exists.
pub fn page(label: &str) -> Option<Rc<dyn Page>> {
    PAGES.with(|p| p.borrow().get(label).cloned())
}

pub fn dark() -> bool {
    DARK.with(Cell::get)
}

/// The text size a page was last told (`ui:text-scale`).
pub fn text_scale(label: &str) -> f32 {
    SCALES.with(|s| s.borrow().get(label).copied().unwrap_or(1.0))
}

/// Applies the text size, the motion setting and a contrast theme to any
/// component (the `Theme` global lives per component). Not `Theme.dark`:
/// that is the tone of the window's glass, and a page themed again must not
/// lose it.
pub fn apply_theme<T: ComponentHandle>(c: &T, scale: f32)
where
    for<'a> Theme<'a>: slint::Global<'a, T>,
{
    let t = c.global::<Theme>();
    t.set_text_scale(scale);
    t.set_reduced_motion(crate::windows::motion::reduced());
    // Windows' contrast theme, when one is on: its colours for paper's.
    a11y::contrast::apply(c);
}

/// The shell's event sink: one event for one window, on the UI thread.
pub fn deliver(label: &str, channel: &str, payload: &Value) {
    let Some(p) = page(label) else {
        return;
    };
    if channel == "ui:text-scale" {
        let s = payload["scale"].as_f64().unwrap_or(1.0) as f32;
        SCALES.with(|m| m.borrow_mut().insert(label.to_string(), s));
        p.theme(dark(), s);
    }
    let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        p.on_event(channel, payload)
    }));
    if caught.is_err() {
        crate::crash::write("page-event", &format!("{label} {channel}"));
    }
    // An event is how a page changes without a key or a click (an answer
    // streaming in, a card arriving, words to speak): a screen reader
    // following this window hears what changed. Free when none is.
    a11y::touch(p.hwnd());
}

/// Windows switched between light and dark. The pages take their tone from
/// what is behind them instead, so `now` is not used; they redraw all the
/// same.
pub fn on_theme_change(_now: bool) {
    retheme();
}

/// Themes every page again: something the theme is made from changed
/// (Windows' light or dark, "Show animations", a contrast theme).
pub fn retheme() {
    let now = false;
    let _ = platform::post(Box::new(move || {
        DARK.with(|d| d.set(now));
        let all: Vec<(String, Rc<dyn Page>)> = PAGES.with(|p| {
            p.borrow()
                .iter()
                .map(|(l, p)| (l.clone(), p.clone()))
                .collect()
        });
        for (label, p) in all {
            p.theme(now, text_scale(&label));
        }
    }));
}

/// A window went: its page goes with it (the shell's window events).
pub fn on_window_event(w: &Window, e: &shell::WindowEvent) {
    if !matches!(e, shell::WindowEvent::Destroyed) {
        return;
    }
    let label = w.label().to_string();
    let gone = PAGES.with(|p| {
        let mut p = p.borrow_mut();
        match p.get(&label) {
            Some(page) if page.hwnd() == w.hwnd() => p.remove(&label),
            _ => None,
        }
    });
    if let Some(page) = gone {
        page.close();
        SCALES.with(|s| s.borrow_mut().remove(&label));
    }
}

/// Which page module draws a page path, and whether its window is
/// see-through (per-pixel alpha, clicks pass where nothing is drawn) or an
/// opaque sheet with DWM's rounded corners. Everything that floats over
/// other apps is see-through, so it can be glass with a shadow of its own:
/// the two cards as well.
fn kind_of(page: &str) -> (&'static str, bool) {
    let name = page.rsplit('/').next().unwrap_or(page);
    match name {
        "index.html" => ("bar", true),
        "output.html" => ("output", false),
        "settings.html" => ("settings", false),
        "history.html" => ("history", false),
        "agents.html" => ("agents", true),
        "region-note.html" => ("note", true),
        "voice-pill.html" => ("voice-pill", true),
        "region.html" => ("region", true),
        "lens.html" => ("lens", true),
        "buddy.html" => ("buddy", true),
        _ => ("other", false),
    }
}

/// Builds the page's component inside a window made from `spec`.
fn make(kind: &str, label: &str, spec: Spec) -> Result<Rc<dyn Page>, String> {
    let page: Rc<dyn Page> = match kind {
        "bar" => bar::Bar::new(label, spec)?,
        "output" => output::OutputPage::new(label, spec)?,
        "settings" => settings::SettingsPage::new(label, spec)?,
        "history" => history::HistoryPage::new(label, spec)?,
        "agents" => cards::AgentsPage::new(label, spec)?,
        "note" => cards::NotePage::new(label, spec)?,
        "voice-pill" => overlays::VoicePillPage::new(label, spec)?,
        "region" => overlays::RegionPage::new(label, spec)?,
        "lens" => overlays::LensPage::new(label, spec)?,
        "buddy" => overlays::BuddyPage::new(label, spec)?,
        _ => overlays::BlankPage::new(label, spec)?,
    };
    Ok(page)
}

/// Makes a component in a window built from `spec`: the page modules'
/// constructor. Returns the component and its window's HWND.
pub fn create<T: ComponentHandle>(
    spec: Spec,
    new: impl FnOnce() -> Result<T, slint::PlatformError>,
) -> Result<(T, isize), String> {
    let (made, hwnd) = platform::create_with(spec, new);
    let c = made.map_err(|e| e.to_string())?;
    if hwnd == 0 {
        return Err("the window was not made".into());
    }
    c.show().map_err(|e| e.to_string())?;
    // A screen reader can ask for the window from now on.
    a11y::attach(hwnd, c.window());
    Ok((c, hwnd))
}

/// A key hook for a window: the page's own keys first, then the keys every
/// page has (Ctrl+= / Ctrl+- / Ctrl+0 for the text size, glass.js).
pub fn set_keys(hwnd: isize, label: &str, own: impl Fn(&KeyPress) -> bool + 'static) {
    let label = label.to_string();
    platform::set_key_hook(
        hwnd,
        Rc::new(move |k: &KeyPress| own(k) || common_key(&label, k)),
    );
}

fn common_key(label: &str, k: &KeyPress) -> bool {
    if !k.ctrl || k.alt || k.meta {
        return false;
    }
    // VK_OEM_PLUS, VK_ADD; VK_OEM_MINUS, VK_SUBTRACT; '0', VK_NUMPAD0.
    let dir = match k.vk {
        0xBB | 0x6B => 1,
        0xBD | 0x6D => -1,
        0x30 | 0x60 => 0,
        _ => return false,
    };
    let cur = f64::from(text_scale(label)) / crate::windows::text_scale::os_factor().max(0.01);
    let next = if dir == 0 {
        1.0
    } else {
        ((cur + f64::from(dir) * 0.1).clamp(1.0, 2.0) * 10.0).round() / 10.0
    };
    bridge::send(
        label,
        "settings:set-text-scale",
        serde_json::json!({ "scale": next }),
    );
    true
}

/// DIPs to the physical rect a window is made at.
fn px_rect(b: &BuildSpec) -> (i32, i32, i32, i32) {
    let (w, h) = b.size.unwrap_or((400.0, 300.0));
    let (x, y) = b.position.unwrap_or_else(|| {
        let wa = crate::windows::screen::work_area();
        (wa.x + (wa.width - w) / 2.0, wa.y + (wa.height - h) / 2.0)
    });
    let r = crate::windows::screen::dip_to_px(Rect::new(x, y, w, h));
    (
        r.x.round() as i32,
        r.y.round() as i32,
        r.width.round().max(1.0) as i32,
        r.height.round().max(1.0) as i32,
    )
}

/// `WebviewWindowBuilder::build`: the window and its page, on the UI
/// thread. From another thread it waits for the UI thread, as Tauri did.
pub fn build(spec: BuildSpec) -> shell::Result<Window> {
    if platform::is_ui_thread() {
        return build_here(spec);
    }
    let (tx, rx) = mpsc::channel();
    platform::post(Box::new(move || {
        let _ = tx.send(build_here(spec));
    }))?;
    rx.recv_timeout(Duration::from_secs(20))
        .map_err(|_| shell::Error("the UI thread did not build the window".into()))?
}

fn build_here(mut b: BuildSpec) -> shell::Result<Window> {
    if let Some(old) = page(&b.label) {
        if is_window(old.hwnd()) {
            return Err(shell::Error(format!(
                "a window labelled {} exists",
                b.label
            )));
        }
    }
    let (kind, layered) = kind_of(&b.page);
    let spec = Spec {
        label: b.label.clone(),
        layered,
        rect: px_rect(&b),
        maximizable: b.maximizable && b.resizable && !layered,
        no_activate: !b.focusable,
        title: b.title.clone(),
    };
    let page = make(kind, &b.label, spec).map_err(shell::Error)?;
    let hwnd = page.hwnd();
    PAGES.with(|p| p.borrow_mut().insert(b.label.clone(), page.clone()));
    page.theme(dark(), text_scale(&b.label));
    if b.protect {
        crate::windows::flags::protect(hwnd);
    }
    let w = Window::from_parts(&b.label, hwnd);
    if b.visible {
        if b.focused && b.focusable {
            let _ = w.show();
            platform::focus_window(hwnd);
        } else {
            crate::windows::flags::show_inactive(hwnd);
        }
    }
    // The page has "loaded": its hooks hear it after this call returns,
    // and it says hello as glass.js did, which sends its first state.
    let hook = b.on_page_load.take();
    let loaded = w.clone();
    let _ = platform::post(Box::new(move || {
        if let Some(f) = &hook {
            f(
                loaded.clone(),
                webview::PageLoadPayload {
                    event: webview::PageLoadEvent::Started,
                },
            );
            f(
                loaded.clone(),
                webview::PageLoadPayload {
                    event: webview::PageLoadEvent::Finished,
                },
            );
        }
        shell::page_loaded(&loaded);
        bridge::send(loaded.label(), "glass:hello", Value::Null);
    }));
    Ok(w)
}

fn is_window(hwnd: isize) -> bool {
    // SAFETY: IsWindow accepts any value.
    unsafe { windows_sys::Win32::UI::WindowsAndMessaging::IsWindow(hwnd as _) != 0 }
}

/// For the smoke run: a page's answer to `key`, asked on the UI thread.
pub fn probe(label: &str, key: &str) -> Value {
    page(label).map(|p| p.probe(key)).unwrap_or(Value::Null)
}

/// The labels of every live page.
pub fn labels() -> Vec<String> {
    PAGES.with(|p| p.borrow().keys().cloned().collect())
}

#[cfg(test)]
mod theme_tests {
    //! The contrast the Theme tokens promise, measured from ui/theme.slint
    //! itself, so a colour changed there is checked here.

    const THEME: &str = include_str!("../../ui/theme.slint");

    use aeval_glass::Tone;

    const TONES: [Tone; 2] = [Tone::Light, Tone::Dark];

    /// A colour token's value in one tone: "name: ... dark ? #X : #Y;".
    fn token(tone: Tone, name: &str) -> [f32; 4] {
        let line = THEME
            .lines()
            .find(|l| {
                l.trim_start()
                    .starts_with(&format!("out property <color> {name}:"))
            })
            .unwrap_or_else(|| panic!("no token {name}"));
        let mut hex = line.split('#').skip(1).map(|h| {
            h.split(|c: char| !c.is_ascii_hexdigit())
                .next()
                .unwrap_or_default()
        });
        let (dark, light) = (hex.next(), hex.next());
        let hex = match tone {
            Tone::Dark => dark,
            Tone::Light => light,
        }
        .unwrap_or_else(|| panic!("not two colours in {line}"));
        let byte = |i: usize| f32::from(u8::from_str_radix(&hex[i..i + 2], 16).expect("hex"));
        let alpha = if hex.len() >= 8 { byte(6) / 255.0 } else { 1.0 };
        [byte(0), byte(2), byte(4), alpha]
    }

    fn linear(v: f32) -> f32 {
        let v = v / 255.0;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    }

    fn luminance(c: [f32; 3]) -> f32 {
        0.2126 * linear(c[0]) + 0.7152 * linear(c[1]) + 0.0722 * linear(c[2])
    }

    fn contrast(a: [f32; 3], b: [f32; 3]) -> f32 {
        let (x, y) = (luminance(a), luminance(b));
        (x.max(y) + 0.05) / (x.min(y) + 0.05)
    }

    fn over(under: [f32; 3], wash: [f32; 4]) -> [f32; 3] {
        let a = wash[3];
        [
            under[0] * (1.0 - a) + wash[0] * a,
            under[1] * (1.0 - a) + wash[1] * a,
            under[2] * (1.0 - a) + wash[2] * a,
        ]
    }

    fn rgb(c: [f32; 4]) -> [f32; 3] {
        [c[0], c[1], c[2]]
    }

    /// The worst grounds the engine makes for words in a tone: the inside of
    /// real plates, over black, over white and over strong colour, at both
    /// ends of the slider.
    fn glass(tone: Tone) -> Vec<[f32; 3]> {
        use aeval_glass::{render, Backdrop, Behind, Kind, Spec};
        let mut out = Vec::new();
        for c in [
            [0u8, 0, 0],
            [255, 255, 255],
            [128, 128, 128],
            [250, 30, 40],
            [20, 40, 250],
            [30, 240, 90],
        ] {
            let desk: Vec<u8> = [c[0], c[1], c[2], 255].repeat(300 * 300);
            let backdrop = Backdrop::from_rgba(&desk, 300, 300, 0, 0);
            for (kind, k) in [(Kind::Thin, 1.0), (Kind::Thick, 1.0), (Kind::Thin, 0.25)] {
                let spec = Spec {
                    width: 200,
                    height: 200,
                    radius: 16.0,
                    kind,
                    tone,
                    opaque: true,
                    bleed: [0; 4],
                    room: [0; 4],
                    k,
                    scale: 1.0,
                };
                let behind = Behind {
                    backdrop: &backdrop,
                    x: 50,
                    y: 50,
                };
                let p = render(&spec, Some(behind));
                for (x, y) in [(100usize, 100usize), (14, 14)] {
                    let i = (y * 200 + x) * 4;
                    out.push([0, 1, 2].map(|n| f32::from(p.rgba[i + n])));
                }
            }
        }
        out
    }

    /// The engine measures its glass against its own copy of these tokens.
    #[test]
    fn the_engine_and_the_theme_have_the_same_colours() {
        for tone in TONES {
            let c = tone.colours();
            let bytes = |name: &str| {
                let t = token(tone, name);
                (
                    [t[0] as u8, t[1] as u8, t[2] as u8],
                    (t[3] * 255.0).round() as u8,
                )
            };
            assert_eq!(bytes("label"), (c.ink, 255), "{tone:?} label");
            assert_eq!(bytes("label-3"), (c.label_3, 255), "{tone:?} label-3");
            assert_eq!(bytes("fill-2"), (c.wash, c.wash_alpha), "{tone:?} fill-2");
        }
        let base = token(Tone::Light, "base");
        assert_eq!(rgb(base), aeval_glass::PAPER.map(f32::from), "paper");
    }

    /// A contrast theme has its own colour for a disabled control
    /// (GrayText). Fading that as well takes it under 3:1, so every fade
    /// of a disabled control is switched off under high contrast.
    #[test]
    fn a_disabled_control_is_not_faded_under_a_contrast_theme() {
        let fades: Vec<&str> = THEME
            .lines()
            .map(str::trim)
            .filter(|l| l.starts_with("opacity:") && l.contains("enabled"))
            .collect();
        assert!(
            !fades.is_empty(),
            "the disabled fade moved: update this test"
        );
        for l in fades {
            assert!(l.contains("Theme.high-contrast"), "fades GrayText: {l}");
        }
    }

    #[test]
    fn slate_reads_on_the_quiet_washes() {
        for tone in TONES {
            let mut grounds = glass(tone);
            for solid in ["base", "plate", "raised"] {
                grounds.push(rgb(token(tone, solid)));
            }
            for name in ["label-2", "label-3", "accent-text", "danger"] {
                let text = rgb(token(tone, name));
                for ground in &grounds {
                    let bare = contrast(text, *ground);
                    assert!(bare >= 4.5, "{tone:?} {name} on {ground:?}: {bare:.2}:1");
                    for wash in ["fill-1", "fill-2", "group", "glow"] {
                        let c = contrast(text, over(*ground, token(tone, wash)));
                        assert!(
                            c >= 4.5,
                            "{tone:?} {name} on {wash} over {ground:?}: {c:.2}:1"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn ink_reads_on_every_wash() {
        for tone in TONES {
            let ink = rgb(token(tone, "label"));
            for ground in glass(tone) {
                for wash in [
                    "fill-1",
                    "fill-2",
                    "fill-3",
                    "fill-4",
                    "accent-wash",
                    "selection",
                ] {
                    let c = contrast(ink, over(ground, token(tone, wash)));
                    assert!(c >= 4.5, "{tone:?} ink on {wash} over {ground:?}: {c:.2}:1");
                }
            }
            let on = contrast(rgb(token(tone, "on-accent")), rgb(token(tone, "accent")));
            assert!(on >= 4.5, "{tone:?} a prominent button's words: {on:.2}:1");
        }
    }

    /// Red and accent words read on bare glass and the quiet washes only
    /// (the test above), so on a stronger one a button's words turn to ink.
    #[test]
    fn a_button_s_coloured_words_turn_to_ink_on_a_strong_wash() {
        let of = |file: &'static str, name: &str, end: &str| -> String {
            let body = file.split(name).nth(1).expect("the component");
            let body = body.split("\nexport component").next().expect("its body");
            let at = body.find(end).expect("the colour of its words");
            body[body[..at].rfind("color:").expect("a colour")..at].to_string()
        };
        let button = of(THEME, "export component Button ", "horizontal-alignment");
        assert!(
            button.contains("root.danger && !btn-touch.has-hover && !btn-touch.pressed"),
            "{button}"
        );
        let widgets = include_str!("../../ui/settings-widgets.slint");
        let text = of(
            widgets,
            "export component TextButton ",
            "horizontal-alignment",
        );
        let ink = text.find("tb-touch.pressed ? Theme.label");
        let red = text.find("Theme.danger");
        assert!(ink.is_some() && ink < red, "{text}");
    }

    /// A switch that is off is still a switch: its knob stands out from the
    /// track. In the light tone the knob is paper with a shadow, and the
    /// track carries the shape.
    #[test]
    fn the_knob_of_a_switch_that_is_off_can_be_seen() {
        let knob = rgb(token(Tone::Dark, "knob"));
        for ground in glass(Tone::Dark) {
            for under in [ground, over(ground, token(Tone::Dark, "group"))] {
                let track = over(under, token(Tone::Dark, "fill-4"));
                let c = contrast(knob, track);
                assert!(c >= 3.0, "over {under:?}: {c:.2}:1");
            }
        }
    }

    #[test]
    fn the_slates_are_steps_down_from_the_ink() {
        for tone in TONES {
            let base = rgb(token(tone, "base"));
            let on = |name: &str| contrast(rgb(token(tone, name)), base);
            let (ink, two, three) = (on("label"), on("label-2"), on("label-3"));
            assert!(
                ink > two + 1.0 && two > three,
                "{tone:?}: {ink:.2}, {two:.2}, {three:.2}"
            );
        }
    }

    #[test]
    fn the_focus_ring_stands_out_from_paper_and_glass() {
        for tone in TONES {
            let ring = rgb(token(tone, "focus-ring"));
            let mut grounds = glass(tone);
            grounds.push(rgb(token(tone, "base")));
            grounds.push(rgb(token(tone, "plate")));
            for ground in grounds {
                let c = contrast(ring, ground);
                assert!(c >= 3.0, "{tone:?} over {ground:?}: {c:.2}:1");
            }
        }
    }

    /// Words turn with their glass: the one place that may set Theme.dark
    /// is the one that lands the plates.
    #[test]
    fn a_page_themed_again_keeps_its_tone() {
        let here = include_str!("mod.rs");
        let body = here
            .split("pub fn apply_theme")
            .nth(1)
            .and_then(|s| s.split("\n}\n").next())
            .expect("apply_theme");
        assert!(!body.contains("set_dark"), "apply_theme undoes the tone");
        let glass = include_str!("glass.rs");
        let live = glass.split("#[cfg(test)]").next().unwrap_or_default();
        assert_eq!(live.matches("set_dark(").count(), 1);
    }

    #[test]
    fn every_colour_token_has_a_contrast_theme_value() {
        // A token with no "high-contrast ?" arm would stay paper's under a
        // contrast theme. ink only tints shadows, which are off then.
        let missing: Vec<&str> = THEME
            .lines()
            .map(str::trim_start)
            .filter(|l| {
                l.starts_with("out property <color>") || l.starts_with("out property <brush>")
            })
            .filter(|l| !l.contains("high-contrast ?"))
            .filter(|l| {
                !["ink:", "edge:", "disabled:"]
                    .iter()
                    .any(|own| l.contains(&format!("> {own}")))
            })
            .collect();
        assert!(missing.is_empty(), "no contrast theme value: {missing:#?}");
    }
}
