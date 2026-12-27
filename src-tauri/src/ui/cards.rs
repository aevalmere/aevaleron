//! The cards: the agents notification at the top of the screen and the
//! copy-text note. Each does what its script did (renderer/agents.js,
//! region-note.js): the same events in, the same `ipc` channels out. Their
//! windows are see-through, with the card as thin glass inside a margin
//! that holds its shadow.
//!
//! Probe keys (`Page::probe`), for the smoke run:
//! - both: "text" (all the words shown, one string), "visible" (the window
//!   is on screen with a card in it).
//! - agents: "sessions" ([{name, state, time}], the rows under the head,
//!   subagents included; `time` is the row's own words, "working 12m"),
//!   "kind", "title", "open" (the whole message shows), "hover", "foot"
//!   (the line for what does not fit), "countdown" (a sleep, restart or
//!   shutdown is counting down on it).
//! - note: "kind" ("copied", "none", "error", "reading" or "idle" once it
//!   has faded), "title", "lead".

use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};
use slint::platform::WindowEvent;
use slint::{ComponentHandle, ModelRc, Timer, TimerMode, VecModel};

use super::overlays::{announce, items, pointer_in, reduced_motion, say_ready, shown};
use super::{bridge, AgentRow, AgentsWindow, NoteWindow};
use crate::shell::platform::Spec;

// ---------------------------------------------------------- the agents

/// A pointer crossing the card on its way somewhere else does not open it.
const OPEN_AFTER_MS: u64 = 150;
/// The card lifts away over this, then the window may go.
const LIFT_MS: u64 = 220;
/// The same with reduced motion, where it only fades.
const FADE_MS: u64 = 150;
/// While the pointer rests on the card, how often the card checks it is
/// still there. The card hears the pointer come and go from the window
/// itself; this only catches a leave Windows never reported, and it runs
/// at no other time.
const GUARD_MS: u64 = 250;
/// After a card arrives, when it looks once for a pointer that was already
/// resting where it landed (no move, so no event).
const ARRIVED_MS: u64 = 400;
/// How often a countdown's card looks at the clock. Its words change once a
/// second; four looks keep that second from arriving late.
const CLOCK_MS: u64 = 250;

/// A countdown the card shows: what happens, and when (ms since the Unix
/// epoch).
#[derive(Clone, Debug, PartialEq)]
struct Power {
    kind: String,
    due: u64,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// Whole seconds until `due`, rounded up, so the card never says 0 while
/// there is still time to click.
fn seconds_left(due: u64, now: u64) -> u64 {
    due.saturating_sub(now).div_ceil(1000)
}

/// The head of a countdown's card, with the time that is left. It names
/// the PC: "Restarting" alone reads as the app or the agent.
fn countdown_title(kind: &str, left: u64) -> String {
    let what = match kind {
        "sleep" => "This PC goes to sleep",
        "restart" => "This PC restarts",
        "shutdown" => "This PC shuts down",
        _ => "This starts",
    };
    match left {
        0 => format!("{what} now"),
        1 => format!("{what} in 1 second"),
        n => format!("{what} in {n} seconds"),
    }
}

/// How to call a countdown off, as its card says it.
const HOW_TO_CANCEL: &str = "Press Esc or click this card to cancel.";

/// A countdown's message with both ways to call it off. Rust's sentence
/// names the click alone ("Click this card to cancel."), and Esc works
/// too (voice/ptt.rs), so the last sentence about cancelling is replaced.
/// One that already names Esc is left as it is.
fn countdown_detail(detail: &str) -> String {
    let detail = detail.trim();
    if detail.contains("Esc") {
        return detail.to_string();
    }
    // The sentences, each with its full stop.
    let mut kept: Vec<&str> = detail.split_inclusive(". ").collect();
    if kept
        .last()
        .is_some_and(|s| s.to_lowercase().contains("cancel"))
    {
        kept.pop();
    }
    let before = kept.concat();
    let before = before.trim();
    if before.is_empty() {
        HOW_TO_CANCEL.to_string()
    } else {
        format!("{before} {HOW_TO_CANCEL}")
    }
}

/// The line under the rows for what the card has no room for: the cards
/// that wait their turn under this one, and the sessions the tray lists.
fn foot(queued: u64, more: u64) -> String {
    let mut parts = Vec::new();
    match queued {
        0 => {}
        1 => parts.push("1 more needs you".to_string()),
        n => parts.push(format!("{n} more need you")),
    }
    if more > 0 {
        parts.push(format!("{more} more in the tray menu"));
    }
    parts.join(" \u{b7} ")
}

/// Where the card runs, as the head shows it. A card an agent sent itself
/// (`--notify`) says who wrote it, since its words are the agent's own:
/// the agent's name when the card carries one (`agent`), else "agent's
/// note". Short, because the head gives this part up first.
fn place_words(place: &str, from_agent: bool, agent: &str) -> String {
    if !from_agent {
        return place.to_string();
    }
    let who = if agent.is_empty() {
        "agent's note"
    } else {
        agent
    };
    if place.is_empty() || place == who {
        who.to_string()
    } else {
        format!("{who} \u{b7} {place}")
    }
}

/// Whether the head shows the Alt+Tab keys: only while Alt+Tab would jump
/// (`altTab`) and a click opens the agent. A card whose click cancels a
/// countdown or opens Settings (`action`) has nowhere to jump to.
fn shows_alt_tab(alt_tab: bool, action: &str) -> bool {
    alt_tab && matches!(action, "" | "open")
}

#[derive(Default)]
struct Card {
    /// A card is up (not lifting away).
    up: bool,
    /// What the card on screen is, so a newer one of the same session with
    /// new times takes its place without closing.
    key: String,
    /// The session each row goes to.
    sessions: Vec<Option<String>>,
    /// The rows as drawn, for the probe: name, state, time.
    rows: Vec<(String, String, String)>,
    expand: bool,
    /// The countdown on the card, if it is one.
    power: Option<Power>,
    /// The line for what does not fit, as drawn.
    foot: String,
    /// The pointer is on the card.
    hovering: bool,
    /// Counts hides, so a late one never takes a newer card down.
    hide_seq: u64,
}

/// The agents notification (renderer/agents.js). Rust sends `agents:card`
/// with everything to draw; the page draws it, tells Rust how tall the
/// card can get and how much room its shadow needs (`agents:size`, which
/// places and shows the window at the top of the screen, once), and says
/// when the pointer is on it (`agents:pass`, `agents:hover`).
///
/// The pointer is heard, not polled: the window takes the mouse over the
/// card's own pixels and passes it everywhere else (clear pixels by
/// Windows, the shadow by the shell's watch), so the card's touch area
/// says when the pointer comes and goes. Nothing runs while a card is up
/// and the pointer is elsewhere, however long it stays.
/// `agents:hide` lifts the card away, and the page says `agents:hidden`
/// once it is gone.
pub struct AgentsPage {
    me: Weak<AgentsPage>,
    hwnd: isize,
    label: String,
    ui: AgentsWindow,
    st: RefCell<Card>,
    /// Runs only while the pointer is on the card.
    guard: Timer,
    /// One look after a card arrives.
    arrived: Timer,
    open_timer: Timer,
    hide_timer: Timer,
    clock: Timer,
}

fn text_of(v: &Value, key: &str) -> String {
    v[key].as_str().unwrap_or("").to_string()
}

impl AgentsPage {
    pub fn new(label: &str, spec: Spec) -> Result<Rc<Self>, String> {
        let (ui, hwnd) = super::create(spec, AgentsWindow::new)?;
        // glass lane: this window's GlassSurfaces get their plates.
        super::glass::attach(&ui, hwnd);
        super::glass::is_card(hwnd);
        let page = Rc::new_cyclic(|me| AgentsPage {
            me: me.clone(),
            hwnd,
            label: label.to_string(),
            ui,
            st: RefCell::new(Card::default()),
            guard: Timer::default(),
            arrived: Timer::default(),
            open_timer: Timer::default(),
            hide_timer: Timer::default(),
            clock: Timer::default(),
        });
        let w = page.me.clone();
        page.ui.on_hovered(move |on| {
            if let Some(p) = w.upgrade() {
                p.hover(on);
            }
        });
        let w = page.me.clone();
        page.ui.on_open_head(move || {
            if let Some(p) = w.upgrade() {
                p.open_session(None);
            }
        });
        let w = page.me.clone();
        page.ui.on_open_row(move |i| {
            if let Some(p) = w.upgrade() {
                let session = usize::try_from(i)
                    .ok()
                    .and_then(|i| p.st.borrow().sessions.get(i).cloned().flatten());
                if let Some(s) = session {
                    p.open_session(Some(s));
                }
            }
        });
        let w = page.me.clone();
        page.ui.on_dismiss(move || {
            if let Some(p) = w.upgrade() {
                if p.st.borrow().up {
                    bridge::send(&p.label, "agents:dismiss", Value::Null);
                }
            }
        });
        // The pointer is not on a card yet; then the page can hear one.
        bridge::send(label, "agents:pass", json!({ "ignore": true }));
        say_ready(label, "agents:ready");
        Ok(page)
    }

    /// A click: the head goes to its session's window, a row to its own.
    fn open_session(&self, session: Option<String>) {
        if !self.st.borrow().up {
            return;
        }
        let p = match session {
            Some(s) => json!({ "session": s }),
            None => json!({}),
        };
        bridge::send(&self.label, "agents:open", p);
    }

    fn draw(&self, p: &Value) {
        let list = items(&p["rows"]);
        let mut rows = Vec::new();
        let mut sessions = Vec::new();
        let mut seen = Vec::new();
        for r in list {
            let state = text_of(r, "state");
            rows.push(AgentRow {
                name: text_of(r, "name").into(),
                place: text_of(r, "place").into(),
                text: text_of(r, "text").into(),
                state: state.clone().into(),
                child: r["depth"].as_i64().unwrap_or(0) > 0,
            });
            sessions.push(r["session"].as_str().map(str::to_string));
            seen.push((text_of(r, "name"), state, text_of(r, "text")));
        }
        let queued = p["queued"].as_u64().unwrap_or(0);
        let more = p["more"].as_u64().unwrap_or(0);
        let foot = foot(queued, more);
        let power = p["power"]["due"].as_u64().map(|due| Power {
            kind: text_of(&p["power"], "kind"),
            due,
        });
        let from_agent = p["fromAgent"].as_bool().unwrap_or(false);
        let expand = p["expand"].as_bool().unwrap_or(false);
        self.ui.set_kind(text_of(p, "kind").into());
        let title = match &power {
            Some(c) => countdown_title(&c.kind, seconds_left(c.due, now_ms())),
            None => text_of(p, "title"),
        };
        self.ui.set_head_title(title.into());
        let place = place_words(&text_of(p, "place"), from_agent, &text_of(p, "agent"));
        self.ui.set_place(place.into());
        let detail = match &power {
            Some(_) => countdown_detail(&text_of(p, "detail")),
            None => text_of(p, "detail"),
        };
        self.ui.set_detail(detail.into());
        let action = text_of(p, "action");
        self.ui.set_alt_tab(shows_alt_tab(
            p["altTab"].as_bool().unwrap_or(false),
            &action,
        ));
        // What a click on the head does, for a screen reader.
        self.ui.set_click_does(
            match action.as_str() {
                "cancel" => "Cancel",
                "settings" => "Open Settings",
                _ => "Go to the agent",
            }
            .into(),
        );
        self.ui.set_rows(ModelRc::new(VecModel::from(rows)));
        self.ui.set_foot(foot.as_str().into());
        self.ui.set_countdown(power.is_some());
        self.ui.set_expand(expand);
        let counting = power.is_some();
        {
            let mut st = self.st.borrow_mut();
            st.sessions = sessions;
            st.rows = seen;
            st.expand = expand;
            st.power = power;
            st.foot = foot;
        }
        if counting {
            self.tick();
        } else {
            self.clock.stop();
        }
    }

    /// Keeps a countdown's head on the time that is left.
    fn tick(&self) {
        if self.clock.running() {
            return;
        }
        let w = self.me.clone();
        let look = move || {
            let Some(p) = w.upgrade() else { return };
            let power = p.st.borrow().power.clone();
            match power {
                Some(c) => {
                    let title = countdown_title(&c.kind, seconds_left(c.due, now_ms()));
                    if p.ui.get_head_title().as_str() != title {
                        p.ui.set_head_title(title.into());
                    }
                }
                None => p.clock.stop(),
            }
        };
        let every = Duration::from_millis(CLOCK_MS);
        self.clock.start(TimerMode::Repeated, every, look);
    }

    /// The window takes the room the card can need, at the top of the
    /// screen: the open card's height, and the margin its shadow falls in.
    /// Opening the message afterwards resizes nothing.
    fn size(&self) {
        let height = self.ui.get_content_height();
        let margin = self.ui.get_margin();
        let p = json!({ "height": height, "margin": margin });
        bridge::send(&self.label, "agents:size", p);
    }

    fn open(&self) {
        let up = self.st.borrow().up;
        if !up || !self.ui.get_can_open() || self.ui.get_open() {
            return;
        }
        self.ui.set_open(true);
    }

    fn close(&self) {
        self.open_timer.stop();
        if self.ui.get_open() {
            self.ui.set_open(false);
        }
    }

    fn card(&self, p: &Value) {
        if p.is_null() {
            return;
        }
        let key = [
            text_of(p, "session"),
            text_of(p, "kind"),
            text_of(p, "title"),
            text_of(p, "detail"),
        ]
        .join("\n");
        let (arriving, same) = {
            let mut st = self.st.borrow_mut();
            st.hide_seq += 1;
            (!st.up, st.key == key)
        };
        self.hide_timer.stop();
        if arriving || !same {
            self.open_timer.stop();
            self.ui.set_open(false);
        }
        self.draw(p);
        {
            let mut st = self.st.borrow_mut();
            st.key = key;
            st.up = true;
        }
        self.size();
        // In place: from above and clear when it was away, where it is
        // when it was up.
        self.ui.set_shown(true);
        if arriving || !same {
            // The card was a polite live region. It says what the card
            // shows: a countdown's head and both ways to call it off.
            let detail = self.ui.get_detail().to_string();
            let mut say = self.ui.get_head_title().to_string();
            if !detail.is_empty() {
                say = format!("{say}. {detail}");
            }
            announce(&self.label, &say);
            self.look_soon();
        }
    }

    fn hide(&self) {
        self.close();
        self.guard.stop();
        self.arrived.stop();
        self.clock.stop();
        if self.st.borrow().hovering {
            bridge::send(&self.label, "agents:pass", json!({ "ignore": true }));
        }
        let seq = {
            let mut st = self.st.borrow_mut();
            st.up = false;
            st.key.clear();
            st.hovering = false;
            st.power = None;
            st.hide_seq += 1;
            st.hide_seq
        };
        self.ui.set_hover(false);
        self.ui.set_shown(false);
        // The window hides once the card is gone and that frame is on
        // screen, so it never comes back showing the old card. Reduced
        // motion fades it too, a little quicker.
        let lift = if reduced_motion(&self.ui) {
            FADE_MS
        } else {
            LIFT_MS
        };
        let w = self.me.clone();
        let gone = move || {
            if let Some(p) = w.upgrade() {
                let still = {
                    let st = p.st.borrow();
                    st.hide_seq == seq && !st.up
                };
                if still {
                    bridge::send(&p.label, "agents:hidden", Value::Null);
                }
            }
        };
        let wait = Duration::from_millis(lift + 60);
        self.hide_timer.start(TimerMode::SingleShot, wait, gone);
    }

    /// Whether the pointer is on the card now, by where Windows says it
    /// is: for the one look after a card arrives, and for the guard.
    fn pointer_on_card(&self) -> bool {
        let at = pointer_in(self.hwnd, self.ui.window().scale_factor());
        shown(self.hwnd) && matches!(at, Some((x, y, true)) if self.on_card(x, y))
    }

    /// A card that lands under a pointer at rest gets no move to hear, so
    /// it looks once, when it is in place.
    fn look_soon(&self) {
        let w = self.me.clone();
        let look = move || {
            if let Some(p) = w.upgrade() {
                let up = p.st.borrow().up;
                if up && p.pointer_on_card() {
                    p.hover(true);
                }
            }
        };
        let wait = Duration::from_millis(ARRIVED_MS);
        self.arrived.start(TimerMode::SingleShot, wait, look);
    }

    /// While the pointer is on the card: checks it still is. A leave the
    /// window never heard would hold the card open and its time stopped.
    fn guard(&self) {
        if self.guard.running() {
            return;
        }
        let w = self.me.clone();
        let check = move || {
            let Some(p) = w.upgrade() else { return };
            if !p.pointer_on_card() {
                // The page forgets the pointer too, so the next move onto
                // the card is heard as one.
                p.ui.window().dispatch_event(WindowEvent::PointerExited);
                p.hover(false);
            }
        };
        let every = Duration::from_millis(GUARD_MS);
        self.guard.start(TimerMode::Repeated, every, check);
    }

    /// Whether a point of the window (logical px) is on the card, not in
    /// the margin round it.
    fn on_card(&self, x: f32, y: f32) -> bool {
        let m = self.ui.get_margin();
        let (w, _) = super::overlays::view(&self.ui);
        inside_card(x, y, m, w, self.ui.get_card_height())
    }

    /// The pointer came onto the card or left it: Rust stops the card's
    /// time while it is there and, once the pointer settles, the whole
    /// message opens.
    fn hover(&self, on: bool) {
        let (was, up, expand) = {
            let st = self.st.borrow();
            (st.hovering, st.up, st.expand)
        };
        let on = on && up;
        if on == was {
            return;
        }
        self.st.borrow_mut().hovering = on;
        self.ui.set_hover(on);
        bridge::send(&self.label, "agents:pass", json!({ "ignore": !on }));
        bridge::send(&self.label, "agents:hover", json!({ "on": on }));
        if !on {
            self.guard.stop();
            self.close();
            return;
        }
        self.guard();
        if expand && self.ui.get_can_open() {
            let w = self.me.clone();
            let open = move || {
                if let Some(p) = w.upgrade() {
                    p.open();
                }
            };
            let wait = Duration::from_millis(OPEN_AFTER_MS);
            self.open_timer.start(TimerMode::SingleShot, wait, open);
        }
    }
}

impl super::Page for AgentsPage {
    fn hwnd(&self) -> isize {
        self.hwnd
    }

    fn on_event(&self, channel: &str, p: &Value) {
        match channel {
            "agents:card" => self.card(p),
            "agents:hide" => self.hide(),
            _ => {}
        }
    }

    fn theme(&self, _dark: bool, text_scale: f32) {
        super::apply_theme(&self.ui, text_scale);
        // A new text size is a new height.
        if self.st.borrow().up {
            self.size();
        }
    }

    fn probe(&self, key: &str) -> Value {
        let st = self.st.borrow();
        match key {
            "sessions" => {
                let mut list = Vec::new();
                for (name, state, time) in &st.rows {
                    list.push(json!({ "name": name, "state": state, "time": time }));
                }
                Value::Array(list)
            }
            "kind" => json!(self.ui.get_kind().as_str()),
            "title" => json!(self.ui.get_head_title().as_str()),
            "open" => json!(self.ui.get_open()),
            "hover" => json!(st.hovering),
            "foot" => json!(st.foot),
            "countdown" => json!(st.power.is_some()),
            "text" => {
                let mut words = vec![self.ui.get_head_title().to_string()];
                for part in [self.ui.get_place(), self.ui.get_detail()] {
                    if !part.is_empty() {
                        words.push(part.to_string());
                    }
                }
                for (name, _, time) in &st.rows {
                    words.push(format!("{name} {time}"));
                }
                if !st.foot.is_empty() {
                    words.push(st.foot.clone());
                }
                json!(words.join("\n"))
            }
            "visible" => json!(shown(self.hwnd) && st.up),
            _ => Value::Null,
        }
    }

    fn close(&self) {
        self.guard.stop();
        self.arrived.stop();
        self.open_timer.stop();
        self.hide_timer.stop();
        self.clock.stop();
    }
}

/// Whether (x, y) in a window `width` wide is on a card `height` tall that
/// sits `margin` in from the window's left, top and right.
fn inside_card(x: f32, y: f32, margin: f32, width: f32, height: f32) -> bool {
    x >= margin && x < width - margin && y >= margin && y < margin + height
}

// ------------------------------------------------------------ the note

/// The copy-text note (renderer/region-note.js): shows what Rust sends and
/// fades it after its time. Rust hides the window once the fade is over.
pub struct NotePage {
    hwnd: isize,
    ui: NoteWindow,
    timer: Timer,
}

impl NotePage {
    pub fn new(label: &str, spec: Spec) -> Result<Rc<Self>, String> {
        let (ui, hwnd) = super::create(spec, NoteWindow::new)?;
        // glass lane: this window's GlassSurfaces get their plates.
        super::glass::attach(&ui, hwnd);
        // The listener is in place: Rust may send what it holds.
        say_ready(label, "region:note-ready");
        Ok(Rc::new(NotePage {
            hwnd,
            ui,
            timer: Timer::default(),
        }))
    }
}

impl super::Page for NotePage {
    fn hwnd(&self) -> isize {
        self.hwnd
    }

    fn on_event(&self, channel: &str, p: &Value) {
        if channel != "region:note" || p.is_null() {
            return;
        }
        self.timer.stop();
        self.ui.set_note_title(text_of(p, "title").into());
        self.ui.set_lead(text_of(p, "lead").into());
        // Over the rectangle, the card keeps to the bottom of its window,
        // so it stays beside what was drawn.
        self.ui.set_above(p["side"].as_str() == Some("above"));
        let kind = p["kind"]
            .as_str()
            .filter(|k| !k.is_empty())
            .unwrap_or("idle");
        self.ui.set_kind(kind.into());
        // The words stay while the card fades, so it does not empty first.
        let ms = p["ms"].as_u64().unwrap_or(0);
        if ms > 0 {
            let ui = self.ui.as_weak();
            let fade = move || {
                if let Some(ui) = ui.upgrade() {
                    ui.set_kind("idle".into());
                }
            };
            let wait = Duration::from_millis(ms);
            self.timer.start(TimerMode::SingleShot, wait, fade);
        }
    }

    fn theme(&self, _dark: bool, text_scale: f32) {
        super::apply_theme(&self.ui, text_scale);
    }

    fn probe(&self, key: &str) -> Value {
        match key {
            "kind" => json!(self.ui.get_kind().as_str()),
            "title" => json!(self.ui.get_note_title().as_str()),
            "lead" => json!(self.ui.get_lead().as_str()),
            "text" => {
                let (title, lead) = (self.ui.get_note_title(), self.ui.get_lead());
                if lead.is_empty() {
                    json!(title.as_str())
                } else {
                    json!(format!("{title}\n{lead}"))
                }
            }
            "visible" => json!(shown(self.hwnd) && self.ui.get_kind().as_str() != "idle"),
            _ => Value::Null,
        }
    }

    fn close(&self) {
        self.timer.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_countdown_says_how_long_is_left() {
        assert_eq!(seconds_left(15_000, 0), 15);
        assert_eq!(seconds_left(15_000, 14_001), 1);
        assert_eq!(seconds_left(15_000, 15_000), 0);
        // Past its time it stays at nothing.
        assert_eq!(seconds_left(15_000, 99_000), 0);
        // The head names the PC, so it never reads as the app restarting.
        assert_eq!(
            countdown_title("sleep", 12),
            "This PC goes to sleep in 12 seconds"
        );
        assert_eq!(
            countdown_title("restart", 1),
            "This PC restarts in 1 second"
        );
        assert_eq!(countdown_title("shutdown", 0), "This PC shuts down now");
    }

    #[test]
    fn a_countdown_says_esc_cancels_too() {
        // What Rust sends names the click alone; the card names both.
        assert_eq!(
            countdown_detail("rover asked for it. Click this card to cancel."),
            "rover asked for it. Press Esc or click this card to cancel."
        );
        assert_eq!(
            countdown_detail("Claude Code (aevalbuddy) asked for it. Click here to cancel."),
            "Claude Code (aevalbuddy) asked for it. Press Esc or click this card to cancel."
        );
        // Nothing about cancelling: the way to do it is added.
        assert_eq!(
            countdown_detail("rover asked for it."),
            "rover asked for it. Press Esc or click this card to cancel."
        );
        assert_eq!(countdown_detail(""), HOW_TO_CANCEL);
        // A sentence that already names Esc is the sender's own.
        let own = "rover asked for it. Esc or a click cancels.";
        assert_eq!(countdown_detail(own), own);
    }

    #[test]
    fn the_foot_counts_what_does_not_fit() {
        assert_eq!(foot(0, 0), "");
        assert_eq!(foot(1, 0), "1 more needs you");
        assert_eq!(foot(3, 0), "3 more need you");
        assert_eq!(foot(0, 2), "2 more in the tray menu");
        assert_eq!(foot(2, 4), "2 more need you \u{b7} 4 more in the tray menu");
    }

    #[test]
    fn a_card_from_an_agent_says_so() {
        assert_eq!(place_words("Terminal", false, ""), "Terminal");
        assert_eq!(place_words("", false, ""), "");
        // The card's own agent name is never shown for the app's cards.
        assert_eq!(place_words("Terminal", false, "Codex"), "Terminal");
        assert_eq!(place_words("", true, ""), "agent's note");
        assert_eq!(
            place_words("Terminal", true, ""),
            "agent's note \u{b7} Terminal"
        );
        // Named, when the card says which agent sent it.
        assert_eq!(
            place_words("Terminal", true, "Claude Code"),
            "Claude Code \u{b7} Terminal"
        );
        assert_eq!(place_words("", true, "Claude Code"), "Claude Code");
    }

    #[test]
    fn alt_tab_shows_only_where_a_click_opens_the_agent() {
        assert!(shows_alt_tab(true, "open"));
        assert!(shows_alt_tab(true, ""));
        assert!(!shows_alt_tab(false, "open"));
        assert!(!shows_alt_tab(true, "cancel"));
        assert!(!shows_alt_tab(true, "settings"));
    }

    #[test]
    fn the_margin_round_the_card_is_not_the_card() {
        // A 468 px window, 24 px of margin, a card 76 px tall.
        assert!(inside_card(24.0, 24.0, 24.0, 468.0, 76.0));
        assert!(inside_card(443.9, 99.9, 24.0, 468.0, 76.0));
        assert!(!inside_card(23.9, 50.0, 24.0, 468.0, 76.0));
        assert!(!inside_card(444.0, 50.0, 24.0, 468.0, 76.0));
        assert!(!inside_card(200.0, 12.0, 24.0, 468.0, 76.0));
        // Under the card, where the window keeps room for the open message.
        assert!(!inside_card(200.0, 100.0, 24.0, 468.0, 76.0));
    }
}
