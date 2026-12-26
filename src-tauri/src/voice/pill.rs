//! The dictation pill: a small glass capsule at the bottom centre of the
//! screen the person is working on, there while dictation listens and
//! works. It never takes focus (the text goes to the app that has it), lets
//! clicks through, and stays out of screenshots.

use std::sync::Mutex;
use std::time::Duration;

use serde_json::Value;

use crate::capture::{self, screen, PxRect};
use crate::desktop::win;
use crate::shell::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder};

pub const LABEL: &str = "voice-pill";
/// The widest the capsule gets at the usual text size. Wide enough that
/// most of what it says is one line; the longest error (the blocked
/// microphone, voice/capture.rs) wraps to three.
const WIDTH: f64 = 336.0;
/// The tallest the capsule gets at the usual text size: the window keeps
/// this much room, and the capsule (44 px while it says one line) sits at
/// the bottom of it. A long error wraps to as many as four 16 px lines of
/// 12 px text with 12 px over and under; without the room the capsule
/// showed only its middle line. Both grow with the text size, so larger
/// text wraps to the same lines and none is cut.
const TALLEST: f64 = 88.0;
/// The room round the capsule, inside its window, for the capsule's shadow
/// (ui/overlay-pill.slint `margin`).
const SHADOW: f64 = 24.0;
/// The capsule's bottom edge above the taskbar, clear of it.
const MARGIN: f64 = 24.0;
/// The capsule's fade in the page (voice-pill.css: 150 ms of opacity, 240 ms
/// of travel) and the frame after it.
const FADE: Duration = Duration::from_millis(260);

/// The last state sent, so a page that loads late still shows it.
static LAST: Mutex<Option<Value>> = Mutex::new(None);

fn last() -> std::sync::MutexGuard<'static, Option<Value>> {
    LAST.lock().unwrap_or_else(|e| e.into_inner())
}

fn create(app: &AppHandle) -> crate::shell::Result<crate::shell::WebviewWindow> {
    let win = WebviewWindowBuilder::new(
        app,
        LABEL,
        WebviewUrl::App("renderer/voice-pill.html".into()),
    )
    .title("Aevaleron dictation")
    .decorations(false)
    .transparent(true)
    .shadow(false)
    .resizable(false)
    .focusable(false)
    .focused(false)
    .always_on_top(true)
    .skip_taskbar(true)
    .content_protected(true)
    .visible(false)
    .on_page_load(|w, p| {
        if matches!(p.event(), crate::shell::webview::PageLoadEvent::Finished) {
            if let Some(v) = last().clone() {
                let _ = crate::shell::Emitter::emit_to(&w, LABEL, "voice:state", v);
            }
        }
    })
    .build()?;
    let raw = capture::hwnd_of(&win);
    win::tool_window(raw, true);
    win::set_mouse_through(raw, true);
    // The shadow watch must not hand the clicks back (platform.rs).
    crate::shell::platform::note_through(raw, true);
    // A pill Windows would not hide from capture gets paper, not glass
    // made from a grab that holds the pill itself (backdrop.rs).
    let hidden = !capture::can_hide_from_capture() || capture::exclude_window(raw);
    crate::windows::flags::note_hidden(raw, hidden);
    Ok(win)
}

fn window(app: &AppHandle) -> Option<crate::shell::WebviewWindow> {
    app.get_webview_window(LABEL).or_else(|| match create(app) {
        Ok(w) => Some(w),
        Err(e) => {
            crate::crash::write("voice-pill", &e.to_string());
            None
        }
    })
}

/// The window, in physical pixels: the capsule at the bottom centre of the
/// work area, the room over it that a long error grows into, and the margin
/// round it that holds its shadow. The window never takes the mouse, so the
/// spare room costs the app under it nothing. `text` is the text size
/// (1.0 is the usual one): the capsule's width and room grow with it, the
/// shadow's margin and the gap over the taskbar do not.
pub fn place_on(work: PxRect, scale: f64, text: f64) -> PxRect {
    let text = text.max(1.0);
    let m = (SHADOW * scale).round() as i32;
    let w = (WIDTH * text * scale).round() as i32 + 2 * m;
    let h = (TALLEST * text * scale).round() as i32 + 2 * m;
    PxRect {
        x: work.x + (work.width - w) / 2,
        y: work.y + work.height - h + m - (MARGIN * scale).round() as i32,
        width: w,
        height: h,
    }
}

/// Builds the window ahead of the first hold, so it shows at once.
pub fn prepare(app: &AppHandle) {
    let app = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(3));
        let a = app.clone();
        let _ = app.run_on_main_thread(move || {
            window(&a);
        });
    });
}

/// Shows the pill with `state` on the active screen.
pub fn show(app: &AppHandle, state: Value) {
    *last() = Some(state.clone());
    let a = app.clone();
    let _ = app.run_on_main_thread(move || {
        let Some(w) = window(&a) else { return };
        let d = screen::active_display(&screen::all_displays());
        let text = crate::windows::text_scale::scale();
        win::place(&w, place_on(d.work_phys, d.scale_factor, text));
        let raw = capture::hwnd_of(&w);
        win::show_inactive(raw);
        win::raise(raw);
        crate::windows::emit(&a, LABEL, "voice:state", state);
    });
}

/// Sends `state` to the pill if it is up.
pub fn update(app: &AppHandle, state: Value) {
    *last() = Some(state.clone());
    crate::windows::emit(app, LABEL, "voice:state", state);
}

/// Hides it after `after` (a done or error state stays briefly). The page
/// fades the capsule first: a window hidden with the capsule still drawn
/// keeps that frame and shows it for a moment when the next dictation
/// starts.
pub fn hide(app: &AppHandle, after: Duration, generation: u64) {
    let app = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(after);
        if super::generation() != generation {
            return;
        }
        *last() = None;
        let idle = super::state(super::Origin::Dictation, "idle", Value::Null);
        crate::windows::emit(&app, LABEL, "voice:state", idle);
        std::thread::sleep(FADE);
        if super::generation() != generation {
            return;
        }
        let a = app.clone();
        let _ = app.run_on_main_thread(move || {
            if let Some(w) = a.get_webview_window(LABEL) {
                win::hide(capture::hwnd_of(&w));
            }
        });
    });
}

/// Whether the pill shows now (the selfcheck asks).
pub fn visible(app: &AppHandle) -> bool {
    app.get_webview_window(LABEL)
        .and_then(|w| w.is_visible().ok())
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_sits_at_the_bottom_centre() {
        let work = PxRect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1040,
        };
        // The capsule is 336 wide at most and 24 px above the taskbar; the
        // window is 24 px larger on every side.
        let r = place_on(work, 1.0, 1.0);
        assert_eq!((r.x, r.width), (768, 384));
        assert_eq!(r.y + r.height - 24, 1040 - 24);
        // Room for a four-line error over the one-line capsule.
        assert_eq!(r.height, 88 + 2 * 24);
        let r2 = place_on(
            PxRect {
                x: -2560,
                y: 0,
                width: 2560,
                height: 1400,
            },
            2.0,
            1.0,
        );
        assert_eq!((r2.x, r2.width), (-2560 + 896, 768));
        // The capsule's lower edge is 24 px (48 at x2) above the taskbar
        // at any scale, however tall the window.
        assert_eq!(r2.y + r2.height - 48, 1400 - 48);
        assert_eq!(r2.height, 2 * (88 + 2 * 24));
    }

    #[test]
    fn larger_text_gets_a_wider_and_taller_room() {
        let work = PxRect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1040,
        };
        // At 150 percent text the capsule may be 504 wide and 132 tall, so
        // the longest error wraps to the lines it has at 100 percent.
        let r = place_on(work, 1.0, 1.5);
        assert_eq!((r.width, r.height), (504 + 2 * 24, 132 + 2 * 24));
        assert_eq!(r.x, (1920 - r.width) / 2);
        // Its lower edge stays 24 px above the taskbar.
        assert_eq!(r.y + r.height - 24, 1040 - 24);
        // Text smaller than usual never shrinks the room.
        assert_eq!(place_on(work, 1.0, 0.8), place_on(work, 1.0, 1.0));
    }
}
