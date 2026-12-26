//! The confirmation for "Copy text from screen": a small glass card beside
//! the rectangle that says what happened ("Copied 42 words" and the first few of
//! them) and goes away by itself. It never takes the keyboard focus (the
//! person is still in their app), lets clicks through, and stays out of
//! screenshots.
//!
//! The window is built hidden when the picker opens, so the note shows the
//! moment the text is on the clipboard, and is kept hidden afterwards. The
//! page says when its listener is in place (`region:note-ready`); what was
//! to be shown waits for that.

use std::sync::Mutex;
use std::time::Duration;

use serde_json::{json, Value};

use crate::capture::{self, screen, PxRect};
use crate::desktop::win;
use crate::desktop::DesktopError;
use crate::shell::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder};

use super::assemble;

pub const LABEL: &str = "region-note";
/// The widest and tallest the card gets (a title and two lines under it).
const WIDTH: f64 = 380.0;
const HEIGHT: f64 = 88.0;
/// The room round the card, inside its window, for the card's shadow
/// (ui/card-note.slint `margin`).
const SHADOW: f64 = 24.0;
/// Between the rectangle and the card.
const GAP: f64 = 8.0;
/// The capsule's fade in the page (region-note.css: 150 ms of opacity, 240 ms
/// of travel) and the frame after it.
const FADE: Duration = Duration::from_millis(260);
/// How long each kind of note stays: a glance for the count, longer for
/// something that has to be read.
const COPIED_MS: u64 = 2200;
const NONE_MS: u64 = 3200;
const ERROR_MS: u64 = 6000;

/// What the note says. `ms` is how long it stays; 0 stays until the next.
#[derive(Clone, Debug, PartialEq)]
pub struct Note {
    pub kind: &'static str,
    pub title: String,
    pub lead: String,
    pub ms: u64,
}

impl Note {
    fn new(kind: &'static str, title: &str, lead: &str, ms: u64) -> Note {
        Note {
            kind,
            title: title.to_string(),
            lead: lead.to_string(),
            ms,
        }
    }

    /// The text is on the clipboard: how much, and how it starts.
    pub fn copied(text: &str) -> Note {
        let count = assemble::count_label(text);
        Note::new("copied", &count, &assemble::lead(text), COPIED_MS)
    }

    /// Nothing readable in the rectangle.
    pub fn none() -> Note {
        let lead = "The clipboard is unchanged.";
        Note::new("none", "No text found here", lead, NONE_MS)
    }

    /// Reading takes long enough to say so (a cold helper, a slow app).
    pub fn reading() -> Note {
        Note::new("reading", "Reading the text…", "", 0)
    }

    /// The clipboard would not take the text.
    pub fn not_copied() -> Note {
        let lead = "Another app is using the clipboard. Try again.";
        Note::new("error", "The text could not be copied", lead, ERROR_MS)
    }

    /// Reading failed: what happened and what to do.
    pub fn failed(e: &DesktopError) -> Note {
        if e.code == "NO_OCR" {
            let title = "Windows needs a language pack to read text";
            let lead = "In Windows Settings, open Time & language and add a language that has text recognition.";
            return Note::new("error", title, lead, ERROR_MS);
        }
        if e.code == crate::privacy::CODE {
            let title = "This app is on your private apps list";
            let lead = "Nothing was copied. Settings, Privacy has the list.";
            return Note::new("error", title, lead, ERROR_MS);
        }
        let lead = "Nothing was copied. Try again.";
        Note::new("error", "The text could not be read", lead, ERROR_MS)
    }

    /// One sentence for a screen reader.
    pub fn spoken(&self) -> String {
        match self.kind {
            "copied" => format!("{}.", self.title),
            _ => format!("{}. {}", self.title, self.lead),
        }
    }

    fn payload(&self) -> Value {
        json!({
            "kind": self.kind,
            "title": self.title,
            "lead": self.lead,
            "ms": self.ms,
        })
    }
}

struct State {
    /// The page has its listener.
    ready: bool,
    /// What to show once it has.
    waiting: Option<Value>,
    /// Counts notes, so an older note's timer never hides a newer one.
    seq: u64,
}

static STATE: Mutex<State> = Mutex::new(State {
    ready: false,
    waiting: None,
    seq: 0,
});

fn state() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

fn create(app: &AppHandle) -> crate::shell::Result<crate::shell::WebviewWindow> {
    state().ready = false;
    let win = WebviewWindowBuilder::new(
        app,
        LABEL,
        WebviewUrl::App("renderer/region-note.html".into()),
    )
    .title("Aevaleron copy text")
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
    .build()?;
    let raw = capture::hwnd_of(&win);
    win::tool_window(raw, true);
    win::set_mouse_through(raw, true);
    // The shadow watch must not hand the clicks back (platform.rs).
    crate::shell::platform::note_through(raw, true);
    // A note Windows would not hide from capture gets paper, not glass
    // made from a grab that holds the note itself (backdrop.rs).
    let hidden = !capture::can_hide_from_capture() || capture::exclude_window(raw);
    crate::windows::flags::note_hidden(raw, hidden);
    Ok(win)
}

/// Builds the window, hidden, if it is not there. Never on the event loop
/// thread: WebView2 creation waits on it.
pub fn prepare(app: &AppHandle) {
    if app.get_webview_window(LABEL).is_some() {
        return;
    }
    if let Err(e) = create(app) {
        eprintln!("the copy-text note did not open: {e}");
    }
}

/// Where the note's window goes, in physical pixels, and whether it is over
/// the rectangle (the card then keeps to the window's bottom edge). The
/// card is centred under the rectangle, above it when there is no room
/// below, and inside its bottom edge when the rectangle fills the screen.
/// The card is always inside the work area; the margin round it, which
/// holds only its shadow, may reach past.
pub fn place_near(area: PxRect, work: PxRect, scale: f64) -> (PxRect, bool) {
    let m = (SHADOW * scale).round() as i32;
    let w = (WIDTH * scale).round() as i32 + 2 * m;
    let card_h = (HEIGHT * scale).round() as i32;
    let h = card_h + 2 * m;
    let gap = (GAP * scale).round() as i32;
    let centred = area.x + area.width / 2 - w / 2;
    let x = centred.min(work.x + work.width - w + m).max(work.x - m);
    let (top, bottom) = (work.y, work.y + work.height);
    // The card's own top when under the rectangle, its bottom when over.
    let below = area.y + area.height + gap;
    let over = area.y - gap;
    let (y, above) = if below + card_h <= bottom {
        (below - m, false)
    } else if over - card_h >= top {
        (over + m - h, true)
    } else {
        ((bottom - gap + m - h).max(top - m), true)
    };
    let rect = PxRect {
        x,
        y,
        width: w,
        height: h,
    };
    (rect, above)
}

/// Sends what waits, once the page can hear it.
fn flush(app: &AppHandle) {
    let held = {
        let mut s = state();
        if s.ready {
            s.waiting.take()
        } else {
            None
        }
    };
    if let Some(payload) = held {
        crate::windows::emit(app, LABEL, "region:note", payload);
    }
}

/// `region:note-ready`: the page has its listener.
pub fn page_ready(app: &AppHandle) {
    state().ready = true;
    flush(app);
}

/// Shows `note` beside `area` on `display`, without taking the focus, and
/// takes it down again after its time.
pub fn show(app: &AppHandle, area: PxRect, display: &screen::Display, note: &Note) {
    prepare(app);
    let (at, above) = place_near(area, display.work_phys, display.scale_factor);
    let mut payload = note.payload();
    // The page keeps the card on the side of its window the rectangle is.
    payload["side"] = json!(if above { "above" } else { "below" });
    let seq = {
        let mut s = state();
        s.seq += 1;
        s.waiting = Some(payload);
        s.seq
    };
    let a = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Some(w) = a.get_webview_window(LABEL) {
            win::place(&w, at);
            win::show_inactive(capture::hwnd_of(&w));
        }
    });
    flush(app);
    if note.ms > 0 {
        leave(app, seq, Duration::from_millis(note.ms));
    }
}

/// Hides the window once note `seq` has had its time and the page has faded
/// it: a window hidden with the capsule still drawn would show that frame
/// for a moment under the next note.
fn leave(app: &AppHandle, seq: u64, after: Duration) {
    let app = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(after + FADE);
        let a = app.clone();
        let _ = app.run_on_main_thread(move || {
            if state().seq != seq {
                return;
            }
            if let Some(w) = a.get_webview_window(LABEL) {
                win::hide(capture::hwnd_of(&w));
            }
        });
    });
}

/// Whether the note shows now (the smoke run asks).
pub fn visible(app: &AppHandle) -> bool {
    app.get_webview_window(LABEL)
        .and_then(|w| w.is_visible().ok())
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn px(x: i32, y: i32, width: i32, height: i32) -> PxRect {
        PxRect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn the_note_sits_under_the_rectangle() {
        let work = px(0, 0, 1920, 1040);
        // The window is the card (380 x 88 at most) and 24 px round it; the
        // card's top is 8 px under the rectangle.
        let (r, above) = place_near(px(300, 200, 200, 100), work, 1.0);
        assert_eq!(r, px(186, 284, 428, 136));
        assert!(!above);
        assert_eq!(r.y + 24, 300 + 8);
        // At 150 % everything is half as large again.
        let (r, _) = place_near(px(300, 200, 200, 100), work, 1.5);
        assert_eq!(r, px(79, 276, 642, 204));
    }

    #[test]
    fn it_goes_above_when_there_is_no_room_below() {
        let work = px(0, 0, 1920, 1040);
        let (r, above) = place_near(px(300, 900, 200, 100), work, 1.0);
        assert!(above);
        // The card's bottom edge is 8 px over the rectangle.
        assert_eq!((r.x, r.y + r.height - 24), (186, 892));
        // The rectangle is the whole screen: inside its bottom edge.
        let (r, above) = place_near(px(0, 0, 1920, 1080), work, 1.0);
        assert!(above);
        assert_eq!((r.x, r.y + r.height - 24), (746, 1032));
    }

    #[test]
    fn the_card_stays_inside_the_work_area() {
        let work = px(-1280, 0, 1280, 984);
        // Against the left edge of a display left of the primary: the
        // card starts at the edge, its shadow's margin reaches past.
        let (r, _) = place_near(px(-1280, 100, 40, 40), work, 1.0);
        assert_eq!((r.x + 24, r.y + 24), (-1280, 148));
        // Against the right edge.
        let (r, _) = place_near(px(-60, 100, 60, 40), work, 1.0);
        assert_eq!(r.x + r.width - 24, 0);
        // A work area smaller than the note still starts inside it.
        let (r, _) = place_near(px(10, 10, 20, 20), px(0, 0, 200, 60), 1.0);
        assert_eq!((r.x + 24, r.y + 24), (0, 0));
    }

    #[test]
    fn the_words_say_what_happened_and_what_to_do() {
        let n = Note::copied("Invoice 2291 for March\nPlease settle by Friday");
        assert_eq!((n.kind, n.title.as_str()), ("copied", "Copied 8 words"));
        assert_eq!(n.lead, "Invoice 2291 for March Please settle…");
        assert_eq!(n.spoken(), "Copied 8 words.");
        let n = Note::none();
        assert_eq!(
            n.spoken(),
            "No text found here. The clipboard is unchanged."
        );
        let no_ocr = DesktopError::new("NO_OCR", "no Windows OCR language is installed");
        let n = Note::failed(&no_ocr);
        assert!(n.lead.contains("Windows Settings"));
        // It names the place to go, and promises nothing ("yet").
        assert!(n.lead.contains("Time & language"));
        assert!(!n.title.contains("yet"));
        let down = DesktopError::new("HELPER_DOWN", "the helper is not running");
        assert_eq!(Note::failed(&down).lead, "Nothing was copied. Try again.");
        // Only the reading note has no end of its own.
        assert_eq!(Note::reading().ms, 0);
        for n in [Note::none(), Note::not_copied(), Note::failed(&down)] {
            assert!(n.ms > COPIED_MS, "{n:?}");
        }
    }
}
